//! Home (ui/home.slint): status, actions, upstream feed and launcher-update banner.
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use launcher_ui::{AppWindow, FeedRow, HomeView, Page, Shell};
use slint::ComponentHandle;

use crate::app::AppContext;
use crate::builder::{self, toolchain::HostToolchain};
use crate::events::{Event, JobKind};
use crate::flows;
use crate::jobs::JobId;
use crate::play::RunMode;
use crate::profiles::ProtonChoice;
use crate::source::{Commit, Source};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FeedHeaderModel {
    heading: String,
    note: String,
    has_updates: bool,
}

fn feed_header_model(count: usize, repo: &str, branch: &str, pinned: bool) -> FeedHeaderModel {
    FeedHeaderModel {
        heading: if count == 0 {
            "Up to date".into()
        } else {
            count.to_string()
        },
        note: if pinned {
            crate::i18n::tf("{repo} · pinned", &[("repo", repo)])
        } else {
            crate::i18n::tf(
                "{repo} · {branch} · checked just now",
                &[("repo", repo), ("branch", branch)],
            )
        },
        has_updates: count > 0,
    }
}

pub(crate) fn update_release() -> &'static Mutex<Option<crate::update::Release>> {
    static RELEASE: OnceLock<Mutex<Option<crate::update::Release>>> = OnceLock::new();
    RELEASE.get_or_init(|| Mutex::new(None))
}

fn shared(value: impl Into<String>) -> slint::SharedString {
    crate::i18n::t(&value.into()).into()
}

