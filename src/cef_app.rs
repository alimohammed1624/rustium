//! CEF side: process-level app, the per-browser client and its handlers.
//!
//! Every CEF callback here runs on the GPUI main thread, inside
//! `cef::do_message_loop_work()` (external message pump). The callbacks only
//! write into `Shared`; the GPUI view polls it after each pump tick. That keeps
//! CEF callbacks from ever re-entering GPUI.

use cef::{rc::Rc, *};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set once CEF's browser context is ready and browsers can be created.
pub static CONTEXT_READY: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Every live browser, so `main` can close them all before `cef::shutdown`.
    pub static LIVE_BROWSERS: RefCell<Vec<Browser>> = const { RefCell::new(Vec::new()) };
}

/// The last full-view BGRA frame CEF painted (offscreen mode only).
pub struct PaintedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// State written by CEF callbacks and read by the GPUI view.
#[derive(Default)]
pub struct Shared {
    /// Browser view size in logical (DIP) pixels, reported to CEF in `view_rect`.
    pub view_size: (i32, i32),
    pub scale: f32,
    pub frame: Option<PaintedFrame>,
    pub url: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// `<select>` popup widget: its rect in view DIPs (from OnPopupSize) and
    /// its last PET_POPUP paint. `None` while the popup is hidden.
    pub popup_rect: Option<Rect>,
    pub popup_frame: Option<PaintedFrame>,
    /// Set by OnPaint, cleared when the view has uploaded the new pixels.
    pub frame_dirty: bool,
    /// Regions of `frame` (physical px) changed since the last upload.
    pub dirty: Vec<Rect>,
    pub popup_dirty: bool,
    /// Mouse cursor requested by the page (offscreen mode).
    pub cursor: gpui::CursorStyle,
    /// Bounds of the IME composition's first character, in view DIPs.
    pub ime_caret: Option<Rect>,
    /// Page state reported by `STATE_SNAPSHOT_JS` (via a console message).
    pub snapshot: Option<String>,
    /// Number of main-frame loads that finished.
    pub loads_finished: u64,
    /// Bumped on any change the toolbar should re-render for.
    pub generation: u64,
}

/// Console-message prefix used to ship page state from JS back to Rust.
pub const STATE_PREFIX: &str = "__gpuicef_state__";

pub type SharedRef = std::rc::Rc<RefCell<Shared>>;

// ---------------------------------------------------------------- process app

wrap_app! {
    pub struct GpuiCefApp;

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefStringUtf16>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(command_line) = command_line else { return };
            // Windowed (overlay) browsers on Linux need an X11 parent window,
            // so Chromium must use its X11 backend even inside a Wayland session.
            command_line.append_switch_with_value(
                Some(&"ozone-platform".into()),
                Some(&"x11".into()),
            );
            command_line.append_switch(Some(&"no-startup-window".into()));
            command_line.append_switch(Some(&"noerrdialogs".into()));
            command_line.append_switch(Some(&"hide-crash-restore-bubble".into()));
            command_line.append_switch(Some(&"password-store=basic".into()));
            command_line.append_switch(Some(&"use-mock-keychain".into()));
            if std::env::var_os("GPUI_CEF_DISABLE_GPU").is_some() {
                command_line.append_switch(Some(&"disable-gpu".into()));
                command_line.append_switch(Some(&"disable-gpu-compositing".into()));
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(GpuiBrowserProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct GpuiBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            CONTEXT_READY.store(true, Ordering::SeqCst);
        }
    }
}

pub fn new_app() -> cef::App {
    GpuiCefApp::new()
}

// ---------------------------------------------------------------- client

