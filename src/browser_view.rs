//! The GPUI window: toolbar (back/forward/reload, URL bar, mode toggle,
//! popover demo) above a browser area rendered in one of two modes.

use crate::cef_app::{self, CONTEXT_READY, SharedRef};
use crate::keys;
use crate::x11::X11;
use cef::PaintElementType;
use cef::{ImplBrowser, ImplBrowserHost, ImplFrame, MouseButtonType, Rect, WindowInfo};
use gpui::{
    Bounds, Context, ElementInputHandler, EntityInputHandler, FocusHandle, ImageSource,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    RenderImage, ScrollDelta, ScrollWheelEvent, SharedString, Task, UTF16Selection, Window, canvas,
    div, img, point, prelude::*, px, rgb, size,
};
use smallvec::smallvec;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub const TOOLBAR_H: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// CEF windowless rendering; frames are drawn by GPUI as an image.
    Offscreen,
    /// CEF owns a native X11 child window placed over the GPUI window.
    Overlay,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Mode::Offscreen => "Offscreen (OSR)",
            Mode::Overlay => "Native overlay",
        }
    }
}

/// One CEF browser plus the state its callbacks write. The view keeps one
/// per mode alive, so switching modes doesn't reload the page.
struct Tab {
    shared: SharedRef,
    client: cef::Client,
    browser: Option<cef::Browser>,
}

impl Tab {
    fn new() -> Self {
        let shared: SharedRef = Default::default();
        Tab {
            client: cef_app::new_client(shared.clone()),
            shared,
            browser: None,
        }
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        self.browser.as_ref().and_then(|b| b.host())
    }

    fn run_js(&self, code: &str) {
        if let Some(frame) = self.browser.as_ref().and_then(|b| b.main_frame()) {
            frame.execute_java_script(Some(&code.into()), Some(&"gpui-cef://state".into()), 0);
        }
    }
}

/// Reports scroll position and form values through a console message.
const STATE_SNAPSHOT_JS: &str = r#"(function(){var f=[];document.querySelectorAll('input,textarea,select').forEach(function(e,i){if(e.type==='password'||e.type==='file')return;f.push((e.type==='checkbox'||e.type==='radio')?{i:i,c:e.checked}:{i:i,v:e.value});});console.log('__gpuicef_state__'+location.href+'\n'+JSON.stringify({x:scrollX,y:scrollY,f:f}));})();"#;

/// Applies a snapshot (`STATE` is replaced by its JSON) to the same page.
const STATE_RESTORE_JS: &str = r#"(function(s){var els=document.querySelectorAll('input,textarea,select');s.f.forEach(function(o){var e=els[o.i];if(!e)return;if('c' in o)e.checked=o.c;else e.value=o.v;});var go=function(){window.scrollTo(s.x,s.y);};go();setTimeout(go,50);setTimeout(go,300);})(STATE);"#;

pub struct BrowserView {
    /// The browser for the current mode.
    tab: Tab,
    /// The other mode's browser, kept alive but hidden.
    other: Option<Tab>,
    /// Mode switch waiting for the current page's state snapshot.
    pending_switch: Option<(Mode, Instant)>,
    /// Snapshot JSON to apply once the active tab's next main-frame load
    /// finishes (`u64` = loads_finished baseline).
    pending_restore: Option<(String, u64)>,

    /// X11 window id of the CEF child window (overlay mode).
    overlay_xid: Option<u32>,
    /// Our 24-bit X11 window that hosts the CEF child (see x11.rs).
    overlay_host: Option<u32>,
    mode: Mode,
    /// X11 connection + our GPUI window id, when GPUI runs on X11.
    x11: Option<(X11, u32)>,
    /// The offscreen page as a grid of GPUI images (see `Tiles`).
    tiles: Tiles,
    popup_image: Option<Arc<RenderImage>>,
    /// Text of the IME composition in progress (offscreen mode).
    ime_marked: Option<String>,
    seen_generation: u64,
    last_size: (i32, i32, u32),
    url_input: String,
    url_select_all: bool,
    url_focus: FocusHandle,
    content_focus: FocusHandle,
    show_popover: bool,
    start_url: String,
    status: SharedString,
    _pump: Task<()>,
}

