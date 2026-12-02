//! Desktop integration and the single-instance lock, informed by Longshot's desktop.rs.
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
};

use crate::paths::{self, Paths};
use anyhow::{Context, Result, bail};

/// Held for the launcher's life (`flock` on `launcher/launcher.lock`). A second launcher finds it held and hands
/// over to the first.
pub struct InstanceLock {
    _file: File,
}

pub fn lock(paths: &Paths) -> Result<Option<InstanceLock>> {
    fs::create_dir_all(paths.launcher())?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.lock_file())?;
    // SAFETY: flock operates on this live file descriptor and does not retain pointers.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(err.into());
    }
    file.set_len(0)?;
    (&file).write_all(std::process::id().to_string().as_bytes())?;
    file.sync_all()?;
    Ok(Some(InstanceLock { _file: file }))
}

/// Starts the launcher again from `appimage` (after Install or Portable), detached, so this window can close and the
/// new one picks up the chosen data folders. The caller quits its event loop next.
pub fn relaunch(appimage: &Path) -> Result<()> {
    std::process::Command::new(appimage)
        .env_remove("APPDIR")
        .env_remove("APPIMAGE")
        .env_remove("ARGV0")
        .env_remove("OWD")
        .stdin(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("start {}", appimage.display()))?;
    Ok(())
}

/// Opens a web address in the player's browser. Failure is logged, not shown: the page also prints the address.
/// Shows `folder` in the file manager, creating it first (a profile that has not played yet has no saves).
pub fn open_folder(folder: &Path) -> Result<()> {
    fs::create_dir_all(folder).with_context(|| format!("create {}", folder.display()))?;
    let mut child = std::process::Command::new("xdg-open")
        .arg(folder)
        .spawn()
        .context("start xdg-open")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn open_url(url: &str) {
    if let Err(error) = std::process::Command::new("xdg-open").arg(url).spawn() {
        eprintln!("xdg-open {url}: {error}");
    }
}

/// First run's Install: copies the AppImage to the data root, writes
/// `$XDG_DATA_HOME/applications/xmem-launcher.desktop` and its icon.
pub fn install(paths: &Paths, appimage: &Path) -> Result<()> {
    let data_home = paths::xdg_data_home(&|name| std::env::var_os(name))
        .context("XDG data home is unavailable")?;
    install_at(
        &paths::installed_appimage(paths),
        appimage,
        &data_home.join("applications"),
        &data_home.join("icons"),
    )
}

fn install_at(target: &Path, appimage: &Path, applications: &Path, icons: &Path) -> Result<()> {
    if !appimage.is_absolute() {
        bail!("AppImage path must be absolute");
    }
    let parent = target.parent().context("installed path has no parent")?;
    fs::create_dir_all(parent)?;
    let name = target
        .file_name()
        .context("installed path has no filename")?
        .to_string_lossy();
    let staging = parent.join(format!("{name}.new"));
    fs::copy(appimage, &staging)
        .with_context(|| format!("copy AppImage to {}", staging.display()))?;
    let f = OpenOptions::new().read(true).write(true).open(&staging)?;
    f.set_permissions(fs::Permissions::from_mode(0o755))?;
    f.sync_all()?;
    fs::rename(&staging, target)?;
    write_entry_files(target, applications, icons)
}

fn write_entry_files(target: &Path, applications: &Path, icons: &Path) -> Result<()> {
    let folders = Folders {
        applications: applications.to_path_buf(),
        desktop: None,
        icons: icons.to_path_buf(),
    };
    set_shortcut(&folders, &Opens::Launcher, Place::Menu, target, true)
}

/// What a shortcut opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    Launcher,
    /// The game with a profile, straight away (`--play --profile <id>`), without the launcher window.
    Play {
        id: String,
        name: String,
    },
}

/// Where a shortcut goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Menu,
    Desktop,
}

