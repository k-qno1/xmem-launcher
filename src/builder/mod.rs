//! Builds the emulator by running upstream's own scripts.
//!
//! Phase 1 wraps `setup.sh` / `run.sh` unchanged. `run_script` is the one place a child process is started: it
//! tees stdout and stderr into the job's log, sends each line as an `Event::Line`, classifies it with
//! `parser::classify`, tails `deps/<x>.log` while a Mesa or vkd3d step runs (setup.sh's `logged` sends their output
//! there), and on cancel kills the child's whole process group.
pub mod parser;
mod runner;
pub mod toolchain;

use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::events::{EventSink, Outcome};
use crate::jobs::{CancelToken, JobId};
use crate::paths::Paths;
use toolchain::Toolchain;

/// What a build or play is doing. `Sdk`…`Fsr4` are setup.sh's steps, by the names it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Prerequisites,
    /// git fetch / checkout of upstream.
    Source,
    Sdk,
    Dlls,
    Mesa,
    Vkd3d,
    /// The optional `setup.sh wine` path; the launcher normally uses Proton instead.
    Wineserver,
    Prefix,
    Victory,
    Fsr4,
    /// `run.sh shaders`, or the pipeline warm-up at the start of `run.sh play`.
    Shaders,
    Play,
}

impl Step {
    /// The argument setup.sh takes for this step.
    pub fn setup_arg(self) -> Option<&'static str> {
        Some(match self {
            Step::Sdk => "sdk",
            Step::Dlls => "dlls",
            Step::Mesa => "mesa",
            Step::Vkd3d => "vkd3d",
            Step::Wineserver => "wine",
            Step::Prefix => "prefix",
            Step::Victory => "victory",
            Step::Fsr4 => "fsr4",
            _ => return None,
        })
    }

    /// The step setup.sh calls `arg` (`mesa`, `fsr4`…).
    pub fn from_setup_arg(arg: &str) -> Option<Self> {
        [
            Step::Sdk,
            Step::Dlls,
            Step::Mesa,
            Step::Vkd3d,
            Step::Wineserver,
            Step::Prefix,
            Step::Victory,
            Step::Fsr4,
        ]
        .into_iter()
        .find(|step| step.setup_arg() == Some(arg))
    }

    /// The `deps/<name>.log` setup.sh's `logged` writes for this step, if any.
    pub fn dep_log(self) -> Option<&'static str> {
        match self {
            Step::Mesa => Some("mesa"),
            Step::Vkd3d => Some("vkd3d"),
            _ => None,
        }
    }
}

/// The setup.sh steps a build runs, in order. Never `wine`: the launcher always runs with a Proton (GE-Proton
/// carries the view-tree wineserver fixes), and setup.sh skips that step when `PROTON` is set anyway.
pub fn setup_steps(fsr4: bool) -> Vec<Step> {
    let mut steps = vec![
        Step::Sdk,
        Step::Dlls,
        Step::Mesa,
        Step::Vkd3d,
        Step::Prefix,
        Step::Victory,
    ];
    if fsr4 {
        steps.push(Step::Fsr4);
    }
    steps
}

/// One script call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptCall {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Added to the launcher's own environment (the toolchain's, then the call's).
    pub env: Vec<(OsString, OsString)>,
    pub cwd: PathBuf,
    /// The job's log; created or appended.
    pub log: PathBuf,
    /// Steps announced up front, for the progress page (the parser moves through them).
    pub steps: Vec<Step>,
    /// Holds the script's process group while it runs (play: a game the launcher left running is seen again).
    pub pid_file: Option<PathBuf>,
}

/// Runs one script to the end. Outcome::Failed carries a message from what the parser recognised (missing tools,
/// no game, not built, not enough memory…) or, failing that, the exit status, plus the last 30 lines.
pub fn run_script(
    call: &ScriptCall,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    runner::run_script(call, job, sink, cancel)
}

/// What `source/` was last built from (`launcher/build.json`). Written only after every step succeeded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildRecord {
    pub sha: String,
    /// Seconds since the Unix epoch.
    pub built_at: i64,
    pub fsr4: bool,
}

impl BuildRecord {
    pub fn load(paths: &Paths) -> Result<Option<Self>> {
        crate::fsx::read_json(&paths.build_record())
    }

    /// The build, when what run.sh starts is still there: VIctory's victory.exe (release or diag) and the Mesa
    /// driver setup.sh installed. Cleaning the build files (Settings → Storage), or deleting them by hand, leaves a
    /// record of a build that cannot run; that counts as not built, so Home offers Build again.
    pub fn usable(paths: &Paths) -> Option<Self> {
        let record = Self::load(paths).ok().flatten()?;
        products_present(&paths.source()).then_some(record)
    }
}

