//! What Update, the first build, Play and Prepare shaders do, as job bodies. Views start them with
//! `ctx.jobs.spawn(kind, sink, flows::…(…))`; the closures own copies of what they need, so they run on job threads.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::builder::toolchain::Toolchain;
use crate::builder::{self, BuildRequest, Step};
use crate::events::{Event, EventSink, Outcome};
use crate::jobs::{CancelToken, JobId};
use crate::paths::Paths;
use crate::play::{self, RunMode};
use crate::prefs::Upstream;
use crate::profiles::{Profile, ProfileStore, ProtonChoice};
use crate::proton;
use crate::settings::{self, Catalog, LauncherKeys};
use crate::source::Source;

/// The files run.sh needs in a dump (`$GAME/game_scarlett_master.exe`, `$GAME/shaders.rpf`).
pub const GAME_FILES: &[&str] = &["game_scarlett_master.exe", "shaders.rpf"];

/// Which of GAME_FILES `dir` lacks.
pub fn missing_game_files(dir: &Path) -> Vec<&'static str> {
    GAME_FILES
        .iter()
        .copied()
        .filter(|f| !dir.join(f).is_file())
        .collect()
}

/// The Proton folder a profile runs with.
fn proton_dir_in(paths: &Paths, profile: &Profile, home: &std::path::Path) -> Result<PathBuf> {
    match &profile.proton {
        ProtonChoice::LatestGe => proton::newest_ge(paths, home)
            .map(|p| p.path)
            .context("No GE-Proton11-15 or newer yet. Download one in Settings, Proton."),
        ProtonChoice::Path { path } => {
            if !proton::is_proton(path) {
                bail!(
                    "{} is not a Proton (it has no files/bin/wine).",
                    path.display()
                );
            }
            Ok(path.clone())
        }
    }
}

/// Whether the build already has the FSR 4 files (`setup.sh fsr4` fetched them into deps/fsr4): the upscaler and,
/// since upstream added it, frame generation's DLL (a build from before has only the first).
pub fn fsr4_files_present(paths: &Paths) -> bool {
    let fsr4 = paths.source().join("deps/fsr4");
    [
        "amd_fidelityfx_upscaler_dx12.dll",
        "amd_fidelityfx_framegeneration_dx12.dll",
    ]
    .iter()
    .all(|dll| fsr4.join(dll).is_file())
}

/// Whether the profile's settings need `setup.sh fsr4` (a setting with `needs = "fsr4"` away from its default).
pub fn needs_fsr4(catalog: &Catalog, profile: &Profile) -> bool {
    catalog.setting.iter().any(|s| {
        s.needs.as_deref() == Some("fsr4")
            && profile
                .settings
                .curated
                .get(&s.key)
                .is_some_and(|v| *v != s.default)
    })
}

/// Makes the scripts use this profile: checks its game files, renders run.conf, activates it.
pub fn prepare(paths: &Paths, catalog: &Catalog, profile: &Profile) -> Result<()> {
    prepare_in(paths, catalog, profile, &proton::steam_home())
}

fn prepare_in(
    paths: &Paths,
    catalog: &Catalog,
    profile: &Profile,
    home: &std::path::Path,
) -> Result<()> {
    let game = profile
        .game_dir
        .as_deref()
        .context("Choose your game files first.")?;
    let missing = missing_game_files(game);
    if !missing.is_empty() {
        bail!(
            "{} is missing from {}.",
            missing.join(" and "),
            game.display()
        );
    }
    let proton = proton_dir_in(paths, profile, home)?;
    let run_conf = settings::render_run_conf(
        catalog,
        &LauncherKeys {
            game,
            proton: &proton,
        },
        &profile.settings,
    );
    ProfileStore { paths }.activate(&profile.id, &run_conf)
}

/// The player's build choices from prefs.
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildOptions {
    /// Answer xwin's Windows SDK licence question (the player accepted it).
    pub accept_msvc_license: bool,
    /// Fetch the FSR 4 files whatever the profile's settings say.
    pub include_fsr4: bool,
}

