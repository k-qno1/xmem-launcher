# Notes for agents working on xmem Launcher

xmem Launcher builds [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) from upstream and plays it. See the
[README](README.md) for what it does, [docs/ui-kit.md](docs/ui-kit.md) for the shared UI components and translation
wording, and [RELEASING.md](RELEASING.md) for tags and releases.

- **Upstream `main` is the only source of truth** for how the emulator, its scripts and its switches behave. Never
  take anything from a local branch, a local `run.conf`, local logs or a local build. The launcher wraps upstream's
  `setup.sh` and `run.sh` (`cli.rs`, `flows.rs`) and never copies or edits them; the JSON report it writes is
  described in [docs/events.md](docs/events.md) — change both together.
- **Nothing from the game** is ever committed or read in tests: no dumps, saves, prefixes, shader caches or logs
  from a real run.
- **Porting from [Longshot Launcher](https://git.magicbean.dev/MagicBeanDev/LongshotLauncher)** (GPL-3.0-or-later
  like this project) is encouraged: keep a line crediting the Longshot file you ported from. Do not copy its name,
  artwork or display font, and leave out Windows, mods, NFC, DLSS and its stable-launcher migration.
- **Every user-facing string is translated.** English source text is the key; add it to `assets/lang/es.json` and
  `assets/lang/pt-BR.json`. `cargo test --locked -- --ignored missing_translations` finds strings you missed.
- **Checks**, from the repository root: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo test --locked`. All must pass before you finish.
- **Never open a window on the display.** To see a page, render it off screen:
  `XMEM_LAUNCHER_HOME=$(mktemp -d) cargo run -q -- --screenshot <home|settings|profiles|logs|setup|launch> /tmp/x.png [WIDTHxHEIGHT]`
  and look at the PNG. Settings sections take `--screenshot-section "<name>"`. `cargo run -q -- --self-check` checks
  start-up without a window. When you change the UI, render the pages you touched before and after.
- Commit with a conventional message (`feat: …`, `fix(ui): …`). Never push.
- Your final message lists: files changed, tests added, the checks' result, and anything you could not do.
