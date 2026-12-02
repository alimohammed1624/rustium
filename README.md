# gpui-cef: Chromium inside a GPUI window

This prototype runs a real Chromium (CEF 158) inside a GPUI (0.2.2) window on
Linux. It has two rendering modes, and you can switch between them at runtime
with the **Mode** button without losing the page.

![Demo: offscreen browsing, select dropdown, cursors, mode toggle keeping form and scroll state, overlay mode](media/demo.gif)

*Real screen recording of the app on a GNOME/XWayland desktop (70 s, played
back at 1.5×). It shows offscreen mode clicking a link, typing a URL,
scrolling Wikipedia and typing into its search box, then a `<select>`
dropdown and page cursors. Next it fills a form and toggles to overlay mode
with the form and scroll restored, the GPUI popover hidden under the native
window, and browsing in overlay mode, before toggling back.
Full-quality video: [media/demo.mp4](media/demo.mp4).*

| Mode | How it works | Works | Doesn't |
|---|---|---|---|
| **Offscreen (OSR)** | CEF renders without a window. Changed regions of each `OnPaint` buffer become GPUI images: a full-frame base plus 256×256 patches. Mouse, wheel and keyboard input go through `send_mouse_*`/`send_key_event`. | GPUI draws over the page (popovers), clipping, resizing, `<select>` popups, page cursors, native Wayland or X11 | Drag and drop. IME composition is wired up but unverified (see below). It's a CPU copy path, not GPU texture sharing. |
| **Native overlay** | CEF owns a real X11 child window placed over the content area. CEF handles input and cursors natively. | Full native input, GPU compositing, no copies | **Always on top**: GPUI popovers and the status bar are hidden beneath it. X11/XWayland only. |

Each mode has its own browser, and the inactive one stays alive but hidden.
**Toggling keeps the page.** The current page reports its URL, scroll position
and form values (inputs, textareas, selects, checkboxes; never passwords or
files). The other browser goes to that URL if it isn't already there, then
the state is applied.

What doesn't carry over: in-page JavaScript state, history, and focus/caret.
The first switch into a mode creates that browser, so the page loads once
there. Later switches don't reload.

The toolbar has back, forward and reload/stop, a URL bar (Enter navigates,
Esc reverts, Ctrl+A selects all), the mode toggle, and a **Popover** button.
The popover shows the z-order difference between the two modes.

## Screenshots

All of these are captures of the real app on a live GNOME 51 desktop.

### The two modes and the z-order trade-off

| Offscreen: GPUI popover drawn over the page | Overlay: same popover hidden under the native CEF window |
|---|---|
| <img src="screenshots/06-osr-gpui-popover-over-page.png" width="420"> | <img src="screenshots/11-overlay-gpui-popover-hidden-under-native.png" width="420"> |
| Offscreen: Wikipedia, URL typed in the GPUI URL bar | Overlay: the same flow with native input |
| <img src="screenshots/03-osr-typed-url-wikipedia.png" width="420"> | <img src="screenshots/10-overlay-typed-url-scrolled.png" width="420"> |

### Offscreen-mode features

| `<select>` dropdown (CEF `PET_POPUP` drawn by GPUI) | Option picked with the mouse |
|---|---|
| <img src="screenshots/15-osr-select-popup-open.png" width="420"> | <img src="screenshots/16-osr-select-picked.png" width="420"> |

![X server cursor read back while hovering each cursor zone](screenshots/17-osr-cursor-shapes.png)

*Page cursors in offscreen mode. Each image is the X server's current cursor,
read back with XFixes while the pointer hovered a CSS `cursor:` zone of
`testpages/ui.html`.*

### Toggle keeps page state

| After toggling to overlay: new browser, form and scroll restored (note the new load time) | Back in offscreen: same browser, **not reloaded** (original load time), overlay edits synced |
|---|---|
| <img src="screenshots/18-toggle-osr-to-overlay-state-restored.png" width="420"> | <img src="screenshots/19-toggle-back-to-osr-no-reload.png" width="420"> |

<img src="screenshots/20-toggle-after-navigation-form-restored.png" width="420">

*After navigating in offscreen mode, then toggling: the overlay browser
followed to the new URL and got the select and text values back.*

### Native Wayland (`--wayland`)

| GPUI as a native Wayland client (no server-side title bar) | `<select>` popup | Typed with compositor-level input | URL bar navigation + wheel scroll |
|---|---|---|---|
| <img src="screenshots/23-wayland-native-window.png" width="210"> | <img src="screenshots/24-wayland-select-popup.png" width="210"> | <img src="screenshots/25-wayland-input-typed.png" width="210"> | <img src="screenshots/26-wayland-url-and-scroll.png" width="210"> |