fn update(window: &AppWindow, ctx: &AppContext) {
    let ui = window.global::<HomeView>();
    let profile = match ctx.active_profile() {
        Ok(p) => p,
        Err(e) => {
            ui.set_game_status(shared(e.to_string()));
            return;
        }
    };
    let build = builder::BuildRecord::usable(&ctx.paths);
    let busy_kind = ctx.jobs.running().last().map(|(_, kind)| *kind);
    let building = busy_kind == Some(JobKind::Build);
    ui.set_ready(true);
    ui.set_built(build.is_some());
    ui.set_building(building);
    ui.set_busy_message(false);
    let console = ctx
        .catalog
        .get("CONSOLE")
        .map(|s| {
            let value = profile
                .settings
                .curated
                .get("CONSOLE")
                .unwrap_or(&s.default);
            s.choices
                .iter()
                .position(|c| c == value)
                .and_then(|i| s.choice_labels.get(i))
                .cloned()
                .unwrap_or_else(|| value.clone())
        })
        .unwrap_or_else(|| "Series X".into());
    let resolution = ctx
        .catalog
        .get("VICTORY_OUTPUT")
        .map(|s| {
            profile
                .settings
                .curated
                .get("VICTORY_OUTPUT")
                .cloned()
                .unwrap_or_else(|| s.default.clone())
        })
        .unwrap_or_else(|| "2560x1440".into());
    let resolution = if resolution == "native" {
        crate::i18n::t("Game's saved size")
    } else {
        resolution.replace('x', "×")
    };
    let sha = build
        .as_ref()
        .map(|b| b.sha.chars().take(7).collect::<String>())
        .unwrap_or_default();
    let sha_line = if sha.is_empty() {
        String::new()
    } else {
        crate::i18n::tf(
            "Build {sha} · {console} · {resolution}",
            &[
                ("sha", &sha),
                ("console", &console),
                ("resolution", &resolution),
            ],
        )
    };
    let line = if !sha_line.is_empty() {
        sha_line
    } else {
        crate::i18n::tf(
            "{console} · {resolution}",
            &[("console", &console), ("resolution", &resolution)],
        )
    };
    ui.set_build_sha(shared(sha));
    ui.set_subline(shared(line));
    match &profile.game_dir {
        Some(dir) => {
            let missing = flows::missing_game_files(dir);
            ui.set_game_warning(!missing.is_empty());
            ui.set_game_status(shared(if missing.is_empty() {
                short_path(dir)
            } else {
                crate::i18n::tf(
                    "{path} · missing {files}",
                    &[("path", &short_path(dir)), ("files", &missing.join(", "))],
                )
            }));
        }
        None => {
            ui.set_game_warning(true);
            ui.set_game_status(shared("Choose a game folder"));
        }
    }
    let (proton_name, proton_warn) = match &profile.proton {
        ProtonChoice::LatestGe => {
            let latest = crate::proton::newest_ge_here(&ctx.paths);
            (
                crate::proton::latest_ge_detail(latest.as_ref()),
                latest.is_none(),
            )
        }
        ProtonChoice::Path { path } => {
            let installs = crate::proton::detect(&ctx.paths, &crate::proton::steam_home());
            let p = installs.iter().find(|p| p.path == *path);
            (
                p.map(|p| p.name.clone())
                    .unwrap_or_else(|| path.display().to_string()),
                p.is_none_or(|p| p.warns()),
            )
        }
    };
    ui.set_proton_status(shared(proton_name));
    ui.set_proton_warning(proton_warn);
    let backups = crate::backups::list(&ctx.paths, &profile.id).unwrap_or_default();
    let backup_text = backups
        .first()
        .map(|b| {
            crate::i18n::tf(
                "{name} · backed up {time}",
                &[("name", &profile.name), ("time", &relative_time(b.created))],
            )
        })
        .unwrap_or_else(|| crate::i18n::tf("{name} · no backup yet", &[("name", &profile.name)]));
    ui.set_backup_status(shared(backup_text));
    let prefs = ctx.prefs.borrow();
    let channel = prefs.channel;
    let language = prefs.language.clone().unwrap_or_else(crate::i18n::detect);
    ui.set_pin_note(shared(
        prefs
            .pin
            .as_ref()
            .map(|s| s.chars().take(7).collect::<String>())
            .unwrap_or_default(),
    ));
    let banner = window.global::<Shell>().get_launcher_update();
    ui.set_launcher_update(shared(if banner.is_empty() {
        String::new()
    } else {
        let template = crate::i18n::lookup(
            &language,
            "xmem Launcher {tag} is available on the {channel} channel.",
        );
        crate::i18n::fill(
            &crate::i18n::fill(&template, "tag", &banner),
            "channel",
            if channel == crate::prefs::Channel::Nightly {
                "nightly"
            } else {
                "stable"
            },
        )
    }));
}