/// The folders shortcuts are written to.
pub struct Folders {
    pub applications: PathBuf,
    /// `xdg-user-dir DESKTOP`, when there is such a folder (not the home folder itself).
    pub desktop: Option<PathBuf>,
    pub icons: PathBuf,
}

impl Folders {
    pub fn discover() -> Result<Self> {
        let data_home = paths::xdg_data_home(&|name| std::env::var_os(name))
            .context("XDG data home is unavailable")?;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let desktop = std::process::Command::new("xdg-user-dir")
            .arg("DESKTOP")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
            .or_else(|| home.as_ref().map(|home| home.join("Desktop")))
            .filter(|dir| dir.is_dir() && Some(dir) != home.as_ref());
        Ok(Self {
            applications: data_home.join("applications"),
            desktop,
            icons: data_home.join("icons"),
        })
    }

    fn dir(&self, place: Place) -> Option<&Path> {
        match place {
            Place::Menu => Some(&self.applications),
            Place::Desktop => self.desktop.as_deref(),
        }
    }
}

impl Opens {
    fn file_name(&self) -> String {
        match self {
            Opens::Launcher => "xmem-launcher.desktop".into(),
            Opens::Play { id, .. } => format!("xmem-play-{id}.desktop"),
        }
    }

    /// The shortcut's name in menus and on the desktop.
    pub fn name(&self) -> String {
        match self {
            Opens::Launcher => "xmem Launcher".into(),
            Opens::Play { name, .. } => format!("VIctory-xmem ({name})"),
        }
    }

    fn entry(&self, exe: &Path) -> Result<String> {
        let exec = quote_desktop(exe)?;
        // A profile name is the player's text: one line, no control characters.
        let name: String = self
            .name()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        Ok(match self {
            Opens::Launcher => format!(
                "[Desktop Entry]\nType=Application\nName={name}\nComment=Builds and plays VIctory-xmem.\nExec={exec}\nIcon=xmem-launcher\nCategories=Game;\nTerminal=false\nStartupWMClass=xmem-launcher\n"
            ),
            Opens::Play { id, .. } => {
                anyhow::ensure!(
                    id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                    "profile id {id} cannot go in a shortcut"
                );
                format!(
                    "[Desktop Entry]\nType=Application\nName={name}\nComment=Plays VIctory-xmem with this profile, without the launcher window.\nExec={exec} --play --profile {id}\nIcon=xmem-launcher\nCategories=Game;\nTerminal=false\n"
                )
            }
        })
    }
}

/// Points the launcher's shortcuts that start one of `retired` (paths an older layout used) at `launch` instead.
pub fn follow_shortcuts(retired: &[PathBuf], launch: &Path) -> Result<()> {
    if retired.is_empty() {
        return Ok(());
    }
    follow_shortcuts_in(&Folders::discover()?, retired, launch)
}

