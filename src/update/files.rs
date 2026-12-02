//! Where the launcher's AppImage lives, and how an update or a rollback replaces it.
//!
//! The AppImage in use has one name and one place ([`Layout::home`]): `xmem-launcher.AppImage` in the data folder
//! when installed, or beside `XmemLauncher/` when portable. An update writes the new version over it, and the
//! version it replaced is kept out of sight as the rollback (`<data>/launcher/rollback/previous.AppImage`); Roll
//! back swaps the two. Shortcuts and Steam tiles start that one path, so an update never has to move them.
//!
//! Launchers up to 0.2.0 kept release-named AppImages beside a `xmem-launcher-latest.AppImage` link (portable), or
//! `<name>.old` beside the installed one. [`settle`] turns either into this layout once, and makes a newer
//! AppImage started by hand (downloaded instead of updated) the one in use.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};

use super::parse_tag;
use crate::paths::{InstallMode, Paths};
use crate::prefs::Channel;

/// The AppImage in use, always by this name.
pub const FIXED_NAME: &str = "xmem-launcher.AppImage";
/// The link launchers up to 0.2.0 kept beside release-named AppImages (portable).
pub const LEGACY_LINK: &str = "xmem-launcher-latest.AppImage";
const PREVIOUS: &str = "previous.AppImage";

/// A release's AppImage file name, as published (and as launchers up to 0.2.0 kept it on disk).
pub fn release_file_name(tag: &str) -> String {
    format!("xmem-launcher-{tag}-x86_64.AppImage")
}

/// The tag in a release-named AppImage (`xmem-launcher-v0.1.1-x86_64.AppImage`), if `name` is one.
pub fn release_tag_of(name: &str) -> Option<&str> {
    let tag = name
        .strip_prefix("xmem-launcher-")?
        .strip_suffix("-x86_64.AppImage")?;
    order(tag).is_some().then_some(tag)
}

/// Comparable within a channel: (nightly, version).
fn order(tag: &str) -> Option<(bool, (u64, u64, u64))> {
    parse_tag(tag, Channel::Stable)
        .map(|v| (false, v))
        .or_else(|| parse_tag(tag, Channel::Nightly).map(|v| (true, v)))
}

fn tag_of_path(path: &Path) -> Option<&str> {
    path.file_name()?.to_str().and_then(release_tag_of)
}

/// Which build an AppImage is: its version, and for a nightly its commit count (0 for a stable build). A nightly
/// built after a release has that release's version and a count, so it orders after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Build {
    pub version: (u64, u64, u64),
    pub nightly: u64,
}

impl Build {
    /// This build.
    pub fn own() -> Self {
        let version = parse_tag(&format!("v{}", env!("CARGO_PKG_VERSION")), Channel::Stable)
            .unwrap_or_default();
        let nightly = option_env!("XMEM_LAUNCHER_NIGHTLY")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        Self { version, nightly }
    }

    /// What `--version` prints: `xmem-launcher 0.2.1`, with ` nightly-<count>` for a nightly.
    pub fn line(self) -> String {
        let (a, b, c) = self.version;
        if self.nightly == 0 {
            format!("xmem-launcher {a}.{b}.{c}")
        } else {
            format!("xmem-launcher {a}.{b}.{c} nightly-{}", self.nightly)
        }
    }

    /// Reads [`Build::line`] back (older launchers print the version alone).
    pub fn parse(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace();
        (words.next()? == "xmem-launcher").then_some(())?;
        let version = parse_tag(&format!("v{}", words.next()?), Channel::Stable)?;
        let nightly = match words.next() {
            Some(word) => word.strip_prefix("nightly-")?.parse().ok()?,
            None => 0,
        };
        Some(Self { version, nightly })
    }

    /// The build an AppImage holds, by asking it (`--version`); `None` if it does not answer.
    pub fn of(appimage: &Path) -> Option<Self> {
        let mut command = std::process::Command::new(appimage);
        command
            .arg("--version")
            .env_remove("APPDIR")
            .env_remove("APPIMAGE")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let output = command.output().ok()?;
        output.status.success().then_some(())?;
        Self::parse(String::from_utf8_lossy(&output.stdout).trim())
    }
}

