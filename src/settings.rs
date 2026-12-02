//! Profile settings and `run.conf`: the writer, the reader and validation.
//!
//! The catalog is data (`assets/settings.toml`). A profile stores only values that differ from the default, plus
//! the advanced `KEY=VALUE` lines. `render_run_conf` turns them, with the launcher's own keys, into the file
//! `env.sh` and `run.sh` source.
use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const CATALOG: &str = include_str!("../assets/settings.toml");

/// Keys the launcher writes itself (`GAME`, `PROTON`) or must never write (`WINEPREFIX`, `VICTORY_DATA_DIR`: env.sh
/// derives them from `source/local`, and writing them would split setup.sh's prefix from run.sh's). The advanced
/// editor refuses them and importing an old run.conf drops them.
pub const RESERVED: &[&str] = &["GAME", "PROTON", "WINEPREFIX", "VICTORY_DATA_DIR"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Game,
    Display,
    /// How the scene reaches the output size: one choice (the `upscaler` composite).
    Upscaling,
    /// AMD's and lsfg-vk's frame generation: one at a time.
    #[serde(rename = "framegen")]
    FrameGen,
    Graphics,
    /// The game's own level-of-detail settings.
    Detail,
    /// RAGE 9 engine detail (shadows, volumetrics, foliage): each optional.
    Engine,
    Performance,
    /// How the game's memory is split between system RAM and the card.
    Memory,
    /// Logging and switches meant for comparing runs.
    Diagnostics,
    Audio,
    Controller,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bool,
    Choice,
    Int,
    Resolution,
    Text,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Setting {
    pub key: String,
    pub group: Group,
    pub kind: Kind,
    pub default: String,
    pub label: String,
    pub help: String,
    pub source: String,
    #[serde(default)]
    pub on: Option<String>,
    #[serde(default)]
    pub off: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub choice_labels: Vec<String>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
    /// `choices` are suggestions: any valid value may be typed instead (the launcher offers Custom…).
    #[serde(default)]
    pub custom: bool,
    /// A `setup.sh` step this needs (e.g. `fsr4`); the builder runs it when the setting is not the default.
    #[serde(default)]
    pub needs: Option<String>,
    /// The longer explanation behind the row's ? button. Empty: no button.
    #[serde(default)]
    pub details: String,
    /// More variables written with this one whenever it is not the default (native render resolution also picks the
    /// game's own upscaler). The advanced editor refuses them, as they belong to this setting.
    #[serde(default)]
    pub also: BTreeMap<String, String>,
    /// Settings that cannot work together with this one: turning this on turns them back to their default (off).
    /// Listed on both sides.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// A setting that must be on for this one to do anything; the row is greyed out while it is off.
    #[serde(default)]
    pub requires: Option<String>,
    /// Written to run.conf even at the default, where leaving it out means something else upstream
    /// (`VICTORY_OUTPUT`: FSR 4 goes to 3840x2160 when it is unset).
    #[serde(default)]
    pub write_default: bool,
    /// No row of its own: a composite shows it.
    #[serde(default)]
    pub hidden: bool,
    /// A launcher-side choice that writes other settings (`sets`); its own key is never written.
    #[serde(default)]
    pub composite: bool,
    /// A composite's choices → the values they give the settings it covers (the others go back to their defaults).
    #[serde(default)]
    pub sets: BTreeMap<String, BTreeMap<String, String>>,
    /// A warning the row shows (a known upstream problem with the setting): always, or only for `caution_on`.
    #[serde(default)]
    pub caution: String,
    /// The values (a composite's choices) `caution` is shown for; empty: every value.
    #[serde(default)]
    pub caution_on: Vec<String>,
}

impl Setting {
    /// The settings a composite writes.
    pub fn covers(&self) -> std::collections::BTreeSet<&str> {
        self.sets
            .values()
            .flat_map(|set| set.keys().map(String::as_str))
            .collect()
    }

    /// Whether `value` turns this setting on: a bool's on value, else anything but empty, `0` or the off value.
    pub fn is_on(&self, value: &str) -> bool {
        match self.kind {
            Kind::Bool => value == self.on.as_deref().unwrap_or("on"),
            _ => !value.is_empty() && value != "0" && Some(value) != self.off.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Catalog {
    pub setting: Vec<Setting>,
}

impl Catalog {
    /// The catalog built into the launcher.
    pub fn builtin() -> Result<Self> {
        toml::from_str(CATALOG).context("assets/settings.toml")
    }

    pub fn get(&self, key: &str) -> Option<&Setting> {
        self.setting.iter().find(|s| s.key == key)
    }

    /// The setting that writes `key` alongside its own (`also`), if any.
    pub fn owner_of(&self, key: &str) -> Option<&Setting> {
        self.setting.iter().find(|s| s.also.contains_key(key))
    }
}

impl SettingsValues {
    /// `setting`'s value in this profile: the stored one, else the default.
    pub fn value_of<'a>(&'a self, setting: &'a Setting) -> &'a str {
        self.curated
            .get(&setting.key)
            .map_or(setting.default.as_str(), String::as_str)
    }
}

/// `setting`'s value in `values`. A composite's is the first choice whose settings all hold its values, else its
/// default.
pub fn current(catalog: &Catalog, values: &SettingsValues, setting: &Setting) -> String {
    if !setting.composite {
        return values.value_of(setting).to_owned();
    }
    setting
        .choices
        .iter()
        .find(|choice| {
            setting.sets.get(*choice).is_some_and(|set| {
                !set.is_empty()
                    && set.iter().all(|(key, value)| {
                        catalog
                            .get(key)
                            .is_some_and(|covered| values.value_of(covered) == value)
                    })
            })
        })
        .cloned()
        .unwrap_or_else(|| setting.default.clone())
}

/// Sets a composite to `choice`: the settings it covers go back to their defaults, then take the choice's values.
pub fn choose(
    catalog: &Catalog,
    values: &mut SettingsValues,
    setting: &Setting,
    choice: &str,
) -> Result<()> {
    anyhow::ensure!(
        setting.choices.iter().any(|c| c == choice),
        "Choose one of the listed options."
    );
    for key in setting.covers() {
        values.curated.remove(key);
    }
    for (key, value) in setting.sets.get(choice).into_iter().flatten() {
        let covered = catalog
            .get(key)
            .context("a composite covers an unknown setting")?;
        validate(catalog, key, value, false).map_err(|e| anyhow::anyhow!("{e:?}"))?;
        if *value != covered.default {
            values.curated.insert(key.clone(), value.clone());
        }
    }
    Ok(())
}

/// The in-game menu's settings in `menu.conf`, as run.sh takes them: plain `NAME=value` lines (letters, digits and
/// `._-` in the value), the last one of a name winning.
pub fn menu_overrides(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, value)| {
            !key.is_empty()
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// After `key` is set: turns off the settings it conflicts with that are on, and says which (their keys).
pub fn resolve_conflicts(catalog: &Catalog, values: &mut SettingsValues, key: &str) -> Vec<String> {
    let Some(setting) = catalog.get(key) else {
        return Vec::new();
    };
    if !setting.is_on(values.value_of(setting)) {
        return Vec::new();
    }
    let mut turned_off = Vec::new();
    for other in setting.conflicts.iter().filter_map(|k| catalog.get(k)) {
        if other.is_on(values.value_of(other)) {
            values.curated.remove(&other.key);
            turned_off.push(other.key.clone());
        }
    }
    turned_off
}

/// A profile's settings, as stored in profile.json.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsValues {
    /// Catalog key → value, only where it differs from the default.
    pub curated: BTreeMap<String, String>,
    /// Advanced editor lines in order. Keys are environment variable names, never a reserved one.
    pub advanced: Vec<(String, String)>,
}

/// Why a value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    UnknownKey,
    Reserved,
    NotAName,
    BadValue(String),
}

/// Result of importing a hand-written `run.conf`. Invalid curated values are reported and skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub values: SettingsValues,
    pub launcher: BTreeMap<String, String>,
    pub dropped: Vec<(String, String)>,
}

/// What the launcher itself adds to run.conf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherKeys<'a> {
    /// The game dump folder.
    pub game: &'a Path,
    /// The Proton folder (has `files/bin/wine`).
    pub proton: &'a Path,
}

/// Checks one value against its catalog entry (or, for an advanced line, the name and the reserved list).
pub fn validate(catalog: &Catalog, key: &str, value: &str, advanced: bool) -> Result<(), Invalid> {
    if advanced {
        let mut chars = key.chars();
        let valid_start = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if !valid_start || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Invalid::NotAName);
        }
        if RESERVED.contains(&key) {
            return Err(Invalid::Reserved);
        }
        if catalog.get(key).is_some() || catalog.owner_of(key).is_some() {
            return Err(Invalid::BadValue(
                "Use this setting in the curated controls.".into(),
            ));
        }
        if value.contains(['\0', '\r', '\n']) {
            return Err(Invalid::BadValue(
                "Value cannot contain NUL or a line break.".into(),
            ));
        }
        return Ok(());
    }

    let setting = catalog.get(key).ok_or(Invalid::UnknownKey)?;
    let bad = |reason: &str| Invalid::BadValue(reason.to_owned());
    match setting.kind {
        Kind::Bool => {
            if value != setting.on.as_deref().unwrap_or("on")
                && value != setting.off.as_deref().unwrap_or("off")
            {
                return Err(bad("Choose on or off."));
            }
        }
        Kind::Choice => {
            if !setting.choices.iter().any(|choice| choice == value) {
                return Err(bad("Choose one of the listed options."));
            }
        }
        Kind::Int => {
            let parsed = value.parse::<i64>().ok();
            if parsed.is_none_or(|n| {
                n < setting.min.unwrap_or(i64::MIN) || n > setting.max.unwrap_or(i64::MAX)
            }) {
                return Err(bad("Enter a whole number within the allowed range."));
            }
        }
        Kind::Resolution => {
            if value.is_empty() && setting.default.is_empty() {
                return Ok(());
            }
            let normalized = normalise(value);
            // A listed size (VICTORY_OUTPUT: the title's own modes; anything else is ignored upstream).
            if !setting.choices.is_empty() && !setting.custom {
                if !setting.choices.contains(&normalized) {
                    return Err(bad("Choose one of the listed options."));
                }
                return Ok(());
            }
            let Some((width, height)) = normalized.split_once('x') else {
                return Err(bad("Enter a size as WIDTHxHEIGHT."));
            };
            let valid_dimension =
                |part: &str| part.parse::<u32>().is_ok_and(|n| (1..=16384).contains(&n));
            if !valid_dimension(width) || !valid_dimension(height) || height.contains('x') {
                return Err(bad("Width and height must be from 1 to 16384."));
            }
        }
        Kind::Text => {
            if value.chars().any(char::is_control) {
                return Err(bad("Text cannot contain control characters."));
            }
        }
    }
    Ok(())
}

