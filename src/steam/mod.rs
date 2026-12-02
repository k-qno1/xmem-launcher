//! Add one non-Steam "xmem Launcher" tile, which opens the launcher, to every local Steam account. The tile starts
//! the latest link (`update::files`), so updates never leave it behind.
//!
//! The binary VDF reader/writer is ported in shape from Longshot Launcher's
//! `src/game/steam/vdf.rs` and `src/game/steam/library.rs` (GPL-3.0-or-later).
mod vdf;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

const BACKUP: &str = "shortcuts.vdf.bak-xmem";

/// Whether any discovered Steam account has the launcher's tile.
pub fn is_added() -> Result<bool> {
    is_added_in(&SteamRoots::discover()?.0)
}

/// Add or update the launcher's tile for every Steam user. Steam reads these files at startup.
pub fn add() -> Result<()> {
    // The AppImage in use, by its fixed name: updates and rollbacks replace it where it is.
    let exe = appimage_path(crate::update::files::running())?;
    let found = add_in(&SteamRoots::discover()?.0, &exe)?;
    ensure!(found, "No Steam userdata folders were found.");
    Ok(())
}

/// Remove the launcher's tile from every Steam account.
pub fn remove() -> Result<()> {
    remove_in(&SteamRoots::discover()?.0)
}

/// At start-up: our tiles that start a release-named AppImage or a missing one beside `launch` start `launch`
/// instead (the latest link). Steam rereads shortcuts when it starts.
pub fn follow(launch: &Path) -> Result<()> {
    follow_in(&SteamRoots::discover()?.0, launch)
}

