//! Storage sizes and cleanup. Prefixes, saves and backups are information-only rows.
//! Ported from Longshot Launcher `src/storage*` (GPL-3.0-or-later).
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use crate::paths::Paths;
use crate::profiles::{ProfileStore, ProtonChoice};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub label: String,
    /// The logical row's primary path. `paths` holds every folder represented by the row.
    pub path: PathBuf,
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
    pub removable: bool,
    pub note: String,
    /// The folder the row's Open button shows in the file manager (kept rows: saves, backups).
    pub open: Option<PathBuf>,
}

/// Where a profile's saves are: `data/<title id>/saves` when the game has made them, else its data folder.
pub fn saves_folder(data: &Path) -> PathBuf {
    let titles: Vec<PathBuf> = fs::read_dir(data)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("saves"))
        .filter(|saves| saves.is_dir())
        .collect();
    match titles.as_slice() {
        [only] => only.clone(),
        _ => data.to_path_buf(),
    }
}

fn row(label: &str, paths: Vec<PathBuf>, removable: bool, note: &str) -> Result<Usage> {
    let bytes = paths.iter().try_fold(0u64, |sum, path| {
        Ok::<_, anyhow::Error>(sum.saturating_add(tree_size(path)?))
    })?;
    Ok(Usage {
        label: label.into(),
        path: paths.first().cloned().unwrap_or_default(),
        paths,
        bytes,
        removable,
        note: note.into(),
        open: None,
    })
}

/// The row for what setup.sh built: cleaning it also forgets the build.
const BUILD_FILES: &str = "Mesa, vkd3d-proton and VIctory build files";

/// Measure approved storage categories without following symlinks.
pub fn usage(paths: &Paths) -> Result<Vec<Usage>> {
    let mut rows = Vec::new();
    let source = paths.source();
    let mut build_paths = vec![source.join("deps")];
    if let Ok(entries) = fs::read_dir(&source) {
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && name.starts_with("target")
                && entry.file_type()?.is_dir()
            {
                build_paths.push(entry.path());
            }
        }
    }
    rows.push(row(
        BUILD_FILES,
        build_paths,
        true,
        "Rebuilt on the next build.",
    )?);

    for profile in (ProfileStore { paths }).list()? {
        let pp = paths.profile(&profile.id);
        rows.push(row(
            &format!("Shader caches · {}", profile.name),
            vec![pp.game_cache(), pp.mesa_cache(), pp.vkd3d_cache()],
            true,
            "Shader caches can be prepared again when needed.",
        )?);
    }

    let profiles = ProfileStore { paths }.list()?;
    let used: Vec<PathBuf> = profiles
        .iter()
        .filter_map(|profile| match &profile.proton {
            ProtonChoice::Path { path } => Some(path.clone()),
            ProtonChoice::LatestGe => None,
        })
        .collect();
    let keep_latest = profiles
        .iter()
        .any(|profile| matches!(profile.proton, ProtonChoice::LatestGe));
    let newest = if keep_latest {
        crate::proton::newest_managed(paths).map(|install| install.path)
    } else {
        None
    };
    let managed = crate::proton::detect(paths, Path::new("/nonexistent"));
    let unused: Vec<PathBuf> = managed
        .into_iter()
        .filter(|item| item.origin == crate::proton::ProtonOrigin::Managed)
        .filter(|item| !used.iter().any(|path| same_path(path, &item.path)))
        .filter(|item| {
            newest
                .as_ref()
                .is_none_or(|path| !same_path(path, &item.path))
        })
        .map(|item| item.path)
        .collect();
    rows.push(row(
        "Proton versions no profile uses",
        unused,
        true,
        "Remove unused managed Proton versions.",
    )?);
    rows.push(row(
        "Downloads",
        vec![paths.downloads()],
        true,
        "Downloads can be fetched again when needed.",
    )?);
    rows.push(row(
        "Logs",
        vec![paths.logs()],
        true,
        "Logs can be saved as a zip from the Logs page.",
    )?);
    for profile in &profiles {
        let pp = paths.profile(&profile.id);
        let mut kept = row(
            &format!("Prefix and saves · {}", profile.name),
            vec![pp.prefix(), pp.game_data()],
            false,
            "Kept. Open shows the profile's saves.",
        )?;
        kept.open = Some(saves_folder(&pp.game_data()));
        rows.push(kept);
    }
    let mut backups = row(
        "Backups",
        vec![paths.backups()],
        false,
        "Kept so you can restore a profile.",
    )?;
    backups.open = Some(paths.backups());
    rows.push(backups);
    Ok(rows)
}

fn same_path(a: &Path, b: &Path) -> bool {
    fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf())
        == fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf())
}