X11 tools can't see or drive native Wayland windows, and GNOME has no
screenshot portal here. Its Shell screenshot API also refuses
(`AccessDenied`). These were therefore captured and driven through Mutter's
own RemoteDesktop + ScreenCast D-Bus API, using `tools/wayland_rd.py`. That
API is the one gnome-remote-desktop uses: it records a PipeWire stream of
the monitor and injects real pointer and keyboard events in the compositor.

### Speedometer 3.1

| Offscreen mode: **23.2 ± 3.1** | Native overlay mode: **24.6 ± 2.4** |
|---|---|
| <img src="screenshots/21-speedometer-3.1-osr.png" width="420"> | <img src="screenshots/22-speedometer-3.1-overlay.png" width="420"> |

*BrowserBench Speedometer 3.1, one full run per mode at app commit `7ddc064`
(after the dirty-rect change). Both runs were in a 1280×816 view on a VM with
a paravirtualized virtio-GPU (Venus). The low absolute scores reflect this VM
and are not representative of real hardware. The two modes are within each
other's error bars.*

## Run

```sh
cargo run                          # GPUI via XWayland/X11; both modes, toggle at runtime
cargo run -- --overlay             # start in native-overlay mode
cargo run -- --wayland             # GPUI on native Wayland; OSR only (toggle explains why)
cargo run -- https://example.com   # start URL
RUST_LOG=info cargo run            # lifecycle logs
GPUI_CEF_PERF=1 RUST_LOG=info cargo run   # frame-copy counters every 2 s
GPUI_CEF_DISABLE_GPU=1 cargo run   # pass --disable-gpu to Chromium
```

The first build downloads the CEF minimal distribution (~1.6 GB extracted,
plus ~325 MB for the archive). By default it goes to `./.cef` inside the
checkout (git-ignored; see `.cargo/config.toml`).

**Reusing an existing CEF download.** Set `CEF_PATH` to the directory that
contains the version folder, e.g. `export CEF_PATH=$HOME/.local/share/cef`
when you have `$HOME/.local/share/cef/158.0.6/cef_linux_x86_64/libcef.so`.
Set it for every `cargo` command. If it's unset, the build silently downloads
a second copy into `./.cef`.

`build.rs` bakes the resolved path in and sets the rpath, so you don't need
`LD_LIBRARY_PATH`. Chromium's helper processes are this same binary started
with `--type=...`.

Build needs a C++ compiler, CMake and Ninja (for CEF's
`libcef_dll_wrapper`), plus the usual GPUI Linux libraries: xkbcommon(-x11),
xcb, wayland, fontconfig and Vulkan.

Linking needs the unversioned `libxcb.so` and `libxkbcommon-x11.so` from the
`-dev` packages. On Debian/Ubuntu:

```sh
sudo apt install build-essential cmake ninja-build libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libwayland-dev libvulkan-dev libfontconfig-dev
```

Without root, you can point the linker at the runtime libraries instead. If
you get `unable to find library -lxcb` or `-lxkbcommon-x11`:

```sh
mkdir -p linkshim     # git-ignored
ln -sf /usr/lib/x86_64-linux-gnu/libxcb.so.1 linkshim/libxcb.so
ln -sf /usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 linkshim/libxkbcommon-x11.so
export RUSTFLAGS="-L native=$PWD/linkshim"
cargo build
```

Changing `RUSTFLAGS` rebuilds every dependency. If disk is tight, run
`cargo clean` first.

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

## Layout

- `src/main.rs`: process dispatch, CEF init, GPUI app, shutdown
- `src/cef_app.rs`: CEF app, client and handlers (render/display/load/life-span), dirty-rect copies, `pump()`
- `src/browser_view.rs`: GPUI view, per-mode browsers and state transfer, tiles, toolbar, input, IME
- `src/keys.rs`: GPUI to CEF key and mouse translation
- `src/x11.rs`: window lookup, 24-bit host window, placement, focus
- `src/perf.rs`: optional frame-path counters
- `testpages/`: probe pages used for verification (`ui.html`: select/cursors/IME, `state.html`: toggle state, `events.html`: input counter, `anim.html`/`heavy.html`: perf). Serve them with `python3 -m http.server 8765 --bind 127.0.0.1` in `testpages/`.
- `tools/wayland_rd.py`: drives and captures the native-Wayland app through Mutter's RemoteDesktop/ScreenCast D-Bus API
- `screenshots/`, `media/`: captures of the real app (see above)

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

IME composition is unverified (see above).