impl BrowserView {
    pub fn new(start_url: String, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Pump CEF's message loop from GPUI's main thread (~120 Hz), then let
        // the view pick up whatever the CEF callbacks wrote into `shared`.
        let pump = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                cef_app::pump();
                if this
                    .update_in(cx, |view, window, cx| view.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        // Close CEF browsers while our X11 windows still exist. If GPUI
        // destroys the window first, CEF's child window vanishes under it,
        // its GPU process loses the surface, and shutdown trips a CHECK.
        window.on_window_should_close(cx, |_, _| {
            close_all_browsers();
            true
        });

        let content_focus = cx.focus_handle();
        window.focus(&content_focus);

        Self {
            tab: Tab::new(),
            other: None,
            pending_switch: None,
            pending_restore: None,
            overlay_xid: None,
            overlay_host: None,
            mode,
            x11: None,
            tiles: Tiles::default(),
            popup_image: None,
            ime_marked: None,
            seen_generation: 0,
            last_size: (0, 0, 0),
            url_input: start_url.clone(),
            url_select_all: false,
            url_focus: cx.focus_handle(),
            content_focus,
            show_popover: false,
            start_url,
            status: "starting CEF…".into(),
            _pump: pump,
        }
    }

    fn running_on_x11() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_some()
    }

    fn overlay_supported(&self) -> bool {
        Self::running_on_x11()
    }

    /// Lazily resolve our X11 window id (the window must be mapped first).
    fn ensure_x11(&mut self) -> Option<u32> {
        if let Some((_, xid)) = &self.x11 {
            return Some(*xid);
        }
        if !Self::running_on_x11() {
            return None;
        }
        let x11 = X11::connect()
            .map_err(|e| log::warn!("x11 connect: {e:#}"))
            .ok()?;
        let xid = x11
            .find_window(std::process::id(), crate::WINDOW_TITLE)
            .map_err(|e| log::debug!("find GPUI X11 window: {e:#}"))
            .ok()?;
        log::info!("GPUI X11 window id: {xid:#x}");
        self.x11 = Some((x11, xid));
        Some(xid)
    }

    /// Content area in logical pixels and the window scale factor.
    fn content_size(window: &Window) -> (i32, i32, f32) {
        let vp = window.viewport_size();
        let w = f32::from(vp.width).max(1.0);
        let h = (f32::from(vp.height) - TOOLBAR_H).max(1.0);
        (w as i32, h as i32, window.scale_factor())
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. Create the browser once CEF is ready and our window exists.
        if self.tab.browser.is_none() && CONTEXT_READY.load(Ordering::SeqCst) {
            let url = if self.tab.shared.borrow().url.is_empty() {
                self.start_url.clone()
            } else {
                self.tab.shared.borrow().url.clone()
            };
            self.create_browser(&url, window);
            cx.notify();
        }

        // 2. Resize.
        let (w, h, scale) = Self::content_size(window);
        let key = (w, h, (scale * 100.0) as u32);
        if key != self.last_size {
            self.last_size = key;
            {
                let mut s = self.tab.shared.borrow_mut();
                s.view_size = (w, h);
                s.scale = scale;
            }
            if let Some(host) = self.tab.browser.as_ref().and_then(|b| b.host()) {
                host.notify_screen_info_changed();
                host.was_resized();
            }
            self.place_overlay(window);
        }

        // 3. Mode switch: wait for the page-state snapshot (or give up).
        if let Some((target, started)) = self.pending_switch {
            let snapshot = self.tab.shared.borrow_mut().snapshot.take();
            if snapshot.is_some() || started.elapsed() > Duration::from_millis(800) {
                self.pending_switch = None;
                self.finish_switch(target, snapshot, window);
                cx.notify();
            }
        }

        // 4. Restore page state once the target page has loaded.
        if let Some((_, baseline)) = &self.pending_restore {
            let (loads, loading) = {
                let s = self.tab.shared.borrow();
                (s.loads_finished, s.loading)
            };
            if loads > *baseline && !loading {
                let (json, _) = self.pending_restore.take().unwrap();
                self.tab.run_js(&STATE_RESTORE_JS.replace("STATE", &json));
                log::info!("restored page state after load");
            }
        }

        // 5. Pick up CEF state changes (new frame, URL, nav state).

        let generation = self.tab.shared.borrow().generation;
        if generation != self.seen_generation {
            self.seen_generation = generation;
            if self.mode == Mode::Offscreen {
                self.upload_frame(window);
            }
            if !self.url_focus.is_focused(window) {
                let url = self.tab.shared.borrow().url.clone();
                if !url.is_empty() {
                    self.url_input = url;
                }
            }
            cx.notify();
        }
    }

