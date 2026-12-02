//! Minimal X11 plumbing for overlay mode.
//!
//! gpui 0.2.2 does not expose the X11 window id (`X11Window::window_handle`
//! is `unimplemented!()`), so we open our own connection and find the GPUI
//! window by `_NET_WM_PID`. We then use that connection to move/resize the
//! native CEF child window and to hand keyboard focus back to GPUI.
//!
//! GPUI's X11 window is 32-bit ARGB. Chromium creates its window with the
//! parent's (CopyFromParent) colormap/border, which fails with BadMatch under
//! a 32-bit parent: CEF gets a window id, but the window never exists. So we
//! put a 24-bit "host" window (root visual, own colormap) inside the GPUI
//! window and parent CEF to that instead.

use anyhow::{Context as _, Result, anyhow};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, InputFocus,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

pub struct X11 {
    conn: RustConnection,
    screen: usize,
    root: Window,
}

impl X11 {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).context("connect to X server")?;
        let root = conn.setup().roots[screen].root;
        Ok(Self { conn, screen, root })
    }

    /// Create (unmapped) a 24-bit child of `parent` to host the CEF window.
    pub fn create_host(&self, parent: Window) -> Result<Window> {
        let screen = &self.conn.setup().roots[self.screen];
        let colormap = self.conn.generate_id()?;
        self.conn
            .create_colormap(ColormapAlloc::NONE, colormap, self.root, screen.root_visual)?
            .check()?;
        let host = self.conn.generate_id()?;
        self.conn
            .create_window(
                screen.root_depth,
                host,
                parent,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &CreateWindowAux::new()
                    .colormap(colormap)
                    .border_pixel(0)
                    .background_pixel(0x00ff_ffff),
            )?
            .check()
            .context("create 24-bit host window")?;
        Ok(host)
    }

    pub fn set_mapped(&self, window: Window, mapped: bool) {
        let _ = if mapped {
            self.conn.map_window(window).map(|_| ())
        } else {
            self.conn.unmap_window(window).map(|_| ())
        };
        let _ = self.conn.flush();
    }

    fn atom(&self, name: &str) -> Result<u32> {
        Ok(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    fn pid_of(&self, window: Window, pid_atom: u32) -> Option<u32> {
        let reply = self
            .conn
            .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.next()
    }

    /// `_NET_WM_NAME`, falling back to `WM_NAME` (gpui 0.2.2 only sets the latter).
    fn name_of(&self, window: Window, net_wm_name: u32) -> Option<String> {
        [net_wm_name, AtomEnum::WM_NAME.into()]
            .into_iter()
            .find_map(|prop| {
                let reply = self
                    .conn
                    .get_property(false, window, prop, AtomEnum::ANY, 0, 1024)
                    .ok()?
                    .reply()
                    .ok()?;
                (!reply.value.is_empty())
                    .then(|| String::from_utf8_lossy(&reply.value).into_owned())
            })
    }

    /// All windows up to `depth` levels below `parent` (the WM reparents
    /// clients into frame windows, so they are not direct root children).
    fn descendants(&self, parent: Window, depth: u32, out: &mut Vec<Window>) {
        let Ok(Ok(tree)) = self.conn.query_tree(parent).map(|c| c.reply()) else {
            return;
        };
        for child in tree.children {
            out.push(child);
            if depth > 1 {
                self.descendants(child, depth - 1, out);
            }
        }
    }

    /// Find this process's top-level window with the given title. Matching the
    /// title matters: Chromium's X11 backend also creates a (10x10, unmapped)
    /// client-leader window carrying our `_NET_WM_PID`.
    pub fn find_window(&self, pid: u32, title: &str) -> Result<Window> {
        let pid_atom = self.atom("_NET_WM_PID")?;
        let name_atom = self.atom("_NET_WM_NAME")?;
        let list_atom = self.atom("_NET_CLIENT_LIST")?;
        let list = self
            .conn
            .get_property(false, self.root, list_atom, AtomEnum::WINDOW, 0, 4096)?
            .reply()?;
        let mut candidates: Vec<Window> = list.value32().map(|v| v.collect()).unwrap_or_default();
        // Fall back to walking the tree if the WM keeps no list.
        self.descendants(self.root, 3, &mut candidates);
        candidates
            .into_iter()
            .find(|&w| {
                self.pid_of(w, pid_atom) == Some(pid)
                    && self.name_of(w, name_atom).as_deref() == Some(title)
            })
            .ok_or_else(|| anyhow!("no X11 window with _NET_WM_PID={pid} and title {title:?}"))
    }

    /// Place a child window (physical pixels, parent-relative) and raise it.
    pub fn place(&self, window: Window, x: i32, y: i32, w: u32, h: u32) {
        let aux = ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(w.max(1))
            .height(h.max(1))
            .stack_mode(x11rb::protocol::xproto::StackMode::ABOVE);
        let _ = self.conn.configure_window(window, &aux);
        let _ = self.conn.flush();
    }

    /// Give X keyboard focus to `window` (used to pull focus back from the
    /// CEF child when the user clicks GPUI chrome such as the URL bar).
    pub fn focus(&self, window: Window) {
        let _ = self
            .conn
            .set_input_focus(InputFocus::PARENT, window, CURRENT_TIME);
        let _ = self.conn.flush();
    }
}
