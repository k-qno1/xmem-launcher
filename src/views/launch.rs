//! Progress page and event reducer for build, shader and play jobs.
use std::rc::Rc;

use launcher_ui::{AppWindow, LaunchView, Page, ProgressStep, Shell};
use slint::ComponentHandle;

use crate::app::AppContext;
use crate::builder::Step;
use crate::events::{Event, JobKind, Outcome, Problem};
use crate::jobs::JobId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProgressKind {
    Build,
    Shaders,
    Play,
}

#[derive(Debug, Clone)]
struct StepState {
    step: Step,
    state: i32,
    done: u64,
    total: u64,
}

/// Plain Rust model so event ordering and progress calculations can be tested without Slint.
#[derive(Debug, Clone, Default)]
pub struct ProgressModel {
    job: Option<JobId>,
    kind: Option<ProgressKind>,
    steps: Vec<StepState>,
    output: Vec<String>,
    pub title: String,
    pub subline: String,
    pub error: String,
    pub running: bool,
    pub failed: bool,
    pub progress: f32,
    /// Set when the build stopped at xwin's licence question: the licence's address, for Read and Accept.
    pub license_url: String,
    pub missing_tools: Vec<String>,
    /// How to install `missing_tools` here (worked out once, when the problem arrives); `None` when the launcher
    /// does not know this system's package manager.
    pub install_plan: Option<crate::builder::toolchain::InstallPlan>,
    /// The package manager is running for `install_plan`.
    pub installing: bool,
    /// The player has looked at the failure (Back to Home), so the header stops pointing at it.
    pub failure_seen: bool,
}