fn read_feed(ctx: Rc<AppContext>, window: slint::Weak<AppWindow>) {
    let paths = ctx.paths.clone();
    let upstream = ctx.prefs.borrow().upstream.clone();
    let branch = upstream.branch.clone();
    let repo = repository_label(&upstream.url);
    let pinned = ctx.prefs.borrow().pin.is_some();
    let language = ctx
        .prefs
        .borrow()
        .language
        .clone()
        .unwrap_or_else(crate::i18n::detect);
    std::thread::spawn(move || {
        let result = Source {
            paths: &paths,
            upstream: &upstream,
        }
        .state(20)
        .map(|state| {
            (
                state,
                builder::BuildRecord::usable(&paths).map(|b| {
                    // The installed build and the commits before it.
                    let history = Source {
                        paths: &paths,
                        upstream: &upstream,
                    }
                    .history_from(&b.sha, FEED_BEFORE + 1)
                    .unwrap_or_default();
                    (b.sha, history)
                }),
            )
        });
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let ui = window.global::<HomeView>();
            match result {
                Ok((state, installed)) => {
                    ui.set_feed_error(shared(""));
                    let rows = feed_rows(&state.behind, installed.as_ref(), &language);
                    ui.set_feed(slint::ModelRc::new(slint::VecModel::from(rows)));
                    let header = feed_header_model(state.behind.len(), &repo, &branch, pinned);
                    ui.set_feed_heading(header.heading.into());
                    ui.set_feed_note(shared(header.note));
                    ui.set_update_target(shared(if header.has_updates {
                        state
                            .behind
                            .first()
                            .map(|commit| commit.short())
                            .unwrap_or("")
                    } else {
                        ""
                    }));
                }
                Err(_) => ui.set_feed_error(shared("Could not check for new commits")),
            }
        });
    });
}
fn repository_label(url: &str) -> String {
    let trimmed = url.trim_end_matches('/').trim_end_matches(".git");
    let path = if let Some((_, path)) = trimmed.split_once("://") {
        path.split_once('/').map(|(_, path)| path).unwrap_or(path)
    } else if let Some((_, path)) = trimmed.split_once(':') {
        if !path.starts_with('/') {
            path
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    path.rsplit('/')
        .filter(|part| !part.is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn short_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    short_path_with_home(path, home.as_deref())
}

fn short_path_with_home(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    let mut text = home
        .and_then(|home| {
            path.strip_prefix(home)
                .ok()
                .map(|rest| format!("~/{}", rest.display()))
        })
        .unwrap_or_else(|| path.display().to_string());
    const MAX: usize = 42;
    if text.chars().count() > MAX {
        let left = 20;
        let right = MAX - left - 1;
        let start = text.chars().take(left).collect::<String>();
        let end = text
            .chars()
            .rev()
            .take(right)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        text = format!("{start}…{end}");
    }
    text
}

/// Commits shown before the installed build in the Home feed.
const FEED_BEFORE: usize = 4;

/// The Home feed: new commits on the branch, newest first, then the installed build (highlighted) and the commits
/// before it. `installed` is the build's SHA and its history from `Source::history_from` (empty when the checkout
/// does not have it).
fn feed_rows(
    behind: &[Commit],
    installed: Option<&(String, Vec<Commit>)>,
    language: &str,
) -> Vec<FeedRow> {
    let installed_sha = installed.map(|(sha, _)| sha.as_str());
    let mut rows: Vec<FeedRow> = behind
        .iter()
        .map(|c| feed_row(c, installed_sha == Some(c.sha.as_str()), false, language))
        .collect();
    let Some((sha, history)) = installed else {
        return rows;
    };
    if rows.iter().any(|row| row.installed) {
        return rows;
    }
    if history.is_empty() {
        rows.push(FeedRow {
            sha: shared(sha.chars().take(7).collect::<String>()),
            title: shared(crate::i18n::lookup(language, "Installed build")),
            detail: shared(""),
            installed: true,
            older: false,
        });
        return rows;
    }
    for (index, commit) in history.iter().enumerate() {
        if !behind.iter().any(|c| c.sha == commit.sha) {
            rows.push(feed_row(commit, index == 0, index > 0, language));
        }
    }
    rows
}

fn feed_row(c: &Commit, installed: bool, older: bool, language: &str) -> FeedRow {
    let template = crate::i18n::lookup(language, "{author} · {time}");
    let detail = crate::i18n::fill(
        &crate::i18n::fill(&template, "author", &c.author),
        "time",
        &relative_time(c.time),
    );
    FeedRow {
        sha: shared(c.short()),
        title: shared(&c.title),
        detail: shared(detail),
        installed,
        older,
    }
}
pub(crate) fn start_build(window: &AppWindow, ctx: &Rc<AppContext>) {
    start_build_job(window, ctx, false);
}

/// Builds; `fresh`: removes the build files first (Rebuild from scratch). Opens the progress page, or says a job is
/// already running. Returns whether it started.
pub(crate) fn start_build_job(window: &AppWindow, ctx: &Rc<AppContext>, fresh: bool) -> bool {
    let Ok(profile) = ctx.active_profile() else {
        return false;
    };
    let prefs = ctx.prefs.borrow().clone();
    let options = flows::BuildOptions::from_prefs(&prefs);
    let paths = ctx.paths.clone();
    let catalog = ctx.catalog.clone();
    let toolchain = Box::new(HostToolchain::from_env());
    let started = if fresh {
        ctx.jobs.spawn(
            JobKind::Build,
            ctx.sink.clone(),
            flows::rebuild_job(
                paths,
                prefs.upstream,
                prefs.pin,
                catalog,
                profile,
                toolchain,
                options,
            ),
        )
    } else {
        ctx.jobs.spawn(
            JobKind::Build,
            ctx.sink.clone(),
            flows::build_job(
                paths,
                prefs.upstream,
                prefs.pin,
                catalog,
                profile,
                toolchain,
                options,
            ),
        )
    };
    let started = started.is_some();
    if started {
        ctx.navigate(Page::Launch);
    } else {
        window.global::<HomeView>().set_busy_message(true);
    }
    started
}
fn start_run(window: &AppWindow, ctx: &Rc<AppContext>, mode: RunMode) {
    let Ok(profile) = ctx.active_profile() else {
        return;
    };
    let kind = if mode == RunMode::Play {
        JobKind::Play
    } else {
        JobKind::Shaders
    };
    let job = ctx.jobs.spawn(
        kind,
        ctx.sink.clone(),
        flows::run_job(ctx.paths.clone(), ctx.catalog.clone(), profile, mode),
    );
    if job.is_some() {
        ctx.navigate(Page::Launch);
    } else {
        window.global::<HomeView>().set_busy_message(true);
    }
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    update(window, ctx);
    let fetch_id = Rc::new(Cell::new(None::<JobId>));
    let update_job = Rc::new(Cell::new(None::<JobId>));
    let changelog_release = update_release();
    let weak = window.as_weak();
    window.global::<HomeView>().on_show_changelog(move || {
        if let Some(release) = changelog_release.lock().unwrap().as_ref()
            && let Some(w) = weak.upgrade()
        {
            w.global::<HomeView>()
                .set_launcher_changelog(crate::update::changelog(release).into());
        }
    });
    let weak = window.as_weak();
    window.global::<HomeView>().on_close_changelog(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<HomeView>().set_launcher_changelog("".into());
        }
    });
    let update_ctx = ctx.clone();
    let update_id = update_job.clone();
    let weak = window.as_weak();
    window.global::<HomeView>().on_update_launcher(move || {
        let Some(release) = update_release().lock().unwrap().clone() else {
            return;
        };
        if let Some(w) = weak.upgrade() {
            w.global::<HomeView>().set_launcher_update_status("".into());
            w.global::<HomeView>().set_launcher_update_busy(true);
        }
        let paths = update_ctx.paths.clone();
        let id = update_ctx.jobs.spawn(
            JobKind::LauncherUpdate,
            update_ctx.sink.clone(),
            move |job, sink, cancel| {
                crate::update::install_job(&paths, &release, job, sink, cancel)
            },
        );
        update_id.set(id);
        if id.is_none()
            && let Some(w) = weak.upgrade()
        {
            w.global::<HomeView>().set_launcher_update_busy(false);
            w.global::<HomeView>()
                .set_launcher_update_status(crate::i18n::t("A job is already running.").into());
        }
    });
    let weak = window.as_weak();
    let context = ctx.clone();
    window.global::<HomeView>().on_play(move || {
        if let Some(w) = weak.upgrade() {
            start_run(&w, &context, RunMode::Play);
        }
    });
    let weak = window.as_weak();
    let context = ctx.clone();
    window.global::<HomeView>().on_shaders(move || {
        if let Some(w) = weak.upgrade() {
            start_run(&w, &context, RunMode::Shaders);
        }
    });
    let weak = window.as_weak();
    let context = ctx.clone();
    window.global::<HomeView>().on_build(move || {
        if let Some(w) = weak.upgrade() {
            start_build(&w, &context);
        }
    });
    let weak = window.as_weak();
    let context = ctx.clone();
    let retry_id = fetch_id.clone();
    window.global::<HomeView>().on_retry(move || {
        let prefs = context.prefs.borrow().clone();
        let id = context.jobs.spawn(
            JobKind::Fetch,
            context.sink.clone(),
            flows::fetch_job(context.paths.clone(), prefs.upstream),
        );
        retry_id.set(id);
        if id.is_none()
            && let Some(w) = weak.upgrade()
        {
            w.global::<HomeView>()
                .set_feed_error(crate::i18n::t("A job is already running.").into());
        }
    });
    let weak = window.as_weak();
    window.global::<HomeView>().on_change_game(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Shell>().set_page(Page::Setup);
        }
    });
    let weak = window.as_weak();
    window.global::<HomeView>().on_change_proton(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Shell>().set_page(Page::Settings);
        }
    });
    let weak = window.as_weak();
    window.global::<HomeView>().on_backups(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Shell>().set_page(Page::Profiles);
        }
    });
    let weak = window.as_weak();
    window.global::<HomeView>().on_pin(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<Shell>().set_page(Page::Settings);
        }
    });
    let weak = window.as_weak();
    let context = ctx.clone();
    let finished_fetch = fetch_id.clone();
    crate::ui_events::subscribe(move |event| match event {
        Event::FeedChanged => read_feed(context.clone(), weak.clone()),
        Event::LauncherUpdateAvailable { tag } => {
            if let Some(w) = weak.upgrade() {
                w.global::<Shell>().set_launcher_update(tag.clone().into());
                update(&w, &context);
            }
        }
        Event::Progress { job, done, total } if update_job.get() == Some(*job) => {
            if let Some(w) = weak.upgrade() {
                let percent = done
                    .saturating_mul(100)
                    .checked_div(*total)
                    .unwrap_or_default()
                    .min(100) as i32;
                w.global::<HomeView>().set_launcher_update_progress(percent);
            }
        }
        Event::Finished { job, outcome } if update_job.get() == Some(*job) => {
            update_job.set(None);
            if let Some(w) = weak.upgrade() {
                w.global::<HomeView>().set_launcher_update_busy(false);
                w.global::<HomeView>().set_launcher_update_progress(0);
                match outcome {
                    crate::events::Outcome::Done => {
                        if let Err(e) = crate::update::restart() {
                            w.global::<HomeView>()
                                .set_launcher_update_status(crate::i18n::t(&e.to_string()).into());
                        }
                    }
                    crate::events::Outcome::Failed { message, .. } => w
                        .global::<HomeView>()
                        .set_launcher_update_status(message.clone().into()),
                    crate::events::Outcome::Cancelled => w
                        .global::<HomeView>()
                        .set_launcher_update_status(crate::i18n::t("Update cancelled.").into()),
                }
            }
        }
        Event::Finished { job, outcome } => {
            if let Some(w) = weak.upgrade() {
                update(&w, &context);
            }
            if finished_fetch.get() == Some(*job) {
                finished_fetch.set(None);
                match outcome {
                    crate::events::Outcome::Failed { .. } => {
                        if let Some(w) = weak.upgrade() {
                            w.global::<HomeView>().set_feed_error(
                                crate::i18n::t("Could not check for new commits").into(),
                            );
                        }
                    }
                    _ => read_feed(context.clone(), weak.clone()),
                }
            } else if context.jobs.running().iter().all(|(id, _)| id != job) {
                read_feed(context.clone(), weak.clone());
            }
        }
        _ => {}
    });
    if ctx.prefs.borrow().check_on_start {
        let p = ctx.prefs.borrow().clone();
        fetch_id.set(ctx.jobs.spawn(
            JobKind::Fetch,
            ctx.sink.clone(),
            flows::fetch_job(ctx.paths.clone(), p.upstream),
        ));
        let channel = p.channel;
        let sink = ctx.sink.clone();
        let cache = ctx.paths.cache.clone();
        std::thread::spawn(move || match crate::update::check(channel, &cache) {
            Ok(Some(release)) => {
                let tag = release.tag.clone();
                *update_release().lock().unwrap() = Some(release);
                sink.send(Event::LauncherUpdateAvailable { tag });
            }
            Ok(None) => {}
            Err(error) => eprintln!("Launcher update check failed: {error:#}"),
        });
    }
    read_feed(ctx.clone(), window.as_weak());
}

