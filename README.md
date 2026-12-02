# xmem Launcher

A Linux launcher for [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem). Point it at your own game dump and it
builds the emulator from upstream (Mesa, vkd3d-proton and VIctory, through the project's own `setup.sh`), picks a
GE-Proton, and plays. It ships as a single AppImage.

- **Builds from upstream `main`.** Home shows the new commits. Update with one click, or pin a commit to roll back.
- **Profiles.** Each profile has its own Proton prefix, saves and settings. The build is shared by every profile.
- **Backups.** Back up and restore a profile's prefix and saves, or export a backup as a file.
- **Settings.** The common `run.conf` switches have their own controls, and anything else goes in Advanced. The
  launcher writes `run.conf` for you.
- **GE-Proton.** Downloads the latest GE-Proton (11-15 or newer has the wineserver fixes VIctory needs) or uses one
  you already have.
- **Steam and desktop.** Add the launcher to Steam as a non-Steam game. Create applications-menu and desktop
  shortcuts to the launcher, or to play a profile straight away (Settings → Steam and desktop).
- **Also:** controller navigation, build and game logs you can save as a zip, storage clean-up, and English,
  Spanish and Brazilian Portuguese.
- **Updates itself** from this repository's releases, on the stable or nightly channel.

Nothing from the game is ever uploaded or committed. The launcher reads your dump where it is.

## Install and play

Download `xmem-launcher-vX.Y.Z-x86_64.AppImage` from [Releases](../../releases), make it executable, and run it.
On first launch, choose:

- **Install:** copies the AppImage to `~/.local/share/xmem-launcher/` and adds it to your applications menu.
  Data lives in `~/.local/share/xmem-launcher/` and caches in `~/.cache/xmem-launcher/`. Both follow
  `XDG_DATA_HOME` and `XDG_CACHE_HOME`.
- **Run portable:** keeps everything in an `XmemLauncher/` folder beside the AppImage. Updates are saved beside it
  under their own version's name, and `xmem-launcher-latest.AppImage` always links to the one in use; the Steam
  tile and shortcuts start that link. The version you updated from stays for Settings → Updates → Roll back.

The first build needs the Arch-family build tools the setup step lists (Mesa and vkd3d-proton are built from
source). Arch and its derivatives are the supported hosts for now. When a system's own libraries are too old for upstream's Mesa (Ubuntu
26.04 LTS: libdrm and wayland-scanner), the launcher builds newer ones for that build only, from checksummed release
tarballs into its cache ([assets/fixes.json](assets/fixes.json)); the build log and its JSON report say so.

## Command line

The launcher wraps upstream's `setup.sh` and `run.sh` and takes their arguments. It runs them as the window does:
the active profile's `run.conf` and Proton, the launcher's checks, the same log in `launcher/logs/`. Close the
window first.

```sh
xmem-launcher setup [sdk|dlls|mesa|vkd3d|wine|prefix|victory|fsr4]... [--profile <id>] [--json]
xmem-launcher run shaders|play [--profile <id>] [--json]
```

`setup` works on the checkout the launcher last built (it does not fetch); with no steps it runs them all and records
the build. Without `--json` the scripts' output goes to the terminal; with it, the JSON report does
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
  screen. The pages are home, settings, profiles, logs, setup and launch.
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