/// Accept the multiplication sign in resolution fields and write the shell-friendly `x` form.
pub fn normalise(value: &str) -> String {
    value.replace('×', "x")
}

/// The run.conf text: a header saying the launcher writes it, the launcher keys, then curated values that differ
/// from the default, then advanced lines. Every value is single-quoted for bash (`'` → `'\''`).
pub fn render_run_conf(
    catalog: &Catalog,
    keys: &LauncherKeys<'_>,
    values: &SettingsValues,
) -> String {
    let mut output = String::from(
        "# Written by xmem Launcher. Edit in the launcher: changes here are replaced.\n",
    );
    output.push_str(&format!(
        "GAME={}\n",
        shell_quote(&keys.game.to_string_lossy())
    ));
    output.push_str(&format!(
        "PROTON={}\n",
        shell_quote(&keys.proton.to_string_lossy())
    ));
    for setting in catalog.setting.iter().filter(|s| !s.composite) {
        let value = values.value_of(setting);
        let changed = value != setting.default;
        if !(changed || setting.write_default)
            || validate(catalog, &setting.key, value, false).is_err()
        {
            continue;
        }
        let value = if setting.kind == Kind::Resolution {
            normalise(value)
        } else {
            value.to_owned()
        };
        output.push_str(&format!("{}={}\n", setting.key, shell_quote(&value)));
        if changed {
            for (key, value) in &setting.also {
                output.push_str(&format!("{}={}\n", key, shell_quote(value)));
            }
        }
    }
    for (key, value) in &values.advanced {
        if RESERVED.contains(&key.as_str())
            || catalog.get(key).is_some()
            || catalog.owner_of(key).is_some()
            || validate(catalog, key, value, true).is_err()
        {
            continue;
        }
        output.push_str(&format!("{}={}\n", key, shell_quote(value)));
    }
    output
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Imports assignments without executing shell code or expanding variables.
pub fn import_run_conf_report(catalog: &Catalog, text: &str) -> ImportReport {
    let mut report = ImportReport {
        values: SettingsValues::default(),
        launcher: BTreeMap::new(),
        dropped: Vec::new(),
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let assignment = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let Some((key, raw_value)) = assignment.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if validate_name(key).is_err() {
            continue;
        }
        let Some(value) = parse_value(raw_value.trim()) else {
            continue;
        };
        if RESERVED.contains(&key) {
            report.launcher.insert(key.to_owned(), value);
        } else if let Some(setting) = catalog.get(key) {
            if validate(catalog, key, &value, false).is_err() {
                report.dropped.push((key.to_owned(), value));
            } else if value != setting.default {
                let value = if setting.kind == Kind::Resolution {
                    normalise(&value)
                } else {
                    value
                };
                report.values.curated.insert(key.to_owned(), value);
            }
        } else if let Some(owner) = catalog.owner_of(key) {
            // Written by its setting (native render resolution's VICTORY_UPSCALER=6); any other value is dropped.
            if owner.also.get(key) != Some(&value) {
                report.dropped.push((key.to_owned(), value));
            }
        } else if validate(catalog, key, &value, true).is_ok() {
            report.values.advanced.retain(|(old_key, _)| old_key != key);
            report.values.advanced.push((key.to_owned(), value));
        }
    }
    report
}

fn validate_name(key: &str) -> Result<(), Invalid> {
    let mut chars = key.chars();
    if !chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(Invalid::NotAName);
    }
    Ok(())
}