/// Where the AppImage in use and its rollback live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The AppImage in use, by [`FIXED_NAME`].
    pub home: PathBuf,
    /// The launcher's own folder for the rollback, out of the player's sight.
    pub rollback: PathBuf,
}

impl Layout {
    /// The layout for `paths`, with `running` the AppImage this launcher was started from. None for a development
    /// run or before the first-run choice (nothing is moved then).
    pub fn of(paths: &Paths, running: &Path) -> Option<Self> {
        let home = match paths.mode {
            InstallMode::Portable => running.parent()?.join(FIXED_NAME),
            InstallMode::Installed => crate::paths::installed_appimage(paths),
            _ => return None,
        };
        Some(Self {
            home,
            rollback: paths.launcher().join("rollback"),
        })
    }

    /// The version an update replaced, which Roll back returns to.
    pub fn previous(&self) -> PathBuf {
        self.rollback.join(PREVIOUS)
    }

    fn lock(&self) -> PathBuf {
        self.rollback.join(".update-lock")
    }

    /// Where an update stages the new version: beside the AppImage, so activating it is a rename.
    pub(super) fn staged(&self) -> PathBuf {
        self.home.with_file_name(format!("{FIXED_NAME}.new"))
    }

    pub(super) fn partial(&self) -> PathBuf {
        self.home.with_file_name(format!("{FIXED_NAME}.new.part"))
    }

    /// The update lock: one update or rollback at a time.
    pub(super) fn acquire(&self) -> Result<super::Lock> {
        fs::create_dir_all(&self.rollback)?;
        super::Lock::acquire(&self.lock())
    }

    /// What Roll back would return to, if there is one.
    pub fn rollback_image(&self) -> Option<PathBuf> {
        let previous = self.previous();
        previous.is_file().then_some(previous)
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || fs::canonicalize(a).is_ok_and(|a| fs::canonicalize(b).is_ok_and(|b| a == b))
}

/// Moves a file, also to another file system (the data folder can be elsewhere): rename, else copy, sync, remove.
pub(super) fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_into(from, to)?;
    fs::remove_file(from).with_context(|| format!("remove {}", from.display()))
}

/// Copies `from` to `to` through a staged file beside `to`, so `to` is either the old file or the whole new one.
fn copy_into(from: &Path, to: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let staged = to.with_extension("copying");
    fs::copy(from, &staged).with_context(|| format!("copy {}", from.display()))?;
    let file = fs::File::open(&staged)?;
    file.set_permissions(fs::Permissions::from_mode(0o755))?;
    file.sync_all()?;
    fs::rename(&staged, to).with_context(|| format!("put {} in place", to.display()))
}

/// Release-named AppImages in `dir` (not the legacy link), with their tags.
fn releases_in(dir: &Path) -> Vec<(PathBuf, String)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let tag = tag_of_path(&path)?.to_owned();
            entry
                .file_type()
                .is_ok_and(|kind| kind.is_file())
                .then_some((path, tag))
        })
        .collect()
}

/// Release-named `.old` files an update before the link kept.
fn release_named_old(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".old"))
                .and_then(release_tag_of)
                .is_some()
                && path.is_file()
        })
        .collect()
}

/// The running AppImage's path once [`settle`] has run (it may have moved it), else `$APPIMAGE` resolved.
pub fn running() -> Option<PathBuf> {
    if let Some(path) = RUNNING.get() {
        return Some(path.clone());
    }
    let appimage = PathBuf::from(std::env::var_os("APPIMAGE")?);
    appimage.is_absolute().then_some(())?;
    Some(fs::canonicalize(&appimage).unwrap_or(appimage))
}

static RUNNING: OnceLock<PathBuf> = OnceLock::new();

/// What [`settle`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Settled {
    /// The AppImage to start from now on (shortcuts, Steam, restarts).
    pub image: PathBuf,
    /// Paths that started the launcher before and are gone now: shortcuts that start them are pointed at `image`.
    pub retired: Vec<PathBuf>,
}