fn follow_shortcuts_in(folders: &Folders, retired: &[PathBuf], launch: &Path) -> Result<()> {
    let to = format!("Exec={}", quote_desktop(launch)?);
    let from: Vec<String> = retired
        .iter()
        .filter_map(|path| Some(format!("Exec={}", quote_desktop(path).ok()?)))
        .collect();
    for dir in [
        Some(folders.applications.as_path()),
        folders.desktop.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let ours = name == "xmem-launcher.desktop"
                || (name.starts_with("xmem-play-") && name.ends_with(".desktop"));
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            if !ours {
                continue;
            }
            let changed: String = text
                .lines()
                .map(
                    |line| match from.iter().find(|old| line.starts_with(old.as_str())) {
                        Some(old) => format!("{to}{}\n", &line[old.len()..]),
                        None => format!("{line}\n"),
                    },
                )
                .collect();
            if changed != text {
                crate::fsx::write_atomic(&entry.path(), changed.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// Whether the shortcut is there.
pub fn shortcut_exists(folders: &Folders, opens: &Opens, place: Place) -> bool {
    folders
        .dir(place)
        .is_some_and(|dir| dir.join(opens.file_name()).is_file())
}

/// Writes the shortcut to start `exe` (`wanted`), or removes it. A desktop shortcut is made executable and, for
/// GNOME, trusted, or the desktop will not start it.
pub fn set_shortcut(
    folders: &Folders,
    opens: &Opens,
    place: Place,
    exe: &Path,
    wanted: bool,
) -> Result<()> {
    let dir = folders
        .dir(place)
        .context("No desktop folder was found for a desktop shortcut.")?;
    let path = dir.join(opens.file_name());
    if !wanted {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        };
    }
    crate::fsx::write_atomic(&path, opens.entry(exe)?.as_bytes())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    crate::fsx::write_atomic(
        &folders
            .icons
            .join("hicolor/scalable/apps/xmem-launcher.svg"),
        include_str!("../assets/icon.svg").as_bytes(),
    )?;
    if place == Place::Desktop {
        let _ = std::process::Command::new("gio")
            .args(["set", "-t", "string"])
            .arg(&path)
            .args(["metadata::trusted", "true"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    Ok(())
}

fn quote_desktop(path: &Path) -> Result<String> {
    let value = path.to_str().context("AppImage path is not valid UTF-8")?;
    anyhow::ensure!(
        !value.contains(['\n', '\r']),
        "AppImage path contains a line break"
    );
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' | '$' | '`' => {
                out.push('\\');
                out.push(c);
            }
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

/// First run's Run portable: `XmemLauncher/.portable` beside the AppImage.
pub fn make_portable(appimage: &Path) -> Result<()> {
    let parent = appimage.parent().context("AppImage path has no parent")?;
    anyhow::ensure!(appimage.is_absolute(), "AppImage path must be absolute");
    let root = parent.join("XmemLauncher");
    fs::create_dir_all(root.join("data"))?;
    fs::create_dir_all(root.join("cache"))?;
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(root.join(".portable"))?
        .sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_between_two_opens() {
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths::new(
            tmp.path().join("data"),
            tmp.path().join("cache"),
            paths::InstallMode::Development,
        );
        let one = lock(&p).unwrap().unwrap();
        assert!(lock(&p).unwrap().is_none());
        drop(one);
        // Another test's fork can hold a copy of the descriptor until its child execs (files are close-on-exec),
        // so the lock may take a moment to come free.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut again = lock(&p).unwrap();
        while again.is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            again = lock(&p).unwrap();
        }
        assert!(again.is_some());
    }

    #[test]
    fn install_portable_and_uninstall_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("source.AppImage");
        fs::write(&app, b"image").unwrap();
        let data = tmp.path().join("data");
        let target = data.join("xmem-launcher.AppImage");
        let apps = tmp.path().join("xdg/applications");
        let icons = tmp.path().join("xdg/icons");
        install_at(&target, &app, &apps, &icons).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"image");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let entry = fs::read_to_string(apps.join("xmem-launcher.desktop")).unwrap();
        for line in [
            "Type=Application",
            "Name=xmem Launcher",
            "Exec=\"",
            "Icon=xmem-launcher",
            "Categories=Game;",
            "Terminal=false",
            "StartupWMClass=xmem-launcher",
        ] {
            assert!(entry.contains(line), "missing {line}");
        }
        assert_eq!(
            fs::read_to_string(icons.join("hicolor/scalable/apps/xmem-launcher.svg")).unwrap(),
            include_str!("../assets/icon.svg")
        );
        let portable = tmp.path().join("portable");
        fs::create_dir(&portable).unwrap();
        let portable_app = portable.join("x.AppImage");
        fs::write(&portable_app, b"").unwrap();
        make_portable(&portable_app).unwrap();
        assert!(portable.join("XmemLauncher/.portable").is_file());
        assert!(portable.join("XmemLauncher/data").is_dir());
        assert!(portable.join("XmemLauncher/cache").is_dir());
    }

    #[test]
    fn shortcuts_for_the_launcher_and_the_game_go_and_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let folders = Folders {
            applications: tmp.path().join("applications"),
            desktop: Some(tmp.path().join("Desktop")),
            icons: tmp.path().join("icons"),
        };
        fs::create_dir_all(tmp.path().join("Desktop")).unwrap();
        let exe = tmp.path().join("Games/xmem-launcher-latest.AppImage");
        let play = Opens::Play {
            id: "p-3de33b91".into(),
            name: "Profile\n2".into(),
        };
        for place in [Place::Menu, Place::Desktop] {
            assert!(!shortcut_exists(&folders, &play, place));
            set_shortcut(&folders, &play, place, &exe, true).unwrap();
            assert!(shortcut_exists(&folders, &play, place));
        }
        let entry =
            fs::read_to_string(tmp.path().join("Desktop/xmem-play-p-3de33b91.desktop")).unwrap();
        assert!(entry.contains("Name=VIctory-xmem (Profile 2)\n"), "{entry}");
        assert!(entry.contains(&format!(
            "Exec=\"{}\" --play --profile p-3de33b91\n",
            exe.display()
        )));
        assert_eq!(
            fs::metadata(tmp.path().join("Desktop/xmem-play-p-3de33b91.desktop"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        set_shortcut(&folders, &Opens::Launcher, Place::Desktop, &exe, true).unwrap();
        let launcher =
            fs::read_to_string(tmp.path().join("Desktop/xmem-launcher.desktop")).unwrap();
        assert!(launcher.contains("Name=xmem Launcher\n") && !launcher.contains("--play"));
        set_shortcut(&folders, &play, Place::Desktop, &exe, false).unwrap();
        set_shortcut(&folders, &play, Place::Desktop, &exe, false).unwrap();
        assert!(!shortcut_exists(&folders, &play, Place::Desktop));
        assert!(shortcut_exists(&folders, &play, Place::Menu));

        let no_desktop = Folders {
            desktop: None,
            ..folders
        };
        assert!(set_shortcut(&no_desktop, &Opens::Launcher, Place::Desktop, &exe, true).is_err());
        let odd = Opens::Play {
            id: "../x".into(),
            name: "x".into(),
        };
        assert!(set_shortcut(&no_desktop, &odd, Place::Menu, &exe, true).is_err());
    }

    #[test]
    fn shortcuts_that_started_a_retired_path_start_the_fixed_name() {
        let tmp = tempfile::tempdir().unwrap();
        let folders = Folders {
            applications: tmp.path().join("applications"),
            desktop: Some(tmp.path().join("Desktop")),
            icons: tmp.path().join("icons"),
        };
        fs::create_dir_all(&folders.applications).unwrap();
        fs::create_dir_all(folders.desktop.as_ref().unwrap()).unwrap();
        let link = tmp.path().join("Games/xmem-launcher-latest.AppImage");
        let fixed = tmp.path().join("Games/xmem-launcher.AppImage");
        let play = Opens::Play {
            id: "p-1".into(),
            name: "Main".into(),
        };
        set_shortcut(&folders, &Opens::Launcher, Place::Menu, &link, true).unwrap();
        set_shortcut(&folders, &play, Place::Desktop, &link, true).unwrap();
        fs::write(
            folders.applications.join("other.desktop"),
            format!("Exec=\"{}\"\n", link.display()),
        )
        .unwrap();
        follow_shortcuts_in(&folders, std::slice::from_ref(&link), &fixed).unwrap();
        let menu = fs::read_to_string(folders.applications.join("xmem-launcher.desktop")).unwrap();
        assert!(
            menu.contains(&format!("Exec=\"{}\"\n", fixed.display())),
            "{menu}"
        );
        let game =
            fs::read_to_string(folders.desktop.unwrap().join("xmem-play-p-1.desktop")).unwrap();
        assert!(
            game.contains(&format!(
                "Exec=\"{}\" --play --profile p-1",
                fixed.display()
            )),
            "{game}"
        );
        let other = fs::read_to_string(folders.applications.join("other.desktop")).unwrap();
        assert!(other.contains("latest"), "not ours: left alone");
    }
}
