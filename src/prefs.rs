//! The launcher's own settings (`launcher/launcher-settings.json`).
use serde::{Deserialize, Serialize};

use crate::paths::Paths;
use crate::profiles::ProfileId;

pub const UPSTREAM_URL: &str = "https://github.com/lobomfz/VIctory-xmem.git";
pub const UPSTREAM_BRANCH: &str = "main";
pub const PREFS_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

/// How the launcher looks (Themes page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
    /// The launcher's own deep purple look. Also any theme this build does not know (a settings file from a newer
    /// launcher), so the rest of the settings still load.
    #[default]
    #[serde(other)]
    Original,
}

/// Which repository and branch the emulator follows (Settings → Source).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    pub url: String,
    pub branch: String,
}

impl Default for Upstream {
    fn default() -> Self {
        Self {
            url: UPSTREAM_URL.into(),
            branch: UPSTREAM_BRANCH.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// File format; a newer number than this launcher knows is read but never written back.
    pub version: u32,
    /// The launcher's own update channel.
    pub channel: Channel,
    pub active_profile: Option<ProfileId>,
    /// `en`, `es`, `pt-BR`; `None` follows the system locale.
    pub language: Option<String>,
    pub upstream: Upstream,
    /// A commit to build instead of the branch head (Settings → Source → Pin). Shared by every profile: there is one
    /// build.
    pub pin: Option<String>,
    /// Look for new commits and launcher releases when the window opens.
    pub check_on_start: bool,
    /// First run finished (the wizard is not shown again).
    pub set_up: bool,
    /// The player accepted Microsoft's licence for the Windows SDK that setup.sh downloads with xwin. Until then the
    /// launcher never answers xwin's licence question for them.
    pub msvc_license_accepted: bool,
    /// Download AMD's FSR 4 files with every build (`setup.sh fsr4`), so turning FSR 4 on later needs no rebuild.
    pub include_fsr4: bool,
    /// Close the launcher once Play has prepared the shaders and the game starts. Off keeps it open with Stop.
    pub close_on_play: bool,
    pub theme: Theme,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            version: 1,
            channel: Channel::Stable,
            active_profile: None,
            language: None,
            upstream: Upstream::default(),
            pin: None,
            check_on_start: true,
            set_up: false,
            msvc_license_accepted: false,
            include_fsr4: false,
            close_on_play: true,
            theme: Theme::Original,
        }
    }
}

impl Prefs {
    /// Defaults when the file is missing.
    pub fn load(paths: &Paths) -> anyhow::Result<Self> {
        Ok(crate::fsx::read_json(&paths.prefs_file())?.unwrap_or_default())
    }

    pub fn load_or_default(paths: &Paths) -> Self {
        match Self::load(paths) {
            Ok(prefs) => prefs,
            Err(error) => {
                eprintln!(
                    "Could not load {}: {error:#}; using default preferences",
                    paths.prefs_file().display()
                );
                Self::default()
            }
        }
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.version <= PREFS_VERSION,
            "refusing to overwrite preferences version {} (this launcher supports version {})",
            self.version,
            PREFS_VERSION
        );
        crate::fsx::write_json(&paths.prefs_file(), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_missing_fields() {
        let p: Prefs = serde_json::from_str(r#"{"channel":"nightly","future":1}"#).unwrap();
        assert_eq!(p.channel, Channel::Nightly);
        assert_eq!(p.upstream, Upstream::default());
        assert!(p.check_on_start);
        assert!(p.close_on_play);
        assert_eq!(p.theme, Theme::Original);
    }

    #[test]
    fn theme_is_saved_by_name() {
        let p: Prefs = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(p.theme, Theme::Light);
        let json = serde_json::to_string(&Prefs {
            theme: Theme::Dark,
            ..Prefs::default()
        })
        .unwrap();
        assert!(json.contains(r#""theme":"dark""#));
        let newer: Prefs =
            serde_json::from_str(r#"{"theme":"sepia","channel":"nightly"}"#).unwrap();
        assert_eq!(
            newer.theme,
            Theme::Original,
            "an unknown theme reads as Original"
        );
        assert_eq!(
            newer.channel,
            Channel::Nightly,
            "and the other settings still load"
        );
    }

    #[test]
    fn prefs_round_trip_refuses_newer_and_preserves_damaged_file() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(
            tmp.path().join("data"),
            tmp.path().join("cache"),
            crate::paths::InstallMode::Development,
        );
        let prefs = Prefs {
            channel: Channel::Nightly,
            ..Prefs::default()
        };
        prefs.save(&paths).unwrap();
        assert_eq!(Prefs::load(&paths).unwrap(), prefs);
        let newer = Prefs {
            version: PREFS_VERSION + 1,
            ..prefs.clone()
        };
        let error = newer.save(&paths).unwrap_err().to_string();
        assert!(error.contains("refusing to overwrite"));
        std::fs::write(paths.prefs_file(), "{").unwrap();
        let error = Prefs::load(&paths).unwrap_err().to_string();
        assert!(error.contains(&paths.prefs_file().display().to_string()));
        assert_eq!(Prefs::load_or_default(&paths), Prefs::default());
        assert_eq!(std::fs::read_to_string(paths.prefs_file()).unwrap(), "{");
    }
}
