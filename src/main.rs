//! xmem Launcher: builds VIctory-xmem from upstream, keeps each profile's Proton prefix and saves, and plays.
//!

mod app;
mod backups;
mod builder;
mod cli;
mod controller;
mod desktop;
mod events;
mod flows;
mod fsx;
mod i18n;
mod jobs;
mod logbook;
mod paths;
mod play;
mod prefs;
mod profiles;
mod proton;
mod renderer;
mod report;
mod settings;
mod source;
mod steam;
mod storage;
#[cfg(test)]
mod testkit;
mod ui_events;
mod update;
mod views;

use std::process::ExitCode;

/// What the command line asks for. Parsed by hand: the launcher takes few flags (Longshot does the same).
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// Open the window.
    Window,
    /// Start up without a window and report whether everything the launcher needs loads (the updater runs this on
    /// a staged release before swapping it in).
    SelfCheck,
    /// Play without the launcher window (Steam tiles and desktop shortcuts).
    Play {
        profile: Option<String>,
    },
    /// `setup [steps…]` / `run shaders|play`: upstream's scripts through the launcher (cli.rs).
    Wrapped {
        what: cli::Wrapped,
        profile: Option<String>,
        json: bool,
    },
    /// `prerequisites [--json]`: what the build needs that this system lacks (cli.rs).
    Prerequisites {
        json: bool,
    },
    /// Go back to the previous launcher version (update::files).
    Rollback,
    Version,
    Help,
    /// Render one page off screen to a PNG (review shots; nothing appears on the display).
    Screenshot {
        page: String,
        out: String,
        size: (u32, u32),
        section: Option<String>,
        demo: Option<String>,
        step: Option<i32>,
    },
}

/// `setup [steps…] [--profile <id>] [--json]` or `run shaders|play [--profile <id>] [--json]`.
fn parse_wrapped(name: &str, rest: &[String]) -> Result<Command, String> {
    let mut profile = None;
    let mut json = false;
    let mut words = Vec::new();
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--profile" => profile = Some(it.next().ok_or("--profile needs a profile id")?.clone()),
            flag if flag.starts_with("--") => return Err(format!("unknown argument {flag}")),
            word => words.push(word.to_owned()),
        }
    }
    let what = if name == "setup" {
        cli::Wrapped::Setup(words)
    } else {
        match words.as_slice() {
            [mode] if mode == "shaders" => cli::Wrapped::Run(play::RunMode::Shaders),
            [mode] if mode == "play" => cli::Wrapped::Run(play::RunMode::Play),
            _ => return Err("run takes shaders or play".into()),
        }
    };
    Ok(Command::Wrapped {
        what,
        profile,
        json,
    })
}