fn tree_size(path: &Path) -> Result<u64> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    };
    if metadata.file_type().is_symlink() {
        return Ok(0);
    }
    if metadata.is_file() {
        return Ok(metadata.len());
    }
    if !metadata.is_dir() {
        return Ok(0);
    }
    let mut bytes = 0u64;
    for entry in fs::read_dir(path)? {
        bytes = bytes.saturating_add(tree_size(&entry?.path())?);
    }
    Ok(bytes)
}

/// Removes the build files (and so the build record): the first half of Rebuild from scratch.
pub fn clean_build_files(paths: &Paths) -> Result<u64> {
    let row = usage(paths)?
        .into_iter()
        .find(|row| row.label == BUILD_FILES)
        .context("no build files row")?;
    clean(paths, &[row])
}

/// Clear Mesa's Meson configuration after installing build dependencies. Meson caches detected libraries, so a
/// build that failed before a missing dependency was installed can keep failing until this directory is removed.
pub fn clean_mesa_build_dir(paths: &Paths) -> Result<()> {
    let build = paths.source().join("deps/mesa/build");
    match fs::symlink_metadata(&build) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            fs::remove_dir_all(&build).with_context(|| {
                format!(
                    "could not remove Mesa's Meson build directory at {}",
                    build.display()
                )
            })?;
        }
        Ok(_) => {
            fs::remove_file(&build).with_context(|| {
                format!(
                    "could not remove Mesa's Meson build path at {}",
                    build.display()
                )
            })?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "could not inspect Mesa's Meson build directory at {}",
                    build.display()
                )
            });
        }
    }
    Ok(())
}

/// The build files' size now, for Rebuild from scratch's question.
pub fn build_files_bytes(paths: &Paths) -> u64 {
    usage(paths)
        .ok()
        .and_then(|rows| rows.into_iter().find(|row| row.label == BUILD_FILES))
        .map_or(0, |row| row.bytes)
}

/// Remove only rows generated by `usage`; reject forged, outside, and symlink paths.
pub fn clean(paths: &Paths, items: &[Usage]) -> Result<u64> {
    let allowed = usage(paths)?;
    let mut freed = 0u64;
    for item in items {
        ensure!(item.removable, "{} cannot be removed", item.label);
        let current = allowed
            .iter()
            .find(|row| row.removable && row.label == item.label && row.paths == item.paths)
            .with_context(|| format!("{} is not a current removable storage row", item.label))?;
        for path in &current.paths {
            let root = if path.starts_with(&paths.cache) {
                &paths.cache
            } else {
                &paths.data
            };
            ensure!(
                path.starts_with(root) && path != root,
                "refusing to clean a path outside launcher data or cache"
            );
            refuse_symlink_components(path, root)?;
            let size = tree_size(path)?;
            if current.label == "Proton versions no profile uses" {
                let name = path
                    .file_name()
                    .context("managed Proton path has no folder name")?
                    .to_string_lossy();
                crate::proton::remove_managed(paths, &name)?;
            } else {
                remove_without_following(path)?;
            }
            freed = freed.saturating_add(size);
        }
        // Without its files the build is gone: forget it, so Home offers Build (not Play) next.
        if current.label == BUILD_FILES {
            remove_without_following(&paths.build_record())?;
        }
    }
    Ok(freed)
}

