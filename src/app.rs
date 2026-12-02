//! The window: makes it, builds the shared `AppContext`, lets every view install itself, and runs.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};
use launcher_ui::{AppWindow, Locale, Page, Shell};
use slint::{Color, ComponentHandle};

use crate::events::EventSink;
use crate::jobs::Jobs;
use crate::paths::{self, Paths};
use crate::prefs::Prefs;
use crate::profiles::{Profile, ProfileStore};
use crate::settings::Catalog;
use crate::{desktop, ui_events, views};

/// What every view gets. Lives on the UI thread; `jobs` and `sink` are what job threads get.
pub struct AppContext {
    pub paths: Paths,
    pub prefs: RefCell<Prefs>,
    pub catalog: Catalog,
    pub jobs: Arc<Jobs>,
    pub sink: EventSink,
    pub window: slint::Weak<AppWindow>,
}

impl AppContext {
    pub fn save_prefs(&self) -> Result<()> {
        self.prefs.borrow().save(&self.paths)
    }

    pub fn profiles(&self) -> ProfileStore<'_> {
        ProfileStore { paths: &self.paths }
    }

    /// The profile in prefs, or the default one (created as "Profile 1" when there is none).
    pub fn active_profile(&self) -> Result<Profile> {
        let store = self.profiles();
        let id = self.prefs.borrow().active_profile.clone();
        match id {
            Some(id) => store.load(&id).or_else(|_| store.ensure_default()),
            None => store.ensure_default(),
        }
    }

    pub fn navigate(&self, page: Page) {
        if let Some(window) = self.window.upgrade() {
            window.global::<Shell>().set_page(page);
        }
    }

    /// Puts the active profile's name and colour in the header.
    pub fn show_profile(&self, profile: &Profile) {
        if let Some(window) = self.window.upgrade() {
            let shell = window.global::<Shell>();
            shell.set_profile_name(profile.name.clone().into());
            shell.set_profile_colour(
                parse_colour(&profile.colour).unwrap_or(Color::from_rgb_u8(0xff, 0x3d, 0x9a)),
            );
        }
    }
}