impl BuildOptions {
    pub fn from_prefs(prefs: &crate::prefs::Prefs) -> Self {
        Self {
            accept_msvc_license: prefs.msvc_license_accepted,
            include_fsr4: prefs.include_fsr4,
        }
    }
}

/// Update and the first build: clone or fetch → the pin or the branch head → checkout → prepare → setup.sh steps.
/// Build from scratch (Settings → Storage → Rebuild from scratch): the build files go first, then the usual build.
/// Inside the job, so removing gigabytes neither stalls the window nor races a build or the game.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_job(
    paths: Paths,
    upstream: Upstream,
    pin: Option<String>,
    catalog: Catalog,
    profile: Profile,
    toolchain: Box<dyn Toolchain>,
    options: BuildOptions,
) -> impl FnOnce(JobId, &EventSink, &CancelToken) -> Result<Outcome> + Send + 'static {
    let check = paths.clone();
    let build = build_job(paths, upstream, pin, catalog, profile, toolchain, options);
    move |job, sink, cancel| {
        refuse_while_the_game_runs(&check)?;
        sink.send(Event::Line {
            job,
            text: crate::i18n::t("Removing the previous build files…"),
        });
        crate::storage::clean_build_files(&check)?;
        build(job, sink, cancel)
    }
}

pub fn build_job(
    paths: Paths,
    upstream: Upstream,
    pin: Option<String>,
    catalog: Catalog,
    profile: Profile,
    toolchain: Box<dyn Toolchain>,
    options: BuildOptions,
) -> impl FnOnce(JobId, &EventSink, &CancelToken) -> Result<Outcome> + Send + 'static {
    move |job, sink, cancel| {
        refuse_while_the_game_runs(&paths)?;
        sink.send(Event::Step {
            job,
            step: Step::Source,
        });
        let source = Source {
            paths: &paths,
            upstream: &upstream,
        };
        source.ensure_cloned()?;
        source.fetch()?;
        if cancel.is_cancelled() {
            return Ok(Outcome::Cancelled);
        }
        let sha = source.target(pin.as_deref())?;
        source.checkout(&sha)?;
        prepare(&paths, &catalog, &profile)?;
        let fsr4 = options.include_fsr4 || needs_fsr4(&catalog, &profile);
        let (log, events) = crate::logbook::run_log(&paths, "build");
        let request = BuildRequest {
            sha: sha.clone(),
            fsr4,
            accept_msvc_license: options.accept_msvc_license,
            log: log.clone(),
            steps: None,
        };
        let report = crate::report::Report::to_file(
            &events,
            crate::report::RunInfo {
                job: "build",
                steps: builder::setup_steps(fsr4),
                log: &log,
                upstream: Some(&sha),
            },
        );
        let result = builder::build(
            &paths,
            &request,
            toolchain.as_ref(),
            job,
            &report.sink(sink.clone()),
            cancel,
        );
        report.finish(&result);
        result
    }
}

/// Play or Prepare shaders for a profile on the current build.
/// A game started by an earlier launcher (closed when the game started) still uses the build and the profile.
fn refuse_while_the_game_runs(paths: &Paths) -> Result<()> {
    if play::game_running(paths).is_some() {
        bail!("The game is still running. Close it first.");
    }
    Ok(())
}

pub fn run_job(
    paths: Paths,
    catalog: Catalog,
    profile: Profile,
    mode: RunMode,
) -> impl FnOnce(JobId, &EventSink, &CancelToken) -> Result<Outcome> + Send + 'static {
    move |job, sink, cancel| {
        run_now(
            &paths,
            &catalog,
            &profile,
            mode,
            Vec::new(),
            job,
            sink,
            cancel,
        )
    }
}