/// xwin's question when it has no answer: `Do you accept the license at <url> (yes | no)?`.
fn licence_question(lines: &[String]) -> Option<String> {
    lines.iter().find_map(|line| {
        let rest = line.split("Do you accept the license at ").nth(1)?;
        let url = rest.split_whitespace().next()?;
        url.starts_with("https://").then(|| url.to_string())
    })
}
impl ProgressModel {
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::Started { job, kind } => {
                let kind = match kind {
                    JobKind::Build => ProgressKind::Build,
                    JobKind::Shaders => ProgressKind::Shaders,
                    JobKind::Play => ProgressKind::Play,
                    _ => return,
                };
                self.job = Some(*job);
                self.kind = Some(kind);
                self.running = true;
                self.failed = false;
                self.error.clear();
                self.output.clear();
                self.license_url.clear();
                self.missing_tools.clear();
                self.install_plan = None;
                self.installing = false;
                self.failure_seen = false;
                self.title = match kind {
                    ProgressKind::Build => "Building".into(),
                    ProgressKind::Shaders => "Preparing shaders".into(),
                    ProgressKind::Play => "Starting the game".into(),
                };
                self.subline = match kind {
                    ProgressKind::Build => {
                        "The current build remains available until this one is complete.".into()
                    }
                    ProgressKind::Shaders => {
                        "Shader preparation can take several minutes and resumes if stopped.".into()
                    }
                    ProgressKind::Play => "Starting with your active profile.".into(),
                };
                self.steps = match kind {
                    ProgressKind::Build => [
                        Step::Prerequisites,
                        Step::Source,
                        Step::Sdk,
                        Step::Dlls,
                        Step::Mesa,
                        Step::Vkd3d,
                        Step::Prefix,
                        Step::Victory,
                        Step::Shaders,
                    ]
                    .into_iter()
                    .map(|step| StepState {
                        step,
                        state: 0,
                        done: 0,
                        total: 0,
                    })
                    .collect(),
                    // Play prepares shaders (the first time: several minutes), then starts the game.
                    ProgressKind::Shaders => vec![Step::Shaders]
                        .into_iter()
                        .map(|step| StepState {
                            step,
                            state: 0,
                            done: 0,
                            total: 0,
                        })
                        .collect(),
                    ProgressKind::Play => vec![Step::Shaders, Step::Play]
                        .into_iter()
                        .map(|step| StepState {
                            step,
                            state: 0,
                            done: 0,
                            total: 0,
                        })
                        .collect(),
                };
                self.progress = 0.0;
            }
            Event::Step { job, step } if self.job == Some(*job) => {
                if *step == Step::Fsr4 && !self.steps.iter().any(|s| s.step == Step::Fsr4) {
                    let index = self
                        .steps
                        .iter()
                        .position(|s| s.step == Step::Shaders)
                        .unwrap_or(self.steps.len());
                    self.steps.insert(
                        index,
                        StepState {
                            step: Step::Fsr4,
                            state: 0,
                            done: 0,
                            total: 0,
                        },
                    );
                }
                if *step == Step::Prerequisites
                    && let Some(source) = self
                        .steps
                        .iter_mut()
                        .find(|s| s.step == Step::Source && s.state == 1)
                {
                    source.state = 2;
                }
                if let Some(index) = self.steps.iter().position(|s| s.step == *step) {
                    for previous in self.steps.iter_mut().take(index) {
                        previous.state = 2;
                    }
                    for pending in self.steps.iter_mut().skip(index + 1) {
                        if pending.state == 1 {
                            pending.state = 0;
                        }
                    }
                    self.steps[index].state = 1;
                    if self.kind == Some(ProgressKind::Play) {
                        self.subline = match step {
                            Step::Shaders => "The first Play prepares every shader: several minutes and about 6 GiB. If you stop, the next Play goes on from there.".into(),
                            Step::Play => "The game is running. Stop ends it.".into(),
                            _ => self.subline.clone(),
                        };
                    }
                    self.title = match step {
                        Step::Mesa => "Building Mesa".into(),
                        Step::Vkd3d => "Building vkd3d-proton".into(),
                        Step::Sdk => "Building Windows SDK".into(),
                        Step::Dlls => "Building DXC, DXVK and d3dcompiler".into(),
                        Step::Prefix => "Preparing Proton prefix".into(),
                        Step::Victory => "Building VIctory".into(),
                        Step::Fsr4 => "Building FSR 4".into(),
                        Step::Prerequisites => "Checking build tools".into(),
                        Step::Source => "Updating source".into(),
                        Step::Shaders => "Preparing shaders".into(),
                        Step::Play => "Playing".into(),
                        Step::Wineserver => "Building wineserver".into(),
                    };
                }
            }
            Event::Progress { job, done, total } if self.job == Some(*job) => {
                if let Some(active) = self.steps.iter_mut().find(|s| s.state == 1) {
                    active.done = *done;
                    active.total = *total;
                }
            }
            Event::Line { job, text } if self.job == Some(*job) => {
                self.output.push(text.clone());
                if self.output.len() > 200 {
                    self.output.remove(0);
                }
            }
            Event::Problem {
                job,
                problem: Problem::MissingTools { tools, .. },
            } if self.job == Some(*job) => {
                self.missing_tools = tools.clone();
                self.install_plan = crate::builder::toolchain::detected_package_manager()
                    .and_then(|manager| crate::builder::toolchain::install_plan(tools, manager));
            }
            Event::Finished { job, outcome } if self.job == Some(*job) => {
                self.running = false;
                match outcome {
                    Outcome::Done => {
                        for s in &mut self.steps {
                            if s.state == 1 {
                                s.state = 2;
                            }
                        }
                    }
                    Outcome::Cancelled => self.error = "Cancelled".into(),
                    Outcome::Failed { message, tail } => {
                        self.failed = true;
                        self.error = message.clone();
                        let mesa_failed = self
                            .steps
                            .iter()
                            .any(|s| s.step == Step::Mesa && s.state == 1);
                        self.title = match self.kind {
                            _ if mesa_failed => "Mesa could not be built".into(),
                            Some(ProgressKind::Play) => "The game stopped with an error".into(),
                            Some(ProgressKind::Shaders) => "Shaders could not be prepared".into(),
                            _ => "Build failed".into(),
                        };
                        if mesa_failed {
                            self.subline = "The previous build is still available.".into();
                            if message
                                == "Mesa could not be built. The previous build is still available."
                            {
                                self.error.clear();
                            }
                        } else {
                            self.subline.clear();
                        }
                        if let Some(active) = self.steps.iter_mut().find(|s| s.state == 1) {
                            active.state = 3;
                        }
                        self.output.extend(tail.iter().cloned());
                        if self.output.len() > 200 {
                            self.output.drain(..self.output.len() - 200);
                        }
                        if let Some(url) = licence_question(&self.output) {
                            self.license_url = url;
                            self.title = "Accept the Windows SDK licence".into();
                            self.subline = "The build downloads Microsoft's Windows SDK, which needs you to accept its licence first.".into();
                            self.error.clear();
                        }
                    }
                }
            }
            _ => {}
        }
        let n = self.steps.len().max(1) as f32;
        let completed = self.steps.iter().filter(|s| s.state == 2).count() as f32;
        let active = self
            .steps
            .iter()
            .find(|s| s.state == 1)
            .map(|s| {
                if s.total == 0 {
                    0.0
                } else {
                    (s.done as f32 / s.total as f32).clamp(0.0, 1.0)
                }
            })
            .unwrap_or(0.0);
        self.progress = ((completed + active) / n).clamp(0.0, 1.0);
    }

    fn rows(&self) -> Vec<ProgressStep> {
        self.steps
            .iter()
            .map(|s| ProgressStep {
                label: crate::i18n::t(match s.step {
                    Step::Prerequisites => "Build tools",
                    Step::Source => "Source",
                    Step::Sdk => "Windows SDK",
                    Step::Dlls => "DXC, DXVK, d3dcompiler",
                    Step::Mesa => "Mesa (RADV)",
                    Step::Vkd3d => "vkd3d-proton",
                    Step::Prefix => "Proton prefix",
                    Step::Victory => "VIctory",
                    Step::Fsr4 => "FSR 4",
                    Step::Shaders => "Shaders",
                    Step::Play => "Start game",
                    Step::Wineserver => "Wineserver",
                })
                .into(),
                state: s.state,
                done: s.done as i32,
                total: s.total as i32,
                note: if s.step == Step::Shaders && self.kind == Some(ProgressKind::Build) {
                    crate::i18n::t("on first Play").into()
                } else {
                    String::new().into()
                },
            })
            .collect()
    }
    fn output(&self) -> String {
        self.output.join("\n")
    }

    /// The header button's text: the running job and how far it is, or the failure until it has been seen.
    fn header_label(&self) -> String {
        let percent = format!("{}", (self.progress * 100.0).round() as i32);
        if self.running {
            match self.kind {
                Some(ProgressKind::Build) => {
                    crate::i18n::tf("Building · {percent}%", &[("percent", &percent)])
                }
                Some(ProgressKind::Shaders) => {
                    crate::i18n::tf("Preparing shaders · {percent}%", &[("percent", &percent)])
                }
                Some(ProgressKind::Play) => crate::i18n::t("Playing"),
                None => String::new(),
            }
        } else if self.failed && !self.failure_seen {
            match self.kind {
                Some(ProgressKind::Build) => crate::i18n::t("Build failed"),
                _ => crate::i18n::t(&self.title),
            }
        } else {
            String::new()
        }
    }
}

