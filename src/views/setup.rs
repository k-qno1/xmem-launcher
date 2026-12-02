//! First-run wizard. The view owns transient selections; profiles and launcher prefs remain the source of truth.
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use launcher_ui::{AppWindow, Page, SetupView};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::app::AppContext;
use crate::builder::toolchain::{HostToolchain, Toolchain, detected_package_manager, install_plan};
use crate::desktop;
use crate::events::{Event, JobKind, Outcome};
use crate::flows;
use crate::jobs::JobId;
use crate::profiles::{Profile, ProtonChoice};
use crate::{proton, settings, ui_events};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WizardStep {
    Install,
    Game,
    Proton,
    Tools,
    Build,
}

impl WizardStep {
    fn number(self) -> i32 {
        match self {
            Self::Install => 0,
            Self::Game => 1,
            Self::Proton => 2,
            Self::Tools => 3,
            Self::Build => 4,
        }
    }

    fn from_number(value: i32) -> Self {
        match value {
            0 => Self::Install,
            2 => Self::Proton,
            3 => Self::Tools,
            4 => Self::Build,
            _ => Self::Game,
        }
    }
}

/// The non-UI gate logic is kept separate so prerequisites remain easy to reason about and test.
#[derive(Debug, Clone, Default)]
struct WizardState {
    install_choice_visible: bool,
    game_dir: Option<PathBuf>,
    game_files_missing: usize,
    proton_usable: bool,
    missing_tools: Vec<String>,
}

impl WizardState {
    fn can_continue(&self, step: WizardStep) -> bool {
        match step {
            WizardStep::Install => true,
            WizardStep::Game => self.game_dir.is_some() && self.game_files_missing == 0,
            WizardStep::Proton => self.proton_usable,
            WizardStep::Tools => self.missing_tools.is_empty(),
            WizardStep::Build => false,
        }
    }
}

struct Selection {
    profile: Option<Profile>,
    detected: Vec<proton::ProtonInstall>,
    selected: ProtonChoice,
}

/// Fills Setup's install row: the command, whether Install can run it, and what the player must do themselves.
fn show_install(view: &SetupView, missing: &[String]) {
    let plan = detected_package_manager().and_then(|manager| install_plan(missing, manager));
    let installable = plan.as_ref().is_some_and(|p| !p.packages.is_empty());
    view.set_install_command(
        plan.as_ref()
            .filter(|_| installable)
            .map(|p| p.command())
            .unwrap_or_default()
            .into(),
    );
    view.set_install_supported(installable);
    view.set_install_note(
        plan.and_then(|p| p.note)
            .map(crate::i18n::t)
            .unwrap_or_default()
            .into(),
    );
}