fn parse_value(raw: &str) -> Option<String> {
    if let Some(rest) = raw.strip_prefix('\'') {
        let mut value = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if c == '\'' {
                let tail = &rest[i + 1..];
                if tail.starts_with("\\''") {
                    value.push('\'');
                    for _ in 0..3 {
                        chars.next();
                    }
                } else {
                    return tail_ok(tail).then_some(value);
                }
            } else {
                value.push(c);
            }
        }
        return None;
    }
    if let Some(rest) = raw.strip_prefix('"') {
        let mut value = String::new();
        let mut escaped = false;
        for (i, c) in rest.char_indices() {
            if escaped {
                if c == '"' || c == '\\' {
                    value.push(c);
                } else {
                    value.push('\\');
                    value.push(c);
                }
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                return tail_ok(&rest[i + 1..]).then_some(value);
            } else {
                value.push(c);
            }
        }
        return None;
    }
    let bare = raw
        .split_once(" #")
        .map_or(raw, |(value, _)| value)
        .trim_end();
    Some(bare.to_owned())
}

fn tail_ok(tail: &str) -> bool {
    let tail = tail.trim_start();
    tail.is_empty() || tail.starts_with('#')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn builtin_catalog_is_consistent() {
        let catalog = Catalog::builtin().unwrap();
        assert!(catalog.setting.len() >= 10);
        let mut keys: Vec<_> = catalog.setting.iter().map(|s| s.key.as_str()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), catalog.setting.len(), "keys are unique");
        for s in &catalog.setting {
            assert!(!RESERVED.contains(&s.key.as_str()), "{} is reserved", s.key);
            match s.kind {
                Kind::Bool => {
                    let (on, off) = (s.on.as_deref().unwrap(), s.off.as_deref().unwrap());
                    assert!(s.default == on || s.default == off, "{}", s.key);
                }
                Kind::Choice => {
                    assert_eq!(s.choices.len(), s.choice_labels.len(), "{}", s.key);
                    assert!(s.choices.contains(&s.default), "{}", s.key);
                }
                Kind::Int => assert!(s.min.is_some() && s.max.is_some(), "{}", s.key),
                Kind::Resolution | Kind::Text => {}
            }
        }
    }

    #[test]
    fn validates_each_setting_kind_and_advanced_names() {
        let c = Catalog::builtin().unwrap();
        assert_eq!(
            validate(&c, "NO_SUCH_SETTING", "x", false),
            Err(Invalid::UnknownKey)
        );
        assert!(validate(&c, "VICTORY_FULLSCREEN", "1", false).is_ok());
        assert!(validate(&c, "VICTORY_FULLSCREEN", "yes", false).is_err());
        assert!(validate(&c, "CONSOLE", "series-s", false).is_ok());
        assert!(validate(&c, "CONSOLE", "series-y", false).is_err());
        assert!(validate(&c, "KEEP_FREE", "65536", false).is_ok());
        assert!(validate(&c, "KEEP_FREE", "65537", false).is_err());
        // Only the title's own modes, or native: upstream ignores any other size.
        assert!(validate(&c, "VICTORY_OUTPUT", "1920×1080", false).is_ok());
        assert!(validate(&c, "VICTORY_OUTPUT", "native", false).is_ok());
        assert!(validate(&c, "VICTORY_OUTPUT", "16384×1", false).is_err());
        assert!(validate(&c, "VICTORY_OUTPUT", "3840x2", false).is_err());
        assert_eq!(normalise("1920×1080"), "1920x1080");
        assert!(validate(&c, "VICTORY_OUTPUT", "0x1080", false).is_err());
        assert!(validate(&c, "VICTORY_FULLSCREEN_RES", "", false).is_ok());
        assert!(validate(&c, "VICTORY_OUTPUT", "", false).is_err());
        assert!(validate(&c, "VICTORY_PAD_FOCUS", "0", false).is_ok());
        let text_catalog = Catalog {
            setting: vec![Setting {
                key: "TEXT_SETTING".into(),
                group: Group::Game,
                kind: Kind::Text,
                default: String::new(),
                label: "Text setting".into(),
                help: "A plain text setting.".into(),
                source: "test".into(),
                on: None,
                off: None,
                choices: Vec::new(),
                choice_labels: Vec::new(),
                min: None,
                max: None,
                custom: false,
                needs: None,
                details: String::new(),
                also: BTreeMap::new(),
                conflicts: Vec::new(),
                requires: None,
                write_default: false,
                hidden: false,
                composite: false,
                sets: BTreeMap::new(),
                caution: String::new(),
                caution_on: Vec::new(),
            }],
        };
        assert!(validate(&text_catalog, "TEXT_SETTING", "plain text", false).is_ok());
        assert!(validate(&text_catalog, "TEXT_SETTING", "bad\ttext", false).is_err());
        assert!(validate(&c, "SOME_KEY", "ok", true).is_ok());
        assert_eq!(validate(&c, "BAD-NAME", "x", true), Err(Invalid::NotAName));
        assert_eq!(validate(&c, "GAME", "x", true), Err(Invalid::Reserved));
        assert!(matches!(
            validate(&c, "KEEP_FREE", "1", true),
            Err(Invalid::BadValue(_))
        ));
        assert!(validate(&c, "SOME_KEY", "a\nb", true).is_err());
    }

    #[test]
    fn renders_exact_shape_and_bash_round_trips_values() {
        let c = Catalog::builtin().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let run_conf = temp.path().join("run.conf");
        let game = Path::new("/games/O'Brien dump");
        let proton = Path::new("/opt/GE Proton");
        let keys = LauncherKeys { game, proton };
        let mut values = SettingsValues::default();
        values
            .curated
            .insert("VICTORY_OUTPUT".into(), "1920x1080".into());
        values.curated.insert("MUTE".into(), "1".into());
        values
            .curated
            .insert("UNKNOWN_SETTING".into(), "ignored".into());
        values
            .advanced
            .push(("EXTRA_VALUE".into(), "spaces ' $HOME \\ slash".into()));
        values.advanced.push(("WINEPREFIX".into(), "/wrong".into()));
        let rendered = render_run_conf(&c, &keys, &values);
        assert_eq!(
            rendered,
            "# Written by xmem Launcher. Edit in the launcher: changes here are replaced.\n\
GAME='/games/O'\\''Brien dump'\n\
PROTON='/opt/GE Proton'\n\
VICTORY_OUTPUT='1920x1080'\n\
MUTE='1'\n\
EXTRA_VALUE='spaces '\\'' $HOME \\ slash'\n"
        );
        std::fs::write(&run_conf, &rendered).unwrap();
        let output = Command::new("bash")
            .args([
                "-c",
                "set -a; . \"$1\"; env -0",
                "_",
                run_conf.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let env: BTreeMap<String, String> = output
            .stdout
            .split(|b| *b == 0)
            .filter_map(|entry| {
                let separator = entry.iter().position(|b| *b == b'=')?;
                Some((
                    String::from_utf8(entry[..separator].to_vec()).ok()?,
                    String::from_utf8(entry[separator + 1..].to_vec()).ok()?,
                ))
            })
            .collect();
        assert_eq!(env["GAME"], game.to_string_lossy());
        assert_eq!(env["PROTON"], proton.to_string_lossy());
        assert_eq!(env["EXTRA_VALUE"], "spaces ' $HOME \\ slash");
        assert_eq!(env["VICTORY_OUTPUT"], "1920x1080");
        assert_eq!(env["MUTE"], "1");
        assert!(!env.contains_key("WINEPREFIX"));
    }

    #[test]
    fn imports_shell_assignment_subset_and_reports_invalid_curated_values() {
        let c = Catalog::builtin().unwrap();
        let imported = import_run_conf_report(
            &c,
            "\
            # heading\n\
            export GAME='/games/a b' # dump\n\
            PROTON=\"/opt/GE\\\"Proton\\\\x\" # path\n\
            CONSOLE=series-s\n\
            VICTORY_OUTPUT='1920x1080'\n\
            MUTE=1 # on\n\
            EXTRA='literal $HOME'\n\
            OTHER=\"double \\\"quote\\\" and \\\\ slash\"\n\
            WINEPREFIX=/ignored\n\
            KEEP_FREE=999999\n\
            not an assignment\n",
        );
        assert_eq!(imported.launcher["GAME"], "/games/a b");
        assert_eq!(imported.launcher["PROTON"], "/opt/GE\"Proton\\x");
        assert_eq!(imported.launcher["WINEPREFIX"], "/ignored");
        assert_eq!(imported.values.curated["CONSOLE"], "series-s");
        assert_eq!(imported.values.curated["VICTORY_OUTPUT"], "1920x1080");
        assert_eq!(imported.values.curated["MUTE"], "1");
        assert_eq!(
            imported.values.advanced,
            vec![
                ("EXTRA".into(), "literal $HOME".into()),
                ("OTHER".into(), "double \"quote\" and \\ slash".into())
            ]
        );
        assert_eq!(
            imported.dropped,
            vec![("KEEP_FREE".into(), "999999".into())]
        );
    }

    #[test]
    fn import_render_import_is_stable_and_defaults_are_omitted() {
        let c = Catalog::builtin().unwrap();
        let source = "VICTORY_OUTPUT=1920×1080\nVICTORY_FULLSCREEN=0\nCUSTOM=first\nCUSTOM=last\n";
        let imported = import_run_conf_report(&c, source);
        assert_eq!(imported.values.curated["VICTORY_OUTPUT"], "1920x1080");
        assert!(!imported.values.curated.contains_key("VICTORY_FULLSCREEN"));
        assert_eq!(
            imported.values.advanced,
            vec![("CUSTOM".into(), "last".into())]
        );
        let rendered = render_run_conf(
            &c,
            &LauncherKeys {
                game: Path::new("/g"),
                proton: Path::new("/p"),
            },
            &imported.values,
        );
        let again = import_run_conf_report(&c, &rendered);
        assert_eq!(again.values, imported.values);
        assert_eq!(again.launcher["GAME"], "/g");
        assert_eq!(again.launcher["PROTON"], "/p");
    }

    #[test]
    fn conflicts_are_mutual_and_links_point_at_settings() {
        let c = Catalog::builtin().unwrap();
        for s in &c.setting {
            for other in &s.conflicts {
                let other = c
                    .get(other)
                    .unwrap_or_else(|| panic!("{}: no {other}", s.key));
                assert!(
                    other.conflicts.contains(&s.key),
                    "{} and {} list each other",
                    s.key,
                    other.key
                );
                assert!(
                    !other.is_on(&other.default),
                    "{} is off by default",
                    other.key
                );
            }
            if let Some(required) = &s.requires {
                assert!(c.get(required).is_some(), "{} requires {required}", s.key);
            }
            for key in s.also.keys() {
                assert!(c.get(key).is_none(), "{key} is written by {} only", s.key);
            }
        }
    }

    #[test]
    fn native_render_resolution_writes_both_variables_and_owns_the_upscaler() {
        let c = Catalog::builtin().unwrap();
        let keys = LauncherKeys {
            game: Path::new("/g"),
            proton: Path::new("/p"),
        };
        let mut values = SettingsValues::default();
        let plain = render_run_conf(&c, &keys, &values);
        assert!(
            plain.contains("VICTORY_OUTPUT='2560x1440'\n"),
            "written even at the default: {plain}"
        );
        assert!(!plain.contains("VICTORY_UPSCALER"));
        values
            .curated
            .insert("VICTORY_RENDER_SCALE".into(), "1.0".into());
        let native = render_run_conf(&c, &keys, &values);
        assert!(
            native.contains("VICTORY_RENDER_SCALE='1.0'\nVICTORY_UPSCALER='6'\n"),
            "{native}"
        );
        // Read back, the upscaler belongs to the setting: not an advanced line, not dropped.
        let again = import_run_conf_report(&c, &native);
        assert_eq!(again.values, values);
        assert!(again.dropped.is_empty());
        let other = import_run_conf_report(&c, "VICTORY_UPSCALER=7\n");
        assert!(other.values.advanced.is_empty());
        assert_eq!(other.dropped, [("VICTORY_UPSCALER".into(), "7".into())]);
        assert!(validate(&c, "VICTORY_UPSCALER", "6", true).is_err());
    }

    #[test]
    fn turning_one_frame_generator_on_turns_the_other_off() {
        let c = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        values
            .curated
            .insert("VICTORY_FIDELITYFX_FRAMEGEN".into(), "1".into());
        assert!(resolve_conflicts(&c, &mut values, "VICTORY_FIDELITYFX_FRAMEGEN").is_empty());
        values
            .curated
            .insert("LSFGVK_PROFILE".into(), "victory".into());
        assert_eq!(
            resolve_conflicts(&c, &mut values, "LSFGVK_PROFILE"),
            ["VICTORY_FIDELITYFX_FRAMEGEN"]
        );
        assert!(!values.curated.contains_key("VICTORY_FIDELITYFX_FRAMEGEN"));
        // Turning a setting off turns nothing else off.
        values.curated.remove("LSFGVK_PROFILE");
        assert!(resolve_conflicts(&c, &mut values, "LSFGVK_PROFILE").is_empty());
    }

    #[test]
    fn the_upscaler_choice_writes_one_way_of_upscaling() {
        let c = Catalog::builtin().unwrap();
        let upscaler = c.get("upscaler").unwrap();
        for (choice, set) in &upscaler.sets {
            assert!(upscaler.choices.contains(choice), "{choice}");
            for key in set.keys() {
                assert!(c.get(key).is_some_and(|s| s.hidden), "{key} is hidden");
            }
        }
        let mut values = SettingsValues::default();
        assert_eq!(current(&c, &values, upscaler), "game");
        choose(&c, &mut values, upscaler, "fsr4-quality").unwrap();
        assert_eq!(values.curated["VICTORY_FSR_4K"], "quality");
        assert_eq!(current(&c, &values, upscaler), "fsr4-quality");
        choose(&c, &mut values, upscaler, "native").unwrap();
        assert!(!values.curated.contains_key("VICTORY_FSR_4K"));
        assert_eq!(current(&c, &values, upscaler), "native");
        let conf = render_run_conf(
            &c,
            &LauncherKeys {
                game: Path::new("/g"),
                proton: Path::new("/p"),
            },
            &values,
        );
        assert!(conf.contains("VICTORY_RENDER_SCALE='1.0'\nVICTORY_UPSCALER='6'\n"));
        assert!(
            !conf.contains("upscaler"),
            "the composite itself is never written"
        );
        choose(&c, &mut values, upscaler, "game").unwrap();
        assert!(values.curated.is_empty());
        assert!(choose(&c, &mut values, upscaler, "fsr5").is_err());
    }

    #[test]
    fn skip_movies_writes_the_intro_switch_or_the_bink_one() {
        let c = Catalog::builtin().unwrap();
        let movies = c.get("movies").unwrap();
        let mut values = SettingsValues::default();
        assert_eq!(current(&c, &values, movies), "none");
        choose(&c, &mut values, movies, "intro").unwrap();
        assert_eq!(values.curated["VICTORY_SKIP_INTRO"], "1");
        choose(&c, &mut values, movies, "all").unwrap();
        assert!(!values.curated.contains_key("VICTORY_SKIP_INTRO"));
        assert_eq!(values.curated["VICTORY_SKIP_BINK"], "all");
        // A profile saved before the choice existed shows as it.
        let older = SettingsValues {
            curated: [("VICTORY_SKIP_BINK".to_owned(), "1".to_owned())].into(),
            ..SettingsValues::default()
        };
        assert_eq!(current(&c, &older, movies), "once");
    }

    #[test]
    fn menu_overrides_are_read_as_run_sh_takes_them() {
        let menu = menu_overrides(
            "VICTORY_OUTPUT=1920x1080\n# a comment\nMUTE=1\nBAD-NAME=1\nSPACES=a b\nEMPTY=\nMUTE=0\n",
        );
        assert_eq!(
            menu.into_iter().collect::<Vec<_>>(),
            [
                ("MUTE".to_owned(), "0".to_owned()),
                ("VICTORY_OUTPUT".to_owned(), "1920x1080".to_owned())
            ]
        );
    }

    #[test]
    fn catalog_text_is_translated() {
        let c = Catalog::builtin().unwrap();
        for language in ["es", "pt-BR"] {
            let missing: Vec<&str> = c
                .setting
                .iter()
                .flat_map(|s| {
                    [s.label.as_str(), s.help.as_str(), s.details.as_str()]
                        .into_iter()
                        .chain(s.choice_labels.iter().map(String::as_str))
                })
                .filter(|text| !text.is_empty() && crate::i18n::lookup(language, text) == *text)
                // Names that read the same in every language.
                .filter(|text| {
                    !text.starts_with(|c: char| c.is_ascii_digit())
                        && !matches!(
                            *text,
                            "Series X" | "Series S" | "FSR 4" | "Ray tracing" | "Ultra"
                        )
                })
                .collect();
            assert!(missing.is_empty(), "{language} is missing: {missing:#?}");
        }
    }

    #[test]
    fn catalog_unset_defaults_match_upstream_reads() {
        let c = Catalog::builtin().unwrap();
        assert_eq!(c.get("VICTORY_OUTPUT").unwrap().default, "2560x1440");
        assert_eq!(c.get("VICTORY_FRAME_INTERVAL_MS").unwrap().default, "10");
        assert_eq!(c.get("VICTORY_PAD_FOCUS").unwrap().default, "1");
        assert_eq!(c.get("VICTORY_BVH_HARDWARE").unwrap().default, "1");
        assert_eq!(c.get("VICTORY_BVH_BUILDER").unwrap().default, "1");
        assert_eq!(c.get("KEEP_FREE").unwrap().default, "8192");
    }
}