/// Whether `source` holds what run.sh needs to start the game (its "not built yet" check).
pub fn products_present(source: &std::path::Path) -> bool {
    let target = source.join("target/x86_64-pc-windows-msvc");
    let exe = ["release", "diag"]
        .iter()
        .any(|profile| target.join(profile).join("victory.exe").is_file());
    exe && source
        .join("deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json")
        .is_file()
}

pub struct BuildRequest {
    /// Full SHA to check out (source::Source::target).
    pub sha: String,
    pub fsr4: bool,
    /// Pass `XWIN_ACCEPT_LICENSE=true` so xwin (setup.sh's Windows SDK step) does not stop at its licence question.
    /// Only true once the player has accepted the licence in the launcher.
    pub accept_msvc_license: bool,
    /// The job's log (`logbook::run_log`).
    pub log: PathBuf,
    /// Only these setup.sh steps (`xmem-launcher setup mesa`); `None`: every step, then the BuildRecord.
    pub steps: Option<Vec<Step>>,
}

/// The licence xwin asks about before it downloads the Windows SDK.
pub const MSVC_LICENSE_URL: &str = "https://go.microsoft.com/fwlink/?LinkId=2086102";

/// The environment for setup.sh: the toolchain's, plus xwin's licence answer when the player gave it.
fn setup_env(
    toolchain: &dyn Toolchain,
    request: &BuildRequest,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env = toolchain.env();
    if request.accept_msvc_license {
        env.push(("XWIN_ACCEPT_LICENSE".into(), "true".into()));
    }
    env
}

/// The whole build: prerequisites (toolchain.missing) → `setup.sh <step>` for each of setup_steps, one call per step
/// so each gets its Step event → BuildRecord. The caller has already checked out `request.sha`
/// (source::Source::checkout) and activated the profile (profiles::ProfileStore::activate), so run.conf names the
/// Proton and the prefix lands in the profile.
pub fn build(
    paths: &Paths,
    request: &BuildRequest,
    toolchain: &dyn Toolchain,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    use std::ffi::OsString;

    sink.send(crate::events::Event::Step {
        job,
        step: Step::Prerequisites,
    });
    let missing = toolchain.missing();
    if !missing.is_empty() {
        sink.send(crate::events::Event::Problem {
            job,
            problem: runner::missing_tools_problem(&missing),
        });
        return Ok(Outcome::Failed {
            message: crate::builder::runner::missing_tools_message(&missing),
            tail: Vec::new(),
        });
    }
    let log = request.log.clone();
    let steps = request
        .steps
        .clone()
        .unwrap_or_else(|| setup_steps(request.fsr4));
    for step in steps {
        sink.send(crate::events::Event::Step { job, step });
        let env = setup_env(toolchain, request);
        let call = ScriptCall {
            program: paths.source().join("setup.sh"),
            args: vec![OsString::from(
                step.setup_arg().expect("setup step has an argument"),
            )],
            env,
            cwd: paths.source(),
            log: log.clone(),
            steps: vec![step],
            pid_file: None,
        };
        let outcome = run_script(&call, job, sink, cancel)?;
        if outcome != Outcome::Done {
            return Ok(outcome);
        }
    }
    if request.steps.is_some() {
        return Ok(Outcome::Done);
    }
    let record = BuildRecord {
        sha: request.sha.clone(),
        built_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64,
        fsr4: request.fsr4,
    };
    crate::fsx::write_json(&paths.build_record(), &record)?;
    Ok(Outcome::Done)
}

