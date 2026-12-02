//! Process and stream handling for the upstream scripts.
//!
//! `run_script` deliberately does not send `Started` or `Finished`: the job owner wraps the complete operation and
//! owns those lifecycle events. It sends only step, progress, and output events.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::{
    ScriptCall, Step, parser,
    toolchain::{detected_package_manager, install_plan},
};
use crate::events::{Event, EventSink, Outcome};
use crate::jobs::{CancelToken, JobId};

const POLL: Duration = Duration::from_millis(100);
const DEP_POLL: Duration = Duration::from_millis(250);
const KILL_AFTER: Duration = Duration::from_secs(5);

struct ProcessGroupGuard {
    pid: i32,
    active: bool,
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.active {
            signal_group(self.pid, libc::SIGKILL);
        }
    }
}

pub fn run_script(
    call: &ScriptCall,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    if let Some(parent) = call.log.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create log folder {}", parent.display()))?;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&call.log)
        .with_context(|| format!("open log {}", call.log.display()))?;
    // The script writes straight into the log and the launcher reads it back. With pipes, a process that detaches
    // and keeps them open (wineserver keeps stderr) held the job after the game had ended, and a launcher that
    // closes when the game starts would break the game's output.
    let mut reader = LogReader::new(&call.log)?;
    let mut command = Command::new(&call.program);
    command
        .args(&call.args)
        .current_dir(&call.cwd)
        .envs(call.env.iter().cloned())
        .stdin(Stdio::null())
        .stdout(log.try_clone().context("share the log with the script")?)
        .stderr(log);
    // SAFETY: setsid only affects the child between fork and exec; it does not access Rust-managed state.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = crate::fsx::spawn_retrying(&mut command)
        .with_context(|| format!("start {}", call.program.display()))?;
    let pid = child.id() as i32;
    if let Some(pid_file) = &call.pid_file {
        let _ = fs::write(pid_file, pid.to_string());
    }
    let mut group_guard = ProcessGroupGuard { pid, active: true };

    let mut tail = VecDeque::with_capacity(30);
    let mut strongest: Option<parser::Parsed> = None;
    let mut current_step = call.steps.first().copied();
    let mut dep_offset = current_step
        .and_then(Step::dep_log)
        .and_then(|name| file_len(&call.cwd.join("deps").join(format!("{name}.log"))))
        .unwrap_or(0);
    let mut last_dep_poll = Instant::now();
    let mut cancelling: Option<Instant> = None;
    let mut cancelled = false;
    let mut exit_status = None;
    let mut group_cleanup: Option<Instant> = None;
    let handle = |line: String,
                  tail: &mut VecDeque<String>,
                  strongest: &mut Option<parser::Parsed>,
                  current_step: &mut Option<Step>,
                  dep_offset: &mut u64| {
        if tail.len() == 30 {
            tail.pop_front();
        }
        tail.push_back(line.clone());
        sink.send(Event::Line {
            job,
            text: line.clone(),
        });
        if let Some(parsed) = parser::classify(&line) {
            if failure_rank(&parsed) > strongest.as_ref().map_or(0, failure_rank) {
                *strongest = Some(parsed.clone());
            }
            match parsed {
                // Announce a step once: the dependency log's offset restarts only on a new step.
                parser::Parsed::StepStarted(step) if *current_step == Some(step) => {
                    sink.send(Event::Step { job, step })
                }
                other => dispatch_parsed(other, job, sink, current_step, dep_offset, &call.cwd),
            }
        }
    };

    loop {
        if cancel.is_cancelled() && cancelling.is_none() {
            cancelled = true;
            signal_group(pid, libc::SIGTERM);
            cancelling = Some(Instant::now());
        }
        if cancelling.is_some_and(|at| at.elapsed() >= KILL_AFTER) {
            signal_group(pid, libc::SIGKILL);
        }

        match child.try_wait().context("wait for script")? {
            Some(status) if exit_status.is_none() => {
                exit_status = Some(status);
                // A script may leave background jobs behind. Keep them in the same group and clean them up.
                signal_group(pid, libc::SIGTERM);
                group_cleanup = Some(Instant::now());
            }
            _ => {}
        }
        if group_cleanup.is_some_and(|at| at.elapsed() >= Duration::from_millis(200)) {
            signal_group(pid, libc::SIGKILL);
        }

        for line in reader.read_lines()? {
            handle(
                line,
                &mut tail,
                &mut strongest,
                &mut current_step,
                &mut dep_offset,
            );
        }
        if last_dep_poll.elapsed() >= DEP_POLL {
            last_dep_poll = Instant::now();
            if let Some(name) = current_step.and_then(Step::dep_log) {
                let path = call.cwd.join("deps").join(format!("{name}.log"));
                dep_offset = tail_dep_log(&path, dep_offset, job, sink)?;
            }
        }
        // Processes that left the group (a detached wineserver) are not waited for.
        let cleanup_expired =
            group_cleanup.is_some_and(|at| at.elapsed() >= Duration::from_secs(1));
        if exit_status.is_some() && (!process_group_exists(pid) || cleanup_expired) {
            break;
        }
        thread::sleep(POLL);
    }
    if let Some(name) = current_step.and_then(Step::dep_log) {
        let path = call.cwd.join("deps").join(format!("{name}.log"));
        dep_offset = tail_dep_log(&path, dep_offset, job, sink)?;
    }
    for line in reader.read_lines()?.into_iter().chain(reader.rest()) {
        handle(
            line,
            &mut tail,
            &mut strongest,
            &mut current_step,
            &mut dep_offset,
        );
    }
    group_guard.active = false;
    if let Some(pid_file) = &call.pid_file {
        let _ = fs::remove_file(pid_file);
    }
    if cancelled {
        return Ok(Outcome::Cancelled);
    }
    let status = exit_status.context("script exited without a status")?;
    if status.success() {
        return Ok(Outcome::Done);
    }
    sink.send(Event::Problem {
        job,
        problem: problem_of(strongest.as_ref(), status.code()),
    });
    let message = failure_message(strongest.as_ref(), &call.program, status.code());
    Ok(Outcome::Failed {
        message,
        tail: tail.into_iter().collect(),
    })
}

