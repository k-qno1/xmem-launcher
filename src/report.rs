//! The JSON report of a build or a play: one object per line, format version 1 (docs/events.md). It goes to
//! `<log stem>.events.jsonl` beside the job's log and, for `xmem-launcher setup|run --json`, to stdout. It is made
//! from the same events the window shows; the scripts' own output stays in the log.
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};

use crate::builder::Step;
use crate::events::{Event, EventSink, Outcome, Problem};

/// What the `run` event says about the job.
pub struct RunInfo<'a> {
    /// `build`, `setup`, `shaders` or `play`.
    pub job: &'a str,
    pub steps: Vec<Step>,
    pub log: &'a Path,
    /// The upstream commit being built or played.
    pub upstream: Option<&'a str>,
}

pub type Output = Box<dyn Write + Send>;

struct State {
    outputs: Vec<Output>,
    started: Instant,
    step: Option<(Step, Instant)>,
    progress: Option<(u64, u64)>,
    finished: bool,
}

/// Records one job. `sink` wraps the job's sink; `finish` writes the end.
#[derive(Clone)]
pub struct Report(Arc<Mutex<State>>);

/// A step's name in the report: setup.sh's argument where it has one (`mesa`, `wine`), else the launcher's
/// (`prerequisites`, `source`, `shaders`, `play`).
pub fn step_name(step: Step) -> &'static str {
    step.setup_arg().unwrap_or(match step {
        Step::Prerequisites => "prerequisites",
        Step::Source => "source",
        Step::Shaders => "shaders",
        _ => "play",
    })
}

impl Report {
    pub fn new(outputs: Vec<Output>, info: RunInfo) -> Self {
        let report = Report(Arc::new(Mutex::new(State {
            outputs,
            started: Instant::now(),
            step: None,
            progress: None,
            finished: false,
        })));
        let mut fields = vec![
            ("job", json!(info.job)),
            (
                "steps",
                json!(info.steps.iter().map(|s| step_name(*s)).collect::<Vec<_>>()),
            ),
            ("log", json!(info.log.to_string_lossy())),
            ("launcher", json!(env!("CARGO_PKG_VERSION"))),
        ];
        if let Some(sha) = info.upstream {
            fields.push(("upstream", json!(sha)));
        }
        report.write("run", fields);
        report
    }

    /// A report in `path`. A report that cannot be written does not stop the job: it is left out.
    pub fn to_file(path: &Path, info: RunInfo) -> Self {
        Self::to_file_and(path, Vec::new(), info)
    }

    /// A report in `path` and in `also` (stdout for `--json`).
    pub fn to_file_and(path: &Path, also: Vec<Output>, info: RunInfo) -> Self {
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let mut outputs: Vec<Output> = match File::create(path) {
            Ok(file) => vec![Box::new(file)],
            Err(error) => {
                eprintln!("JSON report {} not written: {error}", path.display());
                Vec::new()
            }
        };
        outputs.extend(also);
        Self::new(outputs, info)
    }

    /// Records the job's events, then hands them on to `inner`.
    pub fn sink(&self, inner: EventSink) -> EventSink {
        let report = self.clone();
        EventSink::new(move |event| {
            report.record(&event);
            inner.send(event);
        })
    }

    fn record(&self, event: &Event) {
        match event {
            Event::Step { step, .. } => {
                let previous = self.0.lock().unwrap().step;
                if previous.map(|(s, _)| s) == Some(*step) {
                    return;
                }
                self.close_step("done");
                self.0.lock().unwrap().step = Some((*step, Instant::now()));
                self.write(
                    "step",
                    vec![("step", json!(step_name(*step))), ("state", json!("start"))],
                );
            }
            Event::Progress { done, total, .. } => {
                let (step, changed) = {
                    let mut state = self.0.lock().unwrap();
                    let changed = state.progress != Some((*done, *total));
                    state.progress = Some((*done, *total));
                    (state.step.map(|(s, _)| s), changed)
                };
                if changed {
                    let mut fields = vec![("done", json!(done)), ("total", json!(total))];
                    if let Some(step) = step {
                        fields.insert(0, ("step", json!(step_name(step))));
                    }
                    self.write("progress", fields);
                }
            }
            Event::Problem { problem, .. } => {
                let step = self.0.lock().unwrap().step.map(|(s, _)| step_name(s));
                let mut fields = problem_fields(problem);
                if let Some(step) = step {
                    fields.insert(0, ("step", json!(step)));
                }
                self.write("error", fields);
            }
            _ => {}
        }
    }

    fn close_step(&self, state: &str) {
        let closing = {
            let mut s = self.0.lock().unwrap();
            s.progress = None;
            s.step.take()
        };
        if let Some((step, since)) = closing {
            self.write(
                "step",
                vec![
                    ("step", json!(step_name(step))),
                    ("state", json!(state)),
                    ("secs", json!(since.elapsed().as_secs())),
                ],
            );
        }
    }

