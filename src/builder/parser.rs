//! Turns script output into steps and progress. Fixtures in tests/fixtures/ hold the line shapes, written
//! from upstream main's scripts and sources; re-check them when upstream changes those messages.
//!
//! A line it does not know is `None`: it still goes to the log, and the step stays "working".
use super::Step;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    /// setup.sh `fetching <what>` (`fetching mesa mesa-26.3.1`, `fetching dxc.zip`, `fetching the windows sdk`).
    Fetching { what: String },
    /// setup.sh `building <x>`, `creating the prefix (…)`: a step began.
    StepStarted(Step),
    /// setup.sh `install first: a b c`.
    MissingTools(Vec<String>),
    /// ninja `[n/m] …` (from deps/<x>.log) or the warm-up's `<n> of <total>, <s> s`.
    Progress { done: u64, total: u64 },
    /// run.sh `no game: …`.
    NoGame,
    /// run.sh `not built yet: …`.
    NotBuilt,
    /// run.sh `not enough free memory: <n> MiB available`.
    LowMemory { available_mib: u64 },
    /// run.sh `Runtime: <proton or wine> | Binary: <exe>`: the game is starting.
    Runtime { runtime: String },
    /// setup.sh `deps/<x> has changes the patch does not: …`, `<url> is not the file expected`.
    SetupError(String),
}

/// setup.sh's `install first:` list: commands (`clang-cl widl`), or pkg-config modules with a version
/// (`libdrm >= 2.4.133 xcb wayland-protocols >= 1.49`), where an operator binds the words on either side.
fn requirements(list: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut words = list.split_whitespace();
    while let Some(word) = words.next() {
        if matches!(word, ">=" | "<=" | "=" | ">" | "<")
            && let Some(last) = out.last_mut()
        {
            last.push(' ');
            last.push_str(word);
            if let Some(version) = words.next() {
                last.push(' ');
                last.push_str(version);
            }
        } else {
            out.push(word.to_owned());
        }
    }
    out
}

pub fn classify(line: &str) -> Option<Parsed> {
    let clean = strip_ansi(line);
    let line = clean.trim();
    if let Some(what) = line.strip_prefix("fetching ") {
        return Some(Parsed::Fetching {
            what: what.to_owned(),
        });
    }
    if let Some(what) = line.strip_prefix("building ") {
        let step = match what {
            "mesa" => Step::Mesa,
            "vkd3d" => Step::Vkd3d,
            "victory" => Step::Victory,
            "wineserver" => Step::Wineserver,
            _ => return None,
        };
        return Some(Parsed::StepStarted(step));
    }
    if line.starts_with("creating the prefix (") && line.ends_with(')') {
        return Some(Parsed::StepStarted(Step::Prefix));
    }
    if let Some(tools) = line.strip_prefix("install first: ") {
        let tools = requirements(tools);
        return (!tools.is_empty()).then_some(Parsed::MissingTools(tools));
    }
    if let Some(rest) = line.strip_prefix("no game: ") {
        return (!rest.is_empty()).then_some(Parsed::NoGame);
    }
    if let Some(rest) = line.strip_prefix("not built yet: ") {
        return (!rest.is_empty()).then_some(Parsed::NotBuilt);
    }
    if let Some(rest) = line.strip_prefix("not enough free memory: ") {
        let value = rest.strip_suffix(" MiB available")?;
        return value
            .parse::<u64>()
            .ok()
            .map(|available_mib| Parsed::LowMemory { available_mib });
    }
    if let Some(rest) = line.strip_prefix("Runtime: ") {
        let (runtime, _) = rest.split_once(" | Binary: ")?;
        return (!runtime.is_empty()).then(|| Parsed::Runtime {
            runtime: runtime.to_owned(),
        });
    }
    if line.starts_with("deps/") && line.contains(" has changes the patch does not: ") {
        return Some(Parsed::SetupError(line.to_owned()));
    }
    if line.ends_with(" is not the file expected")
        && line
            .split_once(" is not the file expected")
            .is_some_and(|(url, _)| !url.is_empty())
    {
        return Some(Parsed::SetupError(line.to_owned()));
    }
    // `victory warm`'s summary, `<n> made in <s> s (…)`: during Play the pipelines are ready and the game opens.
    if let Some((made, rest)) = line.split_once(" made in ")
        && made.parse::<u64>().is_ok()
        && rest
            .split_once(" s (")
            .is_some_and(|(secs, _)| secs.parse::<u64>().is_ok())
    {
        return Some(Parsed::StepStarted(Step::Play));
    }
    // The title mapped and about to start (`mapped at      0x… (preferred 0x…)`): after warm's summary, or the
    // first sign the game is opening when pipeline preparation is off (VICTORY_WARM=0).
    if line
        .strip_prefix("mapped at ")
        .is_some_and(|rest| rest.trim_start().starts_with("0x"))
    {
        return Some(Parsed::StepStarted(Step::Play));
    }
    if let Some((done, total)) = parse_warm_progress(line) {
        return Some(Parsed::Progress { done, total });
    }
    None
}