/// `run.sh shaders|play` for `profile`, the way the window and `xmem-launcher run` both do it: the launcher's
/// checks, the profile's run.conf, the log and its JSON report (also written to `also`).
#[allow(clippy::too_many_arguments)]
pub fn run_now(
    paths: &Paths,
    catalog: &Catalog,
    profile: &Profile,
    mode: RunMode,
    also: Vec<crate::report::Output>,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    let (log, events) = crate::logbook::run_log(paths, mode.arg());
    let built = builder::BuildRecord::usable(paths).map(|b| b.sha);
    let report = crate::report::Report::to_file_and(
        &events,
        also,
        crate::report::RunInfo {
            job: mode.arg(),
            steps: play::steps(mode),
            log: &log,
            upstream: built.as_deref(),
        },
    );
    let sink = report.sink(sink.clone());
    let result = (|| {
        refuse_while_the_game_runs(paths)?;
        if built.is_none() {
            bail!("Nothing is built yet. Build first.");
        }
        prepare(paths, catalog, profile)?;
        play::run(paths, mode, &log, job, &sink, cancel)
    })();
    report.finish(&result);
    result
}

/// `setup.sh [steps]` on the checkout as it is (no fetch, no checkout), for `xmem-launcher setup`: the profile's
/// run.conf, the launcher's toolchain checks and environment, the log and its JSON report. Every step (no `steps`)
/// records the build, as the window's Build does.
#[allow(clippy::too_many_arguments)]
pub fn setup_now(
    paths: &Paths,
    upstream: &Upstream,
    catalog: &Catalog,
    profile: &Profile,
    toolchain: &dyn Toolchain,
    options: BuildOptions,
    steps: Option<Vec<Step>>,
    also: Vec<crate::report::Output>,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    let fsr4 = options.include_fsr4 || needs_fsr4(catalog, profile);
    let (log, events) = crate::logbook::run_log(paths, "setup");
    let head = Source { paths, upstream }
        .state(0)
        .ok()
        .and_then(|s| s.head);
    let report = crate::report::Report::to_file_and(
        &events,
        also,
        crate::report::RunInfo {
            job: "setup",
            steps: steps.clone().unwrap_or_else(|| builder::setup_steps(fsr4)),
            log: &log,
            upstream: head.as_deref(),
        },
    );
    let sink = report.sink(sink.clone());
    let result = (|| {
        refuse_while_the_game_runs(paths)?;
        let sha = head.clone().context(
            "No upstream checkout yet: press Build in the launcher once, then use setup.",
        )?;
        prepare(paths, catalog, profile)?;
        let request = BuildRequest {
            sha,
            fsr4,
            accept_msvc_license: options.accept_msvc_license,
            log: log.clone(),
            steps,
        };
        builder::build(paths, &request, toolchain, job, &sink, cancel)
    })();
    report.finish(&result);
    result
}