wrap_render_handler! {
    struct OsrRenderHandler {
        shared: SharedRef,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let Some(rect) = rect else { return };
            let (w, h) = self.shared.try_borrow().map(|s| s.view_size).unwrap_or((0, 0));
            rect.x = 0;
            rect.y = 0;
            rect.width = w.max(1);
            rect.height = h.max(1);
        }

        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                if show == 0 {
                    shared.popup_rect = None;
                    shared.popup_frame = None;
                }
                shared.generation += 1;
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let (Some(rect), Ok(mut shared)) = (rect, self.shared.try_borrow_mut()) {
                shared.popup_rect = Some(rect.clone());
                shared.generation += 1;
            }
        }

        fn on_ime_composition_range_changed(
            &self,
            _browser: Option<&mut Browser>,
            _selected_range: Option<&Range>,
            character_bounds: Option<&[Rect]>,
        ) {
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                shared.ime_caret = character_bounds.and_then(|b| b.first()).cloned();
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            let Some(screen_info) = screen_info else { return 0 };
            let scale = self.shared.try_borrow().map(|s| s.scale).unwrap_or(1.0);
            screen_info.device_scale_factor = if scale > 0.0 { scale } else { 1.0 };
            1
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            let started = std::time::Instant::now();
            let len = width as usize * height as usize * 4;
            // SAFETY: CEF guarantees `buffer` holds width*height BGRA pixels
            // for the duration of this call.
            let bytes = unsafe { std::slice::from_raw_parts(buffer, len) };
            let Ok(mut shared) = self.shared.try_borrow_mut() else { return };
            let shared = &mut *shared;
            // <select> dropdowns arrive as a separate PET_POPUP buffer that
            // the view draws on top of the page at `popup_rect`.
            let (w, h) = (width as u32, height as u32);
            let full = Rect { x: 0, y: 0, width, height };
            let mut copied = 0;
            if type_ == PaintElementType::POPUP {
                // Small; always copied whole.
                shared.popup_dirty = true;
                shared.popup_frame = Some(PaintedFrame { width: w, height: h, bgra: bytes.to_vec() });
                copied = len;
            } else {
                shared.frame_dirty = true;
                match &mut shared.frame {
                    // Same size: copy only the rows of each dirty rect.
                    Some(f) if f.width == w && f.height == h => {
                        let stride = w as usize * 4;
                        for r in dirty_rects.unwrap_or(std::slice::from_ref(&full)) {
                            let Some(r) = clamp_rect(r, w, h) else { continue };
                            let (x0, row_len) = (r.x as usize * 4, r.width as usize * 4);
                            if r.width as u32 == w {
                                // Full-width band: one contiguous copy.
                                let (a, b) = (r.y as usize * stride, (r.y + r.height) as usize * stride);
                                f.bgra[a..b].copy_from_slice(&bytes[a..b]);
                            } else {
                                for y in r.y as usize..(r.y + r.height) as usize {
                                    let at = y * stride + x0;
                                    f.bgra[at..at + row_len].copy_from_slice(&bytes[at..at + row_len]);
                                }
                            }
                            copied += row_len * r.height as usize;
                            shared.dirty.push(r);
                        }
                    }
                    slot => {
                        *slot = Some(PaintedFrame { width: w, height: h, bgra: bytes.to_vec() });
                        shared.dirty.clear();
                        shared.dirty.push(full);
                        copied = len;
                    }
                }
            }
            shared.generation += 1;
            crate::perf::paint(started.elapsed(), copied);
        }
    }
}

wrap_display_handler! {
    struct GpuiDisplayHandler {
        shared: SharedRef,
    }

    impl DisplayHandler {
        fn on_console_message(
            &self,
            _browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(message) = message.map(|m| m.to_string()) else { return 0 };
            let Some(state) = message.strip_prefix(STATE_PREFIX) else { return 0 };
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                shared.snapshot = Some(state.to_string());
            }
            1 // swallow it
        }

        fn on_cursor_change(
            &self,
            browser: Option<&mut Browser>,
            _cursor: ::std::os::raw::c_ulong,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            // Windowed (overlay) browsers set the cursor on their own X window.
            let windowless = browser
                .and_then(|b| b.host())
                .map(|h| h.is_window_rendering_disabled() != 0)
                .unwrap_or(false);
            if !windowless {
                return 0;
            }
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                shared.cursor = cursor_style(type_);
                shared.generation += 1;
            }
            1
        }

        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            let is_main = frame.map(|f| f.is_main() != 0).unwrap_or(true);
            if !is_main {
                return;
            }
            if let (Some(url), Ok(mut shared)) = (url, self.shared.try_borrow_mut()) {
                shared.url = url.to_string();
                shared.generation += 1;
            }
        }
    }
}

wrap_load_handler! {
    struct GpuiLoadHandler {
        shared: SharedRef,
    }

    impl LoadHandler {
        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: ::std::os::raw::c_int,
        ) {
            if frame.map(|f| f.is_main() != 0).unwrap_or(false) {
                if let Ok(mut shared) = self.shared.try_borrow_mut() {
                    shared.loads_finished += 1;
                    shared.generation += 1;
                }
            }
        }

        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            if let Ok(mut shared) = self.shared.try_borrow_mut() {
                shared.loading = is_loading != 0;
                shared.can_go_back = can_go_back != 0;
                shared.can_go_forward = can_go_forward != 0;
                shared.generation += 1;
            }
        }
    }
}

