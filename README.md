# xmem Launcher

A slim Linux launcher for [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem): one 12 MiB AppImage that builds
the emulator from upstream, keeps your settings and saves in profiles, and starts the game.

![Home: the current build, upstream's new commits and Play](docs/images/home.png)

## What it is, and what it is not

The launcher wraps upstream's own scripts instead of replacing them. Builds run upstream's `setup.sh`, and play runs
its `run.sh`. The launcher fills in `run.conf`, checks what is missing before it starts, and shows progress. When
upstream changes, the launcher follows without a release of its own.

It stays small on purpose:

- **One native binary.** Rust and [Slint](https://slint.dev), with no browser engine, Electron or bundled runtimes.
- **Nothing bundled that upstream builds.** Mesa, vkd3d-proton and VIctory come from upstream `main` and are built on
  your machine. GE-Proton is downloaded from its releases, or you can use one you already have.
- **No background services or accounts.** It talks only to the repository you build from (upstream on GitHub by
  default), to GitHub for GE-Proton and its own releases, and to the download sources `setup.sh` uses.
- **Your files stay put.** It reads your game dump where it is, and nothing from the game is uploaded or committed.
  Everything else lives in two folders. Removing them, and any shortcuts you made, removes the launcher.

## Features

- **Builds from upstream `main`.** Home shows the new commits. Update with one click, or pin a commit to roll back.
- **Profiles.** Each profile has its own Proton prefix, saves and settings. All profiles share one build.
- **Backups.** Back up and restore a profile's prefix and saves, or export a backup as a file.
- **Every documented switch.** Each setting upstream documents has a control, grouped by what it does, with a `?`
  that explains it. Options that cannot be combined are shown together: turning one on turns the others off, and
  the page says so. Anything else goes in Advanced.
- **In-game menu aware.** Settings saved with upstream's F1 menu are shown on the settings page, with a button to
  clear them.
- **GE-Proton.** Downloads the latest GE-Proton (11-15 or newer has the wineserver fixes VIctory needs), or uses one
  you already have.
- **Steam and desktop.** Adds a non-Steam game tile. Creates applications-menu and desktop shortcuts to the launcher,
  or to play a profile straight away.
- **Also:** controller navigation, build and game logs you can save as a zip, storage clean-up, Original, Light and
  Dark themes, and English, Spanish and Brazilian Portuguese.
- **Updates itself** from this repository's signed releases, on the stable or nightly channel, with a one-click
  rollback.

| | |
|---|---|
| ![Building Mesa, step by step, with the build output beside it](docs/images/build.png) | ![Upscaling settings: FSR 4, native render resolution and frame generation](docs/images/settings-upscaling.png) |
| ![A profile with its Proton, prefix and backups](docs/images/profiles.png) | ![Theme choice: Original, Light and Dark](docs/images/themes.png) |

## Supported systems

VIctory-xmem needs an **AMD graphics card**: it builds and uses a patched RADV.

| Distribution | Status |
|---|---|
| Arch and its family (CachyOS, Manjaro, EndeavourOS) | Supported. The launcher can install missing build tools with pacman |
| Fedora and Nobara | Supported. The launcher can install missing build tools with DNF |
| Atomic or immutable systems (Bazzite, Silverblue) | Not for now. The launcher does not install packages there |
| Ubuntu, Debian and others | Not for now. Ubuntu 26.04's libdrm and wayland-scanner are too old for upstream's Mesa |

## Install and play

Download `xmem-launcher-vX.Y.Z-x86_64.AppImage` from [Releases](../../releases), make it executable, and run it.
The setup steps walk you through the rest: install or portable, your game folder, Proton, build tools and the first
build.

![First run: install or run portable](docs/images/setup.png)

- **Install:** copies the AppImage to `~/.local/share/xmem-launcher/` and adds it to your applications menu.
  Data lives in `~/.local/share/xmem-launcher/` and caches in `~/.cache/xmem-launcher/`. Both follow
  `XDG_DATA_HOME` and `XDG_CACHE_HOME`.
- **Run portable:** renames the AppImage to `xmem-launcher.AppImage` and keeps everything else in an
  `XmemLauncher/` folder beside it, so the folder holds just those two.

Either way, an update replaces `xmem-launcher.AppImage` where it is, so the Steam tile and shortcuts keep working.
The version it replaced is kept inside the launcher's data folder for Settings → Updates → Roll back. If you
download a newer AppImage yourself and start it, it takes the place of the old one in the same way.

Each release is signed. [RELEASING.md](RELEASING.md) shows how to check an AppImage with `packaging/verify.sh`.

### Build tools

The first build compiles Mesa, vkd3d-proton and VIctory, so it needs the tools upstream's `setup.sh` checks for.
The launcher checks them first. On a supported system it offers to install what is missing, after asking for
administrator approval. `xmem-launcher prerequisites` prints the same list and command in a terminal.

To install everything yourself instead:

```sh
# Arch, CachyOS, Manjaro, EndeavourOS
sudo pacman -S --needed git curl unzip tar xz python pkgconf ninja glslang clang lld llvm mingw-w64-gcc mingw-w64-binutils wine rustup make flex bison systemd util-linux gcc libdrm libxcb libx11 libxshmfence libxrandr wayland wayland-protocols zlib
```

```sh
# Fedora, Nobara
sudo dnf install git curl unzip tar xz python3 pkgconf-pkg-config ninja-build glslang clang lld llvm mingw64-gcc mingw64-gcc-c++ mingw64-binutils wine-devel rustup make flex bison systemd util-linux gcc gcc-c++ libdrm-devel libxcb-devel libX11-devel libxshmfence-devel libXrandr-devel wayland-devel wayland-protocols-devel zlib-devel
rustup-init -y --no-modify-path --default-toolchain none
```

Notes:

- `wine` (`wine-devel` on Fedora) is only there for `widl`, a build tool. The game itself runs on Proton.
- **Rust:** upstream builds with rustup. If your distribution's own Rust is installed (Arch's `rust`, Fedora's
  `cargo`), leave out `rustup`: the launcher never replaces it, and tells you what to do when you are ready.
- On Fedora, the `rustup-init` line runs as your user. It changes neither your shell profile nor Fedora's Rust.
  The launcher puts `~/.cargo/bin` on the build's `PATH` itself.

## Command line

The launcher wraps upstream's `setup.sh` and `run.sh` and takes their arguments. It runs them as the window does:
the active profile's `run.conf` and Proton, the launcher's checks, and the same log in `launcher/logs/`. Close the
window first.

```sh
xmem-launcher setup [sdk|dlls|mesa|vkd3d|wine|prefix|victory|fsr4]... [--profile <id>] [--json]
xmem-launcher run shaders|play [--profile <id>] [--json]
xmem-launcher prerequisites [--json]
```

`setup` works on the checkout the launcher last built; it does not fetch. With no steps it runs them all and records
the build. Without `--json` the scripts' output goes to the terminal. With it, the terminal gets the JSON report
([docs/events.md](docs/events.md)), the same one every build and play writes beside its log. The exit status is 0
when it worked, 1 when it failed and 130 when stopped with Ctrl-C.

## Build from source

Install Rust 1.98.1 (`rust-toolchain.toml` pins it) and the Slint build dependencies (fontconfig, freetype,
libxkbcommon, Wayland/X11 and libudev headers), then:

```sh
cargo run --locked
```

- `cargo run -- --self-check` checks that the launcher starts, without opening a window.
- `XMEM_LAUNCHER_HOME=$(mktemp -d) cargo run -- --screenshot <page> out.png [WxH]` renders a page to a PNG off
  screen. The pages are home, settings, profiles, logs, setup and launch. The images in `docs/images` are made
  this way.
- `packaging/appimage.sh --out dist` builds the AppImage.

Run the same checks as CI before sending a change:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

[RELEASING.md](RELEASING.md) covers tagging, nightlies and release signing, [docs/ui-kit.md](docs/ui-kit.md)
describes the shared UI components, and [AGENTS.md](AGENTS.md) has the rules for coding agents.

## Credits

Heavy inspiration from [Longshot Launcher](https://git.magicbean.dev/MagicBeanDev/LongshotLauncher) (GPL-3.0-or-later).

Thanks to [ARustyOven](https://github.com/ARustyOven) for the themes (Original, Light and Dark,
[#1](https://github.com/k-qno1/xmem-launcher/pull/1)).

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