fn render(window: &AppWindow, model: &ProgressModel) {
    let ui = window.global::<LaunchView>();
    ui.set_title(crate::i18n::t(&model.title).into());
    ui.set_subline(crate::i18n::t(&model.subline).into());
    ui.set_error(crate::i18n::t(&model.error).into());
    ui.set_running(model.running);
    ui.set_failed(model.failed);
    ui.set_progress(model.progress);
    ui.set_steps(slint::ModelRc::new(slint::VecModel::from(model.rows())));
    ui.set_output(model.output().into());
    ui.set_license_url(model.license_url.clone().into());
    ui.set_install_tools_visible(model.install_plan.is_some());
    ui.set_installing(model.installing);
    ui.set_install_command(
        model
            .install_plan
            .as_ref()
            .map(|p| p.command())
            .unwrap_or_default()
            .into(),
    );
    let shell = window.global::<Shell>();
    shell.set_job_label(model.header_label().into());
    shell.set_job_progress(model.progress);
    shell.set_job_failed(!model.running && model.failed);
}

/// Feeds a deterministic build snapshot from recorded upstream output into the progress view.
pub fn screenshot_demo(window: &AppWindow, demo: &str) -> anyhow::Result<()> {
    let model = demo_model(demo)?;
    render(window, &model);
    Ok(())
}