    /// Closes the open step and writes `end`. A second call does nothing.
    pub fn finish(&self, result: &anyhow::Result<Outcome>) {
        if std::mem::replace(&mut self.0.lock().unwrap().finished, true) {
            return;
        }
        let (status, message) = match result {
            Ok(Outcome::Done) => ("done", None),
            Ok(Outcome::Cancelled) => ("cancelled", None),
            Ok(Outcome::Failed { message, .. }) => ("failed", Some(message.clone())),
            Err(error) => ("failed", Some(format!("{error:#}"))),
        };
        self.close_step(status);
        let secs = self.0.lock().unwrap().started.elapsed().as_secs();
        let mut fields = vec![("status", json!(status)), ("secs", json!(secs))];
        if let Some(message) = message {
            fields.push(("message", json!(message)));
        }
        self.write("end", fields);
    }

    /// `{"v":1,"t":<kind>,"at":<ms since the run began>,…fields}`, fields in the order given.
    fn write(&self, kind: &str, fields: Vec<(&str, Value)>) {
        let mut state = self.0.lock().unwrap();
        let at = state.started.elapsed().as_millis();
        let mut line = format!("{{\"v\":1,\"t\":{},\"at\":{at}", json!(kind));
        for (key, value) in fields {
            line.push_str(&format!(",{}:{value}", json!(key)));
        }
        line.push_str("}\n");
        for output in &mut state.outputs {
            let _ = output.write_all(line.as_bytes());
            let _ = output.flush();
        }
    }
}

fn problem_fields(problem: &Problem) -> Vec<(&'static str, Value)> {
    match problem {
        Problem::MissingTools {
            tools,
            manager,
            packages,
        } => {
            let mut by_manager = serde_json::Map::new();
            if let Some(manager) = manager {
                by_manager.insert((*manager).to_owned(), json!(packages));
            }
            vec![
                ("kind", json!("missing-tools")),
                ("tools", json!(tools)),
                ("packages", Value::Object(by_manager)),
            ]
        }
        Problem::NoGame => vec![("kind", json!("no-game"))],
        Problem::NotBuilt => vec![("kind", json!("not-built"))],
        Problem::LowMemory { available_mib } => vec![
            ("kind", json!("low-memory")),
            ("available_mib", json!(available_mib)),
        ],
        Problem::Setup { text } => vec![("kind", json!("setup")), ("text", json!(text))],
        Problem::Exit { code } => vec![("kind", json!("exit")), ("code", json!(code))],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobId;

    /// A Write that keeps what it gets, shared with the test.
    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn lines(buffer: &Buffer) -> Vec<Value> {
        String::from_utf8(buffer.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn a_failed_build_reads_as_steps_progress_an_error_and_the_end() {
        let buffer = Buffer::default();
        let report = Report::new(
            vec![Box::new(buffer.clone())],
            RunInfo {
                job: "build",
                steps: crate::builder::setup_steps(false),
                log: Path::new("/logs/build-1.log"),
                upstream: Some("37bb30f"),
            },
        );
        let (inner, seen) = EventSink::collecting();
        let sink = report.sink(inner);
        let job = JobId(1);
        sink.send(Event::Step {
            job,
            step: Step::Sdk,
        });
        sink.send(Event::Step {
            job,
            step: Step::Mesa,
        });
        for done in [1, 1, 2] {
            sink.send(Event::Progress {
                job,
                done,
                total: 9,
            });
        }
        sink.send(Event::Line {
            job,
            text: "not in the report".into(),
        });
        sink.send(Event::Problem {
            job,
            problem: Problem::MissingTools {
                tools: vec!["glslangValidator".into()],
                manager: Some("pacman"),
                packages: vec!["glslang".into()],
            },
        });
        let failed = Outcome::Failed {
            message: "Missing build tools".into(),
            tail: vec![],
        };
        report.finish(&Ok(failed.clone()));
        report.finish(&Ok(Outcome::Done));
        assert_eq!(
            seen.lock().unwrap().len(),
            7,
            "everything reaches the window"
        );

        let events = lines(&buffer);
        let kinds: Vec<String> = events
            .iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e["t"].as_str().unwrap(),
                    e.get("state")
                        .or(e.get("kind"))
                        .or(e.get("status"))
                        .or(e.get("done"))
                        .map(|v| v.to_string().replace('"', ""))
                        .unwrap_or_default()
                )
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "run ",
                "step start",
                "step done",
                "step start",
                "progress 1",
                "progress 2",
                "error missing-tools",
                "step failed",
                "end failed",
            ]
        );
        assert!(events.iter().all(|e| e["v"] == 1 && e["at"].is_u64()));
        assert_eq!(events[0]["steps"][2], "mesa");
        assert_eq!(events[0]["upstream"], "37bb30f");
        assert_eq!(events[4]["step"], "mesa");
        assert_eq!(events[6]["packages"]["pacman"][0], "glslang");
        assert_eq!(events[8]["message"], "Missing build tools");
        // Fields keep their order on the line: version and kind first.
        let first = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(first.starts_with("{\"v\":1,\"t\":\"run\",\"at\":"));
    }

    #[test]
    fn an_unwritable_report_does_not_stop_the_job() {
        let report = Report::to_file(
            Path::new("/nonexistent/folder/x.events.jsonl"),
            RunInfo {
                job: "play",
                steps: vec![Step::Shaders, Step::Play],
                log: Path::new("x.log"),
                upstream: None,
            },
        );
        let (inner, seen) = EventSink::collecting();
        report.sink(inner).send(Event::Step {
            job: JobId(2),
            step: Step::Play,
        });
        report.finish(&Err(anyhow::anyhow!("no")));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
