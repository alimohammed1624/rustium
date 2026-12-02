# Implementation notes

Details behind the [README](../README.md): how the offscreen path works, what was measured, what broke along the way and how each claim was verified.

- [Offscreen frame path and numbers](#offscreen-frame-path-and-numbers)
- [IME status](#ime-status)
- [Non-obvious things this needed](#non-obvious-things-this-needed)
- [Native Wayland capture and input](#native-wayland-capture-and-input)
- [Layout](#layout)
- [Verification](#verification-2026-12-02-gnome-51-on-wayland-xwayland-virtio-gpu-vm)

## Offscreen frame path and numbers

`OnPaint` copies only the rows of CEF's dirty rects into a retained frame. The
view draws one full-size base image with 256×256 patch images on top.

- **Small changes** rebuild only the patches they touch.
- **Big changes:** when more than half the tiles are dirty (scrolling), the
  base is rebuilt in one copy and the patches are dropped.

GPUI's public API has no partial texture update, so this is the cheapest
thing possible without forking GPUI.

Single runs on this VM (1280×816 view, `GPUI_CEF_PERF=1`; CPU from `/proc`):

| Scenario | Before (full frame) | After (dirty rects + patches) |
|---|---|---|
| `testpages/anim.html` (40 px CSS spinner), copy in `OnPaint` | 500 µs, 250 MB/s | **40 µs, 0.7 MB/s** |
| same, building GPUI images | 220 µs, 250 MB/s | **~70 µs, 16 MB/s** |
| same, CPU: app process / all CEF processes | 17.7% / 37.2% | **12.0% / 29.1%** |
| `testpages/heavy.html`, 60 wheel notches (full frame dirty), CPU app / all | 18.4% / 40.5% | 17.7% / 39.7% (unchanged) |

## IME status

`BrowserView` implements GPUI's `EntityInputHandler` and registers it for the
page. Preedit maps to `ime_set_composition`, commit to `ime_commit_text`,
and the candidate window is placed from `OnImeCompositionRangeChanged`.

**Unverified:** this desktop only has IBus xkb layouts, with no CJK or
preedit engine. The test reached the handler (XIM preedit-start/done
callbacks arrived with empty text), but no real composition ran. Compose-key
sequences (é, ü) work through GPUI's own compose handling as plain key
events.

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
6. **No windowed/windowless switch in CEF.** A browser's rendering mode is
   fixed at creation, so a toggle that keeps the page needs two browsers plus
   state transfer. The state goes from JS back to Rust as a prefixed
   `console.log`, caught in `OnConsoleMessage`.
7. **Cursor handling per mode.** `OnCursorChange` returns "handled" only for
   windowless browsers, so overlay mode keeps Chromium's native X cursors.
8. **Build workaround.** `patches/xattr` fixes `xattr 0.2.3`, a gpui
   dependency, against current `libc`, which removed `ENOATTR`.

## Native Wayland capture and input

X11 tools can't see or drive native Wayland windows, and GNOME has no
screenshot portal here. Its Shell screenshot API also refuses
(`AccessDenied`). These were therefore captured and driven through Mutter's
own RemoteDesktop + ScreenCast D-Bus API, using `tools/wayland_rd.py`. That
API is the one gnome-remote-desktop uses: it records a PipeWire stream of
the monitor and injects real pointer and keyboard events in the compositor.

## Layout

- `src/main.rs`: process dispatch, CEF init, GPUI app, shutdown
- `src/cef_app.rs`: CEF app, client and handlers (render/display/load/life-span), dirty-rect copies, `pump()`
- `src/browser_view.rs`: GPUI view, per-mode browsers and state transfer, tiles, toolbar, input, IME
- `src/keys.rs`: GPUI to CEF key and mouse translation
- `src/x11.rs`: window lookup, 24-bit host window, placement, focus
- `src/perf.rs`: optional frame-path counters
- `testpages/`: probe pages used for verification (`ui.html`: select/cursors/IME, `state.html`: toggle state, `events.html`: input counter, `anim.html`/`heavy.html`: perf). Serve them with `python3 -m http.server 8765 --bind 127.0.0.1` in `testpages/`.
- `tools/wayland_rd.py`: drives and captures the native-Wayland app through Mutter's RemoteDesktop/ScreenCast D-Bus API
- `screenshots/`, `media/`: captures of the real app (shown in the [README](../README.md#gallery))

## Verification (2026-12-02, GNOME 51 on Wayland, XWayland, virtio-GPU VM)

On X11, the real app was driven with `xdotool` (XTEST) and captured with
`import` and `ffmpeg -f x11grab`:

- **OSR:** link clicks, URL bar, scrolling, typing (screenshots 01–07).
- **OSR features:** `<select>` popup open and pick; cursor shapes per CSS
  cursor; compose-key typing (15–17).
- **Overlay:** the same flows plus resize (08–14).
- **Toggle keeps state:** both directions, including after navigating
  (18–20). The per-load timestamp on `testpages/state.html` proves when no
  reload happened.
- **Speedometer 3.1:** a full run in each mode (21–22).
- **Window close:** exit code 0, with no CEF processes left behind.

On native Wayland, the real app was driven and captured through Mutter
RemoteDesktop/ScreenCast (`tools/wayland_rd.py`): `<select>`, typing, URL bar
navigation and wheel scroll (23–26).

IME composition is unverified (see [IME status](#ime-status)).