fn demo_model(demo: &str) -> anyhow::Result<ProgressModel> {
    anyhow::ensure!(
        demo == "build" || demo == "failed",
        "unknown progress demo {demo}"
    );
    let job = JobId(u64::MAX);
    let mut model = ProgressModel::default();
    model.apply(&Event::Started {
        job,
        kind: JobKind::Build,
    });
    let mut step = |step| model.apply(&Event::Step { job, step });
    step(Step::Prerequisites);
    step(Step::Source);
    step(Step::Sdk);
    step(Step::Dlls);
    step(Step::Mesa);
    let output = if demo == "failed" {
        include_str!("../../tests/fixtures/setup-mesa-failed.txt")
    } else {
        include_str!("../../tests/fixtures/setup-ok.txt")
    };
    for line in output.lines() {
        model.apply(&Event::Line {
            job,
            text: line.to_owned(),
        });
    }
    if demo == "failed" {
        model.apply(&Event::Finished {
            job,
            outcome: Outcome::Failed {
                message: "Mesa could not be built. The previous build is still available.".into(),
                tail: Vec::new(),
            },
        });
    } else {
        model.apply(&Event::Line {
            job,
            text:
                "[812/1204] Compiling C object src/amd/vulkan/libvulkan_radeon.so.p/radv_device.c.o"
                    .into(),
        });
        model.apply(&Event::Progress {
            job,
            done: 812,
            total: 1204,
        });
    }
    Ok(model)
}

#[cfg(test)]
mod demo_tests {
    use super::demo_model;

    #[test]
    fn demo_sequences_show_running_and_failed_build_states_from_fixtures() {
        let running = demo_model("build").unwrap();
        assert!(running.running);
        assert!(!running.failed);
        assert!(running.output().contains("building mesa"));
        assert!(running.output().contains("[812/1204]"));
        assert_eq!(running.output().matches("[812/1204]").count(), 1);
        assert!(running.progress > 0.0);

        let failed = demo_model("failed").unwrap();
        assert!(!failed.running);
        assert!(failed.failed);
        assert_eq!(failed.title, "Mesa could not be built");
        assert!(failed.output().contains("FAILED:"));
        assert_eq!(failed.output().matches("FAILED:").count(), 1);
        assert!(failed.output().contains("ninja: build stopped"));
        assert!(!failed.output().contains("[1/3]"));
        assert_eq!(failed.subline, "The previous build is still available.");
        assert!(failed.error.is_empty());
    }
}
/// Play reached the game (warm's summary) and the player wants the launcher closed then.
fn closes_launcher(model: &ProgressModel, event: &Event, close_on_play: bool) -> bool {
    close_on_play
        && model.kind == Some(ProgressKind::Play)
        && matches!(event, Event::Step { job, step: Step::Play } if model.job == Some(*job))
}

/// How often the progress page redraws while output streams in.
const REPAINT: std::time::Duration = std::time::Duration::from_millis(100);

