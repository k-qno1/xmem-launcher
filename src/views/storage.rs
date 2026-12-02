//! Storage panel: size scans and cleanup run on worker threads.
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use launcher_ui::{AppWindow, StorageRow, StorageView};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::app::AppContext;

fn size(bytes: u64) -> String {
    crate::i18n::format_bytes(bytes)
}

fn localized_label(label: &str) -> String {
    label.split_once(" · ").map_or_else(
        || crate::i18n::t(label),
        |(name, profile)| {
            crate::i18n::tf(
                "{name} · {profile}",
                &[("name", &crate::i18n::t(name)), ("profile", profile)],
            )
        },
    )
}

fn refresh(
    weak: slint::Weak<AppWindow>,
    paths: crate::paths::Paths,
    cache: Arc<Mutex<Vec<crate::storage::Usage>>>,
) {
    std::thread::spawn(move || {
        let result = crate::storage::usage(&paths);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let view = window.global::<StorageView>();
            match result {
                Ok(rows) => {
                    if let Ok(mut current) = cache.lock() {
                        *current = rows.clone();
                    }
                    let ui_rows: Vec<StorageRow> = rows
                        .iter()
                        .enumerate()
                        .map(|(index, row)| StorageRow {
                            key: format!("r{index}").into(),
                            label: localized_label(&row.label).into(),
                            size: size(row.bytes).into(),
                            note: crate::i18n::t(&row.note).into(),
                            removable: row.removable,
                            openable: row.open.is_some(),
                        })
                        .collect();
                    view.set_rows(ModelRc::new(VecModel::from(ui_rows)));
                    view.set_status(SharedString::default());
                }
                Err(error) => view.set_status(
                    crate::i18n::tf(
                        "Could not measure storage: {error}",
                        &[("error", &format!("{error:#}"))],
                    )
                    .into(),
                ),
            }
        });
    });
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    let paths = ctx.paths.clone();
    let cached = Arc::new(Mutex::new(Vec::new()));
    let weak = window.as_weak();
    let refresh_paths = paths.clone();
    let refresh_rows = cached.clone();
    window
        .global::<StorageView>()
        .on_refresh(move || refresh(weak.clone(), refresh_paths.clone(), refresh_rows.clone()));

    let weak = window.as_weak();
    let open_rows = cached.clone();
    window.global::<StorageView>().on_open(move |key| {
        let folder = key
            .strip_prefix('r')
            .and_then(|index| index.parse::<usize>().ok())
            .and_then(|index| open_rows.lock().ok()?.get(index)?.open.clone());
        if let Some(folder) = folder
            && let Err(error) = crate::desktop::open_folder(&folder)
            && let Some(window) = weak.upgrade()
        {
            window.global::<StorageView>().set_status(
                crate::i18n::tf(
                    "Could not open the folder: {error}",
                    &[("error", &format!("{error:#}"))],
                )
                .into(),
            );
        }
    });

    let weak = window.as_weak();
    let review_rows = cached.clone();
    let jobs = ctx.jobs.clone();
    window.global::<StorageView>().on_review(move |key| {
        if jobs.busy() {
            if let Some(window) = weak.upgrade() {
                window.global::<StorageView>().set_status(
                    crate::i18n::t(
                        "Storage cleanup is unavailable while a build or game is running.",
                    )
                    .into(),
                );
            }
            return;
        }
        let rows = review_rows
            .lock()
            .map(|rows| rows.clone())
            .unwrap_or_default();
        let selected: Vec<_> = if key == "all" {
            rows.iter().filter(|row| row.removable).collect()
        } else {
            key.strip_prefix('r')
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| rows.get(index))
                .filter(|row| row.removable)
                .into_iter()
                .collect()
        };
        if selected.is_empty() {
            return;
        }
        let list = selected
            .iter()
            .map(|row| {
                format!(
                    "{} · {}\n{}",
                    crate::i18n::t(&row.label),
                    size(row.bytes),
                    crate::i18n::t(&row.note)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if let Some(window) = weak.upgrade() {
            let view = window.global::<StorageView>();
            view.set_pending_key(key.clone());
            view.set_pending_list(list.into());
            view.set_busy(false);
            view.set_confirming(true);
            view.set_status(SharedString::default());
        }
    });

    let weak = window.as_weak();
    let clean_rows = cached.clone();
    let clean_paths = paths.clone();
    let jobs = ctx.jobs.clone();
    let refresh_rows = cached.clone();
    window.global::<StorageView>().on_clean(move |key| {
        if jobs.busy() {
            if let Some(window) = weak.upgrade() {
                let view = window.global::<StorageView>();
                view.set_confirming(false);
                view.set_status(
                    crate::i18n::t(
                        "Storage cleanup is unavailable while a build or game is running.",
                    )
                    .into(),
                );
            }
            return;
        }
        let rows = clean_rows
            .lock()
            .map(|rows| rows.clone())
            .unwrap_or_default();
        let selected: Vec<_> = if key == "all" {
            rows.iter().filter(|row| row.removable).cloned().collect()
        } else {
            key.strip_prefix('r')
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| rows.get(index))
                .filter(|row| row.removable)
                .cloned()
                .into_iter()
                .collect()
        };
        if selected.is_empty() {
            return;
        }
        if let Some(window) = weak.upgrade() {
            let view = window.global::<StorageView>();
            view.set_confirming(false);
            view.set_status(crate::i18n::t("Cleaning storage…").into());
        }
        let weak = weak.clone();
        let paths = clean_paths.clone();
        let refresh_rows = refresh_rows.clone();
        std::thread::spawn(move || {
            let result = crate::storage::clean(&paths, &selected);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    let status = match result {
                        Ok(bytes) => crate::i18n::tf("Freed {size}.", &[("size", &size(bytes))]),
                        Err(error) => crate::i18n::tf(
                            "Could not clean storage: {error}",
                            &[("error", &format!("{error:#}"))],
                        ),
                    };
                    window.global::<StorageView>().set_status(status.into());
                }
                refresh(weak, paths, refresh_rows);
            });
        });
    });

    let weak = window.as_weak();
    window.global::<StorageView>().on_cancel(move || {
        if let Some(window) = weak.upgrade() {
            let view = window.global::<StorageView>();
            view.set_confirming(false);
            view.set_rebuilding(false);
        }
    });

    // Rebuild from scratch: say what goes and what it builds, then remove the build files and build, as one job.
    let weak = window.as_weak();
    let review_ctx = ctx.clone();
    window.global::<StorageView>().on_review_rebuild(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let view = window.global::<StorageView>();
        if review_ctx.jobs.busy() {
            view.set_status(
                crate::i18n::t("A rebuild is unavailable while a build or game is running.").into(),
            );
            return;
        }
        view.set_pending_list(rebuild_question(&review_ctx).into());
        view.set_busy(false);
        view.set_rebuilding(true);
        view.set_confirming(true);
        view.set_status(SharedString::default());
    });
    let weak = window.as_weak();
    let rebuild_ctx = ctx.clone();
    window.global::<StorageView>().on_rebuild(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let view = window.global::<StorageView>();
        view.set_confirming(false);
        view.set_rebuilding(false);
        if !crate::views::home::start_build_job(&window, &rebuild_ctx, true) {
            view.set_status(
                crate::i18n::t("A rebuild is unavailable while a build or game is running.").into(),
            );
        }
    });
    refresh(window.as_weak(), paths, cached);
}

/// What Rebuild from scratch removes and builds: the build files' size, and the commit it follows or is pinned to.
fn rebuild_question(ctx: &AppContext) -> String {
    let bytes = crate::storage::build_files_bytes(&ctx.paths);
    let prefs = ctx.prefs.borrow();
    let from = match &prefs.pin {
        Some(sha) => crate::i18n::tf(
            "the pinned commit {sha}",
            &[("sha", &sha.chars().take(7).collect::<String>())],
        ),
        None => crate::i18n::tf(
            "the newest commit on {branch}",
            &[("branch", &prefs.upstream.branch)],
        ),
    };
    crate::i18n::tf(
        "This removes the build files ({size}) and builds Mesa, vkd3d-proton and VIctory again from {from}. It takes about as long as the first build.\n\nProfiles, saves, settings, shader caches and Proton are kept.",
        &[("size", &size(bytes)), ("from", &from)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_labels_translate_categories_and_keep_profile_names() {
        crate::i18n::set_language("pt-BR");
        assert_eq!(
            localized_label("Shader caches · Couch"),
            "Caches de shaders · Couch"
        );
        assert_eq!(localized_label("Downloads"), "Downloads");
    }
}