fn refuse_symlink_components(path: &Path, root: &Path) -> Result<()> {
    let mut current = root.to_path_buf();
    let metadata = fs::symlink_metadata(&current)?;
    ensure!(
        !metadata.file_type().is_symlink(),
        "refusing to clean through a symlink"
    );
    let relative = path
        .strip_prefix(root)
        .context("path escaped its storage root")?;
    for component in relative.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => ensure!(
                !metadata.file_type().is_symlink(),
                "refusing to clean through a symlink: {}",
                current.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn remove_without_following(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => bail!("refusing to remove a symlink"),
        Ok(metadata) if metadata.is_dir() => {
            fs::remove_dir_all(path).with_context(|| format!("remove {}", path.display()))
        }
        Ok(_) => fs::remove_file(path).with_context(|| format!("remove {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{Profile, ProfileId};
    use crate::testkit::TempHome;
    use std::os::unix::fs::symlink;

    #[test]
    fn cleaning_mesa_build_dir_removes_only_the_meson_cache() {
        let home = TempHome::new();
        let mesa = home.paths.source().join("deps/mesa");
        let build = mesa.join("build");
        fs::create_dir_all(build.join("meson-private")).unwrap();
        fs::write(build.join("meson-private/coredata.dat"), "stale").unwrap();
        fs::write(mesa.join("meson.build"), "source").unwrap();

        clean_mesa_build_dir(&home.paths).unwrap();

        assert!(!build.exists());
        assert!(mesa.join("meson.build").exists());
        clean_mesa_build_dir(&home.paths).unwrap(); // No cache is a successful no-op.
    }

    #[test]
    fn cleaning_mesa_build_dir_does_not_follow_a_symlink() {
        let home = TempHome::new();
        let outside = home.dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "safe").unwrap();
        let build = home.paths.source().join("deps/mesa/build");
        fs::create_dir_all(build.parent().unwrap()).unwrap();
        symlink(&outside, &build).unwrap();

        clean_mesa_build_dir(&home.paths).unwrap();

        assert!(!build.exists());
        assert!(outside.join("keep").exists());
    }

    #[test]
    fn usage_counts_categories_and_does_not_follow_symlinks() {
        let home = TempHome::new();
        let profile = Profile::new(ProfileId::default_id(), "Player one");
        ProfileStore { paths: &home.paths }.save(&profile).unwrap();
        let state = home.paths.profile(&profile.id).state();
        fs::create_dir_all(state.join("mesa-cache")).unwrap();
        fs::write(state.join("mesa-cache/cache.bin"), [1u8; 8]).unwrap();
        let outside = home.dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("large"), [2u8; 1024]).unwrap();
        symlink(&outside, state.join("cache")).unwrap();
        let rows = usage(&home.paths).unwrap();
        assert!(
            rows.iter()
                .any(|row| row.label.starts_with("Shader caches ·") && row.bytes == 8)
        );
        assert_eq!(
            rows.iter()
                .find(|row| row.label == "Prefix and saves · Player one")
                .unwrap()
                .bytes,
            0
        );
        assert!(
            rows.iter()
                .any(|row| row.label == "Backups" && !row.removable)
        );
    }

    #[test]
    fn cleaning_the_build_files_forgets_the_build() {
        let home = TempHome::new();
        let source = home.paths.source();
        let exe = source.join("target/x86_64-pc-windows-msvc/release/victory.exe");
        let icd = source.join("deps/mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json");
        for file in [&exe, &icd] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x").unwrap();
        }
        crate::fsx::write_json(
            &home.paths.build_record(),
            &crate::builder::BuildRecord {
                sha: "a".repeat(40),
                built_at: 0,
                fsr4: false,
            },
        )
        .unwrap();
        assert!(crate::builder::BuildRecord::usable(&home.paths).is_some());
        // Files gone by hand: the record alone is not a build.
        fs::remove_file(&exe).unwrap();
        assert!(crate::builder::BuildRecord::usable(&home.paths).is_none());
        fs::write(&exe, "x").unwrap();
        let build = usage(&home.paths)
            .unwrap()
            .into_iter()
            .find(|row| row.label == BUILD_FILES)
            .unwrap();
        clean(&home.paths, &[build]).unwrap();
        assert!(!exe.exists() && !icd.exists());
        assert!(
            !home.paths.build_record().exists(),
            "Home offers Build next"
        );
    }

    #[test]
    fn clean_refuses_outside_and_symlink_rows() {
        let home = TempHome::new();
        let outside = home.dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), "safe").unwrap();
        let forged = Usage {
            label: "Downloads".into(),
            path: outside.clone(),
            paths: vec![outside.clone()],
            bytes: 4,
            removable: true,
            note: String::new(),
            open: None,
        };
        assert!(clean(&home.paths, &[forged]).is_err());
        fs::create_dir_all(&home.paths.cache).unwrap();
        symlink(&outside, home.paths.downloads()).unwrap();
        let rows = usage(&home.paths).unwrap();
        let download = rows
            .into_iter()
            .find(|row| row.label == "Downloads")
            .unwrap();
        assert!(clean(&home.paths, &[download]).is_err());
        assert!(outside.join("keep").exists());
    }

    #[test]
    fn open_goes_to_the_saves_of_the_one_title() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        assert_eq!(saves_folder(&data), data);
        fs::create_dir_all(data.join("7952987A/saves/0009000000000001")).unwrap();
        fs::create_dir_all(data.join("7952987A/storage")).unwrap();
        assert_eq!(saves_folder(&data), data.join("7952987A/saves"));
        fs::create_dir_all(data.join("1234ABCD/saves")).unwrap();
        assert_eq!(saves_folder(&data), data);
    }

    #[test]
    fn rows_have_the_expected_names_and_notes() {
        let home = TempHome::new();
        ProfileStore { paths: &home.paths }
            .save(&Profile::new(ProfileId::default_id(), "Player one"))
            .unwrap();
        let rows = usage(&home.paths).unwrap();
        for label in [
            "Mesa, vkd3d-proton and VIctory build files",
            "Proton versions no profile uses",
            "Downloads",
            "Logs",
            "Backups",
        ] {
            assert!(rows.iter().any(|row| row.label == label), "missing {label}");
        }
        let kept = rows
            .iter()
            .find(|row| row.label.starts_with("Prefix and saves · "))
            .unwrap();
        assert!(!kept.removable && kept.open.is_some());
        assert_eq!(
            rows.iter()
                .find(|row| row.label.starts_with("Mesa,"))
                .unwrap()
                .note,
            "Rebuilt on the next build."
        );
        assert!(
            !rows
                .iter()
                .find(|row| row.label == "Backups")
                .unwrap()
                .removable
        );
    }
}