pub fn relative_time(unix: i64) -> String {
    crate::i18n::relative_time(unix)
}

#[cfg(test)]
mod path_tests {
    use super::short_path_with_home;
    use std::path::Path;

    #[test]
    fn paths_use_home_prefix_and_elide_the_middle() {
        assert_eq!(
            short_path_with_home(
                Path::new("/home/player/Games/dump"),
                Some(Path::new("/home/player"))
            ),
            "~/Games/dump"
        );
        let long = short_path_with_home(
            Path::new("/home/player/Games/very/deep/folder/with/a/long/path/to/file"),
            Some(Path::new("/home/player")),
        );
        assert!(long.starts_with("~/Games/very/deep/"));
        assert!(long.contains('…'));
        assert!(long.ends_with("/path/to/file"));
    }
}

#[cfg(test)]
mod repository_label_tests {
    use super::{feed_header_model, repository_label};

    #[test]
    fn feed_lists_new_commits_then_the_installed_build_and_four_before_it() {
        use super::feed_rows;
        use crate::source::Commit;
        let commit = |n: u32| Commit {
            sha: format!("{n:040x}"),
            title: format!("commit {n}"),
            author: "lobo".into(),
            time: 0,
        };
        let behind = vec![commit(9), commit(8)];
        let history: Vec<Commit> = (3..=7).rev().map(commit).collect();
        let installed = (commit(7).sha, history);
        let rows = feed_rows(&behind, Some(&installed), "en");
        let kinds: Vec<(String, bool, bool)> = rows
            .iter()
            .map(|r| (r.title.to_string(), r.installed, r.older))
            .collect();
        assert_eq!(
            kinds,
            [
                ("commit 9".into(), false, false),
                ("commit 8".into(), false, false),
                ("commit 7".into(), true, false),
                ("commit 6".into(), false, true),
                ("commit 5".into(), false, true),
                ("commit 4".into(), false, true),
                ("commit 3".into(), false, true),
            ]
        );
        // A build the checkout does not have still shows as installed.
        let unknown = ("a".repeat(40), Vec::new());
        let rows = feed_rows(&[], Some(&unknown), "en");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].installed);
        assert_eq!(rows[0].sha, "aaaaaaa");
    }

    #[test]
    fn feed_header_model_shows_up_to_date_without_update_action() {
        crate::i18n::set_language("en");
        let header = feed_header_model(0, "lobomfz/VIctory-xmem", "main", false);
        assert_eq!(header.heading, "Up to date");
        assert_eq!(
            header.note,
            "lobomfz/VIctory-xmem · main · checked just now"
        );
        assert!(!header.has_updates);

        let header = feed_header_model(3, "lobomfz/VIctory-xmem", "main", false);
        assert_eq!(header.heading, "3");
        assert!(header.has_updates);
    }

    #[test]
    fn repository_labels_hide_hosts_and_trim_git_suffixes() {
        assert_eq!(
            repository_label("https://github.com/lobomfz/VIctory-xmem.git"),
            "lobomfz/VIctory-xmem"
        );
        assert_eq!(
            repository_label("git@github.com:lobomfz/VIctory-xmem.git"),
            "lobomfz/VIctory-xmem"
        );
        assert_eq!(
            repository_label("https://gitlab.example/group/subgroup/project.git"),
            "subgroup/project"
        );
        assert_eq!(repository_label("/home/player/src/project"), "src/project");
    }
}