    /// Rebuild only the tiles touched by CEF's dirty rects since last time.
    fn upload_frame(&mut self, window: &mut Window) {
        let started = Instant::now();
        let mut s = self.tab.shared.borrow_mut();
        let mut bytes = 0;
        let mut built = 0;
        if std::mem::take(&mut s.frame_dirty) {
            let dirty = std::mem::take(&mut s.dirty);
            if let Some(f) = s.frame.as_ref() {
                (bytes, built) = self.tiles.update(f, &dirty, window);
            }
        }
        let popup = std::mem::take(&mut s.popup_dirty).then(|| to_render_image(&s.popup_frame));
        let popup_visible = s.popup_rect.is_some();
        drop(s);
        if built > 0 {
            crate::perf::upload(started.elapsed(), bytes, built);
        }
        crate::perf::maybe_report();
        if let Some(new) = popup.flatten() {
            if let Some(old) = self.popup_image.replace(new) {
                let _ = window.drop_image(old);
            }
        }
        if !popup_visible {
            if let Some(old) = self.popup_image.take() {
                let _ = window.drop_image(old);
            }
        }
    }

    fn create_browser(&mut self, url: &str, window: &mut Window) {
        let (w, h, scale) = Self::content_size(window);
        {
            let mut s = self.tab.shared.borrow_mut();
            s.view_size = (w, h);
            s.scale = scale;
            s.frame = None;
        }
        self.last_size = (w, h, (scale * 100.0) as u32);
        let parent = self.ensure_x11().unwrap_or(0);

        let window_info = match self.mode {
            Mode::Offscreen => WindowInfo {
                windowless_rendering_enabled: 1,
                // Used only as the parent for native dialogs/context menus.
                parent_window: parent as _,
                runtime_style: cef::RuntimeStyle::ALLOY,
                ..Default::default()
            },
            Mode::Overlay => {
                let host = match (&self.x11, self.overlay_host) {
                    (Some(_), Some(host)) => Some(host),
                    (Some((x11, gpui_xid)), None) => x11
                        .create_host(*gpui_xid)
                        .map_err(|e| log::warn!("{e:#}"))
                        .ok(),
                    _ => None,
                };
                let Some(host) = host else {
                    self.status = "overlay mode needs GPUI on X11".into();
                    self.mode = Mode::Offscreen;
                    return self.create_browser(url, window);
                };
                self.overlay_host = Some(host);
                self.place_overlay(window);
                if let Some((x11, _)) = &self.x11 {
                    x11.set_mapped(host, true);
                }
                let px = |v: f32| (v * scale).round() as i32;
                WindowInfo {
                    runtime_style: cef::RuntimeStyle::ALLOY,
                    ..Default::default()
                }
                .set_as_child(
                    host as _,
                    &Rect {
                        x: 0,
                        y: 0,
                        width: px(w as f32),
                        height: px(h as f32),
                    },
                )
            }
        };
        let settings = cef::BrowserSettings {
            windowless_frame_rate: 60,
            background_color: 0xFFFF_FFFF,
            ..Default::default()
        };
        let mut client = self.tab.client.clone();
        self.tab.browser = cef::browser_host_create_browser_sync(
            Some(&window_info),
            Some(&mut client),
            Some(&url.into()),
            Some(&settings),
            None,
            None,
        );
        if self.mode == Mode::Overlay {
            self.overlay_xid = self
                .tab
                .browser
                .as_ref()
                .and_then(|b| b.host())
                .map(|h| h.window_handle() as u32)
                .filter(|&x| x != 0);
            log::info!(
                "overlay child window: {:?}",
                self.overlay_xid.map(|x| format!("{x:#x}"))
            );
            self.place_overlay(window);
        }
        if let Some(host) = self.tab.browser.as_ref().and_then(|b| b.host()) {
            host.set_focus(1);
        }
        self.status = match (&self.tab.browser, self.mode) {
            (None, _) => "browser creation failed".into(),
            (Some(_), Mode::Offscreen) => "CEF renders offscreen; GPUI draws each frame".into(),
            (Some(_), Mode::Overlay) => "CEF owns a native X11 child window on top of GPUI".into(),
        };
    }