/// `#rrggbb`.
pub fn parse_colour(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn run(software_renderer: bool) -> Result<()> {
    if software_renderer {
        // SAFETY: before any thread is started.
        unsafe { std::env::set_var("SLINT_BACKEND", "winit-software") };
    }
    let mut paths = paths::current()?;
    let env = |name: &str| std::env::var_os(name);
    if paths::needs_install_choice(&paths, &env) {
        // Nothing goes under XDG or beside the AppImage until the player picks Install or Portable.
        paths = paths::choosing(&env);
    }
    let Some(lock) = desktop::lock(&paths)? else {
        eprintln!("xmem Launcher is already running.");
        return Ok(());
    };
    if let Err(error) = crate::logbook::prune(&paths, 100) {
        eprintln!("Could not prune old launcher logs: {error:#}");
    }
    let prefs = Prefs::load_or_default(&paths);
    let needs_setup =
        !prefs.set_up || paths::needs_install_choice(&paths, &|n| std::env::var_os(n));
    let window = match AppWindow::new() {
        Ok(window) => window,
        Err(error) => {
            let backend = std::env::var("SLINT_BACKEND").unwrap_or_default();
            let software = software_renderer
                || backend.contains("software")
                || crate::renderer::retry_requested();
            if crate::renderer::should_retry(!software, crate::renderer::retry_requested()) {
                eprintln!(
                    "Window: FemtoVG/OpenGL could not create the window; retrying with software renderer"
                );
                drop(lock);
                return crate::renderer::restart_software();
            }
            return Err(error).context("make the launcher window with the software renderer");
        }
    };
    crate::renderer::log_choice(
        &paths,
        software_renderer
            || std::env::var("SLINT_BACKEND").is_ok_and(|v| v.contains("software"))
            || crate::renderer::retry_requested(),
    );
    if paths.mode != paths::InstallMode::Choosing {
        follow_appimage(&paths);
    }
    let _ctx = build(&window, paths.clone(), prefs)?;
    crate::controller::start(window.as_weak());
    window
        .global::<Shell>()
        .set_page(if needs_setup { Page::Setup } else { Page::Home });
    let result = window.run().context("run the launcher window");
    if paths.mode == paths::InstallMode::Choosing
        && let Some(root) = paths.data.parent()
    {
        drop(lock);
        let _ = std::fs::remove_dir_all(root);
    }
    result
}

/// The AppImage in use gets its fixed name and place (`update::files::settle`: an older layout, or a newer AppImage
/// started by hand), and Steam tiles and desktop shortcuts that started a path now gone start it instead. Failures
/// only cost the tidy-up.
fn follow_appimage(paths: &Paths) {
    let Some(settled) = crate::update::files::settle_running(paths) else {
        return;
    };
    std::thread::spawn(move || {
        if let Err(error) = crate::steam::follow(&settled.image) {
            eprintln!("Steam tiles not updated: {error:#}");
        }
        if let Err(error) = crate::desktop::follow_shortcuts(&settled.retired, &settled.image) {
            eprintln!("Shortcuts not updated: {error:#}");
        }
    });
}

/// Everything the window needs before it shows: Locale, the context, the header, every view's `install`.
fn build(window: &AppWindow, paths: Paths, prefs: Prefs) -> Result<Rc<AppContext>> {
    let locale = window.global::<Locale>();
    locale.set_language(crate::i18n::initial(prefs.language.as_deref()).into());
    locale.on_lookup(|language, source| crate::i18n::lookup(&language, &source).into());
    locale.on_fill(|text, name, value| crate::i18n::fill(&text, &name, &value).into());

    let ctx = Rc::new(AppContext {
        paths,
        prefs: RefCell::new(prefs),
        catalog: Catalog::builtin()?,
        jobs: Jobs::new(),
        sink: ui_events::sink(),
        window: window.as_weak(),
    });

    let weak = window.as_weak();
    let navigate_ctx = ctx.clone();
    window.global::<Shell>().on_navigate(move |page: Page| {
        if let Some(window) = weak.upgrade() {
            window.global::<Shell>().set_page(page);
            // The in-game menu may have saved overrides since Settings was last shown.
            if page == Page::Settings {
                views::settings::refresh(&window, &navigate_ctx);
            }
        }
    });
    match ctx.active_profile() {
        Ok(profile) => ctx.show_profile(&profile),
        Err(e) => eprintln!("no profile: {e:#}"),
    }

    views::setup::install(window, &ctx);
    views::home::install(window, &ctx);
    views::launch::install(window, &ctx);
    views::settings::install(window, &ctx);
    views::storage::install(window, &ctx);
    views::profiles::install(window, &ctx);
    views::logs::install(window, &ctx);
    views::themes::install(window, &ctx);
    views::shortcuts::install(window, &ctx);
    Ok(ctx)
}

/// The page names `--screenshot` takes.
pub fn page_named(name: &str) -> Option<Page> {
    Some(match name {
        "home" => Page::Home,
        "settings" => Page::Settings,
        "profiles" => Page::Profiles,
        "logs" => Page::Logs,
        "setup" => Page::Setup,
        "launch" => Page::Launch,
        "gallery" => Page::Gallery,
        _ => return None,
    })
}

/// `--screenshot <page> <file.png> [WIDTHxHEIGHT]`: renders one page off screen with Slint's software renderer
/// and writes a PNG. No window opens and the display is not touched. Uses the same data root as a normal start
/// (point `XMEM_LAUNCHER_HOME` at a throwaway folder for review shots); takes no instance lock.
pub fn screenshot(
    page: &str,
    out: &std::path::Path,
    size: (u32, u32),
    section: Option<&str>,
    demo: Option<&str>,
    step: Option<i32>,
) -> Result<()> {
    use slint::Rgb8Pixel;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    type Queue = std::sync::Arc<std::sync::Mutex<Vec<Box<dyn FnOnce() + Send>>>>;
    struct Offscreen(Rc<MinimalSoftwareWindow>, Queue);
    struct Proxy(Queue);
    impl slint::platform::EventLoopProxy for Proxy {
        fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(
            &self,
            event: Box<dyn FnOnce() + Send>,
        ) -> Result<(), slint::EventLoopError> {
            self.0.lock().unwrap().push(event);
            Ok(())
        }
    }
    impl Platform for Offscreen {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
            Some(Box::new(Proxy(self.1.clone())))
        }
    }

    let page = page_named(page).with_context(|| format!("no page called {page}"))?;
    let (width, height) = size;
    let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let queue: Queue = Default::default();
    slint::platform::set_platform(Box::new(Offscreen(surface.clone(), queue.clone())))
        .map_err(|e| anyhow::anyhow!("set the off-screen platform: {e}"))?;
    surface.set_size(slint::PhysicalSize::new(width, height));

    let paths = paths::current()?;
    // All off-screen review reads stay inside the supplied fake home, even for HOME/XDG based discovery.
    unsafe {
        std::env::set_var("HOME", &paths.data);
        std::env::set_var("XDG_DATA_HOME", &paths.data);
        std::env::set_var("XDG_CACHE_HOME", &paths.cache);
        std::env::remove_var("APPIMAGE");
    }
    if let Some(demo) = demo {
        match demo {
            "build" | "failed" => {
                // On launch they show the progress page; elsewhere, the header's button back to it.
                anyhow::ensure!(
                    matches!(page, Page::Launch | Page::Home | Page::Settings),
                    "build demos are for launch, home or settings"
                )
            }
            "update" => anyhow::ensure!(
                matches!(page, Page::Home | Page::Settings | Page::Setup),
                "the update demo is for home, settings or setup"
            ),
            "controller" => {
                anyhow::ensure!(page == Page::Home, "the controller demo is only for home")
            }
            "shortcuts" | "shortcuts-built" | "upscaling" | "menu" => anyhow::ensure!(
                page == Page::Settings,
                "the shortcuts and upscaling demos are for settings"
            ),
            _ => anyhow::bail!("unknown screenshot demo {demo}"),
        }
    }
    if page == Page::Gallery {
        anyhow::ensure!(
            size == (1280, 800),
            "the gallery screenshot is rendered at 1280x800"
        );
    }
    if demo == Some("update") {
        seed_home_update_demo(&paths)?;
    }
    let mut prefs = Prefs::load_or_default(&paths);
    // Screenshot rendering is deterministic and never checks the network.
    prefs.check_on_start = false;
    let window = AppWindow::new().context("make the launcher window")?;
    let _ctx = build(&window, paths.clone(), prefs)?;
    window.global::<Shell>().set_page(page);
    if let Some(step) = step {
        anyhow::ensure!(page == Page::Setup, "--screenshot-step is only for setup");
        let setup = window.global::<launcher_ui::SetupView>();
        setup.set_step(step);
        if step == 0 {
            // The screenshot renderer clears APPIMAGE, so expose this page's AppImage choices explicitly.
            setup.set_install_choice_visible(true);
        }
    }
    if let Some(section) = section {
        anyhow::ensure!(
            page == Page::Settings,
            "--screenshot-section is only for Settings"
        );
        window
            .global::<launcher_ui::SettingsView>()
            .invoke_select_section(section.into());
    }
    if let Some(demo) = demo
        && demo == "update"
    {
        let release = crate::update::Release {
            tag: "v1.2.3".into(),
            channel: crate::prefs::Channel::Stable,
            notes: "## What's new\n\n- A sample launcher improvement.".into(),
            appimage_url: String::new(),
            sums_url: String::new(),
            signature_url: String::new(),
        };
        *crate::views::home::update_release().lock().unwrap() = Some(release);
        window
            .global::<launcher_ui::HomeView>()
            .set_launcher_update("xmem Launcher v1.2.3 is available on the stable channel.".into());
        let settings = window.global::<launcher_ui::SettingsView>();
        settings.set_launcher_tag("v1.2.3".into());
        settings.set_rollback_available(true);
    }
    window.show().context("show the off-screen window")?;
    // Let the views' background loads (lists, sizes, git state) land before drawing: run what they post to the
    // event loop for a moment, the way the real loop would.
    let settle = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    while std::time::Instant::now() < settle {
        let posted: Vec<_> = std::mem::take(&mut *queue.lock().unwrap());
        for f in posted {
            f();
        }
        slint::platform::update_timers_and_animations();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    if let Some(demo @ ("build" | "failed")) = demo {
        views::launch::screenshot_demo(&window, demo)?;
    }
    if let Some(demo @ ("shortcuts" | "shortcuts-built")) = demo {
        let shortcuts = window.global::<launcher_ui::ShortcutsView>();
        shortcuts.set_target("~/Games/Xmem/xmem-launcher-latest.AppImage".into());
        shortcuts.set_profile_name("Profile 1".into());
        if demo == "shortcuts-built" {
            shortcuts.set_game_available(true);
            shortcuts.set_game_desktop(true);
        }
        shortcuts.set_visible(true);
    }
    if demo == Some("menu") {
        // What the in-game menu might have saved for the active profile: the notice and the rows' notes.
        let store = crate::profiles::ProfileStore { paths: &paths };
        let profile = match &Prefs::load_or_default(&paths).active_profile {
            Some(id) => store.load(id)?,
            None => store.ensure_default()?,
        };
        let file = paths.profile(&profile.id).menu_conf();
        std::fs::create_dir_all(file.parent().context("menu.conf has a folder")?)?;
        std::fs::write(
            file,
            "VICTORY_OUTPUT=1920x1080\nVICTORY_FSR_4K=quality\nVICTORY_PANEL=fps\n",
        )?;
        let settings = window.global::<launcher_ui::SettingsView>();
        settings.invoke_select_section("Display and graphics".into());
    }
    if demo == Some("upscaling") {
        // The Upscaler on FSR 4 Quality with its details open; AMD frame generation on, then an lsfg-vk profile
        // named, which turns AMD's off and says so.
        let settings = window.global::<launcher_ui::SettingsView>();
        settings.invoke_select_section("Display and graphics".into());
        settings.invoke_edit_setting("upscaler".into(), "FSR 4 Quality".into());
        settings.invoke_edit_setting("VICTORY_FIDELITYFX_FRAMEGEN".into(), "1".into());
        settings.invoke_edit_setting("LSFGVK_PROFILE".into(), "victory".into());
        settings.set_details_key("upscaler".into());
    }
    if demo == Some("controller") {
        window
            .global::<launcher_ui::Ink>()
            .set_controller_active(true);
    }

    let mut pixels = vec![Rgb8Pixel::default(); (width * height) as usize];
    surface.request_redraw();
    surface.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    });
    let rgb: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    crate::fsx::write_atomic(out, &png(width, height, &rgb)?)?;
    println!("{}", out.display());
    Ok(())
}