/// At start-up: clears what an interrupted update left, moves an older layout to the fixed name, and makes a newer
/// AppImage started by hand the one in use. `running` reports the result from then on.
pub fn settle_running(paths: &Paths) -> Option<Settled> {
    let running = running()?;
    let settled = match Layout::of(paths, &running) {
        Some(layout) => {
            settle(&layout, &running, Build::own(), &Build::of).unwrap_or_else(|error| {
                eprintln!("AppImage left where it is: {error:#}");
                Settled {
                    image: running.clone(),
                    retired: Vec::new(),
                }
            })
        }
        None => Settled {
            image: running.clone(),
            retired: Vec::new(),
        },
    };
    let _ = RUNNING.set(settled.image.clone());
    Some(settled)
}

/// [`settle_running`] for a given layout, running AppImage and its build; `build_of` asks another AppImage which
/// build it holds.
pub fn settle(
    layout: &Layout,
    running: &Path,
    own: Build,
    build_of: &dyn Fn(&Path) -> Option<Build>,
) -> Result<Settled> {
    fs::create_dir_all(&layout.rollback)?;
    // This launcher holds the instance lock, so anything an update left is from one that did not finish.
    for leftover in [layout.lock(), layout.staged(), layout.partial()] {
        let _ = fs::remove_file(leftover);
    }
    let _lock = layout.acquire()?;
    let mut running = fs::canonicalize(running).unwrap_or_else(|_| running.to_path_buf());
    let mut retired = Vec::new();
    let dir = layout
        .home
        .parent()
        .context("AppImage path has no folder")?;

    // Up to 0.2.0, portable: release-named AppImages and a link to the one in use. Only the link shows the launcher
    // kept these files: without it, other AppImages in the folder are the player's and stay (the running one is
    // given the fixed name below).
    let link = dir.join(LEGACY_LINK);
    let releases = releases_in(dir);
    if is_symlink(&link) {
        let linked = fs::read_link(&link)
            .ok()
            .and_then(|target| Some(dir.join(target.file_name()?)))
            .filter(|path| path.is_file());
        let newest = |candidates: &[(PathBuf, String)]| {
            candidates
                .iter()
                .filter_map(|(path, tag)| Some((order(tag)?, path.clone())))
                .max()
                .map(|(_, path)| path)
        };
        let in_use = linked.or_else(|| newest(&releases));
        if let Some(in_use) = in_use.filter(|_| !layout.home.exists()) {
            let tag = tag_of_path(&in_use).and_then(order);
            let older: Vec<_> = releases
                .iter()
                .filter(|(path, other)| {
                    *path != in_use
                        && matches!((order(other), tag), (Some((on, ov)), Some((n, v))) if on == n && ov < v)
                })
                .cloned()
                .collect();
            if same(&running, &in_use) {
                running = layout.home.clone();
            }
            move_file(&in_use, &layout.home)?;
            retired.push(in_use.clone());
            if let Some(previous) = newest(&older) {
                move_file(&previous, &layout.previous())?;
                retired.push(previous);
            }
        }
        for (path, _) in releases_in(dir) {
            if !same(&path, &running) {
                fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
                retired.push(path);
            }
        }
        if is_symlink(&link) {
            fs::remove_file(&link).context("remove the latest link")?;
            retired.push(link);
        }
    }
    for old in release_named_old(dir) {
        fs::remove_file(&old).with_context(|| format!("remove {}", old.display()))?;
    }
    // Up to 0.2.0, installed: the previous version beside the AppImage.
    let old = dir.join(format!("{FIXED_NAME}.old"));
    if old.is_file() {
        move_file(&old, &layout.previous())?;
    }

    // Started from another AppImage than the one in use: a newer one takes its place.
    if !same(&running, &layout.home) {
        let newer = !layout.home.exists() || build_of(&layout.home).is_none_or(|home| own > home);
        if newer {
            if layout.home.exists() {
                move_file(&layout.home, &layout.previous())?;
            }
            if running.parent() == Some(dir) {
                fs::rename(&running, &layout.home).context("give the AppImage its fixed name")?;
                retired.push(running.clone());
            } else {
                copy_into(&running, &layout.home)?;
            }
            running = layout.home.clone();
        }
    }
    Ok(Settled {
        image: running,
        retired,
    })
}