    /// Position the host window over the content area and fill it with CEF.
    fn place_overlay(&self, window: &Window) {
        let (Some((x11, _)), Some(host)) = (&self.x11, self.overlay_host) else {
            return;
        };
        let (w, h, scale) = Self::content_size(window);
        let px = |v: f32| (v * scale).round();
        let (pw, ph) = (px(w as f32) as u32, px(h as f32) as u32);
        x11.place(host, 0, px(TOOLBAR_H) as i32, pw, ph);
        if let Some(child) = self.overlay_xid {
            x11.place(child, 0, 0, pw, ph);
        }
    }

    /// Switch modes without reloading: snapshot the page (scroll + form
    /// values), hide the current browser, show (or create) the other mode's
    /// browser on the same URL and restore the snapshot there.
    fn toggle_mode(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.overlay_supported() {
            self.status = "overlay needs X11: relaunch without --wayland".into();
            cx.notify();
            return;
        }
        if self.pending_switch.is_some() {
            return;
        }
        let target = match self.mode {
            Mode::Offscreen => Mode::Overlay,
            Mode::Overlay => Mode::Offscreen,
        };
        self.tab.shared.borrow_mut().snapshot = None;
        self.tab.run_js(STATE_SNAPSHOT_JS);
        self.pending_switch = Some((target, Instant::now()));
        self.status = "saving page state…".into();
        cx.notify();
    }

    fn finish_switch(&mut self, target: Mode, snapshot: Option<String>, window: &mut Window) {
        // "<url>\n<json>" from STATE_SNAPSHOT_JS.
        let (url, json) = match snapshot.as_deref().and_then(|s| s.split_once('\n')) {
            Some((url, json)) => (url.to_string(), Some(json.to_string())),
            None => (self.tab.shared.borrow().url.clone(), None),
        };
        // Error pages report chrome-error://; reload the URL the user asked for.
        let (url, json) = if url.starts_with("chrome-error:") {
            (self.tab.shared.borrow().url.clone(), None)
        } else {
            (url, json)
        };
        let url = if url.is_empty() {
            self.start_url.clone()
        } else {
            url
        };
        log::info!(
            "switching to {target:?} at {url} (state captured: {})",
            json.is_some()
        );

        // Hide the current browser but keep it alive.
        if let Some(host) = self.tab.host() {
            host.set_focus(0);
            host.was_hidden(1);
        }
        if self.mode == Mode::Overlay {
            if let (Some((x11, _)), Some(host)) = (&self.x11, self.overlay_host) {
                x11.set_mapped(host, false);
            }
        }

        let target_tab = self.other.take().unwrap_or_else(Tab::new);
        self.other = Some(std::mem::replace(&mut self.tab, target_tab));
        self.mode = target;
        self.seen_generation = 0;
        self.ime_marked = None;

        if self.tab.browser.is_none() {
            self.create_browser(&url, window);
            self.pending_restore = json.map(|j| (j, 0));
        } else {
            let (w, h, scale) = Self::content_size(window);
            {
                let mut s = self.tab.shared.borrow_mut();
                s.view_size = (w, h);
                s.scale = scale;
            }
            if let Some(host) = self.tab.host() {
                host.was_hidden(0);
                host.was_resized();
                host.invalidate(PaintElementType::VIEW);
                host.set_focus(1);
            }
            if self.mode == Mode::Overlay {
                if let (Some((x11, _)), Some(host)) = (&self.x11, self.overlay_host) {
                    x11.set_mapped(host, true);
                }
                self.place_overlay(window);
            }
            let (current, loads) = {
                let s = self.tab.shared.borrow();
                (s.url.clone(), s.loads_finished)
            };
            match json {
                Some(json) if current == url => {
                    self.tab.run_js(&STATE_RESTORE_JS.replace("STATE", &json));
                }
                json => {
                    if let Some(frame) = self.tab.browser.as_ref().and_then(|b| b.main_frame()) {
                        frame.load_url(Some(&url.as_str().into()));
                    }
                    self.pending_restore = json.map(|j| (j, loads));
                }
            }
            self.status = match self.mode {
                Mode::Offscreen => "CEF renders offscreen; GPUI draws each frame".into(),
                Mode::Overlay => "CEF owns a native X11 child window on top of GPUI".into(),
            };
        }
        window.focus(&self.content_focus);
    }

    fn host(&self) -> Option<cef::BrowserHost> {
        self.tab.host()
    }