fn map_import(
    profile: &mut Profile,
    report: settings::ImportReport,
    game_dir: Option<PathBuf>,
) -> usize {
    profile.settings = report.values;
    if let Some(game) = game_dir {
        profile.game_dir = Some(game);
    }
    if let Some(path) = report.launcher.get("PROTON").map(PathBuf::from)
        && proton::is_proton(&path)
    {
        profile.proton = ProtonChoice::Path { path };
    }
    report.dropped.len()
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    let view = window.global::<SetupView>();
    let env = |name: &str| std::env::var_os(name);
    let install_choice_visible = crate::paths::needs_install_choice(&ctx.paths, &env);
    let profile = ctx.active_profile().ok();
    let home = proton::steam_home();
    let (latest, mut detected) = proton::detect_besides_latest(&ctx.paths, &home);
    let selected = proton::as_latest_if_same(
        profile
            .as_ref()
            .map(|p| p.proton.clone())
            .unwrap_or(ProtonChoice::LatestGe),
        latest.as_ref(),
    );
    ensure_selected_proton(&mut detected, &selected);
    let (initial_proton_options, selected_index) = make_proton_options(&detected, &selected);
    let initial_proton_details = proton_details(&detected, &ctx.paths);
    let missing_tools = HostToolchain::from_env().missing();
    let mut state = WizardState {
        install_choice_visible,
        game_dir: profile.as_ref().and_then(|p| p.game_dir.clone()),
        game_files_missing: profile
            .as_ref()
            .and_then(|p| p.game_dir.as_deref())
            .map(flows::missing_game_files)
            .map_or(2, |files| files.len()),
        proton_usable: selected_usable(&ctx.paths, &selected),
        missing_tools: missing_tools.clone(),
    };
    let initial_step = if install_choice_visible {
        WizardStep::Install
    } else {
        WizardStep::Game
    };
    let selection = Rc::new(RefCell::new(Selection {
        profile,
        detected,
        selected,
    }));
    view.set_step(initial_step.number());
    view.set_install_choice_visible(install_choice_visible);
    view.set_install_detail(install_detail(&ctx.paths, &env).into());
    view.set_msvc_license_accepted(ctx.prefs.borrow().msvc_license_accepted);
    view.set_include_fsr4(ctx.prefs.borrow().include_fsr4);
    view.set_game_dir(
        state
            .game_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
    );
    view.set_proton_options(string_model(initial_proton_options));
    view.set_proton_details(string_model(initial_proton_details));
    view.set_proton_choice(selected_index);
    view.set_proton_usable(state.proton_usable);
    view.set_missing_tools(string_model(
        missing_tools
            .iter()
            .map(|t| crate::builder::toolchain::display_name(t)),
    ));
    show_install(&view, &missing_tools);
    update_summary(&view, ctx, &selection.borrow());
    update_game_checks(&view, &mut state, None);

    let weak = window.as_weak();
    let ctx = ctx.clone();
    let selection_cb = selection.clone();
    let state_cb = Rc::new(RefCell::new(state));
    let proton_job = Rc::new(RefCell::new(None::<JobId>));
    let build_job = Rc::new(RefCell::new(None::<JobId>));
    let integration_job = Rc::new(RefCell::new(None::<JobId>));

    {
        let weak = weak.clone();
        let state = state_cb.clone();
        view.on_game_dir_edited(move |text| {
            if let Some(window) = weak.upgrade() {
                let view = window.global::<SetupView>();
                update_game_checks(
                    &view,
                    &mut state.borrow_mut(),
                    Some(PathBuf::from(text.as_str())),
                );
            }
        });
    }
    {
        let weak = weak.clone();
        let state = state_cb.clone();
        view.on_choose_game_folder(move || {
            if let Some(path) = rfd::FileDialog::new().pick_folder()
                && let Some(window) = weak.upgrade()
            {
                let view = window.global::<SetupView>();
                view.set_game_dir(path.to_string_lossy().into_owned().into());
                update_game_checks(&view, &mut state.borrow_mut(), Some(path));
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let selection = selection_cb.clone();
        let state = state_cb.clone();
        view.on_import_run_conf(move || {
            let Some(path) = rfd::FileDialog::new().add_filter("run.conf", &["conf"]).pick_file() else { return; };
            let result = std::fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|text| {
                    let report = settings::import_run_conf_report(&ctx.catalog, &text);
                    let game = report.launcher.get("GAME").map(PathBuf::from)
                        .filter(|path| flows::missing_game_files(path).is_empty());
                    let mut profile = ctx.active_profile()?;
                    let dropped = map_import(&mut profile, report, game.clone());
                    ctx.profiles().save(&profile)?;
                    if ctx.prefs.borrow().active_profile.is_none() {
                        ctx.prefs.borrow_mut().active_profile = Some(profile.id.clone());
                        ctx.save_prefs()?;
                    }
                    Ok((profile, game, dropped))
                });
            if let Some(window) = weak.upgrade() {
                let view = window.global::<SetupView>();
                match result {
                    Ok((profile, game, dropped)) => {
                        selection.borrow_mut().profile = Some(profile.clone());
                        selection.borrow_mut().selected = profile.proton.clone();
                        ensure_selected_proton(
                            &mut selection.borrow_mut().detected,
                            &profile.proton,
                        );
                        ctx.show_profile(&profile);
                        if let Some(game) = game {
                            view.set_game_dir(game.to_string_lossy().into_owned().into());
                            update_game_checks(&view, &mut state.borrow_mut(), Some(game));
                        }
                        if dropped == 0 {
                            view.set_notice(crate::i18n::t("Settings imported successfully.").into());
                        } else {
                            view.set_notice(
                                crate::i18n::tf(
                                    "Settings imported. {count} unsupported or unsafe line(s) were skipped.",
                                    &[("count", &dropped.to_string())],
                                )
                                .into(),
                            );
                        }
                        let selection = selection.borrow();
                        let (options, index) = make_proton_options(&selection.detected, &selection.selected);
                        view.set_proton_options(string_model(options));
                        view.set_proton_details(string_model(proton_details(
                            &selection.detected,
                            &ctx.paths,
                        )));
                        view.set_proton_choice(index);
                        view.set_proton_usable(selected_usable(&ctx.paths, &selection.selected));
                        state.borrow_mut().proton_usable = selected_usable(&ctx.paths, &selection.selected);
                        update_summary(&view, &ctx, &selection);
                    }
                    Err(error) => view.set_notice(
                        crate::i18n::tf("Could not import settings: {error}", &[("error", &format!("{error:#}"))]).into(),
                    ),
                }
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let selection = selection_cb.clone();
        let state = state_cb.clone();
        view.on_select_proton(move |index| {
            let mut selected = selection.borrow_mut();
            selected.selected = if index == 0 {
                ProtonChoice::LatestGe
            } else {
                selected
                    .detected
                    .get(index as usize - 1)
                    .map(|p| ProtonChoice::Path {
                        path: p.path.clone(),
                    })
                    .unwrap_or(ProtonChoice::LatestGe)
            };
            let usable = selected_usable(&ctx.paths, &selected.selected);
            state.borrow_mut().proton_usable = usable;
            let selected_proton = selected.selected.clone();
            if let Some(profile) = selected.profile.as_mut() {
                profile.proton = selected_proton;
            }
            if let Some(window) = weak.upgrade() {
                let view = window.global::<SetupView>();
                view.set_proton_choice(index);
                view.set_proton_usable(usable);
                update_summary(&view, &ctx, &selected);
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let selection = selection_cb.clone();
        let state = state_cb.clone();
        view.on_choose_proton_folder(move || {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                if !proton::is_proton(&path) {
                    if let Some(window) = weak.upgrade() { window.global::<SetupView>().set_notice(crate::i18n::t("That folder is not a usable Proton. Choose a folder with executable files/bin/wine.").into()); }
                    return;
                }
                let install = proton::ProtonInstall { name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), path: path.clone(), origin: proton::ProtonOrigin::CompatTool, ge: None };
                let mut selected = selection.borrow_mut();
                if !selected.detected.iter().any(|p| p.path == path) { selected.detected.push(install); }
                selected.selected = ProtonChoice::Path { path };
                state.borrow_mut().proton_usable = true;
                let selected_proton = selected.selected.clone();
                if let Some(profile) = selected.profile.as_mut() { profile.proton = selected_proton; }
                let (options, index) = make_proton_options(&selected.detected, &selected.selected);
                let details = proton_details(&selected.detected, &ctx.paths);
                if let Some(window) = weak.upgrade() {
                    let view = window.global::<SetupView>();
                    view.set_proton_options(string_model(options));
                    view.set_proton_details(string_model(details));
                    view.set_proton_choice(index);
                    view.set_proton_usable(true);
                    view.set_notice(crate::i18n::t("Proton folder selected.").into());
                    update_summary(&view, &ctx, &selected);
                }
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let progress_job = proton_job.clone();
        view.on_download_proton(move || {
            let paths = ctx.paths.clone();
            let sink = ctx.sink.clone();
            let id = ctx
                .jobs
                .spawn(JobKind::ProtonInstall, sink, move |job, sink, cancel| {
                    let release = proton::latest_release(&paths)?;
                    proton::install(&paths, &release, job, sink, cancel)?;
                    sink.send(Event::ProtonsChanged);
                    Ok(Outcome::Done)
                });
            if let Some(id) = id {
                *progress_job.borrow_mut() = Some(id);
                if let Some(window) = weak.upgrade() {
                    let view = window.global::<SetupView>();
                    view.set_proton_downloading(true);
                    view.set_download_progress(0);
                    view.set_notice(crate::i18n::t("Downloading and verifying GE-Proton…").into());
                }
            } else if let Some(window) = weak.upgrade() {
                window
                    .global::<SetupView>()
                    .set_notice(crate::i18n::t("Another job is already running.").into());
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let state = state_cb.clone();
        view.on_check_tools(move || {
            let missing = HostToolchain::from_env().missing();
            if let Some(window) = weak.upgrade() {
                let view = window.global::<SetupView>();
                view.set_missing_tools(string_model(
                    missing
                        .iter()
                        .map(|t| crate::builder::toolchain::display_name(t)),
                ));
                show_install(&view, &missing);
                view.set_notice(if missing.is_empty() {
                    crate::i18n::t("All required build tools are available.").into()
                } else {
                    crate::i18n::t("Some build tools are still missing.").into()
                });
                state.borrow_mut().missing_tools = missing;
            }
            let _ = &ctx;
        });
    }
    {
        let weak = weak.clone();
        let state = state_cb.clone();
        view.on_install_tools(move || {
            let Some(manager) = detected_package_manager() else {
                if let Some(window) = weak.upgrade() {
                    window.global::<SetupView>().set_notice(crate::i18n::t("Automatic dependency installation is not supported on this distribution.").into());
                }
                return;
            };
            let Some(plan) = install_plan(&state.borrow().missing_tools, manager) else {
                if let Some(window) = weak.upgrade() {
                    window.global::<SetupView>().set_notice(crate::i18n::t("Some required tools have no package mapping for this distribution.").into());
                }
                return;
            };
            let pkexec_available = std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join("pkexec").is_file())
            });
            if !pkexec_available {
                if let Some(window) = weak.upgrade() {
                    window.global::<SetupView>().set_notice(crate::i18n::t("PolicyKit (pkexec) is required to request administrator approval.").into());
                }
                return;
            }
            if let Some(window) = weak.upgrade() {
                window.global::<SetupView>().set_busy(true);
                window.global::<SetupView>().set_notice(crate::i18n::t("Requesting administrator approval…").into());
            }
            let weak_done = weak.clone();
            std::thread::spawn(move || {
                let result = plan.run();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = weak_done.upgrade() {
                        let view = window.global::<SetupView>();
                        view.set_busy(false);
                        // The check updates the wizard's own list too, so Continue sees what was installed.
                        view.invoke_check_tools();
                        let missing = view.get_missing_tools().row_count() > 0;
                        use crate::builder::toolchain::Installed;
                        let message = match result {
                            Installed::Done if !missing => "Dependencies installed. Continue to the first build.",
                            Installed::Done => "The package manager finished, but some build tools are still missing.",
                            Installed::Refused => "Administrator approval was cancelled.",
                            Installed::Failed => "The package manager could not install all dependencies.",
                            Installed::NotStarted => "Could not start the privileged package manager.",
                        };
                        view.set_notice(crate::i18n::t(message).into());
                    }
                });
            });
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let selection = selection_cb.clone();
        let state = state_cb.clone();
        view.on_continue(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let view = window.global::<SetupView>();
            let step = WizardStep::from_number(view.get_step());
            if step == WizardStep::Tools {
                // Tools may have been installed outside the launcher since the list was made.
                view.invoke_check_tools();
            }
            if !state.borrow().can_continue(step) {
                view.set_notice(
                    crate::i18n::t(match step {
                        WizardStep::Game => "Choose a game folder with the game's files first.",
                        WizardStep::Proton => "Choose a Proton first.",
                        WizardStep::Tools => {
                            "Some build tools are still missing. Install them, then Continue."
                        }
                        _ => "",
                    })
                    .into(),
                );
                return;
            }
            if matches!(step, WizardStep::Game | WizardStep::Proton)
                && let Err(error) = save_profile_selection(
                    &ctx,
                    &selection.borrow(),
                    view.get_game_dir().to_string().as_str(),
                )
            {
                view.set_notice(
                    crate::i18n::tf(
                        "Could not save your profile: {error}",
                        &[("error", &format!("{error:#}"))],
                    )
                    .into(),
                );
                return;
            }
            let next = match step {
                WizardStep::Install => WizardStep::Game,
                WizardStep::Game => WizardStep::Proton,
                WizardStep::Proton => WizardStep::Tools,
                WizardStep::Tools => WizardStep::Build,
                WizardStep::Build => return,
            };
            view.set_step(next.number());
            view.set_notice(SharedString::default());
            if next == WizardStep::Tools {
                view.invoke_check_tools();
                view.set_notice(SharedString::default());
            }
            if next == WizardStep::Build {
                update_summary(&view, &ctx, &selection.borrow());
            }
        });
    }
    {
        let weak = weak.clone();
        let state = state_cb.clone();
        view.on_back(move || {
            if let Some(window) = weak.upgrade() {
                let view = window.global::<SetupView>();
                let step = WizardStep::from_number(view.get_step());
                let previous = match step {
                    WizardStep::Install => return,
                    WizardStep::Game => {
                        if state.borrow().install_choice_visible {
                            WizardStep::Install
                        } else {
                            return;
                        }
                    }
                    WizardStep::Proton => WizardStep::Game,
                    WizardStep::Tools => WizardStep::Proton,
                    WizardStep::Build => WizardStep::Tools,
                };
                view.set_step(previous.number());
                view.set_notice(SharedString::default());
                if previous == WizardStep::Tools {
                    view.invoke_check_tools();
                    view.set_notice(SharedString::default());
                }
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let progress_job = integration_job.clone();
        view.on_install_appimage(move || {
            let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
                if let Some(window) = weak.upgrade() {
                    window.global::<SetupView>().set_notice(
                        crate::i18n::t(
                            "APPIMAGE is unavailable. Run this launcher from its AppImage file.",
                        )
                        .into(),
                    );
                }
                return;
            };
            // The window runs from a throwaway folder until now; install into the real XDG roots.
            let paths = match crate::paths::current() {
                Ok(paths) => paths,
                Err(error) => {
                    if let Some(window) = weak.upgrade() {
                        window
                            .global::<SetupView>()
                            .set_notice(format!("{error:#}").into());
                    }
                    return;
                }
            };
            let id = ctx
                .jobs
                .spawn(JobKind::LauncherUpdate, ctx.sink.clone(), move |_, _, _| {
                    desktop::install(&paths, &appimage)?;
                    Ok(Outcome::Done)
                });
            if let Some(id) = id {
                *progress_job.borrow_mut() = Some(id);
                if let Some(window) = weak.upgrade() {
                    let view = window.global::<SetupView>();
                    view.set_busy(true);
                    view.set_notice(
                        crate::i18n::t("Installing the desktop entry and copying the AppImage…")
                            .into(),
                    );
                }
            } else if let Some(window) = weak.upgrade() {
                window
                    .global::<SetupView>()
                    .set_notice(crate::i18n::t("Another job is already running.").into());
            }
        });
    }
    {
        let fsr_ctx = ctx.clone();
        let ctx = ctx.clone();
        view.on_msvc_license_changed(move |accepted| {
            ctx.prefs.borrow_mut().msvc_license_accepted = accepted;
            let _ = ctx.save_prefs();
        });
        view.on_read_msvc_license(|| crate::desktop::open_url(crate::builder::MSVC_LICENSE_URL));
        view.on_include_fsr4_changed(move |include| {
            fsr_ctx.prefs.borrow_mut().include_fsr4 = include;
            let _ = fsr_ctx.save_prefs();
        });
    }
    {
        let weak = weak.clone();
        view.on_run_portable(move || {
            let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
                if let Some(window) = weak.upgrade() {
                    window.global::<SetupView>().set_notice(
                        crate::i18n::t(
                            "APPIMAGE is unavailable. Run this launcher from its AppImage file.",
                        )
                        .into(),
                    );
                }
                return;
            };
            // Carry on from the same AppImage, which now finds its portable folder.
            match desktop::make_portable(&appimage).and_then(|()| desktop::relaunch(&appimage)) {
                Ok(()) => {
                    let _ = slint::quit_event_loop();
                }
                Err(error) => {
                    if let Some(window) = weak.upgrade() {
                        window.global::<SetupView>().set_notice(
                            crate::i18n::tf(
                                "Could not enable portable mode: {error}",
                                &[("error", &format!("{error:#}"))],
                            )
                            .into(),
                        );
                    }
                }
            }
        });
    }
    {
        let weak = weak.clone();
        let ctx = ctx.clone();
        let selection = selection_cb.clone();
        let tracked_job = build_job.clone();
        view.on_build(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let view = window.global::<SetupView>();
            let profile = match ctx.active_profile() {
                Ok(profile) => profile,
                Err(error) => {
                    view.set_notice(
                        crate::i18n::tf(
                            "Could not load your profile: {error}",
                            &[("error", &format!("{error:#}"))],
                        )
                        .into(),
                    );
                    return;
                }
            };
            let prefs = ctx.prefs.borrow().clone();
            let options = flows::BuildOptions::from_prefs(&prefs);
            let job = ctx.jobs.spawn(
                JobKind::Build,
                ctx.sink.clone(),
                flows::build_job(
                    ctx.paths.clone(),
                    prefs.upstream,
                    prefs.pin,
                    ctx.catalog.clone(),
                    profile,
                    Box::new(HostToolchain::from_env()),
                    options,
                ),
            );
            if let Some(job) = job {
                *tracked_job.borrow_mut() = Some(job);
                view.set_busy(true);
                view.set_notice(SharedString::default());
                ctx.navigate(Page::Launch);
            } else {
                view.set_notice(crate::i18n::t("Another job is already running.").into());
            }
            let _ = &selection;
        });
    }

    let weak = window.as_weak();
    let state_events = state_cb.clone();
    ui_events::subscribe(move |event| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let view = window.global::<SetupView>();
        match event {
            Event::Progress { job, done, total } if Some(*job) == *proton_job.borrow() => {
                let percent = (*done)
                    .saturating_mul(100)
                    .checked_div(*total)
                    .unwrap_or(0)
                    .min(100) as i32;
                view.set_download_progress(percent);
            }
            Event::Finished { job, outcome } if Some(*job) == *proton_job.borrow() => {
                *proton_job.borrow_mut() = None;
                view.set_proton_downloading(false);
                match outcome {
                    Outcome::Done => {
                        let mut selection = selection_cb.borrow_mut();
                        selection.detected =
                            proton::detect_besides_latest(&ctx.paths, &proton::steam_home()).1;
                        selection.selected = ProtonChoice::LatestGe;
                        if let Some(profile) = selection.profile.as_mut() {
                            profile.proton = ProtonChoice::LatestGe;
                        }
                        let (options, index) =
                            make_proton_options(&selection.detected, &selection.selected);
                        view.set_proton_options(string_model(options));
                        view.set_proton_details(string_model(proton_details(
                            &selection.detected,
                            &ctx.paths,
                        )));
                        view.set_proton_choice(index);
                        view.set_proton_usable(true);
                        state_events.borrow_mut().proton_usable = true;
                        view.set_notice(crate::i18n::t("GE-Proton is ready.").into());
                        update_summary(&view, &ctx, &selection);
                    }
                    Outcome::Failed { message, .. } => {
                        view.set_notice(crate::i18n::t(message).into())
                    }
                    Outcome::Cancelled => {
                        view.set_notice(crate::i18n::t("GE-Proton download was cancelled.").into())
                    }
                }
            }
            Event::Finished { job, outcome } if Some(*job) == *integration_job.borrow() => {
                *integration_job.borrow_mut() = None;
                view.set_busy(false);
                match outcome {
                    Outcome::Done => {
                        // Carry on from the installed copy, which uses the installed data folders.
                        match crate::paths::current()
                            .map(|paths| crate::paths::installed_appimage(&paths))
                            .and_then(|installed| desktop::relaunch(&installed))
                        {
                            Ok(()) => {
                                let _ = slint::quit_event_loop();
                            }
                            Err(error) => view.set_notice(format!("{error:#}").into()),
                        }
                    }
                    Outcome::Failed { message, .. } => {
                        view.set_notice(crate::i18n::t(message).into())
                    }
                    Outcome::Cancelled => {
                        view.set_notice(crate::i18n::t("Installation was cancelled.").into())
                    }
                }
            }
            Event::Finished { job, outcome } if Some(*job) == *build_job.borrow() => {
                *build_job.borrow_mut() = None;
                view.set_busy(false);
                if *outcome == Outcome::Done {
                    ctx.prefs.borrow_mut().set_up = true;
                    if let Err(error) = ctx.save_prefs() {
                        view.set_notice(
                            crate::i18n::tf(
                                "Build succeeded, but setup status could not be saved: {error}",
                                &[("error", &format!("{error:#}"))],
                            )
                            .into(),
                        );
                    }
                } else if let Outcome::Failed { message, .. } = outcome {
                    view.set_notice(crate::i18n::t(message).into());
                    ctx.navigate(Page::Setup);
                } else {
                    view.set_notice(crate::i18n::t("The build was cancelled.").into());
                    ctx.navigate(Page::Setup);
                }
            }
            _ => {}
        }
    });
}

/// Step 1's line when the install question is skipped.
fn install_detail(
    paths: &crate::paths::Paths,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> String {
    use crate::paths::InstallMode;
    match paths.mode {
        InstallMode::Portable => crate::i18n::t("Portable: kept beside the AppImage"),
        InstallMode::Choosing => String::new(),
        InstallMode::Development => crate::i18n::t("Not needed (not an AppImage)"),
        InstallMode::Installed if env("APPIMAGE").is_some() => crate::i18n::t("Installed"),
        InstallMode::Installed => crate::i18n::t("Not needed (not an AppImage)"),
    }
}

fn make_proton_options(
    detected: &[proton::ProtonInstall],
    selected: &ProtonChoice,
) -> (Vec<String>, i32) {
    let mut options = vec![crate::i18n::t("Latest GE-Proton")];
    options.extend(proton_options(detected));
    let index = match selected {
        ProtonChoice::LatestGe => 0,
        ProtonChoice::Path { path } => detected
            .iter()
            .position(|p| &p.path == path)
            .map_or(0, |i| i as i32 + 1),
    };
    (options, index)
}

fn proton_details(detected: &[proton::ProtonInstall], paths: &crate::paths::Paths) -> Vec<String> {
    let latest = proton::latest_ge_detail(proton::newest_ge_here(paths).as_ref());
    let mut details = vec![latest];
    details.extend(detected.iter().map(|install| match install.origin {
        proton::ProtonOrigin::Managed => {
            let version = install
                .ge
                .map_or_else(String::new, |version| version.name());
            if version.is_empty() {
                crate::i18n::t("Downloaded by the launcher")
            } else {
                crate::i18n::tf(
                    "{version} · Downloaded by the launcher",
                    &[("version", &version)],
                )
            }
        }
        proton::ProtonOrigin::CompatTool => install.ge.map_or_else(
            || crate::i18n::t("Steam compatibility tool"),
            |version| {
                crate::i18n::tf(
                    "{version} · Steam compatibility tool",
                    &[("version", &version.name())],
                )
            },
        ),
        proton::ProtonOrigin::SteamApp => install.ge.map_or_else(
            || crate::i18n::t("Steam Proton"),
            |version| crate::i18n::tf("{version} · Steam", &[("version", &version.name())]),
        ),
    }));
    details
}

fn proton_options(detected: &[proton::ProtonInstall]) -> Vec<String> {
    detected.iter().map(|item| item.name.clone()).collect()
}

fn ensure_selected_proton(detected: &mut Vec<proton::ProtonInstall>, choice: &ProtonChoice) {
    let ProtonChoice::Path { path } = choice else {
        return;
    };
    if !proton::is_proton(path) || detected.iter().any(|item| &item.path == path) {
        return;
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ge = std::fs::read_to_string(path.join("version"))
        .ok()
        .and_then(|text| proton::GeVersion::parse(&text))
        .or_else(|| proton::GeVersion::parse(&name));
    detected.push(proton::ProtonInstall {
        name,
        path: path.clone(),
        origin: proton::ProtonOrigin::CompatTool,
        ge,
    });
}

fn string_model<T: IntoIterator<Item = String>>(values: T) -> ModelRc<SharedString> {
    ModelRc::from(Rc::new(VecModel::from(
        values
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    )))
}

fn selected_usable(paths: &crate::paths::Paths, choice: &ProtonChoice) -> bool {
    match choice {
        ProtonChoice::LatestGe => proton::newest_ge_here(paths).is_some(),
        ProtonChoice::Path { path } => proton::is_proton(path),
    }
}

fn summary_path(path: &std::path::Path) -> String {
    let displayed = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|home| {
            path.strip_prefix(&home)
                .ok()
                .map(|relative| format!("~/{}", relative.display()))
        })
        .unwrap_or_else(|| path.display().to_string());
    let chars = displayed.chars().collect::<Vec<_>>();
    if chars.len() <= 48 {
        displayed
    } else {
        chars[..23]
            .iter()
            .copied()
            .chain(std::iter::once('~'))
            .chain(chars[chars.len() - 24..].iter().copied())
            .collect()
    }
}

fn update_summary(view: &SetupView, ctx: &AppContext, selection: &Selection) {
    let game = selection
        .profile
        .as_ref()
        .and_then(|p| p.game_dir.as_ref())
        .map(|p| summary_path(p))
        .or_else(|| {
            let text = view.get_game_dir().to_string();
            (!text.is_empty()).then(|| summary_path(std::path::Path::new(&text)))
        })
        .unwrap_or_else(|| crate::i18n::t("Not selected"));
    let proton = match &selection.selected {
        ProtonChoice::LatestGe => proton::newest_ge_here(&ctx.paths)
            .map(|p| p.name)
            .unwrap_or_else(|| crate::i18n::t("Latest GE-Proton (download required)")),
        ProtonChoice::Path { path } => summary_path(path),
    };
    let prefs = ctx.prefs.borrow();
    let pin = prefs.pin.as_deref().map_or_else(String::new, |pin| {
        crate::i18n::tf(" · pinned {pin}", &[("pin", pin)])
    });
    let source = crate::i18n::tf(
        "{repo} · {branch}{pin}",
        &[
            ("repo", &prefs.upstream.url),
            ("branch", &prefs.upstream.branch),
            ("pin", &pin),
        ],
    );
    view.set_game_summary(game.into());
    view.set_proton_summary(proton.into());
    view.set_source_summary(source.into());
}

fn update_game_checks(view: &SetupView, state: &mut WizardState, path: Option<PathBuf>) {
    if let Some(path) = path {
        state.game_dir = Some(path);
    } else {
        let text = view.get_game_dir().to_string();
        state.game_dir = (!text.trim().is_empty()).then(|| PathBuf::from(text));
    }
    let missing = state
        .game_dir
        .as_deref()
        .map(flows::missing_game_files)
        .unwrap_or_else(|| flows::GAME_FILES.to_vec());
    state.game_files_missing = missing.len();
    view.set_exe_found(!missing.contains(&"game_scarlett_master.exe"));
    view.set_shaders_found(!missing.contains(&"shaders.rpf"));
}

fn save_profile_selection(
    ctx: &AppContext,
    selection: &Selection,
    game_dir: &str,
) -> anyhow::Result<()> {
    let mut profile = ctx.active_profile()?;
    profile.game_dir = Some(PathBuf::from(game_dir));
    profile.proton = selection.selected.clone();
    ctx.profiles().save(&profile)?;
    if ctx.prefs.borrow().active_profile.is_none() {
        ctx.prefs.borrow_mut().active_profile = Some(profile.id.clone());
        ctx.save_prefs()?;
    }
    ctx.show_profile(&profile);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{Profile, ProfileId};

    #[test]
    fn continuation_requires_each_step_to_be_ready() {
        let mut state = WizardState {
            game_files_missing: 2,
            ..WizardState::default()
        };
        assert!(state.can_continue(WizardStep::Install));
        assert!(!state.can_continue(WizardStep::Game));
        state.game_dir = Some(PathBuf::from("/tmp/dump"));
        assert!(!state.can_continue(WizardStep::Game));
        state.game_files_missing = 0;
        assert!(state.can_continue(WizardStep::Game));
        assert!(!state.can_continue(WizardStep::Proton));
        state.proton_usable = true;
        assert!(state.can_continue(WizardStep::Proton));
        state.missing_tools.push("ninja".into());
        assert!(!state.can_continue(WizardStep::Tools));
        state.missing_tools.clear();
        assert!(state.can_continue(WizardStep::Tools));
    }

    #[test]
    fn import_mapping_applies_profile_settings_and_only_valid_launcher_paths() {
        let catalog = settings::Catalog::builtin().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let wine = tmp.path().join("valid/files/bin/wine");
        std::fs::create_dir_all(wine.parent().unwrap()).unwrap();
        std::fs::write(&wine, "wine").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&wine, std::fs::Permissions::from_mode(0o755)).unwrap();
        let report = settings::import_run_conf_report(
            &catalog,
            &format!(
                "MUTE='1'\nPROTON='{}'\nGAME='/wrong'\n",
                tmp.path().join("valid").display()
            ),
        );
        let mut profile = Profile::new(ProfileId::default_id(), "Player");
        let dropped = map_import(&mut profile, report, Some(tmp.path().join("dump")));
        assert_eq!(dropped, 0);
        assert_eq!(profile.settings.curated.get("MUTE"), Some(&"1".into()));
        assert_eq!(profile.game_dir, Some(tmp.path().join("dump")));
        assert_eq!(
            profile.proton,
            ProtonChoice::Path {
                path: tmp.path().join("valid")
            }
        );
    }
}
