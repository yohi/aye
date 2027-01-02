# Desktop monitor

Aye Desktop is an experimental, read-only overview for Wayland desktops.
The native backend uses `zwlr_layer_shell_v1`; the GNOME backend needs the
[GNOME Shell 50 extension](#try-the-gnome-50-extension).

## Native Wayland: try it from the graphical session

The default build has no desktop dependencies. To enable them, build with
`pkg-config`, Cairo 1.14+ and Pango 1.40+ development libraries
(`libcairo2-dev` and `libpango1.0-dev` on Ubuntu), and Rust 1.88 or later:

```bash
cargo build --release --locked --features desktop
./target/release/aye desktop --width 328
```

- `--width` accepts 240–420 logical pixels, default 328. The panel is anchored
  at the top right with a 14-pixel margin. The compositor chooses the output.
  Positions, opacity, and output selection have no settings in this version.
- The application writes no settings file. It opens the named, local,
  same-user socket from `WAYLAND_DISPLAY` (`XDG_RUNTIME_DIR` for a relative
  name). An inherited socket alone is not supported.
- `--backend wayland` is the default. If the session is unavailable or has
  no layer-shell, Aye exits with an
  explanation. There is no fallback window. Upstream documents support for
  layer-shell on Sway, other wlroots compositors, and KDE Plasma Wayland,
  and does not list GNOME Wayland or X11 as supported. These desktop
  environments have not been tested with Aye Desktop.
- The native backend uses a bottom-layer surface, sets an empty pointer/touch
  input region and does not reserve space.
- The surface honors smaller configured dimensions. On short outputs, lower
  rows may be omitted; `aye tui` has all the details. Integer buffer scale is
  used when the compositor sends `preferred_buffer_scale` (Wayland
  `wl_surface` v6); otherwise the monitor uses 1×. Fractional scaling and
  automatic recreation after an output is removed are not implemented.
- Press `Ctrl+C` in the launch terminal to stop. With `desktop --with-tui`,
  `q` in the TUI also stops both views. A compositor close ends both views
  in that mode.

## Reading the panel

The desktop and TUI use the same aged snapshots and warnings. Desktop
refreshes approximately every two seconds and paints on a value or size
change. Collection still runs every two seconds for fast sources and ten
seconds for Docker and Ollama. Use `desktop --with-tui` for a single store
and one set of collectors; independent `aye` and `aye desktop` processes
each collect independently. The native backend starts no data-sharing server.

`Stale` hides an old value; `Pending`, `Unavailable`, `Unsupported`, and
`Unknown` are distinct from zero. `+` indicates a lower bound. Disk and
network graphs show physical I/O over the last twelve ten-second history
buckets; each graph has its own scale and leaves missing buckets blank.
Root free space includes reserved blocks; root usage percent excludes them
from the usable capacity. The panel shows the first observed GPU and NPU
(plus the number of additional devices) and up to two loaded models.
Ollama placement comes from the existing observation; inference activity
is unknown.

## Optional login startup

After verifying a manual launch, use an
[XDG Autostart entry](https://specifications.freedesktop.org/autostart-spec/latest/)
if supported by the desktop. The desktop session must have the
desktop-enabled `aye` binary on its `PATH`. An example for
`${XDG_CONFIG_HOME:-$HOME/.config}/autostart/aye-desktop.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=Aye Desktop Monitor
TryExec=aye
Exec=aye desktop
Terminal=false
```

A compositor-specific login launcher is another option. A systemd user unit
needs to be tied to the graphical session and receive its Wayland environment;
starting it independently of the login session will not provide a display.

## Why native Wayland?

The [layer-shell protocol](https://wayland.app/protocols/wlr-layer-shell-unstable-v1)
defines the layer, anchors, exclusive zone, keyboard policy, and relationship
to `wl_surface`'s input region. Aye draws ARGB pixels using Cairo/Pango and
submits them through two bounded `wl_shm` buffers. The Rust client does not
open GPU devices or embed a browser.

| Candidate | Assessment |
| --- | --- |
| [Conky](https://github.com/brndnmtthws/conky/blob/main/src/output/display-wayland.cc) | Its Wayland backend can use layer-shell. Aye would still need a separate snapshot publisher and Lua/file reader to avoid polling a command or collecting the same values twice. Conky was not available on the test host. |
| [GTK4 Layer Shell](https://github.com/wmww/gtk4-layer-shell) | GTK4 was available, but the separate layer-shell library was not. A normal GTK Wayland window does not supply the desktop role. |
| Native Wayland and `wl_shm` | Selected for the experimental build: uses the compositor's desktop role directly, keeps collection in-process, and used libraries already available on the test host. |
| [GNOME Shell extension](https://gjs.guide/extensions/overview/architecture.html) | Can place an actor inside Shell, but requires a version-specific enabled extension and a data bridge. Extension code runs inside Shell. |
| [Qt Wayland](https://doc.qt.io/qt-6/wayland-and-qt.html) | A Qt Wayland window still needs a shell extension to get this role. Qt6 Wayland development metadata was not available. |
| [Tauri](https://v2.tauri.app/reference/webview-versions/) | Adds WebKitGTK on Linux without solving desktop placement. WebKitGTK development metadata was not available. |

The locked direct dependencies are MIT: `wayland-client` and
`wayland-protocols-wlr` (wayland-rs, declared MSRV 1.71), and
`cairo-rs` and `pangocairo` (gtk-rs 0.21, declared MSRV 1.83).
The feature links to Cairo, Pango, and their font and GLib dependencies,
without GTK or a WebView. The actual Rust 1.88 compiler was not available for
this validation.

## Validation status

Ubuntu 26.04.1 host, Intel Core Ultra 7 270K Plus, 24 logical CPUs. The
available login sessions were remote TTYs without an accessible Wayland or
X11 display. A local Wayland test server verifies layer requests, changing
ARGB pixels from live host data, resize, integer scaling, buffer release,
and shutdown. It does not composite an actual desktop. Window stacking,
clicks on underlying apps, focus, dock visibility, workspace changes and
physical monitor behavior still need testing in the graphical session.

Performance measurements are for the Aye process on this host. CPU is
relative to one logical CPU. The TUI ran in a 120×40 pseudo-terminal; the
desktop used the test server with live host collectors. The reported RSS
does not include the test server, a desktop compositor, or unmapped shared
memory. These runs do not measure actual desktop compositing or input latency.

| Mode | Sample | Mean CPU | Mean / peak RSS | Wayland frames |
| --- | ---: | ---: | ---: | ---: |
| TUI only | 180.29 s | 0.887% | 13.129 / 13.234 MiB | — |
| Desktop only | 180.22 s | 0.866% | 26.824 / 26.914 MiB | 92 |
| Desktop with TUI | 180.36 s | 1.142% | 28.066 / 28.242 MiB | 91 |

Each run used one Aye process from the same desktop-enabled release
(`f22cd0b9d5e4`, before the final socket-path validation and alert row
cleanup). All three runs showed one thread per collector and no child process
in the samples. Collector invocation counts were not instrumented. GPU
runtime PM alternated between `active` and `suspended` in every run
(107, 107, and 108 active out of 200 samples); the NPU was `suspended` at all
sampling points. This does not establish the cause of the GPU transitions.
The final TUI-only and desktop-enabled release binaries were 3.96 and
4.45 MiB, respectively, excluding shared libraries.

The final desktop-enabled release (`b094813e0f17`) also passed the protocol
and PTY checks. A short repeat (about 12.6 seconds per mode) measured mean
CPU of 0.555%, 1.031%, and 0.950%, and mean RSS of 12.525, 26.343, and
27.418 MiB, in the same order.

## Try the GNOME 50 extension

The GNOME backend targets Ubuntu Desktop with GNOME Shell 50.1 on Wayland.
Development checks used a host without a GUI. Actual placement and input
behavior still need acceptance on the GNOME PC.

### Get and install the exact revision

Do this on the GNOME PC after publication. Replace both placeholders with
the published branch and full commit SHA; the current changes are unpublished.
Use a graphical-session terminal with Linuxbrew on `PATH` if it provides
the tools and libraries:

```bash
command -v cargo rustc pkg-config gnome-extensions zip
rustc --version
gnome-shell --version
pkg-config --modversion cairo pango pangocairo
```

Build requirements are Rust 1.88 or later and the Cairo/Pango development
files. The binary needs the shared libraries at runtime. The extension
uses the session's GJS, Gio, St, and Clutter; Node and npm are not needed.

```bash
branch='<PUBLISHED_FEATURE_BRANCH>'
revision='<PUBLISHED_FULL_COMMIT_SHA>'
git clone --branch "$branch" --single-branch https://github.com/yohi/aye.git aye-gnome
cd aye-gnome
git merge-base --is-ancestor "$revision" "origin/$branch" &&
  git checkout --detach "$revision" &&
  test "$(git rev-parse HEAD)" = "$revision"
```

Continue only if the exact revision check succeeds. For a build without
installation, use `cargo build --release --locked --features desktop`.
To install without replacing an existing Aye, use a new user directory:

```bash
install_root="$HOME/.local/opt/aye-gnome-preview"
mkdir -p "$HOME/.local/opt"
mkdir -m 700 "$install_root" &&
  cargo install --path . --root "$install_root" --features desktop --locked
cargo install --list --root "$install_root"
```

### Install and enable the extension

Package the extension at the ZIP root, then install it for the current user:

```bash
uuid='aye-desktop@yohi.github.io'
package_dir="$(mktemp -d)"
archive="$package_dir/$uuid.shell-extension.zip"
(cd "gnome/$uuid" &&
  zip -q "$archive" metadata.json extension.js connection.js snapshot.js stylesheet.css &&
  zip -q -j "$archive" ../../LICENSE) &&
  gnome-extensions install "$archive"
```

Do not pass `--force` over an existing extension. If the extension is not
listed after installation, log out and back in. Keep GNOME's compatibility
check enabled. The extension metadata is version 1 with `shell-version`
set to `["50"]`.

```bash
gnome-extensions info "$uuid"
gnome-extensions enable "$uuid"
```

### Run and check the desktop

```bash
"$install_root/bin/aye" desktop --backend gnome
# Alternatively, end that instance first and launch both views:
"$install_root/bin/aye" desktop --backend gnome --with-tui
```

`--with-tui` shares one Store and one set of collectors. An independently
started TUI or native desktop monitor collects separately. The publisher
observes this PC only. Use
`--width` for 240–420 logical pixels (default 328). The panel fits the primary
monitor work area, omits lower rows on smaller screens, and leaves scaling
to GNOME.

Check that the panel sits above the wallpaper and below applications, lets
the background show through, and leaves input and focus with the underlying
app or desktop. Check live updates, workspace changes, Overview, lock/unlock,
scaling and monitor changes. The panel is designed to hide during Overview
and on lock, then fetch a fresh frame when visible.

An absent publisher shows `UNAVAILABLE`; losing a valid or expired frame
shows `STALE` without old values. After six consecutive failures the reader
pauses. Open and close Overview, or re-enable the extension, to try again.

### Stop and remove

Press `Ctrl+C` in the publisher terminal, or `q` in the combined TUI. Check
that the panel stops showing data. Disable it and verify it disappears:

```bash
gnome-extensions disable "$uuid"
gnome-extensions uninstall "$uuid"
cargo uninstall --root "$install_root" aye
```

The extension does not start or stop Aye. Disabling it releases its actor,
timers, signals and pending reads. The publisher removes its socket on
normal exit and can recover an owned, inactive socket after an abnormal
exit. Its empty runtime lock file may remain until logout.

### Optional GNOME login startup

After manual acceptance, GNOME restores the enabled extension at login.
For the backend, either use the [XDG Autostart example](#optional-login-startup)
with `Exec` and `TryExec` pointing to the preview binary (append
`desktop --backend gnome` only to `Exec`), or use a systemd user unit:

```ini
[Unit]
Description=Aye GNOME Desktop publisher
PartOf=graphical-session.target

[Service]
ExecStart=%h/.local/opt/aye-gnome-preview/bin/aye desktop --backend gnome

[Install]
WantedBy=graphical-session.target
```

Either component can start first within the retry window. The build and
extension ZIP install no autostart entry or user service.

### GNOME 50.1 design and evidence

- [GNOME Shell 50.1 Meson](https://github.com/GNOME/gnome-shell/blob/50.1/meson.build)
  requires libmutter API 18 (Mutter ≥50.0). [Mutter 50.1's Wayland
  initialization](https://github.com/GNOME/mutter/blob/50.1/src/wayland/meta-wayland.c)
  and tagged sources do not register `zwlr_layer_shell_v1`.
  [`gtk_shell1`](https://github.com/GNOME/mutter/blob/50.1/src/wayland/protocol/gtk-shell.xml)
  adds app-window integration without a wallpaper role. The installed
  Ubuntu Mutter build and Wayland globals are unverified on the target PC.
- GNOME Shell [creates its wallpaper group](https://github.com/GNOME/gnome-shell/blob/50.1/js/ui/layout.js)
  inside `global.window_group`. Mutter [stacks background groups below windows](https://github.com/GNOME/mutter/blob/50.1/src/compositor/compositor.c).
  Aye uses that group, and refuses to attach if its type or parent is different.
  This is a private, version-sensitive Shell API. GTK or Conky/XWayland
  windows, or an actor in `Main.uiGroup`, do not provide that placement.
  Workspace animations may temporarily use separate wallpaper groups.
- [Desktop Icons NG](https://gitlab.com/rastersoft/desktop-icons-ng)
  (GPL-3.0, upstream lists GNOME 50 and 51) manages a separate desktop
  process. [Hanabi](https://github.com/jeffshee/gnome-ext-hanabi) (GPL-3.0,
  upstream documents GNOME 50+ Wayland) integrates a wallpaper renderer
  into Shell. Aye uses its own extension and does not include their code.
- Session D-Bus could push updates but needs a registered service and
  interface. An atomic runtime file needs no listener but leaves a snapshot
  to age and clean up after a crash. The private Unix socket keeps frame
  data off disk and leaves no readable snapshot when the publisher stops.
  Rust sends one versioned JSON frame per connection, at
  most 32 KiB, and reads no commands. Both ends check the peer UID. Rust
  verifies a local mode-0700 runtime directory, uses a mode-0600 socket,
  and rejects symlinks and conflicting sockets. Before Gio queries runtime
  or socket attributes, the extension checks every mount containing the
  runtime path against the local-filesystem allowlist; missing, malformed,
  or unrecognized mount information fails closed. Gio has one in-flight
  asynchronous request and a 1.2 s deadline. Only Rust collects data and
  evaluates alerts.
- The [Shell extension guide](https://gjs.guide/extensions/overview/anatomy.html)
  and [GNOME 50.1 CLI manual](https://github.com/GNOME/gnome-shell/blob/50.1/subprojects/extensions-tool/man/gnome-extensions.rst)
  document metadata, ES modules, and packaging. CUI checks exercise the
  real Rust socket and simulate the Shell lifecycle. They do not establish
  real Shell placement, input, scaling, or runtime overhead.

### GNOME publisher measurements

The development host used a headless client requesting current frames every
two seconds. CPU is relative to one logical CPU and RSS covers Aye only.

| Mode | Sample | Mean CPU | Mean / peak RSS |
| --- | ---: | ---: | ---: |
| GNOME publisher | 30.63 s | 0.816% | 11.812 / 11.980 MiB |
| GNOME publisher with TUI | 30.66 s | 1.011% | 12.768 / 12.883 MiB |

Both runs used release `b74207df979e`, delivered 15 frames, and showed one
thread per collector and no child processes. These are CUI measurements;
they exclude GNOME Shell and the extension's rendering costs.
