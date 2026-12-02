//! `xmem-launcher setup` and `xmem-launcher run`: the launcher's wrappers around upstream's `setup.sh` and `run.sh`
//! for a terminal. They take the scripts' own arguments and run them as the window does (the active profile's
//! run.conf and Proton, the launcher's checks and environment), writing the same log and JSON report. The terminal
//! shows the scripts' output, or with `--json` the JSON report (docs/events.md) and nothing else.
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};

use crate::builder::Step;
use crate::events::{Event, EventSink, Outcome};
use crate::jobs::{CancelToken, JobId};
use crate::play::RunMode;
use crate::profiles::{Profile, ProfileId, ProfileStore};

/// What a terminal call asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Wrapped {
    /// `setup [steps…]`: setup.sh's step names; none means every step, like setup.sh.
    Setup(Vec<String>),
    Run(RunMode),
}

/// Runs `what` and says how it ended. Ctrl-C stops it the way Stop does.
pub fn wrapped(what: &Wrapped, profile: Option<&str>, json: bool) -> Result<Outcome> {
    let paths = crate::paths::resolve(&|name| std::env::var_os(name))?;
    let Some(_lock) = crate::desktop::lock(&paths)? else {
        bail!("xmem Launcher is open: close it first, or use it to build and play")
    };
    let prefs = crate::prefs::Prefs::load(&paths)?;
    let store = ProfileStore { paths: &paths };
    let profile: Profile = match profile {
        Some(id) => store.load(&ProfileId::parse(id).context("invalid profile id")?)?,
        None => match &prefs.active_profile {
            Some(id) => store.load(id)?,
            None => store.ensure_default()?,
        },
    };
    let catalog = crate::settings::Catalog::builtin()?;
    let sink = terminal_sink(json);
    let also: Vec<crate::report::Output> = if json {
        vec![Box::new(std::io::stdout())]
    } else {
        Vec::new()
    };
    let cancel = cancel_on_signal();
    let job = JobId::next();
    match what {
        Wrapped::Run(mode) => {
            crate::flows::run_now(&paths, &catalog, &profile, *mode, also, job, &sink, &cancel)
        }
        Wrapped::Setup(names) => {
            let steps = setup_steps(names)?;
            crate::flows::setup_now(
                &paths,
                &prefs.upstream,
                &catalog,
                &profile,
                &crate::builder::toolchain::HostToolchain::from_env(),
                crate::flows::BuildOptions::from_prefs(&prefs),
                steps,
                also,
                job,
                &sink,
                &cancel,
            )
        }
    }
}

/// `xmem-launcher prerequisites [--json]`: what the build needs that this system lacks (the same check Setup and
/// Build make), and the command that installs it on a distribution the launcher knows. Exit 0 when nothing is
/// missing, 1 otherwise. JSON: `{"missing":[…],"manager":"pacman"|"dnf"|null,"packages":[…],"command":"…"|null,
/// "install":"…"|null,"then":"…"|null,"note":"…"|null}`: `install` runs as root, then `then` as the player (Fedora's rustup-init);
/// `command` is both as one line.
pub fn prerequisites(json: bool) -> u8 {
    use crate::builder::toolchain::{
        HostToolchain, Toolchain, detected_package_manager, display_name, install_plan,
    };
    let missing = HostToolchain::from_env().missing();
    let plan = detected_package_manager().and_then(|manager| install_plan(&missing, manager));
    // A plan can be only a note (a distribution's own Rust without rustup): then there is nothing to run.
    let installable = plan.as_ref().filter(|plan| !plan.packages.is_empty());
    let command = installable.map(|plan| plan.command());
    let note = plan.as_ref().and_then(|plan| plan.note);
    if json {
        println!(
            "{}",
            serde_json::json!({
                "missing": missing,
                "manager": plan.as_ref().map(|p| p.manager.name()),
                "packages": plan.as_ref().map(|p| p.packages.clone()).unwrap_or_default(),
                "command": command,
                "install": installable.map(|p| p.manager.command(&p.packages)),
                "then": installable.and_then(|p| p.then.as_ref()).map(|t| t.join(" ")),
                "note": note,
            })
        );
    } else if missing.is_empty() {
        println!("Everything the build needs is installed.");
    } else {
        println!("Missing:");
        for item in &missing {
            println!("  {}", display_name(item));
        }
        match &command {
            Some(command) => println!("Install them with: sudo {command}"),
            None if note.is_none() => {
                println!("Install them with your distribution's package manager.")
            }
            None => {}
        }
        if let Some(note) = note {
            println!("{note}");
        }
    }
    u8::from(!missing.is_empty())
}

/// setup.sh's step names → steps; none → `None` (every step).
fn setup_steps(names: &[String]) -> Result<Option<Vec<Step>>> {
    if names.is_empty() {
        return Ok(None);
    }
    names
        .iter()
        .map(|name| {
            Step::from_setup_arg(name).with_context(|| {
                format!("unknown step {name}: setup takes sdk, dlls, mesa, vkd3d, wine, prefix, victory or fsr4")
            })
        })
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

/// Without `--json`: the scripts' output on stdout and each step on stderr. With it: nothing here, the JSON report
/// is the output.
fn terminal_sink(json: bool) -> EventSink {
    EventSink::new(move |event| {
        if json {
            return;
        }
        match event {
            Event::Line { text, .. } => println!("{text}"),
            Event::Step { step, .. } => eprintln!("==> {}", crate::report::step_name(step)),
            _ => {}
        }
    })
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

/// A token Ctrl-C (SIGINT) and SIGTERM cancel: the script's process group is stopped as by the window's Stop.
fn cancel_on_signal() -> CancelToken {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(libc::SIGINT, interrupted as *const () as libc::sighandler_t);
        libc::signal(
            libc::SIGTERM,
            interrupted as *const () as libc::sighandler_t,
        );
    }
    let token = CancelToken::new();
    let watched = token.clone();
    std::thread::spawn(move || {
        while !INTERRUPTED.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        watched.cancel();
    });
    token
}

/// The exit status for an outcome: 0 done, 1 failed, 130 cancelled (as a shell reports Ctrl-C).
pub fn exit_code(outcome: &Outcome) -> u8 {
    match outcome {
        Outcome::Done => 0,
        Outcome::Failed { .. } => 1,
        Outcome::Cancelled => 130,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_takes_setup_sh_step_names() {
        assert_eq!(setup_steps(&[]).unwrap(), None);
        assert_eq!(
            setup_steps(&["mesa".into(), "wine".into()]).unwrap(),
            Some(vec![Step::Mesa, Step::Wineserver])
        );
        assert!(setup_steps(&["play".into()]).is_err());
        assert_eq!(exit_code(&Outcome::Cancelled), 130);
    }
}
