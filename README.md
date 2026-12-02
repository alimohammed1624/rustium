<p align="center">
  <picture>
    <source srcset="media/wordmark-dark.svg" media="(prefers-color-scheme: dark)">
    <source srcset="media/wordmark-light.svg" media="(prefers-color-scheme: light)">
    <img src="media/wordmark-light.svg" alt="rustium" width="380">
  </picture>
</p>

<p align="center">Real Chromium (CEF) inside a GPUI window, two ways, switchable at runtime.</p>

<p align="center">
  <img alt="Status: prototype" src="https://img.shields.io/badge/status-prototype-orange?style=flat-square">
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-Linux-informational?style=flat-square">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e?style=flat-square">
  <img alt="GPUI 0.2.2" src="https://img.shields.io/badge/GPUI-0.2.2-6e5494?style=flat-square">
  <img alt="CEF 158" src="https://img.shields.io/badge/CEF-158-4285a8?style=flat-square">
</p>

<p align="center">
  <a href="#quick-start"><strong>Quick start</strong></a> ·
  <a href="#gallery">Gallery</a> ·
  <a href="media/demo.mp4">Demo video</a> ·
  <a href="docs/NOTES.md">Implementation notes</a>
</p>

<p align="center">
  <img src="media/demo.gif" width="100%" alt="Demo: offscreen browsing, select dropdown, cursors, mode toggle keeping form and scroll state, overlay mode">
</p>

<p align="center"><sub>
  Real screen recording on a GNOME/XWayland desktop (70 s, played back at 1.5×).
  Full-quality video: <a href="media/demo.mp4">media/demo.mp4</a>.
</sub></p>

## What it is

A Rust prototype (`gpui-cef`) that embeds Chromium 158 through CEF in a
[GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui) window on
Linux. It renders the page in one of two modes and can switch between them
with the **Mode** button without losing the page. The toolbar has back,
forward, reload, a URL bar and a **Popover** button that shows the z-order
difference between the modes.

## Two modes

| | **Offscreen (OSR)** | **Native overlay** |
|---|---|---|
| How it works | CEF renders without a window; changed regions become GPUI images | CEF owns a real X11 child window over the content area |
| GPUI drawn over the page (popovers) | ✅ | ❌ always on top of GPUI |
| Input and cursors | Forwarded by the app; page cursors mapped to GPUI; `<select>` popups drawn by GPUI | Native |
| Display server | X11 and native Wayland | X11 / XWayland only |
| Frame cost | CPU copy of dirty regions (no GPU texture sharing) | No copies, GPU compositing |
| Speedometer 3.1 (this VM) | 23.2 ± 3.1 | 24.6 ± 2.4 |

**Toggling keeps the page.** Each mode has its own live browser, and the
inactive one stays hidden. On a switch, the URL, scroll position and form
values carry over (inputs, textareas, selects, checkboxes; never passwords
or files).

## Quick start

