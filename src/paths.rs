//! Where the launcher keeps everything.
//!
//! Installed mode uses XDG (or `XMEM_LAUNCHER_HOME`); portable mode uses `XmemLauncher/{data,cache}` beside the
//! AppImage (marked by `XmemLauncher/.portable`); custom data and cache folders come from prefs. Every other module asks `Paths` and never builds these paths itself.
use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Result, bail};

use crate::profiles::ProfileId;

/// Overrides both roots (`$XMEM_LAUNCHER_HOME/data`, `$XMEM_LAUNCHER_HOME/cache`): tests and a second launcher home.
/// Not `VICTORY_*`: run.sh clears every `VICTORY_*` variable, and that namespace belongs to the emulator.
pub const HOME_ENV: &str = "XMEM_LAUNCHER_HOME";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    /// AppImage installed under the data root, XDG folders.
    Installed,
    /// Everything beside the AppImage (`.portable` marker).
    Portable,
    /// `cargo run`, or `XMEM_LAUNCHER_HOME` set.
    Development,
    /// A downloaded AppImage's first run, before the player picks Install or Portable. Data and cache live in a
    /// throwaway folder (see `choosing`), so nothing is written under XDG or beside the AppImage until they choose.
    Choosing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub data: PathBuf,
    pub cache: PathBuf,
    pub mode: InstallMode,
}

impl Paths {
    pub fn new(data: PathBuf, cache: PathBuf, mode: InstallMode) -> Self {
        Self { data, cache, mode }
    }

    /// Launcher settings, logs, lock, build record.
    pub fn launcher(&self) -> PathBuf {
        self.data.join("launcher")
    }
    pub fn prefs_file(&self) -> PathBuf {
        self.launcher().join("launcher-settings.json")
    }
    pub fn logs(&self) -> PathBuf {
        self.launcher().join("logs")
    }
    /// The process group of a Play that may still run after the launcher closed.
    pub fn game_pid_file(&self) -> PathBuf {
        self.launcher().join("game.pid")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.launcher().join("launcher.lock")
    }
    /// What was last built in `source/` (builder::BuildRecord).
    pub fn build_record(&self) -> PathBuf {
        self.launcher().join("build.json")
    }
    /// The single rolling checkout of upstream.
    pub fn source(&self) -> PathBuf {
        self.data.join("source")
    }
    /// `source/run.conf`, written from the active profile before every script call.
    pub fn run_conf(&self) -> PathBuf {
        self.source().join("run.conf")
    }
    /// `source/local`: a symlink to the active profile's state folder.
    pub fn state_link(&self) -> PathBuf {
        self.source().join("local")
    }
    /// Launcher-downloaded Protons, one folder each.
    pub fn protons(&self) -> PathBuf {
        self.data.join("proton")
    }
    pub fn profiles(&self) -> PathBuf {
        self.data.join("profiles")
    }
    pub fn profile(&self, id: &ProfileId) -> ProfilePaths {
        ProfilePaths {
            root: self.profiles().join(id.as_str()),
        }
    }
    pub fn backups(&self) -> PathBuf {
        self.data.join("save-backups")
    }
    /// Downloads in progress and verified archives.
    pub fn downloads(&self) -> PathBuf {
        self.cache.join("downloads")
    }
}

/// One profile's folder. `state()` is what run.sh calls `$state` once `source/local` points at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePaths {
    pub root: PathBuf,
}

impl ProfilePaths {
    pub fn json(&self) -> PathBuf {
        self.root.join("profile.json")
    }
    pub fn state(&self) -> PathBuf {
        self.root.join("state")
    }
    /// The in-game menu's saved settings (`VICTORY_MENU=1`, F1): run.sh reads `local/menu.conf` after run.conf, so
    /// they override this profile's settings.
    pub fn menu_conf(&self) -> PathBuf {
        self.state().join("menu.conf")
    }
    /// The Proton prefix (env.sh: `WINEPREFIX=$state/prefix`).
    pub fn prefix(&self) -> PathBuf {
        self.state().join("prefix")
    }
    /// The game's data dir, where its saves go (run.sh: `VICTORY_DATA_DIR=$state/data`).
    pub fn game_data(&self) -> PathBuf {
        self.state().join("data")
    }
    pub fn game_cache(&self) -> PathBuf {
        self.state().join("cache")
    }
    pub fn mesa_cache(&self) -> PathBuf {
        self.state().join("mesa-cache")
    }
    pub fn vkd3d_cache(&self) -> PathBuf {
        self.state().join("vkd3d-cache")
    }
    /// run.sh's own logs (`$state/run/<mode>-<time>.log`).
    pub fn run_logs(&self) -> PathBuf {
        self.state().join("run")
    }
}