thread_local! {
    /// The progress page's model, for work that finishes on another thread and reports back on the UI thread.
    static PAGE: std::cell::RefCell<Option<Rc<std::cell::RefCell<ProgressModel>>>> =
        const { std::cell::RefCell::new(None) };
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    let model = Rc::new(std::cell::RefCell::new(ProgressModel::default()));
    PAGE.with(|page| *page.borrow_mut() = Some(model.clone()));
    render(window, &model.borrow());
    let jobs = ctx.jobs.clone();
    window.global::<LaunchView>().on_stop(move || {
        if let Some((id, kind)) = jobs.running().last().copied()
            && matches!(kind, JobKind::Build | JobKind::Shaders | JobKind::Play)
        {
            jobs.cancel(id);
        }
    });
    let weak = window.as_weak();
    let accept_ctx = ctx.clone();
    window.global::<LaunchView>().on_accept_license(move || {
        accept_ctx.prefs.borrow_mut().msvc_license_accepted = true;
        let _ = accept_ctx.save_prefs();
        if let Some(w) = weak.upgrade() {
            crate::views::home::start_build(&w, &accept_ctx);
        }
    });
    {
        let weak = window.as_weak();
        let model = model.clone();
        let paths = ctx.paths.clone();
        window.global::<LaunchView>().on_install_tools(move || {
            let Some(plan) = model.borrow().install_plan.clone() else {
                return;
            };
            if model.borrow().installing {
                return;
            }
            let pkexec = std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join("pkexec").is_file())
            });
            if !pkexec {
                model.borrow_mut().error = crate::i18n::t(
                    "PolicyKit (pkexec) is required to request administrator approval.",
                );
                if let Some(w) = weak.upgrade() {
                    render(&w, &model.borrow());
                }
                return;
            }
            {
                let mut m = model.borrow_mut();
                m.installing = true;
                m.error = crate::i18n::t("Requesting administrator approval…");
            }
            if let Some(w) = weak.upgrade() {
                render(&w, &model.borrow());
            }
            let weak_done = weak.clone();
            let paths_done = paths.clone();
            std::thread::spawn(move || {
                let result = plan.run();
                let _ = slint::invoke_from_event_loop(move || {
                    // Back on the UI thread: the progress page's model is kept there (`PAGE`).
                    let Some(model_done) = PAGE.with(|page| page.borrow().clone()) else {
                        return;
                    };
                    model_done.borrow_mut().installing = false;
                    if let Some(w) = weak_done.upgrade() {
                        let ui = w.global::<LaunchView>();
                        use crate::builder::toolchain::Installed;
                        let (message, installed) = match result {
                            Installed::Done => match crate::storage::clean_mesa_build_dir(&paths_done) {
                                Ok(()) => (
                                    "Dependencies installed. Go back home and retry the build.",
                                    true,
                                ),
                                Err(_) => (
                                    "Dependencies installed, but Mesa's build directory could not be cleared. Check the launcher log before retrying.",
                                    false,
                                ),
                            },
                            Installed::Refused => ("Administrator approval was cancelled.", false),
                            Installed::Failed => (
                                "The package manager could not install all dependencies.",
                                false,
                            ),
                            Installed::NotStarted => {
                                ("Could not start the privileged package manager.", false)
                            }
                        };
                        {
                            let mut m = model_done.borrow_mut();
                            m.error = crate::i18n::t(message);
                            if installed {
                                m.install_plan = None;
                            }
                        }
                        render(&w, &model_done.borrow());
                        let _ = ui;
                    }
                });
            });
        });
    }
    window.global::<LaunchView>().on_read_license(|url| {
        crate::desktop::open_url(&url);
    });
    let weak = window.as_weak();
    let seen = model.clone();
    window.global::<LaunchView>().on_back_home(move || {
        if let Some(w) = weak.upgrade() {
            seen.borrow_mut().failure_seen = true;
            render(&w, &seen.borrow());
            w.global::<Shell>().set_page(Page::Home);
        }
    });
    let weak = window.as_weak();
    let current = model.clone();
    let close_ctx = ctx.clone();
    let repaint = Rc::new(slint::Timer::default());
    crate::ui_events::subscribe(move |event| {
        let relevant = match event {
            Event::Started { kind, .. } => {
                matches!(kind, JobKind::Build | JobKind::Shaders | JobKind::Play)
            }
            Event::Step { .. }
            | Event::Progress { .. }
            | Event::Line { .. }
            | Event::Problem { .. }
            | Event::Finished { .. } => true,
            _ => false,
        };
        if !relevant {
            return;
        }
        let matching_finished = match event {
            Event::Finished { job, .. } => current.borrow().job == Some(*job),
            _ => false,
        };
        current.borrow_mut().apply(event);
        if let Some(w) = weak.upgrade() {
            if closes_launcher(
                &current.borrow(),
                event,
                close_ctx.prefs.borrow().close_on_play,
            ) {
                // The game writes its own log and runs in a process group of its own: it outlives the launcher.
                let _ = w.hide();
                let _ = slint::quit_event_loop();
                return;
            }
            // Output lines and progress come in bursts (thousands a second while shaders are prepared): they only
            // mark the page stale, and a timer draws it at most every REPAINT. Everything else draws at once.
            if matches!(event, Event::Line { .. } | Event::Progress { .. }) {
                if !repaint.running() {
                    let weak = weak.clone();
                    let model = current.clone();
                    repaint.start(slint::TimerMode::SingleShot, REPAINT, move || {
                        if let Some(w) = weak.upgrade() {
                            render(&w, &model.borrow());
                        }
                    });
                }
                return;
            }
            repaint.stop();
            render(&w, &current.borrow());
            if matching_finished && let Event::Finished { outcome, .. } = event {
                match outcome {
                    Outcome::Done | Outcome::Cancelled => w.global::<Shell>().set_page(Page::Home),
                    Outcome::Failed { .. } => w.global::<Shell>().set_page(Page::Launch),
                }
            }
        }
    });
}