You need a C++ compiler, CMake and Ninja (for CEF's `libcef_dll_wrapper`),
plus GPUI's Linux libraries. On Debian/Ubuntu:

```sh
sudo apt install build-essential cmake ninja-build libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libwayland-dev libvulkan-dev libfontconfig-dev
```

Then:

```sh
git clone https://github.com/alimohammed1624/rustium && cd rustium
cargo run                  # first build downloads CEF (~1.6 GB) into ./.cef
```

| Command | What it does |
|---|---|
| `cargo run` | GPUI via XWayland/X11; both modes, toggle at runtime |
| `cargo run -- --overlay` | Start in native-overlay mode |
| `cargo run -- --wayland` | GPUI on native Wayland; OSR only (the toggle explains why) |
| `cargo run -- https://example.com` | Start URL |
| `RUST_LOG=info cargo run` | Lifecycle logs |
| `GPUI_CEF_PERF=1 RUST_LOG=info cargo run` | Frame-copy counters every 2 s |
| `GPUI_CEF_DISABLE_GPU=1 cargo run` | Pass `--disable-gpu` to Chromium |

<details>
<summary><strong>Reuse an existing CEF download</strong></summary>

<br>

Set `CEF_PATH` to the directory that contains the version folder, e.g.
`export CEF_PATH=$HOME/.local/share/cef` when you have
`$HOME/.local/share/cef/158.0.6/cef_linux_x86_64/libcef.so`. Set it for
every `cargo` command. If it's unset, the build silently downloads a second
copy (~1.6 GB extracted, plus ~325 MB for the archive) into `./.cef`, which
is git-ignored.

`build.rs` bakes the resolved path in and sets the rpath, so you don't need
`LD_LIBRARY_PATH`. Chromium's helper processes are this same binary started
with `--type=...`.

</details>

<details>
<summary><strong>Build without root (no <code>-dev</code> packages)</strong></summary>

<br>

If you get `unable to find library -lxcb` or `-lxkbcommon-x11`, point the
linker at the runtime libraries:

```sh
mkdir -p linkshim     # git-ignored
ln -sf /usr/lib/x86_64-linux-gnu/libxcb.so.1 linkshim/libxcb.so
ln -sf /usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 linkshim/libxkbcommon-x11.so
export RUSTFLAGS="-L native=$PWD/linkshim"
cargo build
```

Changing `RUSTFLAGS` rebuilds every dependency. If disk is tight, run
`cargo clean` first.

</details>

## Gallery

All captures come from the real app on a live GNOME 51 desktop.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/06-osr-gpui-popover-over-page.png" width="100%" alt="Offscreen mode with a GPUI popover drawn over the page">
      <p align="center"><sub><b>Offscreen:</b> GPUI popover drawn over the page</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/11-overlay-gpui-popover-hidden-under-native.png" width="100%" alt="Overlay mode with the same popover hidden under the native window">
      <p align="center"><sub><b>Overlay:</b> the same popover hidden under the native CEF window</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/15-osr-select-popup-open.png" width="100%" alt="Select dropdown open in offscreen mode">
      <p align="center"><sub><code>&lt;select&gt;</code> dropdown in offscreen mode (CEF <code>PET_POPUP</code> drawn by GPUI)</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/03-osr-typed-url-wikipedia.png" width="100%" alt="Wikipedia loaded from the GPUI URL bar">
      <p align="center"><sub>Offscreen: Wikipedia, URL typed in the GPUI URL bar</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/18-toggle-osr-to-overlay-state-restored.png" width="100%" alt="After toggling to overlay, form and scroll restored">
      <p align="center"><sub><b>Toggle → overlay:</b> new browser, form and scroll restored (note the new load time)</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/19-toggle-back-to-osr-no-reload.png" width="100%" alt="Back in offscreen mode, not reloaded">
      <p align="center"><sub><b>Toggle → offscreen:</b> same browser, not reloaded (original load time), overlay edits synced</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/23-wayland-native-window.png" width="100%" alt="GPUI running as a native Wayland client">
      <p align="center"><sub><b>Native Wayland:</b> GPUI as a Wayland client (no server-side title bar)</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/25-wayland-input-typed.png" width="100%" alt="Typing on native Wayland">
      <p align="center"><sub><b>Native Wayland:</b> select and typing via compositor-level input</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/21-speedometer-3.1-osr.png" width="100%" alt="Speedometer 3.1 result in offscreen mode: 23.2 plus or minus 3.1">
      <p align="center"><sub><b>Speedometer 3.1, offscreen:</b> 23.2 ± 3.1</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/22-speedometer-3.1-overlay.png" width="100%" alt="Speedometer 3.1 result in overlay mode: 24.6 plus or minus 2.4">
      <p align="center"><sub><b>Speedometer 3.1, overlay:</b> 24.6 ± 2.4</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2">
      <img src="screenshots/17-osr-cursor-shapes.png" width="100%" alt="X server cursor read back while hovering each cursor zone">
      <p align="center"><sub>Page cursors in offscreen mode: the X server's cursor, read back with XFixes while hovering each CSS <code>cursor:</code> zone</sub></p>
    </td>
  </tr>
</table>

<sub>Speedometer: one full run per mode at app commit <code>7ddc064</code>
(after the dirty-rect change), 1280×816 view, on a VM with a
paravirtualized virtio-GPU (Venus). The low absolute scores reflect this VM
and are not representative of real hardware. The two modes are within each
other's error bars.</sub>

<details>
<summary><strong>More screenshots</strong></summary>

<br>

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/10-overlay-typed-url-scrolled.png" width="100%" alt="Overlay mode, Wikipedia scrolled">
      <p align="center"><sub>Overlay: the same Wikipedia flow with native input</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/20-toggle-after-navigation-form-restored.png" width="100%" alt="Toggle after navigating: form values restored">
      <p align="center"><sub>Toggle after navigating: the overlay browser followed to the new URL and got the select and text values back</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="screenshots/24-wayland-select-popup.png" width="100%" alt="Select popup on native Wayland">
      <p align="center"><sub>Native Wayland: <code>&lt;select&gt;</code> popup</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="screenshots/26-wayland-url-and-scroll.png" width="100%" alt="URL navigation and scrolling on native Wayland">
      <p align="center"><sub>Native Wayland: URL bar navigation and wheel scroll</sub></p>
    </td>
  </tr>
</table>

All screenshots are in [`screenshots/`](screenshots/).

</details>

## Status and limitations

- **Prototype**, Linux only. Verified on GNOME 51 (Wayland + XWayland) in a
  virtio-GPU VM; see [verification](docs/NOTES.md#verification-2026-12-02-gnome-51-on-wayland-xwayland-virtio-gpu-vm).
- **Overlay** is always on top of GPUI (popovers and the status bar are
  hidden beneath it) and needs X11/XWayland.
- **Offscreen** has no drag and drop, and it's a CPU copy path rather than
  GPU texture sharing. Dirty-region copies cut the cost of small updates
  ([numbers](docs/NOTES.md#offscreen-frame-path-and-numbers)).
- **IME** composition is wired up but **unverified**: this desktop has no
  preedit engine ([details](docs/NOTES.md#ime-status)).
- **Toggling** doesn't carry over in-page JavaScript state, history, or
  focus/caret. The first switch into a mode creates that browser, so the page
  loads once there. Later switches don't reload.

## How it works

<details>
<summary><strong>Short version</strong></summary>

<br>

- **Offscreen:** `OnPaint` copies only CEF's dirty rects into a retained
  frame. GPUI draws a full-size base image with 256×256 patch images on top.
- **Overlay:** CEF is parented to a 24-bit X11 host window inside GPUI's
  32-bit window and moved and resized with the content area.
- **Message loop:** CEF's external pump runs from a GPUI timer, together with
  glib's default context. Without that, windowed browsers never get X11
  input.
- **Toggle:** the page reports its state through a prefixed `console.log`
  that `OnConsoleMessage` catches. The other browser applies it after loading.

</details>

The pitfalls hit along the way, the measurements, the native-Wayland capture
method and the code layout are in **[docs/NOTES.md](docs/NOTES.md)**.