/// The roots for this process. `env` reads an environment variable (std::env::var_os in production).
pub fn resolve(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Paths> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(home) = absolute(HOME_ENV) {
        return Ok(Paths::new(
            home.join("data"),
            home.join("cache"),
            InstallMode::Development,
        ));
    }
    if let Some(appimage) = absolute("APPIMAGE")
        && let Some(dir) = appimage.parent()
        && dir.join("XmemLauncher/.portable").is_file()
    {
        let root = dir.join("XmemLauncher");
        return Ok(Paths::new(
            root.join("data"),
            root.join("cache"),
            InstallMode::Portable,
        ));
    }
    let Some(home) = absolute("HOME") else {
        bail!("HOME is not set to an absolute path");
    };
    let data = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    let cache = absolute("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
    Ok(Paths::new(
        data.join("xmem-launcher"),
        cache.join("xmem-launcher"),
        InstallMode::Installed,
    ))
}

/// XDG data home for desktop integration. Invalid relative XDG values are ignored.
pub fn xdg_data_home(env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    env("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })
}

pub fn installed_appimage(paths: &Paths) -> PathBuf {
    paths.data.join("xmem-launcher.AppImage")
}

pub fn needs_install_choice(paths: &Paths, env: &dyn Fn(&str) -> Option<OsString>) -> bool {
    if paths.mode == InstallMode::Choosing {
        return true;
    }
    let Some(appimage) = env("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return false;
    };
    if paths.mode == InstallMode::Portable || paths.prefs_file().exists() {
        return false;
    }
    let installed = installed_appimage(paths);
    appimage != installed
        && !(appimage
            .canonicalize()
            .ok()
            .zip(installed.canonicalize().ok())
            .is_some_and(|(a, b)| a == b))
}

/// The throwaway roots for `InstallMode::Choosing`: under `$XDG_RUNTIME_DIR` (cleared at log-out), else the
/// temporary directory. The launcher removes the folder when it exits.
pub fn choosing(env: &dyn Fn(&str) -> Option<OsString>) -> Paths {
    let base = env("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir);
    let root = base.join(format!("xmem-launcher-first-run-{}", std::process::id()));
    Paths::new(root.join("data"), root.join("cache"), InstallMode::Choosing)
}

/// The roots for this process, from the real environment.
pub fn current() -> Result<Paths> {
    resolve(&|name| std::env::var_os(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn xdg_defaults_and_overrides() {
        let p = resolve(&env(&[("HOME", "/home/u")])).unwrap();
        assert_eq!(p.data, PathBuf::from("/home/u/.local/share/xmem-launcher"));
        assert_eq!(p.cache, PathBuf::from("/home/u/.cache/xmem-launcher"));
        let p = resolve(&env(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_HOME", "/d"),
            ("XDG_CACHE_HOME", "rel"),
        ]))
        .unwrap();
        assert_eq!(p.data, PathBuf::from("/d/xmem-launcher"));
        assert_eq!(
            p.cache,
            PathBuf::from("/home/u/.cache/xmem-launcher"),
            "relative XDG values are ignored"
        );
        let p = resolve(&env(&[("HOME", "/home/u"), (HOME_ENV, "/t")])).unwrap();
        assert_eq!(
            (p.data, p.mode),
            (PathBuf::from("/t/data"), InstallMode::Development)
        );
        assert!(resolve(&env(&[])).is_err());
    }

    #[test]
    fn portable_and_desktop_paths_and_install_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let appimage = tmp.path().join("launcher.AppImage");
        let appimage_text = appimage.to_str().unwrap().to_owned();
        let root = tmp.path().join("XmemLauncher");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".portable"), b"").unwrap();
        let env_app = |name: &str| match name {
            "HOME" => Some(OsString::from("/home/u")),
            "APPIMAGE" => Some(OsString::from(&appimage_text)),
            _ => None,
        };
        let p = resolve(&env_app).unwrap();
        assert_eq!(
            (p.data.clone(), p.cache.clone(), p.mode),
            (root.join("data"), root.join("cache"), InstallMode::Portable)
        );
        assert!(!needs_install_choice(&p, &env_app));
        let _ = std::fs::remove_file(root.join(".portable"));
        let xdg = tmp.path().join("xdg");
        let xdg_text = xdg.to_str().unwrap().to_owned();
        let env_app_xdg = |name: &str| match name {
            "HOME" => Some(OsString::from("/home/u")),
            "APPIMAGE" => Some(OsString::from(&appimage_text)),
            "XDG_DATA_HOME" => Some(OsString::from(&xdg_text)),
            _ => None,
        };
        let p = resolve(&env_app_xdg).unwrap();
        assert_eq!(
            installed_appimage(&p),
            xdg.join("xmem-launcher/xmem-launcher.AppImage")
        );
        assert!(needs_install_choice(&p, &env_app));
        std::fs::create_dir_all(p.launcher()).unwrap();
        std::fs::write(p.prefs_file(), b"{}").unwrap();
        assert!(!needs_install_choice(&p, &env_app));
        let installed_copy = p.data.join("xmem-launcher.AppImage");
        std::fs::create_dir_all(p.data.as_path()).unwrap();
        std::fs::write(&installed_copy, b"AppImage").unwrap();
        let env_installed = |name: &str| match name {
            "APPIMAGE" => Some(installed_copy.as_os_str().to_owned()),
            _ => None,
        };
        assert!(!needs_install_choice(&p, &env_installed));
        assert!(!needs_install_choice(&p, &|_| None));
        let first_run = choosing(&|name| match name {
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            _ => None,
        });
        assert_eq!(first_run.mode, InstallMode::Choosing);
        assert!(first_run.data.starts_with("/run/user/1000"));
        assert!(needs_install_choice(&first_run, &|_| None));
        assert_eq!(
            xdg_data_home(&env(&[("HOME", "/home/u"), ("XDG_DATA_HOME", "relative")])),
            Some(PathBuf::from("/home/u/.local/share"))
        );
    }

    #[test]
    fn profile_layout_matches_run_sh() {
        let p = Paths::new("/d".into(), "/c".into(), InstallMode::Development);
        let pp = p.profile(&ProfileId::default_id());
        assert_eq!(
            pp.prefix(),
            PathBuf::from("/d/profiles/default/state/prefix")
        );
        assert_eq!(
            pp.game_data(),
            PathBuf::from("/d/profiles/default/state/data")
        );
        assert_eq!(p.state_link(), PathBuf::from("/d/source/local"));
    }
}