#[cfg(test)]
fn relative_time(unix: i64, now: i64) -> String {
    let seconds = now.saturating_sub(unix).max(0);
    if seconds < 60 {
        "just now".into()
    } else if seconds < 3600 {
        format!("{} minutes ago", seconds / 60)
    } else if seconds < 86_400 {
        format!(
            "{} hour{} ago",
            seconds / 3600,
            if seconds / 3600 == 1 { "" } else { "s" }
        )
    } else if seconds < 2_592_000 {
        format!("{} days ago", seconds / 86_400)
    } else {
        format!("{} months ago", seconds / 2_592_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn start(kind: JobKind) -> Event {
        Event::Started {
            job: JobId(1),
            kind,
        }
    }
    #[test]
    fn play_shows_shader_preparation_then_the_game_once() {
        let job = JobId(9);
        let mut model = ProgressModel::default();
        model.apply(&Event::Started {
            job,
            kind: JobKind::Play,
        });
        let labels: Vec<String> = model.rows().iter().map(|r| r.label.to_string()).collect();
        assert_eq!(labels, ["Shaders", "Start game"]);
        model.apply(&Event::Step {
            job,
            step: Step::Shaders,
        });
        model.apply(&Event::Progress {
            job,
            done: 1367,
            total: 2743,
        });
        assert_eq!(model.title, "Preparing shaders");
        assert_eq!((model.steps[0].done, model.steps[0].total), (1367, 2743));
        model.apply(&Event::Step {
            job,
            step: Step::Play,
        });
        assert_eq!(model.title, "Playing");
        assert_eq!((model.steps[0].state, model.steps[1].state), (2, 1));
    }

    #[test]
    fn the_launcher_closes_when_the_game_starts_only_if_asked() {
        let job = JobId(11);
        let mut model = ProgressModel::default();
        let shaders = Event::Step {
            job,
            step: Step::Shaders,
        };
        let game = Event::Step {
            job,
            step: Step::Play,
        };
        model.apply(&Event::Started {
            job,
            kind: JobKind::Play,
        });
        assert!(!closes_launcher(&model, &shaders, true));
        assert!(closes_launcher(&model, &game, true));
        assert!(!closes_launcher(&model, &game, false));
        let other = Event::Step {
            job: JobId(12),
            step: Step::Play,
        };
        assert!(!closes_launcher(&model, &other, true));
        let mut build = ProgressModel::default();
        build.apply(&Event::Started {
            job,
            kind: JobKind::Build,
        });
        assert!(!closes_launcher(&build, &game, true));
    }

    #[test]
    fn the_header_shows_a_running_build_and_a_failure_until_it_is_seen() {
        let mut model = ProgressModel::default();
        assert_eq!(model.header_label(), "");
        model.apply(&Event::Started {
            job: JobId(7),
            kind: JobKind::Build,
        });
        model.progress = 0.34;
        model.running = true;
        assert_eq!(model.header_label(), "Building · 34%");
        model.running = false;
        model.failed = true;
        assert_eq!(model.header_label(), "Build failed");
        model.failure_seen = true;
        assert_eq!(model.header_label(), "");
    }

    #[test]
    fn a_licence_stop_asks_the_player_instead_of_showing_an_error() {
        let lines = vec![
            "fetching the windows sdk".to_string(),
            "Do you accept the license at https://go.microsoft.com/fwlink/?LinkId=2086102 (yes | no)?".to_string(),
            "Error: unknown response to license request".to_string(),
        ];
        assert_eq!(
            licence_question(&lines).as_deref(),
            Some("https://go.microsoft.com/fwlink/?LinkId=2086102")
        );
        assert_eq!(licence_question(&lines[..1]), None);
    }

    #[test]
    fn build_progress_tracks_steps_fraction_output_and_completion() {
        let mut m = ProgressModel::default();
        m.apply(&start(JobKind::Build));
        assert!(m.running);
        assert_eq!(m.steps.len(), 9);
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Prerequisites,
        });
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Source,
        });
        assert_eq!(m.steps[0].state, 2);
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Sdk,
        });
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Dlls,
        });
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Mesa,
        });
        m.apply(&Event::Progress {
            job: JobId(1),
            done: 3,
            total: 4,
        });
        assert_eq!(m.steps[4].state, 1);
        assert!((m.progress - 4.75 / 9.0).abs() < 0.001);
        for i in 0..205 {
            m.apply(&Event::Line {
                job: JobId(1),
                text: i.to_string(),
            });
        }
        assert_eq!(m.output.len(), 200);
        assert_eq!(m.output.first().unwrap(), "5");
        m.apply(&Event::Finished {
            job: JobId(1),
            outcome: Outcome::Done,
        });
        assert!(!m.running);
        assert_eq!(m.steps[4].state, 2);
    }
    #[test]
    fn fsr4_step_is_added_only_when_reported() {
        let mut m = ProgressModel::default();
        m.apply(&start(JobKind::Build));
        assert!(!m.steps.iter().any(|step| step.step == Step::Fsr4));
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Fsr4,
        });
        assert_eq!(m.steps.len(), 10);
        assert_eq!(m.steps[8].step, Step::Fsr4);
        assert_eq!(m.steps[9].step, Step::Shaders);
    }
    #[test]
    fn shader_play_and_failure_are_reduced_and_stale_jobs_ignored() {
        let mut m = ProgressModel::default();
        m.apply(&start(JobKind::Shaders));
        m.apply(&Event::Step {
            job: JobId(2),
            step: Step::Shaders,
        });
        assert_eq!(m.steps[0].state, 0);
        m.apply(&Event::Step {
            job: JobId(1),
            step: Step::Shaders,
        });
        assert_eq!(m.title, "Preparing shaders");
        m.apply(&Event::Finished {
            job: JobId(1),
            outcome: Outcome::Failed {
                message: "bad".into(),
                tail: vec!["last".into()],
            },
        });
        assert!(m.failed);
        assert_eq!(m.error, "bad");
        assert!(m.output().contains("last"));
    }
    #[test]
    fn relative_time_uses_readable_units_and_clamps_future_dates() {
        assert_eq!(relative_time(100, 120), "just now");
        assert_eq!(relative_time(0, 3600), "1 hour ago");
        assert_eq!(relative_time(0, 172800), "2 days ago");
        assert_eq!(relative_time(120, 100), "just now");
    }
}