/// Reads the lines a script appends to its log, from where the log ended when the script started.
struct LogReader {
    file: File,
    partial: Vec<u8>,
}

impl LogReader {
    fn new(path: &Path) -> Result<Self> {
        use std::io::{Seek, SeekFrom};
        let mut file = File::open(path).with_context(|| format!("read log {}", path.display()))?;
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            partial: Vec::new(),
        })
    }

    /// The complete lines written since the last call; a line still being written waits for its end.
    fn read_lines(&mut self) -> Result<Vec<String>> {
        use std::io::Read;
        let mut bytes = Vec::new();
        self.file
            .read_to_end(&mut bytes)
            .context("read the script's log")?;
        self.partial.extend_from_slice(&bytes);
        let mut lines = Vec::new();
        while let Some(end) = self.partial.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.partial.drain(..=end).collect();
            line.pop();
            lines.push(line_text(line));
        }
        Ok(lines)
    }

    /// What is left without a final newline, once the script has ended.
    fn rest(&mut self) -> Option<String> {
        (!self.partial.is_empty()).then(|| line_text(std::mem::take(&mut self.partial)))
    }
}

fn line_text(mut bytes: Vec<u8>) -> String {
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn file_len(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|m| m.len())
}

fn tail_dep_log(path: &Path, offset: u64, job: JobId, sink: &EventSink) -> Result<u64> {
    use std::io::{Seek, SeekFrom};
    let Ok(mut file) = File::open(path) else {
        return Ok(offset);
    };
    let length = file.metadata()?.len();
    if length < offset {
        return Ok(length);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::new(file);
    let mut next = offset;
    loop {
        let mut bytes = Vec::new();
        let count = reader.read_until(b'\n', &mut bytes)?;
        if count == 0 {
            break;
        }
        next += count as u64;
        let line = String::from_utf8_lossy(&bytes);
        if let Some((done, total)) = parse_ninja(&line) {
            sink.send(Event::Progress { job, done, total });
        }
    }
    Ok(next)
}

fn parse_ninja(line: &str) -> Option<(u64, u64)> {
    let line = line.trim_start();
    let rest = line.strip_prefix('[')?;
    let (done, rest) = rest.split_once('/')?;
    let (total, _) = rest.split_once(']')?;
    Some((done.parse().ok()?, total.parse().ok()?))
}

fn dispatch_parsed(
    parsed: parser::Parsed,
    job: JobId,
    sink: &EventSink,
    current_step: &mut Option<Step>,
    dep_offset: &mut u64,
    cwd: &Path,
) {
    match parsed {
        parser::Parsed::StepStarted(step) => {
            *current_step = Some(step);
            *dep_offset = step
                .dep_log()
                .and_then(|n| file_len(&cwd.join("deps").join(format!("{n}.log"))))
                .unwrap_or(0);
            sink.send(Event::Step { job, step });
        }
        parser::Parsed::Progress { done, total } => sink.send(Event::Progress { job, done, total }),
        _ => {}
    }
}

fn failure_rank(parsed: &parser::Parsed) -> u8 {
    match parsed {
        parser::Parsed::MissingTools(_) => 6,
        parser::Parsed::NoGame | parser::Parsed::NotBuilt | parser::Parsed::LowMemory { .. } => 5,
        parser::Parsed::SetupError(_) => 4,
        _ => 0,
    }
}

/// The structured form of what `failure_message` tells the player.
fn problem_of(parsed: Option<&parser::Parsed>, code: Option<i32>) -> crate::events::Problem {
    use crate::events::Problem;
    match parsed {
        Some(parser::Parsed::MissingTools(tools)) => missing_tools_problem(tools),
        Some(parser::Parsed::NoGame) => Problem::NoGame,
        Some(parser::Parsed::NotBuilt) => Problem::NotBuilt,
        Some(parser::Parsed::LowMemory { available_mib }) => Problem::LowMemory {
            available_mib: *available_mib,
        },
        Some(parser::Parsed::SetupError(text)) => Problem::Setup { text: text.clone() },
        _ => Problem::Exit { code },
    }
}

pub(super) fn missing_tools_problem(tools: &[String]) -> crate::events::Problem {
    let plan = detected_package_manager().and_then(|manager| install_plan(tools, manager));
    crate::events::Problem::MissingTools {
        tools: tools.to_vec(),
        manager: plan.as_ref().map(|plan| plan.manager.name()),
        packages: plan.map(|plan| plan.packages).unwrap_or_default(),
    }
}

/// "Missing build tools: …" with the command that installs them here, when the launcher knows the system's
/// package manager (`plan`); otherwise it points at the distribution's own.
fn missing_tools_text(tools: &[String], plan: Option<super::toolchain::InstallPlan>) -> String {
    let names: Vec<String> = tools
        .iter()
        .map(|t| super::toolchain::display_name(t))
        .collect();
    match plan {
        Some(plan) if plan.packages.is_empty() => format!(
            "Missing build tools: {}. {}",
            names.join(", "),
            plan.note.unwrap_or_default()
        ),
        Some(plan) => format!(
            "Missing build tools: {}. Install them with: sudo {}{}",
            names.join(", "),
            plan.command(),
            plan.note.map(|n| format!(" {n}")).unwrap_or_default()
        ),
        None => format!(
            "Missing build tools: {}. Install them with your distribution's package manager.",
            names.join(", ")
        ),
    }
}

fn failure_message(parsed: Option<&parser::Parsed>, program: &Path, code: Option<i32>) -> String {
    match parsed {
        Some(parser::Parsed::MissingTools(tools)) => missing_tools_text(
            tools,
            detected_package_manager().and_then(|manager| install_plan(tools, manager)),
        ),
        Some(parser::Parsed::NoGame) => {
            "No game dump is configured. Set GAME in run.conf to the game dump folder.".to_owned()
        }
        Some(parser::Parsed::NotBuilt) => {
            "The emulator is not built yet. Build it before running the game.".to_owned()
        }
        Some(parser::Parsed::LowMemory { available_mib }) => {
            format!("Not enough free memory: {available_mib} MiB available.")
        }
        Some(parser::Parsed::SetupError(text)) => text.clone(),
        _ => format!(
            "{} stopped with exit status {}",
            program.file_name().unwrap_or_default().to_string_lossy(),
            code.map_or_else(|| "unknown".to_owned(), |n| n.to_string())
        ),
    }
}

pub(super) fn missing_tools_message(tools: &[String]) -> String {
    failure_message(
        Some(&parser::Parsed::MissingTools(tools.to_vec())),
        Path::new("setup.sh"),
        None,
    )
}

fn signal_group(pid: i32, signal: i32) {
    // Negative pid targets the process group created by setsid.
    unsafe {
        libc::kill(-pid, signal);
    }
}

fn process_group_exists(pid: i32) -> bool {
    let result = unsafe { libc::kill(-pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{TempHome, fixture};
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    fn call(
        program: &Path,
        cwd: &Path,
        log: &Path,
        env: Vec<(OsString, OsString)>,
        steps: Vec<Step>,
    ) -> ScriptCall {
        ScriptCall {
            program: program.into(),
            args: vec![],
            env,
            cwd: cwd.into(),
            log: log.into(),
            steps,
            pid_file: None,
        }
    }

    fn fixture_call(home: &TempHome, fixture_name: &str, exit: &str) -> ScriptCall {
        let source = home.paths.source();
        fs::create_dir_all(&source).unwrap();
        let upstream = home.dir.path().join("upstream");
        if !upstream.exists() {
            crate::testkit::fake_upstream(home.dir.path(), 1);
        }
        fs::copy(upstream.join("setup.sh"), source.join("setup.sh")).unwrap();
        call(
            &home.paths.source().join("setup.sh"),
            &home.paths.source(),
            &home.paths.logs().join("test.log"),
            vec![
                (
                    "FAKE_FIXTURE".into(),
                    fixture(fixture_name).into_os_string(),
                ),
                ("FAKE_EXIT".into(), exit.into()),
            ],
            vec![Step::Mesa],
        )
    }

    #[test]
    fn successful_fake_script_logs_and_emits_line_step_and_progress() {
        let home = TempHome::new();
        let source = home.paths.source();
        fs::create_dir_all(&source).unwrap();
        crate::testkit::fake_upstream(home.dir.path(), 1);
        let (sink, events) = EventSink::collecting();
        let result = run_script(
            &fixture_call(&home, "setup-ok.txt", "0"),
            JobId(1),
            &sink,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(result, Outcome::Done);
        let log = fs::read_to_string(home.paths.logs().join("test.log")).unwrap();
        assert!(log.contains("fetching mesa mesa-26.3.1"));
        let events = events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Line { text, .. } if text == "building mesa"))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Step {
                step: Step::Mesa,
                ..
            }
        )));
    }

    #[test]
    fn recognized_failures_are_player_facing_and_include_tail() {
        for (fixture_name, expected) in [
            (
                "setup-missing-tools.txt",
                "Missing build tools: clang-cl, lld-link, widl. Install them with",
            ),
            (
                "run-no-game.txt",
                "No game dump is configured. Set GAME in run.conf to the game dump folder.",
            ),
            (
                "run-not-built.txt",
                "The emulator is not built yet. Build it before running the game.",
            ),
            (
                "run-low-memory.txt",
                "Not enough free memory: 1800 MiB available.",
            ),
            (
                "setup-dirty-deps.txt",
                "deps/mesa has changes the patch does not: keep them with tools/patch.sh mesa",
            ),
            (
                "setup-bad-download.txt",
                "https://example.invalid/archive.tar.gz is not the file expected",
            ),
        ] {
            let home = TempHome::new();
            fs::create_dir_all(home.paths.source()).unwrap();
            crate::testkit::fake_upstream(home.dir.path(), 1);
            let (sink, _) = EventSink::collecting();
            let outcome = run_script(
                &fixture_call(&home, fixture_name, "1"),
                JobId(2),
                &sink,
                &CancelToken::new(),
            )
            .unwrap();
            assert!(
                matches!(&outcome, Outcome::Failed { message, tail } if message.starts_with(expected) && !tail.is_empty()),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn a_daemon_that_keeps_the_output_open_does_not_hold_the_job() {
        // wineserver detaches into a session of its own and keeps stderr: the game has ended, the job must too.
        let home = TempHome::new();
        let cwd = home.dir.path();
        let script = cwd.join("daemon.sh");
        fs::write(
            &script,
            "#!/bin/sh\necho 'game over'\nsetsid sleep 20 >/dev/null &\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (sink, events) = EventSink::collecting();
        let call = call(&script, cwd, &cwd.join("log"), vec![], vec![Step::Play]);
        let started = Instant::now();
        let outcome = run_script(&call, JobId(9), &sink, &CancelToken::new()).unwrap();
        assert_eq!(outcome, Outcome::Done);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, Event::Line { text, .. } if text == "game over"))
        );
    }

    #[test]
    fn missing_tools_say_how_to_install_them() {
        use super::super::toolchain::{PackageManager, install_plan};
        let tools = vec!["clang-cl".to_owned(), "pkg-config:xcb-randr".to_owned()];
        assert_eq!(
            missing_tools_text(&tools, install_plan(&tools, PackageManager::Dnf)),
            "Missing build tools: clang-cl, xcb-randr (library for building Mesa). Install them with: sudo dnf install -y clang libxcb-devel"
        );
        assert_eq!(
            missing_tools_text(&tools, None),
            "Missing build tools: clang-cl, xcb-randr (library for building Mesa). Install them with your distribution's package manager."
        );
    }

    #[test]
    fn tails_dependency_log_progress_without_echoing_it_as_a_line() {
        let home = TempHome::new();
        let cwd = home.dir.path();
        let script = cwd.join("tail.sh");
        fs::write(&script, "#!/bin/sh\necho 'building mesa'\nmkdir -p deps\nsleep 0.3\necho '[2/9] compile' >> deps/mesa.log\nexit 0\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let (sink, events) = EventSink::collecting();
        let call = call(&script, cwd, &cwd.join("log"), vec![], vec![Step::Mesa]);
        run_script(&call, JobId(3), &sink, &CancelToken::new()).unwrap();
        let events = events.lock().unwrap();
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Progress {
                done: 2,
                total: 9,
                ..
            }
        )));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Line { text, .. } if text.contains("[2/9]")))
        );
    }

    #[test]
    fn cancellation_kills_the_process_group_and_background_children() {
        let home = TempHome::new();
        let script = home.dir.path().join("tree.sh");
        let marker = home.dir.path().join("child-pid");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nsleep 300 &\necho $! > '{}'\necho ready\nwait\n",
                marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let cancel = CancelToken::new();
        let copy = cancel.clone();
        let home_path = home.dir.path().to_owned();
        let worker = thread::spawn(move || {
            let (sink, _) = EventSink::collecting();
            run_script(
                &call(
                    &home_path.join("tree.sh"),
                    &home_path,
                    &home_path.join("log"),
                    vec![],
                    vec![],
                ),
                JobId(4),
                &sink,
                &copy,
            )
            .unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(marker.exists());
        let pid: i32 = fs::read_to_string(&marker).unwrap().trim().parse().unwrap();
        cancel.cancel();
        assert_eq!(worker.join().unwrap(), Outcome::Cancelled);
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "background child has exited"
        );
    }
}