/// Adds a local-only installed build to the temporary screenshot home so Home shows commit metadata.
fn seed_home_update_demo(paths: &Paths) -> Result<String> {
    use std::process::Command;
    let source = paths.source();
    anyhow::ensure!(
        !source.exists(),
        "the Home update demo requires an empty fake source folder"
    );
    std::fs::create_dir_all(&source)?;
    let git = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .arg("-C")
            .arg(&source)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "screenshot demo git command {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    git(&["init", "-q"])?;
    git(&["config", "user.name", "Demo Author"])?;
    git(&["config", "user.email", "demo@example.invalid"])?;
    for title in [
        "Earlier demo change 4",
        "Earlier demo change 3",
        "Earlier demo change 2",
        "Earlier demo change 1",
    ] {
        git(&["commit", "-q", "--allow-empty", "-m", title])?;
    }
    std::fs::write(source.join("README.demo"), "Local screenshot demo state.\n")?;
    git(&["add", "README.demo"])?;
    git(&["commit", "-q", "-m", "Screenshot demo build"])?;
    let sha = git(&["rev-parse", "HEAD"])?;
    crate::fsx::write_json(
        &paths.build_record(),
        &crate::builder::BuildRecord {
            sha: sha.clone(),
            built_at: 1_700_000_000,
            fsr4: false,
        },
    )?;
    Ok(sha)
}