pub(crate) fn utc_timestamp() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::gmtime_r(&now, tm.as_mut_ptr()) }.is_null() {
        return "19700101-000000".to_owned();
    }
    let tm = unsafe { tm.assume_init() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    struct FakeToolchain {
        missing: Vec<String>,
        env: Vec<(OsString, OsString)>,
    }

    impl Toolchain for FakeToolchain {
        fn missing(&self) -> Vec<String> {
            self.missing.clone()
        }
        fn env(&self) -> Vec<(OsString, OsString)> {
            self.env.clone()
        }
    }

    fn fake_paths(
        fail_step: Option<&str>,
        fixture: Option<&str>,
    ) -> (crate::testkit::TempHome, FakeToolchain) {
        let home = crate::testkit::TempHome::new();
        let source = home.paths.source();
        std::fs::create_dir_all(&source).unwrap();
        let upstream = crate::testkit::fake_upstream(home.dir.path(), 1);
        std::fs::copy(upstream.join("setup.sh"), source.join("setup.sh")).unwrap();
        let script = "#!/bin/sh\necho \"args: $*\"\nif [ \"${FAIL_STEP:-}\" = \"$1\" ]; then cat \"$FAIL_FIXTURE\"; exit 1; fi\n";
        std::fs::write(source.join("setup.sh"), script).unwrap();
        std::fs::set_permissions(
            source.join("setup.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let mut env = Vec::new();
        if let Some(step) = fail_step {
            env.push(("FAIL_STEP".into(), step.into()));
        }
        if let Some(fixture) = fixture {
            env.push((
                "FAIL_FIXTURE".into(),
                crate::testkit::fixture(fixture).into_os_string(),
            ));
        }
        (
            home,
            FakeToolchain {
                missing: Vec::new(),
                env,
            },
        )
    }

    #[test]
    fn xwin_licence_is_answered_only_when_accepted() {
        let toolchain = FakeToolchain {
            missing: Vec::new(),
            env: Vec::new(),
        };
        let mut request = BuildRequest {
            sha: "0".repeat(40),
            fsr4: false,
            accept_msvc_license: false,
            log: PathBuf::from("build-test.log"),
            steps: None,
        };
        let has = |env: &[(std::ffi::OsString, std::ffi::OsString)]| {
            env.iter()
                .any(|(k, v)| k == "XWIN_ACCEPT_LICENSE" && v == "true")
        };
        assert!(!has(&setup_env(&toolchain, &request)));
        request.accept_msvc_license = true;
        assert!(has(&setup_env(&toolchain, &request)));
    }

    #[test]
    fn steps_follow_setup_sh() {
        let args: Vec<_> = setup_steps(true)
            .into_iter()
            .filter_map(Step::setup_arg)
            .collect();
        assert_eq!(
            args,
            ["sdk", "dlls", "mesa", "vkd3d", "prefix", "victory", "fsr4"]
        );
        assert!(!setup_steps(false).contains(&Step::Fsr4));
    }

    #[test]
    fn build_checks_prerequisites_without_starting_setup() {
        let (home, _) = fake_paths(None, None);
        let tools = FakeToolchain {
            missing: vec!["clang-cl".into()],
            env: vec![],
        };
        let (sink, events) = EventSink::collecting();
        let result = build(
            &home.paths,
            &BuildRequest {
                sha: "abc".into(),
                fsr4: false,
                accept_msvc_license: false,
                log: home.paths.logs().join("build-test.log"),
                steps: None,
            },
            &tools,
            JobId(10),
            &sink,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            matches!(result, Outcome::Failed { message, tail } if message.contains("clang-cl") && !message.contains("yay") && tail.is_empty())
        );
        assert!(!home.paths.logs().exists());
        assert!(events.lock().unwrap().iter().any(|e| matches!(
            e,
            crate::events::Event::Step {
                step: Step::Prerequisites,
                ..
            }
        )));
    }

    #[test]
    fn build_runs_steps_in_order_and_records_only_success() {
        let (home, tools) = fake_paths(None, None);
        let (sink, _) = EventSink::collecting();
        let request = BuildRequest {
            sha: "0123456789abcdef".into(),
            fsr4: true,
            accept_msvc_license: false,
            log: home.paths.logs().join("build-test.log"),
            steps: None,
        };
        assert_eq!(
            build(
                &home.paths,
                &request,
                &tools,
                JobId(11),
                &sink,
                &CancelToken::new()
            )
            .unwrap(),
            Outcome::Done
        );
        let log = std::fs::read_to_string(
            std::fs::read_dir(home.paths.logs())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap();
        let args: Vec<_> = log
            .lines()
            .filter_map(|line| line.strip_prefix("args: "))
            .collect();
        assert_eq!(
            args,
            ["sdk", "dlls", "mesa", "vkd3d", "prefix", "victory", "fsr4"]
        );
        let record = BuildRecord::load(&home.paths).unwrap().unwrap();
        assert_eq!(record.sha, request.sha);
        assert!(record.fsr4);
    }

    #[test]
    fn build_stops_at_first_failing_step_and_does_not_write_record() {
        let (home, tools) = fake_paths(Some("mesa"), Some("setup-dirty-deps.txt"));
        let (sink, _) = EventSink::collecting();
        let result = build(
            &home.paths,
            &BuildRequest {
                sha: "abc".into(),
                fsr4: false,
                accept_msvc_license: false,
                log: home.paths.logs().join("build-test.log"),
                steps: None,
            },
            &tools,
            JobId(12),
            &sink,
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            matches!(result, Outcome::Failed { message, .. } if message.starts_with("deps/mesa has changes"))
        );
        let log = std::fs::read_to_string(
            std::fs::read_dir(home.paths.logs())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap();
        let args: Vec<_> = log
            .lines()
            .filter_map(|line| line.strip_prefix("args: "))
            .collect();
        assert_eq!(args, ["sdk", "dlls", "mesa"]);
        assert_eq!(BuildRecord::load(&home.paths).unwrap(), None);
    }
}
