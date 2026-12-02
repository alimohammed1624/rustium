# gpui-cef: Chromium inside a GPUI window

This prototype runs a real Chromium (CEF 158) inside a GPUI (0.2.2) window on
Linux. It has two rendering modes, and you can switch between them at runtime
with the **Mode** button.

| Mode | How it works | Works | Doesn't |
|---|---|---|---|
| **Offscreen (OSR)** | CEF renders without a window. Each `OnPaint` BGRA buffer becomes a GPUI `RenderImage` drawn by an `img()` element. Mouse, wheel and keyboard input is translated into `send_mouse_*`/`send_key_event`. | GPUI draws over the page (popovers), clipping, resizing, native Wayland or X11 | `<select>` popups (`PET_POPUP` is ignored), IME, cursor changes, drag and drop. It copies the full frame on every paint (CPU upload). |
| **Native overlay** | CEF owns a real X11 child window placed over the content area. CEF handles input natively. | Full native input, GPU compositing, no copies | **Always on top**: GPUI popovers and the status bar are hidden beneath it. X11/XWayland only. Toggling recreates the browser, so page state is lost. |

The toolbar has back, forward and reload/stop, a URL bar (Enter navigates,
Esc reverts, Ctrl+A selects all), the mode toggle, and a **Popover** button.
The popover shows the z-order difference between the two modes.

## Run

```sh
cargo run                          # GPUI via XWayland/X11; both modes, toggle at runtime
cargo run -- --overlay             # start in native-overlay mode
cargo run -- --wayland             # GPUI on native Wayland; OSR only (toggle explains why)
cargo run -- https://example.com   # start URL
RUST_LOG=info cargo run            # lifecycle logs
GPUI_CEF_DISABLE_GPU=1 cargo run   # pass --disable-gpu to Chromium
```

The first build downloads the CEF minimal distribution (~1.6 GB extracted).
By default it goes to `./.cef` inside the checkout (git-ignored; see
`.cargo/config.toml`). To share one copy, set `CEF_PATH`, e.g.
`export CEF_PATH=$HOME/.local/share/cef`. `build.rs` bakes the resolved
path in and sets the rpath, so you don't need `LD_LIBRARY_PATH`. Chromium's
helper processes are this same binary started with `--type=...`.

Build needs a C++ compiler, CMake and Ninja (for CEF's
`libcef_dll_wrapper`), plus the usual GPUI Linux libraries: xkbcommon(-x11),
xcb, wayland, fontconfig and Vulkan.

## Non-obvious things this needed

1. **glib pump.** `cef::do_message_loop_work()` alone never delivers X11 input
   to windowed browsers. Chromium watches its X connection through a GSource
   on glib's default context, and CEF's external pump doesn't iterate that
   context. `cef_app::pump()` also runs `g_main_context_iteration(NULL, FALSE)`.
2. **32-bit vs 24-bit parent.** GPUI's X11 window is 32-bit ARGB. When Chromium
   creates a CopyFromParent child under it, that fails with BadMatch: CEF
   returns a window id, but the window never exists. The fix is to parent CEF
   to our own 24-bit host window (`x11::create_host`).
3. **No X11 window id from GPUI.** gpui 0.2.2's `X11Window::window_handle()`
   is `unimplemented!()`. We find our window by `_NET_WM_PID` plus title.
   Chromium's own leader window carries our PID too.
4. **`cef::initialize` re-adds `WAYLAND_DISPLAY`.** We remove it again before
   GPUI picks its backend.
5. **Shutdown order.** Browsers are closed in `on_window_should_close`, while
   the X windows still exist. Otherwise the GPU process loses its surface and
   `cef::shutdown` trips a CHECK. `quit()` is deferred because calling it
   inside `on_window_closed` panics gpui's X11 client (RefCell re-borrow).
6. **Build workarounds.** `patches/xattr` fixes `xattr 0.2.3`, a gpui
   dependency, against current `libc`, which removed `ENOATTR`. If your
   machine has the runtime libraries but not the `-dev` packages, you can
   point the linker at unversioned `.so` symlinks through a local, untracked
   cargo config, e.g. `rustflags = ["-L", "native=/path/to/linkshim"]`.
   `/linkshim/` is git-ignored.

## Layout

- `src/main.rs`: process dispatch, CEF init, GPUI app, shutdown
- `src/cef_app.rs`: CEF app, client and handlers (render/display/load/life-span), `pump()`
- `src/browser_view.rs`: GPUI view, both modes, toolbar, input forwarding
- `src/keys.rs`: GPUI to CEF key and mouse translation
- `src/x11.rs`: window lookup, 24-bit host window, placement, focus
- `testpages/events.html`: page that counts input events (used for verification)
- `screenshots/`: captures of the real app on the live GNOME desktop (see below)

## Verification (2026-12-02, GNOME on Wayland, XWayland, virtio GPU)

The real app was driven with `xdotool` (XTEST) and captured with `import`:

- **OSR:** example.com rendered, link click, URL typed in the bar, Wikipedia
  scrolled, typing and Backspace in a page search box, GPUI popover drawn over
  the page, Back (screenshots 01–07).
- **Toggle to overlay at runtime:** link click, URL bar typing after CEF had
  focus, scroll, popover hidden under the native window, Back, typing into a
  page input, window resize, then toggle back to OSR (screenshots 08–14).
- **Window close:** exit code 0 in both modes, with no CEF processes left behind.
- **`--wayland`:** checked by logs only (GPUI on Wayland; OSR frames reached
  GPUI). No screenshot or input test, because the X11 tools can't reach
  native Wayland windows.