/// Returns to the previous version: it and the AppImage in use swap places, so rolling back again returns to the
/// newer one. Says which AppImage to start.
pub(super) fn rollback(layout: &Layout) -> Result<PathBuf> {
    let previous = layout
        .rollback_image()
        .context("No previous AppImage is available for rollback.")?;
    let _lock = layout.acquire()?;
    let swap = layout.rollback.join("swapping.AppImage");
    move_file(&layout.home, &swap).context("keep the current AppImage for a roll forward")?;
    if let Err(error) = move_file(&previous, &layout.home) {
        let _ = move_file(&swap, &layout.home);
        return Err(error).context("restore the previous AppImage");
    }
    move_file(&swap, &previous)?;
    Ok(layout.home.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        path
    }

    fn layout(dir: &Path) -> Layout {
        Layout {
            home: dir.join(FIXED_NAME),
            rollback: dir.join("XmemLauncher/data/launcher/rollback"),
        }
    }

    fn build(version: (u64, u64, u64)) -> Build {
        Build {
            version,
            nightly: 0,
        }
    }

    #[test]
    fn release_names_are_recognised() {
        assert_eq!(
            release_tag_of("xmem-launcher-v0.1.2-x86_64.AppImage"),
            Some("v0.1.2")
        );
        assert_eq!(
            release_tag_of("xmem-launcher-nightly-12-abcdef12-x86_64.AppImage"),
            Some("nightly-12-abcdef12")
        );
        for other in [
            LEGACY_LINK,
            FIXED_NAME,
            "xmem-launcher-v0.1-x86_64.AppImage",
            "xmem-launcher-v0.1.2-x86_64.AppImage.old",
        ] {
            assert_eq!(release_tag_of(other), None, "{other}");
        }
    }

    #[test]
    fn version_lines_round_trip_and_order() {
        let stable = build((0, 2, 1));
        let nightly = Build {
            version: (0, 2, 1),
            nightly: 512,
        };
        assert_eq!(Build::parse(&stable.line()), Some(stable));
        assert_eq!(Build::parse(&nightly.line()), Some(nightly));
        assert_eq!(Build::parse("xmem-launcher 0.2.0"), Some(build((0, 2, 0))));
        assert_eq!(Build::parse("something else 1.0.0"), None);
        assert!(build((0, 2, 0)) < stable && stable < nightly);
    }

    #[test]
    fn the_link_layout_becomes_one_fixed_name_and_a_hidden_previous() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "xmem-launcher-v0.1.4-x86_64.AppImage", "0.1.4");
        file(dir.path(), "xmem-launcher-v0.1.5-x86_64.AppImage", "0.1.5");
        let in_use = file(dir.path(), "xmem-launcher-v0.2.0-x86_64.AppImage", "0.2.0");
        file(dir.path(), "xmem-launcher-v0.1.3-x86_64.AppImage.old", "x");
        std::os::unix::fs::symlink(
            "xmem-launcher-v0.2.0-x86_64.AppImage",
            dir.path().join(LEGACY_LINK),
        )
        .unwrap();
        let layout = layout(dir.path());
        // Steam started the link: the running AppImage is the one it led to.
        let settled = settle(
            &layout,
            &dir.path().join(LEGACY_LINK),
            build((0, 2, 0)),
            &|_| None,
        )
        .unwrap();
        assert_eq!(settled.image, layout.home);
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "0.2.0");
        assert_eq!(fs::read_to_string(layout.previous()).unwrap(), "0.1.5");
        assert!(settled.retired.contains(&in_use));
        assert!(settled.retired.contains(&dir.path().join(LEGACY_LINK)));
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "XmemLauncher")
            .collect();
        assert_eq!(left, [FIXED_NAME], "one AppImage, nothing else beside it");
    }

    #[test]
    fn the_installed_old_copy_moves_out_of_sight() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        file(dir.path(), FIXED_NAME, "0.2.0");
        file(dir.path(), "xmem-launcher.AppImage.old", "0.1.5");
        let settled = settle(&layout, &layout.home, build((0, 2, 0)), &|_| None).unwrap();
        assert_eq!(settled.image, layout.home);
        assert!(!dir.path().join("xmem-launcher.AppImage.old").exists());
        assert_eq!(layout.rollback_image(), Some(layout.previous()));
    }

    #[test]
    fn a_newer_appimage_started_by_hand_takes_the_fixed_name() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        file(dir.path(), FIXED_NAME, "0.2.0");
        let downloaded = file(dir.path(), "xmem-launcher-v0.2.1-x86_64.AppImage", "0.2.1");
        let settled = settle(&layout, &downloaded, build((0, 2, 1)), &|_| {
            Some(build((0, 2, 0)))
        })
        .unwrap();
        assert_eq!(settled.image, layout.home);
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "0.2.1");
        assert_eq!(fs::read_to_string(layout.previous()).unwrap(), "0.2.0");
        assert!(!downloaded.exists());

        // Started from somewhere else (an installed launcher's newer download): copied, the download stays.
        let elsewhere = tempfile::tempdir().unwrap();
        let download = file(
            elsewhere.path(),
            "xmem-launcher-v0.2.2-x86_64.AppImage",
            "0.2.2",
        );
        let settled = settle(&layout, &download, build((0, 2, 2)), &|_| {
            Some(build((0, 2, 1)))
        })
        .unwrap();
        assert_eq!(settled.image, layout.home);
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "0.2.2");
        assert!(download.exists());
    }

    #[test]
    fn an_older_appimage_started_by_hand_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        file(dir.path(), FIXED_NAME, "0.2.1");
        let elsewhere = tempfile::tempdir().unwrap();
        let older = file(
            elsewhere.path(),
            "xmem-launcher-v0.2.0-x86_64.AppImage",
            "0.2.0",
        );
        let settled = settle(&layout, &older, build((0, 2, 0)), &|_| {
            Some(build((0, 2, 1)))
        })
        .unwrap();
        assert_eq!(settled.image, fs::canonicalize(&older).unwrap());
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "0.2.1");
        assert!(layout.rollback_image().is_none());
    }

    #[test]
    fn a_first_portable_start_renames_the_download() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        // Another copy the player keeps in the same folder: no link, so not the launcher's to remove.
        let kept = file(dir.path(), "xmem-launcher-v0.1.0-x86_64.AppImage", "0.1.0");
        let downloaded = file(dir.path(), "xmem-launcher-v0.2.1-x86_64.AppImage", "0.2.1");
        let settled = settle(&layout, &downloaded, build((0, 2, 1)), &|_| None).unwrap();
        assert_eq!(settled.image, layout.home);
        assert!(!downloaded.exists());
        assert!(kept.exists());
        assert!(layout.rollback_image().is_none());
    }

    #[test]
    fn rollback_swaps_and_rolls_forward_again() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        file(dir.path(), FIXED_NAME, "new");
        assert!(rollback(&layout).is_err(), "nothing to return to");
        fs::create_dir_all(&layout.rollback).unwrap();
        fs::write(layout.previous(), "old").unwrap();
        assert_eq!(rollback(&layout).unwrap(), layout.home);
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "old");
        assert_eq!(fs::read_to_string(layout.previous()).unwrap(), "new");
        rollback(&layout).unwrap();
        assert_eq!(fs::read_to_string(&layout.home).unwrap(), "new");
    }

    #[test]
    fn leftovers_of_an_interrupted_update_are_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        file(dir.path(), FIXED_NAME, "0.2.0");
        fs::create_dir_all(&layout.rollback).unwrap();
        fs::write(layout.lock(), "").unwrap();
        fs::write(layout.staged(), "half").unwrap();
        settle(&layout, &layout.home, build((0, 2, 0)), &|_| None).unwrap();
        assert!(!layout.lock().exists() && !layout.staged().exists());
        assert!(layout.acquire().is_ok(), "an update can run again");
    }
}