fn parse_warm_progress(line: &str) -> Option<(u64, u64)> {
    if let Some(rest) = line.trim_start().strip_prefix('[') {
        let (done, rest) = rest.split_once('/')?;
        let (total, _) = rest.split_once(']')?;
        return Some((done.parse().ok()?, total.parse().ok()?));
    }
    let (done, rest) = line.split_once(" of ")?;
    let (total, _) = rest.split_once(", ")?;
    Some((done.trim().parse().ok()?, total.trim().parse().ok()?))
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => loop {
                    match chars.next() {
                        Some('\u{7}') | None => break,
                        Some('\u{1b}') if chars.peek() == Some(&'\\') => {
                            chars.next();
                            break;
                        }
                        Some(_) => {}
                    }
                },
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_every_fixture_line_and_ansi_wrapped_lines() {
        let fixtures = crate::testkit::fixture("");
        for entry in std::fs::read_dir(fixtures).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "txt") {
                continue;
            }
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let plain = classify(line);
                let wrapped = classify(&format!("\x1b[32m{line}\x1b[0m"));
                assert_eq!(wrapped, plain, "ANSI classification for {line:?}");
            }
        }
        assert_eq!(
            classify("building mesa"),
            Some(Parsed::StepStarted(Step::Mesa))
        );
        assert_eq!(
            classify("building wineserver"),
            Some(Parsed::StepStarted(Step::Wineserver))
        );
        assert_eq!(
            classify("50000 pipelines discovered in the game files before starting the game"),
            None
        );
    }

    #[test]
    fn warm_summary_means_the_game_is_starting() {
        assert_eq!(
            classify(
                "2743 made in 412 s (3 have no host pipeline, 0 ended their process); ms each: median 81.2, p90 310.0, p99 1200.4, most 9001, sum 640 s"
            ),
            Some(Parsed::StepStarted(Step::Play))
        );
        assert_eq!(
            classify(
                "0 made in 0 s (0 have no host pipeline, 0 ended their process); ms each: median 0.0, p90 0.0, p99 0.0, most 0, sum 0 s"
            ),
            Some(Parsed::StepStarted(Step::Play))
        );
        assert_eq!(classify("a shader made in 3 s (odd)"), None);
        assert_eq!(
            classify("mapped at      0x140000000 (preferred 0x140000000)"),
            Some(Parsed::StepStarted(Step::Play)),
            "with VICTORY_WARM=0 there is no summary: the title mapping says the game is opening"
        );
        assert_eq!(classify("mapped at the end"), None);
    }

    #[test]
    fn classifies_progress_and_never_panics_on_odd_input() {
        assert_eq!(
            classify("1000 of 50000, 21 s"),
            Some(Parsed::Progress {
                done: 1000,
                total: 50000
            })
        );
        for line in [
            "\x1b",
            "\x1b[",
            "\0",
            "install first: ",
            "not enough free memory: NaN MiB available",
            "Runtime: | Binary: exe",
            "\u{10ffff}",
        ] {
            let _ = classify(line);
        }
    }

    #[test]
    fn classifies_each_parsed_shape() {
        assert_eq!(
            classify("fetching mesa mesa-26.3.1"),
            Some(Parsed::Fetching {
                what: "mesa mesa-26.3.1".into()
            })
        );
        assert_eq!(
            classify("creating the prefix (runtime: wine)"),
            Some(Parsed::StepStarted(Step::Prefix))
        );
        assert_eq!(
            classify("building mesa"),
            Some(Parsed::StepStarted(Step::Mesa))
        );
        assert_eq!(
            classify("building vkd3d"),
            Some(Parsed::StepStarted(Step::Vkd3d))
        );
        assert_eq!(
            classify("building victory"),
            Some(Parsed::StepStarted(Step::Victory))
        );
        assert_eq!(
            classify("building wineserver"),
            Some(Parsed::StepStarted(Step::Wineserver))
        );
        assert_eq!(
            classify("install first: clang-cl widl"),
            Some(Parsed::MissingTools(vec!["clang-cl".into(), "widl".into()]))
        );
        assert_eq!(
            classify("install first: libdrm >= 2.4.133 xcb wayland-protocols >= 1.49"),
            Some(Parsed::MissingTools(vec![
                "libdrm >= 2.4.133".into(),
                "xcb".into(),
                "wayland-protocols >= 1.49".into(),
            ]))
        );
        assert_eq!(
            classify("[12/60] compiling"),
            Some(Parsed::Progress {
                done: 12,
                total: 60
            })
        );
        assert_eq!(
            classify("12 of 60, 3 s"),
            Some(Parsed::Progress {
                done: 12,
                total: 60
            })
        );
        assert_eq!(classify("no game: configure GAME"), Some(Parsed::NoGame));
        assert_eq!(classify("not built yet: run setup"), Some(Parsed::NotBuilt));
        assert_eq!(
            classify("not enough free memory: 1800 MiB available"),
            Some(Parsed::LowMemory {
                available_mib: 1800
            })
        );
        assert_eq!(
            classify("Runtime: /proton | Binary: /victory.exe"),
            Some(Parsed::Runtime {
                runtime: "/proton".into()
            })
        );
        assert!(matches!(
            classify("deps/mesa has changes the patch does not: keep them"),
            Some(Parsed::SetupError(_))
        ));
        assert!(matches!(
            classify("https://example.invalid/a is not the file expected"),
            Some(Parsed::SetupError(_))
        ));
        assert_eq!(
            classify("\x1b]8;;https://example.invalid\x07fetching mesa\x1b]8;;\x07"),
            Some(Parsed::Fetching {
                what: "mesa".into()
            })
        );
    }
}