/// Fetch for the commit feed (a `JobKind::Fetch` job: not exclusive).
pub fn fetch_job(
    paths: Paths,
    upstream: Upstream,
) -> impl FnOnce(JobId, &EventSink, &CancelToken) -> Result<Outcome> + Send + 'static {
    move |_, sink, _| {
        let source = Source {
            paths: &paths,
            upstream: &upstream,
        };
        source.ensure_cloned()?;
        source.fetch()?;
        sink.send(Event::FeedChanged);
        Ok(Outcome::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::toolchain::HostToolchain;
    use crate::events::EventSink;
    use crate::testkit::{TempHome, fake_upstream};
    use std::os::unix::fs::PermissionsExt;

    fn fake_proton(paths: &Paths) -> PathBuf {
        let dir = paths.protons().join("GE-Proton11-15");
        std::fs::create_dir_all(dir.join("files/bin")).unwrap();
        let wine = dir.join("files/bin/wine");
        std::fs::write(&wine, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&wine, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("version"), "1 GE-Proton11-15\n").unwrap();
        dir
    }

    fn profile_with_game(home: &TempHome) -> Profile {
        let game = home.dir.path().join("dump");
        std::fs::create_dir_all(&game).unwrap();
        for f in GAME_FILES {
            std::fs::write(game.join(f), "").unwrap();
        }
        let mut profile = ProfileStore { paths: &home.paths }
            .ensure_default()
            .unwrap();
        profile.game_dir = Some(game);
        profile
    }

    #[test]
    fn prepare_checks_game_files_and_proton() {
        let home = TempHome::new();
        let catalog = Catalog::builtin().unwrap();
        let mut profile = profile_with_game(&home);
        assert!(
            prepare_in(&home.paths, &catalog, &profile, &home.paths.data)
                .unwrap_err()
                .to_string()
                .contains("GE-Proton")
        );
        let proton = fake_proton(&home.paths);
        std::fs::create_dir_all(home.paths.source()).unwrap();
        prepare_in(&home.paths, &catalog, &profile, &home.paths.data).unwrap();
        let conf = std::fs::read_to_string(home.paths.run_conf()).unwrap();
        assert!(
            conf.contains(&format!("PROTON='{}'", proton.display())),
            "{conf}"
        );
        assert!(
            std::fs::read_link(home.paths.state_link())
                .unwrap()
                .ends_with("profiles/default/state")
        );
        std::fs::remove_file(profile.game_dir.as_ref().unwrap().join("shaders.rpf")).unwrap();
        assert!(
            prepare_in(&home.paths, &catalog, &profile, &home.paths.data)
                .unwrap_err()
                .to_string()
                .contains("shaders.rpf")
        );
        profile.game_dir = None;
        assert!(prepare_in(&home.paths, &catalog, &profile, &home.paths.data).is_err());
    }

    #[test]
    fn build_job_checks_out_the_pin_and_runs_setup() {
        let home = TempHome::new();
        let repo = fake_upstream(home.dir.path(), 3);
        let first = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-list", "--max-parents=0", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();
        fake_proton(&home.paths);
        let catalog = Catalog::builtin().unwrap();
        let profile = profile_with_game(&home);
        let upstream = Upstream {
            url: repo.display().to_string(),
            branch: "main".into(),
        };
        // Every tool "present": the toolchain looks in a folder of empty executables.
        let bin = home.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for tool in crate::builder::toolchain::SETUP_TOOLS {
            let p = bin.join(tool);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let pkg_config = bin.join("pkg-config");
        std::fs::write(&pkg_config, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&pkg_config, std::fs::Permissions::from_mode(0o755)).unwrap();
        let toolchain = Box::new(HostToolchain {
            path: Some(bin.into_os_string()),
        });
        let path = toolchain.path.clone();
        let job = build_job(
            home.paths.clone(),
            upstream.clone(),
            Some(first[..8].into()),
            catalog.clone(),
            profile.clone(),
            toolchain,
            BuildOptions::default(),
        );
        let (sink, _) = EventSink::collecting();
        let outcome = job(JobId::next(), &sink, &CancelToken::new()).unwrap();
        assert_eq!(outcome, Outcome::Done);
        let record = builder::BuildRecord::load(&home.paths).unwrap().unwrap();
        assert_eq!(record.sha, first);

        // Rebuild from scratch: the build files go, then the same build runs and is recorded again.
        let source = home.paths.source();
        let old = source.join("target/x86_64-pc-windows-msvc/release/victory.exe");
        let stale = source.join("deps/mesa-build/stale.o");
        for file in [&old, &stale] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "old").unwrap();
        }
        let rebuild = rebuild_job(
            home.paths.clone(),
            upstream,
            Some(first[..8].into()),
            catalog,
            profile,
            Box::new(HostToolchain { path }),
            BuildOptions::default(),
        );
        let (sink, seen) = EventSink::collecting();
        assert_eq!(
            rebuild(JobId::next(), &sink, &CancelToken::new()).unwrap(),
            Outcome::Done
        );
        assert!(
            !old.exists() && !stale.exists(),
            "the old build files are gone"
        );
        assert!(source.join("setup.sh").is_file(), "the checkout is kept");
        assert_eq!(
            builder::BuildRecord::load(&home.paths)
                .unwrap()
                .unwrap()
                .sha,
            first
        );
        assert!(seen.lock().unwrap().iter().any(
            |event| matches!(event, Event::Line { text, .. } if text.contains("previous build files"))
        ));
    }
}