/// A minimal RGB8 PNG encoder (flate2 for the zlib stream).
fn png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in bytes {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let sum = crc(&out[start..]);
        out.extend_from_slice(&sum.to_be_bytes());
    }
    let row = width as usize * 3;
    anyhow::ensure!(rgb.len() == row * height as usize, "pixel buffer size");
    let mut raw = Vec::with_capacity((row + 1) * height as usize);
    for line in rgb.chunks(row) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&raw)?;
    let idat = z.finish()?;
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// `--self-check`: everything the launcher loads at start, without a window.
pub fn self_check() -> Result<()> {
    let paths = paths::current()?;
    Prefs::load(&paths)?;
    Catalog::builtin()?;
    println!("xmem-launcher {} ok", env!("CARGO_PKG_VERSION"));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_header_and_size_check() {
        let png = super::png(2, 1, &[255, 0, 0, 0, 255, 0]).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert!(super::png(2, 2, &[0; 6]).is_err());
    }

    #[test]
    fn colours() {
        assert_eq!(
            super::parse_colour("#ff3d9a").map(|c| (c.red(), c.green(), c.blue())),
            Some((0xff, 0x3d, 0x9a))
        );
        assert_eq!(super::parse_colour("ff3d9a"), None);
        assert_eq!(super::parse_colour("#ff3d9"), None);
    }
}