fn follow_in(roots: &[PathBuf], launch: &Path) -> Result<()> {
    for root in roots {
        for path in account_files(root) {
            if let Some(mut file) = vdf::read(&path)?
                && file.follow(launch)?
            {
                file.write(&path)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct SteamRoots(Vec<PathBuf>);

impl SteamRoots {
    fn discover() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME is not set")?;
        Ok(Self::deduplicated([
            home.join(".local/share/Steam"),
            home.join(".steam/steam"),
        ]))
    }

    fn deduplicated(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut canonical = Vec::new();
        let mut result = Vec::new();
        for root in roots {
            let Ok(key) = fs::canonicalize(&root) else {
                continue;
            };
            if !canonical.contains(&key) {
                canonical.push(key);
                result.push(root);
            }
        }
        Self(result)
    }
}

fn account_files(root: &Path) -> Vec<PathBuf> {
    let mut users = fs::read_dir(root.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
        })
        .map(|entry| entry.path().join("config/shortcuts.vdf"))
        .collect::<Vec<_>>();
    users.sort();
    users
}

fn is_added_in(roots: &[PathBuf]) -> Result<bool> {
    for root in roots {
        for path in account_files(root) {
            if vdf::read(&path)?.is_some_and(|file| file.contains_launcher()) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn add_in(roots: &[PathBuf], appimage: &Path) -> Result<bool> {
    let mut found = false;
    for root in roots {
        for path in account_files(root) {
            found = true;
            let mut file = vdf::read(&path)?.unwrap_or_default();
            file.upsert_launcher(appimage)?;
            file.write(&path)?;
        }
    }
    Ok(found)
}

fn remove_in(roots: &[PathBuf]) -> Result<()> {
    for root in roots {
        for path in account_files(root) {
            if let Some(mut file) = vdf::read(&path)?
                && file.remove_launcher()
            {
                file.write(&path)?;
            }
        }
    }
    Ok(())
}

fn appimage_path(path: Option<PathBuf>) -> Result<PathBuf> {
    let path = path.context("Add to Steam requires running xmem Launcher from an AppImage.")?;
    ensure!(path.is_absolute(), "APPIMAGE must be an absolute path.");
    ensure!(
        path.is_file(),
        "The APPIMAGE path does not exist or is not a file."
    );
    Ok(path)
}

/// Steam's non-Steam shortcut id: CRC-32 of Exe followed by AppName, high bit set.
fn app_id(exe: &str, name: &str) -> u32 {
    let mut crc = !0u32;
    for byte in exe.bytes().chain(name.bytes()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc | 0x8000_0000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_id_matches_steam_crc_example() {
        assert_eq!(app_id("\"/usr/bin/steam\"", "xmem Launcher"), 0xdbc5_f1b2);
    }

    #[test]
    fn appimage_is_required_and_must_be_an_existing_absolute_file() {
        assert!(
            appimage_path(None)
                .unwrap_err()
                .to_string()
                .contains("AppImage")
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("launcher.AppImage");
        fs::write(&path, b"fixture").unwrap();
        assert_eq!(appimage_path(Some(path.clone())).unwrap(), path);
        assert!(appimage_path(Some(PathBuf::from("relative"))).is_err());
    }

    #[test]
    fn roots_dedupe_symlink_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Steam");
        fs::create_dir(&root).unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert_eq!(SteamRoots::deduplicated([root, alias]).0.len(), 1);
    }

    #[test]
    fn add_remove_are_idempotent_across_two_users_and_backup_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Steam");
        for id in ["1", "2"] {
            fs::create_dir_all(root.join(format!("userdata/{id}/config"))).unwrap();
            fs::write(
                root.join(format!("userdata/{id}/config/shortcuts.vdf")),
                fixture(),
            )
            .unwrap();
        }
        let image = temp.path().join("xmem-launcher.AppImage");
        fs::write(&image, b"appimage").unwrap();
        let roots = std::slice::from_ref(&root);
        assert!(!is_added_in(roots).unwrap());
        assert!(add_in(roots, &image).unwrap());
        assert!(add_in(roots, &image).unwrap());
        assert!(is_added_in(roots).unwrap());
        for id in ["1", "2"] {
            let path = root.join(format!("userdata/{id}/config/shortcuts.vdf"));
            let file = vdf::read(&path).unwrap().unwrap();
            assert_eq!(
                file.launcher_fields(b"AppName"),
                [b"xmem Launcher".to_vec()]
            );
            assert_eq!(file.launcher_fields(b"LaunchOptions"), [Vec::<u8>::new()]);
            assert!(path.with_file_name(BACKUP).is_file());
        }
        remove_in(roots).unwrap();
        remove_in(roots).unwrap();
        assert!(!is_added_in(roots).unwrap());
    }

    #[test]
    fn per_profile_tiles_from_an_older_launcher_become_the_one_launcher_tile() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Steam");
        fs::create_dir_all(root.join("userdata/1/config")).unwrap();
        let shortcuts = root.join("userdata/1/config/shortcuts.vdf");
        let image = temp.path().join("xmem-launcher-v0.1.1-x86_64.AppImage");
        fs::write(&image, b"appimage").unwrap();
        let mut file = vdf::read_bytes(&fixture()).unwrap();
        file.add_legacy_profile_tile("5", "default", &image, -42);
        file.add_legacy_profile_tile("6", "p-12345678", &image, -43);
        file.write(&shortcuts).unwrap();
        assert!(is_added_in(std::slice::from_ref(&root)).unwrap());
        add_in(std::slice::from_ref(&root), &image).unwrap();
        let file = vdf::read(&shortcuts).unwrap().unwrap();
        assert_eq!(
            file.launcher_fields(b"appid"),
            [(-42i32).to_le_bytes().to_vec()]
        );
        assert_eq!(file.launcher_fields(b"LaunchOptions"), [Vec::<u8>::new()]);
        // At start-up, too: an older launcher's tiles become the launcher tile, starting the link.
        let mut older = vdf::read_bytes(&fixture()).unwrap();
        older.add_legacy_profile_tile("3", "default", &image, -7);
        older.write(&shortcuts).unwrap();
        let link = temp.path().join(crate::update::files::FIXED_NAME);
        follow_in(std::slice::from_ref(&root), &link).unwrap();
        let file = vdf::read(&shortcuts).unwrap().unwrap();
        assert_eq!(
            file.launcher_fields(b"appid"),
            [(-7i32).to_le_bytes().to_vec()]
        );
        assert_eq!(file.launcher_fields(b"LaunchOptions"), [Vec::<u8>::new()]);
        assert_eq!(
            file.launcher_fields(b"Exe"),
            [format!("\"{}\"", link.display()).into_bytes()]
        );
        // Someone else's tile in the fixture is untouched.
        assert!(
            fs::read(&shortcuts)
                .unwrap()
                .windows(4)
                .any(|w| w == b"Game")
        );
    }

    #[test]
    fn tiles_follow_the_latest_link_and_keep_their_app_id() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Steam");
        fs::create_dir_all(root.join("userdata/1/config")).unwrap();
        let shortcuts = root.join("userdata/1/config/shortcuts.vdf");
        fs::write(&shortcuts, fixture()).unwrap();
        let games = temp.path().join("Games");
        fs::create_dir(&games).unwrap();
        let versioned = games.join("xmem-launcher-v0.1.1-x86_64.AppImage");
        fs::write(&versioned, b"0.1.1").unwrap();
        add_in(std::slice::from_ref(&root), &versioned).unwrap();
        let before = vdf::read(&shortcuts)
            .unwrap()
            .unwrap()
            .launcher_fields(b"appid");
        // Up to 0.2.0 the tile started a release-named AppImage (or the link beside it); now the fixed name.
        let link = games.join(crate::update::files::FIXED_NAME);
        fs::rename(&versioned, &link).unwrap();
        follow_in(std::slice::from_ref(&root), &link).unwrap();
        let file = vdf::read(&shortcuts).unwrap().unwrap();
        assert_eq!(
            file.launcher_fields(b"Exe"),
            [format!("\"{}\"", link.display()).into_bytes()]
        );
        assert_eq!(file.launcher_fields(b"appid"), before);
        // Following again changes nothing; another folder's tile is left alone.
        let mut again = file.clone();
        assert!(!again.follow(&link).unwrap());
        let elsewhere = temp.path().join("Other/xmem-launcher-latest.AppImage");
        assert!(!again.follow(&elsewhere).unwrap_or(false));
    }

    fn fixture() -> Vec<u8> {
        vdf::dump_fixture()
    }

    #[test]
    fn steam_root_injection_is_filesystem_only() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("userdata/42/config")).unwrap();
        assert_eq!(account_files(temp.path()).len(), 1);
    }
}