    fn navigate(&mut self, raw: &str) {
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        let url = if raw.contains("://") || raw.starts_with("about:") {
            raw.to_string()
        } else if ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .any(|h| raw.starts_with(h))
        {
            format!("http://{raw}")
        } else if raw.contains('.') && !raw.contains(' ') {
            format!("https://{raw}")
        } else {
            format!("https://duckduckgo.com/?q={}", raw.replace(' ', "+"))
        };
        if let Some(frame) = self.tab.browser.as_ref().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&url.as_str().into()));
        }
        self.url_input = url;
    }

    /// Called when GPUI chrome is clicked: take keyboard focus away from CEF.
    fn focus_chrome(&self) {
        if let Some(host) = self.host() {
            host.set_focus(0);
        }
        if self.mode == Mode::Overlay {
            if let Some((x11, xid)) = &self.x11 {
                x11.focus(*xid);
            }
        }
    }

    // ------------------------------------------------------------ input (OSR)

    fn content_point(p: Point<Pixels>) -> (f32, f32) {
        (f32::from(p.x), f32::from(p.y) - TOOLBAR_H)
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.content_focus);
        let Some(host) = self.host() else { return };
        host.set_focus(1);
        let (x, y) = Self::content_point(ev.position);
        let flags = keys::modifiers(&ev.modifiers) | keys::button_flag(Some(ev.button));
        if let Some(button) = cef_button(ev.button) {
            host.send_mouse_click_event(
                Some(&keys::mouse_event(x, y, flags)),
                button,
                0,
                ev.click_count as i32,
            );
        }
        cx.stop_propagation();
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        let Some(host) = self.host() else { return };
        let (x, y) = Self::content_point(ev.position);
        let flags = keys::modifiers(&ev.modifiers);
        if let Some(button) = cef_button(ev.button) {
            host.send_mouse_click_event(
                Some(&keys::mouse_event(x, y, flags)),
                button,
                1,
                ev.click_count as i32,
            );
        }
    }

    fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host() else { return };
        let (x, y) = Self::content_point(ev.position);
        let flags = keys::modifiers(&ev.modifiers) | keys::button_flag(ev.pressed_button);
        host.send_mouse_move_event(Some(&keys::mouse_event(x, y, flags)), 0);
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        let Some(host) = self.host() else { return };
        let (x, y) = Self::content_point(ev.position);
        let (dx, dy) = match ev.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            // Same 40px-per-notch factor cefclient uses on Linux.
            ScrollDelta::Lines(l) => (l.x * 40.0, l.y * 40.0),
        };
        host.send_mouse_wheel_event(
            Some(&keys::mouse_event(x, y, keys::modifiers(&ev.modifiers))),
            dx.round() as i32,
            dy.round() as i32,
        );
    }

    fn on_content_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.host() {
            keys::send_keystroke(&host, &ev.keystroke);
            cx.stop_propagation();
        }
    }

    // ------------------------------------------------------------ URL bar

    fn on_url_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        match ks.key.as_str() {
            "enter" => {
                let url = self.url_input.clone();
                self.navigate(&url);
                self.url_select_all = false;
                window.focus(&self.content_focus);
                if let Some(host) = self.host() {
                    host.set_focus(1);
                }
            }
            "escape" => {
                self.url_input = self.tab.shared.borrow().url.clone();
                self.url_select_all = false;
                window.focus(&self.content_focus);
            }
            "backspace" => {
                if self.url_select_all {
                    self.url_input.clear();
                } else {
                    self.url_input.pop();
                }
                self.url_select_all = false;
            }
            "a" if ks.modifiers.control => self.url_select_all = true,
            _ => {
                if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
                    return;
                }
                let text = match ks.key.as_str() {
                    "space" => Some(" ".to_string()),
                    _ => ks.key_char.clone(),
                };
                if let Some(text) = text {
                    if self.url_select_all {
                        self.url_input.clear();
                        self.url_select_all = false;
                    }
                    self.url_input.push_str(&text);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// Tile edge in physical pixels.
const TILE: u32 = 256;

/// The offscreen frame as one full-size GPUI "base" image plus TILE x TILE
/// patch images drawn on top of it. GPUI's public API has no partial texture
/// update (each image is immutable), so a paint that changes a small region
/// only rebuilds/re-uploads the patches it touches. When most of the frame
/// changed (scrolling), the base is rebuilt in one copy and patches dropped.
#[derive(Default)]
struct Tiles {
    width: u32,
    height: u32,
    cols: u32,
    base: Option<Arc<RenderImage>>,
    images: Vec<Option<Arc<RenderImage>>>,
}

impl Tiles {
    fn is_empty(&self) -> bool {
        self.base.is_none()
    }

    /// Returns (bytes copied, tiles rebuilt).
    fn update(
        &mut self,
        f: &cef_app::PaintedFrame,
        dirty: &[Rect],
        window: &mut Window,
    ) -> (usize, usize) {
        let resized = (f.width, f.height) != (self.width, self.height);
        if resized {
            self.width = f.width;
            self.height = f.height;
            self.cols = f.width.div_ceil(TILE);
        }
        let rows = self.height.div_ceil(TILE);
        let tile_rect = |tx: u32, ty: u32| {
            let (x, y) = (tx * TILE, ty * TILE);
            (x, y, TILE.min(f.width - x), TILE.min(f.height - y))
        };
        let hit: Vec<(u32, u32)> = (0..rows)
            .flat_map(|ty| (0..self.cols).map(move |tx| (tx, ty)))
            .filter(|&(tx, ty)| {
                let (x, y, w, h) = tile_rect(tx, ty);
                dirty.iter().any(|r| {
                    (r.x as u32) < x + w
                        && x < (r.x + r.width) as u32
                        && (r.y as u32) < y + h
                        && y < (r.y + r.height) as u32
                })
            })
            .collect();

        // Mostly dirty (or new size): one full-frame base image, no patches.
        if resized || self.base.is_none() || hit.len() * 2 > (rows * self.cols) as usize {
            for old in self.images.drain(..).flatten().chain(self.base.take()) {
                let _ = window.drop_image(old);
            }
            self.images = vec![None; (self.cols * rows) as usize];
            let Some(buf) = image::RgbaImage::from_raw(f.width, f.height, f.bgra.clone()) else {
                return (0, 0);
            };
            self.base = Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
                buf
            )])));
            return (f.bgra.len(), 1);
        }

        let (mut bytes, mut built) = (0, 0);
        for (tx, ty) in hit {
            {
                let (x, y, w, h) = tile_rect(tx, ty);
                let mut px = Vec::with_capacity((w * h * 4) as usize);
                let stride = f.width as usize * 4;
                for row in y..y + h {
                    let at = row as usize * stride + x as usize * 4;
                    px.extend_from_slice(&f.bgra[at..at + w as usize * 4]);
                }
                bytes += px.len();
                built += 1;
                let Some(buf) = image::RgbaImage::from_raw(w, h, px) else {
                    continue;
                };
                let new = Arc::new(RenderImage::new(smallvec![image::Frame::new(buf)]));
                let slot = &mut self.images[(ty * self.cols + tx) as usize];
                if let Some(old) = slot.replace(new) {
                    // Each RenderImage is its own atlas entry; free the old one.
                    let _ = window.drop_image(old);
                }
            }
        }
        (bytes, built)
    }

    /// Absolutely positioned image elements, in logical pixels.
    fn elements(&self, scale: f32) -> Vec<gpui::Img> {
        let mut out = Vec::new();
        if let Some(base) = &self.base {
            out.push(
                img(ImageSource::Render(base.clone()))
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .w(px(self.width as f32 / scale))
                    .h(px(self.height as f32 / scale)),
            );
        }
        for (i, image) in self.images.iter().enumerate() {
            let Some(image) = image else { continue };
            let (tx, ty) = (i as u32 % self.cols, i as u32 / self.cols);
            let (x, y) = (tx * TILE, ty * TILE);
            let (w, h) = (TILE.min(self.width - x), TILE.min(self.height - y));
            out.push(
                img(ImageSource::Render(image.clone()))
                    .absolute()
                    .left(px(x as f32 / scale))
                    .top(px(y as f32 / scale))
                    .w(px(w as f32 / scale))
                    .h(px(h as f32 / scale)),
            );
        }
        out
    }
}