wrap_life_span_handler! {
    struct GpuiLifeSpanHandler;

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                log::info!("CEF browser {} created", browser.identifier());
                LIVE_BROWSERS.with_borrow_mut(|v| v.push(browser.clone()));
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser else { return };
            let id = browser.identifier();
            log::info!("CEF browser {id} closed");
            LIVE_BROWSERS.with_borrow_mut(|v| v.retain(|b| b.identifier() != id));
        }
    }
}

wrap_client! {
    struct GpuiClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life_span: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }
    }
}

/// One client is shared by both modes. In overlay mode CEF simply never calls
/// the render handler.
pub fn new_client(shared: SharedRef) -> Client {
    GpuiClient::new(
        OsrRenderHandler::new(shared.clone()),
        GpuiDisplayHandler::new(shared.clone()),
        GpuiLoadHandler::new(shared),
        GpuiLifeSpanHandler::new(),
    )
}

#[link(name = "glib-2.0")]
unsafe extern "C" {
    fn g_main_context_iteration(context: *mut std::ffi::c_void, may_block: i32) -> i32;
}

/// One non-blocking turn of CEF's message loop.
///
/// `do_message_loop_work` alone is not enough on Linux: Chromium's UI thread
/// watches its X11 connection through a GSource on glib's *default* main
/// context, which CEF's external pump never iterates. Without this, windowed
/// (overlay) browsers render but never receive mouse/keyboard input.
/// cefclient's Linux external pump runs a glib loop for the same reason.
pub fn pump() {
    cef::do_message_loop_work();
    for _ in 0..64 {
        // SAFETY: NULL means the default context; may_block = FALSE.
        if unsafe { g_main_context_iteration(std::ptr::null_mut(), 0) } == 0 {
            break;
        }
    }
}

/// Map a CEF cursor type to the closest GPUI cursor style.
fn cursor_style(t: CursorType) -> gpui::CursorStyle {
    use gpui::CursorStyle as C;
    match t {
        CursorType::HAND => C::PointingHand,
        CursorType::IBEAM => C::IBeam,
        CursorType::VERTICALTEXT => C::IBeamCursorForVerticalLayout,
        CursorType::CROSS | CursorType::CELL => C::Crosshair,
        CursorType::EASTRESIZE => C::ResizeRight,
        CursorType::WESTRESIZE => C::ResizeLeft,
        CursorType::NORTHRESIZE => C::ResizeUp,
        CursorType::SOUTHRESIZE => C::ResizeDown,
        CursorType::EASTWESTRESIZE => C::ResizeLeftRight,
        CursorType::NORTHSOUTHRESIZE => C::ResizeUpDown,
        CursorType::NORTHEASTSOUTHWESTRESIZE
        | CursorType::NORTHEASTRESIZE
        | CursorType::SOUTHWESTRESIZE => C::ResizeUpRightDownLeft,
        CursorType::NORTHWESTSOUTHEASTRESIZE
        | CursorType::NORTHWESTRESIZE
        | CursorType::SOUTHEASTRESIZE => C::ResizeUpLeftDownRight,
        CursorType::COLUMNRESIZE => C::ResizeColumn,
        CursorType::ROWRESIZE => C::ResizeRow,
        CursorType::GRAB | CursorType::MOVE => C::OpenHand,
        CursorType::GRABBING => C::ClosedHand,
        CursorType::NOTALLOWED | CursorType::NODROP => C::OperationNotAllowed,
        CursorType::CONTEXTMENU => C::ContextualMenu,
        CursorType::ALIAS => C::DragLink,
        CursorType::COPY => C::DragCopy,
        CursorType::NONE => C::None,
        _ => C::Arrow,
    }
}

/// Intersect a CEF dirty rect with the frame; `None` if empty.
fn clamp_rect(r: &Rect, w: u32, h: u32) -> Option<Rect> {
    let x0 = r.x.clamp(0, w as i32);
    let y0 = r.y.clamp(0, h as i32);
    let x1 = (r.x + r.width).clamp(0, w as i32);
    let y1 = (r.y + r.height).clamp(0, h as i32);
    (x1 > x0 && y1 > y0).then(|| Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}
