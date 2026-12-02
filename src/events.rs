//! What background work tells the window. Jobs never touch Slint: they send [`Event`]s through an [`EventSink`],
//! and app.rs moves them onto the UI thread. Tests collect them instead.
use std::sync::{Arc, Mutex};

use crate::builder::Step;
use crate::jobs::JobId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    /// Fetch + checkout + `setup.sh` steps.
    Build,
    /// `run.sh shaders`.
    Shaders,
    /// `run.sh play`.
    Play,
    ProtonInstall,
    /// `git fetch` for the commit feed.
    Fetch,
    Backup,
    Restore,
    LauncherUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
    /// `message` is for the player; `tail` holds the last lines of output (at most 30) for the error view.
    Failed {
        message: String,
        tail: Vec<String>,
    },
}

/// What stopped a script, as recognised in its output (builder::parser) or by the launcher's own checks. It goes to
/// the JSON report (`report`) as an `error` event; the player reads `Outcome::Failed`'s message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Tools the build needs, with the packages that have them for the system's package manager (`pacman`,
    /// `dnf`) when the launcher knows it.
    MissingTools {
        tools: Vec<String>,
        manager: Option<&'static str>,
        packages: Vec<String>,
    },
    /// No game dump is set (run.sh `no game:`).
    NoGame,
    /// Nothing is built (run.sh `not built yet:`).
    NotBuilt,
    LowMemory {
        available_mib: u64,
    },
    /// setup.sh refused: a dependency checkout with changes, a download that is not the file expected.
    Setup {
        text: String,
    },
    /// The script stopped with this status and said nothing the launcher recognises.
    Exit {
        code: Option<i32>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Started {
        job: JobId,
        kind: JobKind,
    },
    /// The job moved on to `step`.
    Step {
        job: JobId,
        step: Step,
    },
    /// Progress within the current step (ninja's `[n/m]`, pipelines `n of total`). `total` 0: unknown.
    Progress {
        job: JobId,
        done: u64,
        total: u64,
    },
    /// One line of output, already written to the job's log.
    Line {
        job: JobId,
        text: String,
    },
    /// Why the job is about to fail (sent before its `Finished`).
    Problem {
        job: JobId,
        problem: Problem,
    },
    Finished {
        job: JobId,
        outcome: Outcome,
    },
    /// The commit feed has new data (source::feed).
    FeedChanged,
    /// The list of Protons changed (download finished, one removed).
    ProtonsChanged,
    /// A newer launcher is offered on the chosen channel.
    LauncherUpdateAvailable {
        tag: String,
    },
}

#[derive(Clone)]
pub struct EventSink(Arc<dyn Fn(Event) + Send + Sync>);

impl EventSink {
    pub fn new(f: impl Fn(Event) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub fn send(&self, event: Event) {
        (self.0)(event)
    }

    /// A sink that keeps every event, for tests.
    pub fn collecting() -> (Self, Arc<Mutex<Vec<Event>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let keep = seen.clone();
        (Self::new(move |e| keep.lock().unwrap().push(e)), seen)
    }
}

impl std::fmt::Debug for EventSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventSink")
    }
}