/// Copy a CEF BGRA frame into a GPUI image (GPUI stores BGRA too).
fn to_render_image(frame: &Option<cef_app::PaintedFrame>) -> Option<Arc<RenderImage>> {
    let f = frame.as_ref()?;
    let buf = image::RgbaImage::from_raw(f.width, f.height, f.bgra.clone())?;
    Some(Arc::new(RenderImage::new(smallvec![image::Frame::new(
        buf
    )])))
}

fn cef_range(r: Range<u32>) -> cef::Range {
    cef::Range {
        from: r.start,
        to: r.end,
    }
}

/// CEF's "no range" (`CefRange::InvalidRange()`).
const INVALID_RANGE: cef::Range = cef::Range {
    from: u32::MAX,
    to: u32::MAX,
};

/// IME: GPUI's platform input handler (XIM on X11, text-input-v3 on
/// Wayland) drives CEF's composition API. Plain typing keeps going through
/// key events; only preedit/commit text arrives here.
impl EntityInputHandler for BrowserView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        // The page's text isn't mirrored on the GPUI side.
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .ime_marked
            .as_ref()
            .map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked
            .as_ref()
            .map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if self.ime_marked.take().is_some() {
            if let Some(host) = self.host() {
                host.ime_finish_composing_text(0);
            }
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host() else { return };
        let had_composition = self.ime_marked.take().is_some();
        log::info!("IME commit {text:?} (composing: {had_composition})");
        if text.is_empty() {
            if had_composition {
                host.ime_cancel_composition();
            }
            return;
        }
        host.ime_commit_text(Some(&text.into()), Some(&INVALID_RANGE), 0);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let Some(host) = self.host() else { return };
        log::info!("IME preedit {new_text:?}");
        if new_text.is_empty() {
            if self.ime_marked.take().is_some() {
                host.ime_cancel_composition();
            }
            return;
        }
        let len = new_text.encode_utf16().count() as u32;
        let underline = cef::CompositionUnderline {
            size: std::mem::size_of::<cef::CompositionUnderline>(),
            range: cef_range(0..len),
            color: 0xFF00_0000,
            background_color: 0,
            thick: 0,
            ..Default::default()
        };
        host.ime_set_composition(
            Some(&new_text.into()),
            Some(&[underline]),
            Some(&INVALID_RANGE),
            Some(&cef_range(len..len)),
        );
        self.ime_marked = Some(new_text.to_string());
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Place the IME candidate window at the composition (view DIPs).
        let r = self.tab.shared.borrow().ime_caret.clone();
        let (x, y, w, h) = r.map_or((0, 0, 1, 20), |r| {
            (r.x, r.y, r.width.max(1), r.height.max(1))
        });
        Some(Bounds::new(
            element_bounds.origin + point(px(x as f32), px(y as f32)),
            size(px(w as f32), px(h as f32)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn cef_button(b: MouseButton) -> Option<MouseButtonType> {
    match b {
        MouseButton::Left => Some(MouseButtonType::LEFT),
        MouseButton::Middle => Some(MouseButtonType::MIDDLE),
        MouseButton::Right => Some(MouseButtonType::RIGHT),
        _ => None,
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .h(px(30.))
        .flex()
        .items_center()
        .rounded_md()
        .bg(rgb(if enabled { 0x2d3340 } else { 0x23262d }))
        .text_color(rgb(if enabled { 0xe6e9ef } else { 0x6b7280 }))
        .when(enabled, |d| {
            d.hover(|s| s.bg(rgb(0x3b4252))).cursor_pointer()
        })
        .child(label.into())
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_back, can_fwd, loading) = {
            let s = self.tab.shared.borrow();
            (s.can_go_back, s.can_go_forward, s.loading)
        };
        let url_focused = self.url_focus.is_focused(window);
        let url_text: SharedString = if url_focused {
            if self.url_select_all {
                format!("[{}]", self.url_input).into()
            } else {
                format!("{}▏", self.url_input).into()
            }
        } else {
            self.url_input.clone().into()
        };
        let mode = self.mode;
        let overlay_ok = self.overlay_supported();
        let (cursor, popup_rect) = {
            let s = self.tab.shared.borrow();
            (s.cursor, s.popup_rect.clone())
        };
        let entity = cx.entity();
        let focus = self.content_focus.clone();
        let popup = match (&self.popup_image, popup_rect) {
            (Some(image), Some(r)) => Some(
                img(ImageSource::Render(image.clone()))
                    .absolute()
                    .left(px(r.x as f32))
                    .top(px(r.y as f32))
                    .w(px(r.width as f32))
                    .h(px(r.height as f32)),
            ),
            _ => None,
        };

        let toolbar = div()
            .h(px(TOOLBAR_H))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .bg(rgb(0x1b1e24))
            .border_b_1()
            .border_color(rgb(0x30343c))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.focus_chrome()),
            )
            .child(
                button("back", "◀", can_back).on_click(cx.listener(|this, _, _, _| {
                    if let Some(b) = &this.tab.browser {
                        b.go_back();
                    }
                })),
            )
            .child(
                button("fwd", "▶", can_fwd).on_click(cx.listener(|this, _, _, _| {
                    if let Some(b) = &this.tab.browser {
                        b.go_forward();
                    }
                })),
            )
            .child(
                button("reload", if loading { "✕" } else { "⟳" }, true).on_click(cx.listener(
                    |this, _, _, _| {
                        if let Some(b) = &this.tab.browser {
                            if b.is_loading() != 0 {
                                b.stop_load()
                            } else {
                                b.reload()
                            }
                        }
                    },
                )),
            )
            .child(
                div()
                    .id("url")
                    .track_focus(&self.url_focus)
                    .flex_1()
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .rounded_md()
                    .bg(rgb(0x0f1115))
                    .border_1()
                    .border_color(rgb(if url_focused { 0x5e81ac } else { 0x30343c }))
                    .text_color(rgb(0xe6e9ef))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.focus_chrome();
                            window.focus(&this.url_focus);
                            this.url_select_all = true;
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(Self::on_url_key))
                    .child(url_text),
            )
            .child(
                button(
                    "mode",
                    if overlay_ok {
                        format!("Mode: {} ⇄", mode.label())
                    } else {
                        "Mode: OSR (overlay needs X11)".to_string()
                    },
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_mode(window, cx))),
            )
            .child(
                button(
                    "popover",
                    if self.show_popover {
                        "Popover ✓"
                    } else {
                        "Popover"
                    },
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_popover = !this.show_popover;
                    cx.notify();
                })),
            );

        let content = div()
            .id("content")
            .track_focus(&self.content_focus)
            .flex_1()
            .w_full()
            .overflow_hidden()
            .bg(rgb(0xffffff))
            .map(|d| match (mode, !self.tiles.is_empty()) {
                (Mode::Offscreen, true) => d
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_scroll_wheel(cx.listener(Self::on_scroll))
                    .on_key_down(cx.listener(Self::on_content_key))
                    .cursor(cursor)
                    .relative()
                    .children(self.tiles.elements(window.scale_factor()))
                    .children(popup)
                    // Register GPUI's platform input handler (IME) for the page.
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, entity),
                                    cx,
                                )
                            },
                        )
                        .absolute()
                        .size_full(),
                    ),
                (Mode::Offscreen, false) => d
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0x6b7280))
                    .child("waiting for first CEF frame…"),
                (Mode::Overlay, _) => d
                    .bg(rgb(0x2b1d1d))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xf0c0c0))
                    .child("GPUI placeholder: the native CEF window should cover this"),
            });

        let status = div()
            .absolute()
            .bottom_0()
            .left_0()
            .px_2()
            .py_0p5()
            .bg(rgb(0x1b1e24))
            .text_xs()
            .text_color(rgb(0xa0a8b8))
            .child(format!("{} · {}", mode.label(), self.status));

        let popover = self.show_popover.then(|| {
            div()
                .absolute()
                .top(px(TOOLBAR_H + 8.))
                .right(px(12.))
                .w(px(300.))
                .p_3()
                .rounded_lg()
                .bg(rgb(0x3b2f6b))
                .border_1()
                .border_color(rgb(0x8b7fd6))
                .shadow_lg()
                .text_color(rgb(0xffffff))
                .child("GPUI popover drawn over the browser area.")
                .child(div().text_sm().text_color(rgb(0xd8d0ff)).child(
                    "OSR: visible on top of the page. Overlay: hidden under the native window.",
                ))
        });

        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font_family("DejaVu Sans")
            .text_sm()
            .bg(rgb(0x1b1e24))
            .child(toolbar)
            .child(content)
            .child(status)
            .children(popover)
    }
}

/// Close every live browser and pump CEF until they are gone (max ~2 s).
pub fn close_all_browsers() {
    let browsers = cef_app::LIVE_BROWSERS.with_borrow(|v| v.clone());
    for b in browsers {
        if let Some(h) = b.host() {
            h.close_browser(1);
        }
    }
    for _ in 0..200 {
        if cef_app::LIVE_BROWSERS.with_borrow(|v| v.is_empty()) {
            break;
        }
        cef_app::pump();
        std::thread::sleep(Duration::from_millis(10));
    }
}
