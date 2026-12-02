//! Prototype: Chromium (CEF) rendered inside a GPUI window, two ways.
//!
//!   cargo run                      # GPUI on X11 (XWayland); both modes, toggle at runtime
//!   cargo run -- --overlay         # start in native-overlay mode
//!   cargo run -- --wayland         # GPUI on native Wayland; offscreen mode only
//!   cargo run -- https://example.com
mod browser_view;
mod cef_app;
mod keys;
mod perf;
mod x11;

use browser_view::{BrowserView, Mode};
use cef::ImplCommandLine as _;
use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};

pub const WINDOW_TITLE: &str = "GPUI + CEF prototype";

fn main() {
    // Must run before any other CEF call.
    let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);

    // CEF re-launches this same binary for its renderer/GPU/utility
    // processes (`--type=...`). Those exit here and never touch GPUI.
    let args = cef::args::Args::new();
    let cmd = args.as_cmd_line().expect("parse command line");
    let is_browser_process = cmd.has_switch(Some(&"type".into())) != 1;
    let mut app = cef_app::new_app();
    let code = cef::execute_process(
        Some(args.as_main_args()),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if !is_browser_process {
        std::process::exit(code);
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let want_wayland = argv.iter().any(|a| a == "--wayland");
    let start_mode = if argv.iter().any(|a| a == "--overlay") {
        Mode::Overlay
    } else {
        Mode::Offscreen
    };
    let start_url = argv
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_else(|| "https://example.com".to_string());

    // GPUI picks Wayland whenever WAYLAND_DISPLAY is set. Overlay mode needs
    // an X11 parent window, so by default we run GPUI through XWayland.
    if !want_wayland && std::env::var_os("DISPLAY").is_some() {
        // SAFETY: single-threaded at this point (CEF not initialised yet).
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }

    let cef_dir = env!("CEF_DIR");
    let exe = std::env::current_exe().expect("current exe");
    let cache = exe.parent().unwrap().join("cef-cache");
    let settings = cef::Settings {
        no_sandbox: 1,
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        browser_subprocess_path: exe.to_string_lossy().as_ref().into(),
        resources_dir_path: cef_dir.into(),
        locales_dir_path: format!("{cef_dir}/locales").as_str().into(),
        root_cache_path: cache.to_string_lossy().as_ref().into(),
        log_severity: cef::LogSeverity::WARNING,
        ..Default::default()
    };
    assert_eq!(
        cef::initialize(
            Some(args.as_main_args()),
            Some(&settings),
            Some(&mut app),
            std::ptr::null_mut()
        ),
        1,
        "cef::initialize failed"
    );

    // cef::initialize puts WAYLAND_DISPLAY back into the environment, so
    // remove it again before GPUI chooses its backend.
    if !want_wayland && std::env::var_os("DISPLAY").is_some() {
        // SAFETY: no other thread of ours reads the environment concurrently;
        // CEF's threads only read it during startup, which is done.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
    log::info!(
        "GPUI backend: {}",
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "Wayland"
        } else {
            "X11"
        }
    );
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(WINDOW_TITLE.into()),
                    ..Default::default()
                }),
                app_id: Some("gpui-cef".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| BrowserView::new(start_url, start_mode, window, cx)),
        )
        .expect("open window");
        // Quit on the next loop turn: calling quit() synchronously here
        // re-borrows gpui 0.2.2's X11 client state and panics.
        cx.on_window_closed(|cx| {
            cx.spawn(async move |cx| cx.update(|cx| cx.quit()).ok())
                .detach();
        })
        .detach();
        cx.activate(true);
    });

    // GPUI's run loop has returned: close browsers, then shut CEF down so its
    // helper processes exit too.
    browser_view::close_all_browsers();
    for _ in 0..10 {
        cef_app::pump();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cef::shutdown();
}