fn parse(args: &[String]) -> Result<Command, String> {
    if let Some(name @ ("setup" | "run")) = args.first().map(String::as_str) {
        return parse_wrapped(name, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("prerequisites") {
        return match &args[1..] {
            [] => Ok(Command::Prerequisites { json: false }),
            [flag] if flag == "--json" => Ok(Command::Prerequisites { json: true }),
            _ => Err("prerequisites takes only --json".into()),
        };
    }
    let mut command = Command::Window;
    let mut profile = None;
    let mut screenshot_section = None;
    let mut screenshot_demo = None;
    let mut screenshot_step = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--self-check" => command = Command::SelfCheck,
            "--play" => command = Command::Play { profile: None },
            "--profile" => profile = Some(it.next().ok_or("--profile needs a profile id")?.clone()),
            "--rollback" => command = Command::Rollback,
            "--screenshot-section" => {
                screenshot_section = Some(
                    it.next()
                        .ok_or("--screenshot-section needs a section")?
                        .clone(),
                )
            }
            "--screenshot-demo" => {
                screenshot_demo = Some(
                    it.next()
                        .ok_or("--screenshot-demo needs build, failed or controller")?
                        .clone(),
                )
            }
            "--screenshot-step" => {
                let value = it
                    .next()
                    .ok_or("--screenshot-step needs a number from 1 to 5")?;
                let step: i32 = value
                    .parse()
                    .map_err(|_| "screenshot step must be 1 to 5")?;
                if !(1..=5).contains(&step) {
                    return Err("screenshot step must be 1 to 5".into());
                }
                screenshot_step = Some(step - 1);
            }
            "--version" => command = Command::Version,
            "--screenshot" => {
                let page = it.next().ok_or("--screenshot needs a page")?.clone();
                let out = it
                    .next()
                    .ok_or("--screenshot needs an output file")?
                    .clone();
                let mut size = (1280, 800);
                if let Some(spec) = it.clone().next().filter(|s| !s.starts_with("--")) {
                    let (w, h) = spec.split_once('x').ok_or("size is WIDTHxHEIGHT")?;
                    size = (
                        w.parse().map_err(|_| "bad width")?,
                        h.parse().map_err(|_| "bad height")?,
                    );
                    it.next();
                }
                command = Command::Screenshot {
                    page,
                    out,
                    size,
                    section: screenshot_section.clone(),
                    demo: screenshot_demo.clone(),
                    step: screenshot_step,
                };
            }
            "--help" | "-h" => command = Command::Help,
            // Read by app.rs before the window is made (Slint's software renderer).
            "--software-renderer" => {}
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if let Command::Screenshot {
        section,
        demo,
        step,
        ..
    } = &mut command
    {
        *section = screenshot_section;
        *demo = screenshot_demo;
        *step = screenshot_step;
    }
    if let Command::Play { profile: p } = &mut command {
        *p = profile;
    } else if profile.is_some() {
        return Err("--profile goes with --play".into());
    }
    Ok(command)
}

const USAGE: &str = "usage: xmem-launcher setup [sdk|dlls|mesa|vkd3d|wine|prefix|victory|fsr4]... [--profile <id>] [--json]\n       xmem-launcher run shaders|play [--profile <id>] [--json]\n       xmem-launcher prerequisites [--json]\n       xmem-launcher [--play [--profile <id>]] [--self-check] [--rollback] [--screenshot <page> <file.png> [WIDTHxHEIGHT] [--screenshot-step 1..5] [--screenshot-section <name>] [--screenshot-demo build|failed|update|controller|shortcuts|shortcuts-built|upscaling|menu]] [--software-renderer] [--version]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Command::Wrapped {
        what,
        profile,
        json,
    } = &command
    {
        return match cli::wrapped(what, profile.as_deref(), *json) {
            Ok(outcome) => {
                if let events::Outcome::Failed { message, .. } = &outcome
                    && !json
                {
                    eprintln!("error: {message}");
                }
                ExitCode::from(cli::exit_code(&outcome))
            }
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::FAILURE
            }
        };
    }
    if let Command::Prerequisites { json } = command {
        return ExitCode::from(cli::prerequisites(json));
    }
    let result = match command {
        Command::Wrapped { .. } | Command::Prerequisites { .. } => unreachable!("handled above"),
        Command::Window => app::run(args.iter().any(|a| a == "--software-renderer")),
        Command::SelfCheck => app::self_check(),
        Command::Play { profile } => play::play_headless(profile.as_deref()),
        Command::Rollback => crate::paths::resolve(&|name| std::env::var_os(name))
            .and_then(|paths| update::rollback(&paths)),
        Command::Screenshot {
            page,
            out,
            size,
            section,
            demo,
            step,
        } => app::screenshot(
            &page,
            std::path::Path::new(&out),
            size,
            section.as_deref(),
            demo.as_deref(),
            step,
        ),
        Command::Version => {
            println!("{}", update::files::Build::own().line());
            Ok(())
        }
        Command::Help => {
            println!("{USAGE}");
            Ok(())
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn command_line() {
        assert_eq!(parse(&args(&[])), Ok(Command::Window));
        assert_eq!(parse(&args(&["--software-renderer"])), Ok(Command::Window));
        assert_eq!(
            parse(&args(&["--play"])),
            Ok(Command::Play { profile: None })
        );
        assert_eq!(
            parse(&args(&["--play", "--profile", "p-1a2b3c4d"])),
            Ok(Command::Play {
                profile: Some("p-1a2b3c4d".into())
            })
        );
        assert!(parse(&args(&["--profile", "default"])).is_err());
        assert!(parse(&args(&["--profile"])).is_err());
        assert!(parse(&args(&["--nope"])).is_err());
        assert_eq!(
            parse(&args(&["setup", "mesa", "vkd3d", "--json"])),
            Ok(Command::Wrapped {
                what: cli::Wrapped::Setup(vec!["mesa".into(), "vkd3d".into()]),
                profile: None,
                json: true,
            })
        );
        assert_eq!(
            parse(&args(&["run", "play", "--profile", "p-1a2b3c4d"])),
            Ok(Command::Wrapped {
                what: cli::Wrapped::Run(play::RunMode::Play),
                profile: Some("p-1a2b3c4d".into()),
                json: false,
            })
        );
        assert!(parse(&args(&["run", "build"])).is_err());
        assert_eq!(
            parse(&args(&["prerequisites", "--json"])),
            Ok(Command::Prerequisites { json: true })
        );
        assert!(parse(&args(&["prerequisites", "mesa"])).is_err());
        assert!(parse(&args(&["setup", "--fast"])).is_err());
        assert_eq!(
            parse(&args(&["--screenshot", "home", "/t/a.png", "800x600"])),
            Ok(Command::Screenshot {
                page: "home".into(),
                out: "/t/a.png".into(),
                size: (800, 600),
                section: None,
                demo: None,
                step: None,
            })
        );
        assert_eq!(
            parse(&args(&[
                "--screenshot",
                "settings",
                "/t/s.png",
                "--screenshot-section",
                "Storage"
            ])),
            Ok(Command::Screenshot {
                page: "settings".into(),
                out: "/t/s.png".into(),
                size: (1280, 800),
                section: Some("Storage".into()),
                demo: None,
                step: None
            })
        );
        assert_eq!(
            parse(&args(&[
                "--screenshot",
                "launch",
                "/t/l.png",
                "--screenshot-demo",
                "failed"
            ])),
            Ok(Command::Screenshot {
                page: "launch".into(),
                out: "/t/l.png".into(),
                size: (1280, 800),
                section: None,
                demo: Some("failed".into()),
                step: None
            })
        );
        assert!(parse(&args(&["--screenshot", "home"])).is_err());
        assert_eq!(
            parse(&args(&[
                "--screenshot",
                "setup",
                "/t/setup.png",
                "1024x700",
                "--screenshot-step",
                "3"
            ])),
            Ok(Command::Screenshot {
                page: "setup".into(),
                out: "/t/setup.png".into(),
                size: (1024, 700),
                section: None,
                demo: None,
                step: Some(2),
            })
        );
        assert!(
            parse(&args(&[
                "--screenshot",
                "setup",
                "/t/s.png",
                "--screenshot-step",
                "0"
            ]))
            .is_err()
        );
    }
}
