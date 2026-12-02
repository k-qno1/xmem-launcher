//! Settings screens (ui/settings.slint). Curated and advanced profile settings are validated before saving.
use std::collections::BTreeMap;
use std::rc::Rc;

use anyhow::{Context, Result};
use launcher_ui::{AppWindow, Locale, ProtonRow, SettingRow, SettingsView};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::AppContext;
use crate::events::{Event, JobKind, Outcome};
use crate::prefs::{Channel, Upstream};
use crate::profiles::{Profile, ProtonChoice};
use crate::settings::{self, Catalog, Group, Kind, SettingsValues};
use crate::source::Source;

/// The last option of a setting that also takes a typed value (`custom` in the catalog); the UI matches this text.
const CUSTOM: &str = "Custom…";

/// A page's groups, in the order it shows them.
fn page_groups(section: &str) -> &'static [Group] {
    match section {
        "Game" => &[Group::Game],
        "Display and graphics" => &[
            Group::Display,
            Group::Upscaling,
            Group::FrameGen,
            Group::Graphics,
            Group::Detail,
            Group::Engine,
        ],
        "Performance" => &[Group::Performance, Group::Memory, Group::Diagnostics],
        "Audio and controller" => &[Group::Audio, Group::Controller],
        _ => &[],
    }
}

/// The heading over a group's rows, on pages with more than one group.
fn group_heading(group: Group) -> String {
    match group {
        Group::Game => crate::i18n::t("Game"),
        Group::Display => crate::i18n::t("Display"),
        Group::Upscaling => crate::i18n::t("Upscaling"),
        Group::FrameGen => crate::i18n::t("Frame generation"),
        Group::Graphics => crate::i18n::t("Graphics"),
        Group::Detail => crate::i18n::t("Level of detail"),
        Group::Engine => crate::i18n::t("Engine detail"),
        Group::Performance => crate::i18n::t("Performance"),
        Group::Memory => crate::i18n::t("Memory"),
        Group::Diagnostics => crate::i18n::t("Diagnostics"),
        Group::Audio => crate::i18n::t("Audio"),
        Group::Controller => crate::i18n::t("Controller"),
    }
    .to_uppercase()
}

/// The rule a group's settings share, said once under its heading.
fn group_note(group: Group) -> String {
    match group {
        Group::FrameGen => {
            crate::i18n::t("Use one at a time: turning one on turns the others off.")
        }
        Group::Engine => crate::i18n::t(
            "Each is optional: Game's own, or on, keeps the game's setting; lower settings are faster and plainer.",
        ),
        _ => String::new(),
    }
}

/// Settings the last edit turned off because they cannot be on with the one it turned on: their rows say so until
/// the page changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TurnedOff {
    keys: Vec<String>,
    /// The key of the setting turned on.
    by: String,
}

thread_local! {
    /// The GE-Proton check or download running from this page: only its lines and progress are shown here.
    static PROTON_JOB: std::cell::Cell<Option<crate::jobs::JobId>> = const { std::cell::Cell::new(None) };
    static TURNED_OFF: std::cell::RefCell<TurnedOff> = std::cell::RefCell::new(TurnedOff::default());
}

/// Setting labels, translated, as one list ("FSR 4, Frame generation").
fn labels(catalog: &Catalog, keys: &[String]) -> String {
    keys.iter()
        .filter_map(|key| catalog.get(key))
        .map(|s| crate::i18n::t(&s.label))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A value as its control shows it: On or Off, a choice's name, else the value itself. Translated.
fn shown_value(setting: &settings::Setting, value: &str) -> String {
    if setting.kind == Kind::Bool {
        return crate::i18n::t(if setting.is_on(value) { "On" } else { "Off" });
    }
    setting
        .choices
        .iter()
        .position(|choice| choice == value)
        .and_then(|i| setting.choice_labels.get(i))
        .map_or_else(|| value.to_owned(), |label| crate::i18n::t(label))
}

/// The in-game menu's overrides as one line: "Output size: 1920 × 1080, MUTE: 1".
fn overrides_text(catalog: &Catalog, menu: &BTreeMap<String, String>) -> String {
    menu.iter()
        .map(|(key, value)| match catalog.get(key) {
            Some(setting) => format!(
                "{}: {}",
                crate::i18n::t(&setting.label),
                shown_value(setting, value)
            ),
            None => format!("{key}={value}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `fsr4_ready`: the FSR 4 files are already built in, or every build includes them. `menu`: what the in-game
/// menu saved for this profile, which wins over these settings.
fn model_rows(
    catalog: &Catalog,
    values: &SettingsValues,
    section: &str,
    fsr4_ready: bool,
    turned_off: &TurnedOff,
    menu: &BTreeMap<String, String>,
) -> Vec<SettingRow> {
    let advanced = section == "Advanced";
    let groups = page_groups(section);
    let mut shown: Vec<_> = catalog
        .setting
        .iter()
        .filter(|s| groups.contains(&s.group) && !s.hidden)
        .collect();
    shown.sort_by_key(|s| groups.iter().position(|g| *g == s.group));
    let headed = shown
        .first()
        .is_some_and(|first| shown.iter().any(|s| s.group != first.group));
    let mut previous = None;
    shown
        .into_iter()
        .map(|s| {
            let first_of_group = previous != Some(s.group);
            let heading = if headed && first_of_group {
                group_heading(s.group)
            } else {
                String::new()
            };
            let heading_note = if first_of_group {
                group_note(s.group)
            } else {
                String::new()
            };
            previous = Some(s.group);
            let raw_value = settings::current(catalog, values, s);
            let changed = raw_value != s.default;
            // A toggle reads 1 or 0 whatever the setting writes (native render resolution writes 1.0).
            let raw_value = if s.kind == Kind::Bool {
                if s.is_on(&raw_value) { "1" } else { "0" }.to_owned()
            } else {
                raw_value
            };
            let required = s.requires.as_deref().and_then(|key| catalog.get(key));
            let enabled = required.is_none_or(|r| r.is_on(values.value_of(r)));
            let listed = s
                .choices
                .iter()
                .position(|v| v == &raw_value)
                .and_then(|i| s.choice_labels.get(i))
                .cloned();
            let custom = s.custom && listed.is_none();
            let text = raw_value.clone();
            let value = if custom {
                CUSTOM.to_owned()
            } else {
                listed.unwrap_or(raw_value)
            };
            // A composite is overridden when the menu set any setting it covers.
            let from_menu = if s.composite {
                s.covers()
                    .into_iter()
                    .find_map(|key| Some((catalog.get(key)?, menu.get(key)?)))
                    .map(|(covered, value)| {
                        format!(
                            "{}: {}",
                            crate::i18n::t(&covered.label),
                            shown_value(covered, value)
                        )
                    })
            } else {
                menu.get(&s.key).map(|value| shown_value(s, value))
            };
            // What the current choice needs built: a composite's covered settings decide.
            let needs_files = if s.composite {
                s.sets.get(text.as_str()).is_some_and(|set| {
                    set.keys()
                        .any(|key| catalog.get(key).is_some_and(|c| c.needs.is_some()))
                })
            } else {
                s.needs.is_some() && changed
            };
            let note = if let Some(value) = from_menu {
                crate::i18n::tf(
                    "The in-game menu set this to {value}, which wins over the value here.",
                    &[("value", &value)],
                )
            } else if turned_off.keys.contains(&s.key) {
                crate::i18n::tf(
                    "Turned off: it cannot be on with {setting}.",
                    &[(
                        "setting",
                        &labels(catalog, std::slice::from_ref(&turned_off.by)),
                    )],
                )
            } else if let Some(required) = required.filter(|_| !enabled) {
                crate::i18n::tf(
                    "Works only with {setting} on.",
                    &[("setting", &crate::i18n::t(&required.label))],
                )
            } else if needs_files && !fsr4_ready {
                crate::i18n::t("The FSR 4 files are downloaded on the next build.")
            } else {
                String::new()
            };
            // A known upstream problem: whatever the value, or for the values it concerns.
            let caution_shown =
                !s.caution.is_empty() && (s.caution_on.is_empty() || s.caution_on.contains(&text));
            let note = match (note.is_empty(), !caution_shown) {
                (_, true) => note,
                (true, false) => crate::i18n::t(&s.caution),
                (false, false) => format!("{note}\n{}", crate::i18n::t(&s.caution)),
            };
            SettingRow {
                key: s.key.clone().into(),
                label: s.label.clone().into(),
                help: s.help.clone().into(),
                value: value.into(),
                kind: match s.kind {
                    Kind::Bool => "bool",
                    Kind::Choice => "choice",
                    Kind::Int => "int",
                    Kind::Resolution if s.custom => "choice-custom",
                    Kind::Resolution if !s.choices.is_empty() => "choice",
                    Kind::Resolution => "resolution",
                    Kind::Text => "text",
                }
                .into(),
                options: ModelRc::new(VecModel::from(
                    s.choice_labels
                        .iter()
                        .map(String::as_str)
                        .chain(s.custom.then_some(CUSTOM))
                        .map(Into::into)
                        .collect::<Vec<slint::SharedString>>(),
                )),
                note: note.into(),
                error: "".into(),
                custom,
                text: text.into(),
                details: s.details.clone().into(),
                heading: heading.into(),
                heading_note: heading_note.into(),
                enabled,
            }
        })
        .chain(if advanced {
            values
                .advanced
                .iter()
                .map(|(key, value)| SettingRow {
                    key: key.clone().into(),
                    label: key.clone().into(),
                    help: "Advanced environment setting".into(),
                    value: value.clone().into(),
                    kind: "advanced".into(),
                    options: ModelRc::new(VecModel::from(Vec::<slint::SharedString>::new())),
                    note: "".into(),
                    error: "".into(),
                    custom: false,
                    text: "".into(),
                    details: "".into(),
                    heading: "".into(),
                    heading_note: "".into(),
                    enabled: true,
                })
                .collect::<Vec<_>>()
                .into_iter()
        } else {
            Vec::new().into_iter()
        })
        .collect()
}

fn rows(ctx: &AppContext, profile: &Profile, section: &str) -> Vec<SettingRow> {
    let fsr4_ready =
        ctx.prefs.borrow().include_fsr4 || crate::flows::fsr4_files_present(&ctx.paths);
    TURNED_OFF.with_borrow(|turned_off| {
        model_rows(
            &ctx.catalog,
            &profile.settings,
            section,
            fsr4_ready,
            turned_off,
            &menu_overrides(ctx, profile),
        )
    })
}

/// What the in-game menu saved for `profile` (none when it has no menu.conf).
fn menu_overrides(ctx: &AppContext, profile: &Profile) -> BTreeMap<String, String> {
    std::fs::read_to_string(ctx.paths.profile(&profile.id).menu_conf())
        .map(|text| settings::menu_overrides(&text))
        .unwrap_or_default()
}

/// Sets `key` from what its control sent (a choice's label, a toggle's 1 or 0) and turns off the settings that
/// cannot be on with it. Returns their keys.
fn apply_edit(
    catalog: &Catalog,
    values: &mut SettingsValues,
    key: &str,
    value: &str,
) -> Result<Vec<String>> {
    let setting = catalog.get(key).context("Unknown setting")?;
    if setting.composite {
        // The control sends the choice's name; one choice at a time, so nothing else to turn off.
        let choice = setting
            .choice_labels
            .iter()
            .position(|label| label == value)
            .and_then(|i| setting.choices.get(i))
            .map_or(value, String::as_str);
        settings::choose(catalog, values, setting, choice)?;
        return Ok(Vec::new());
    }
    let value = if setting.kind == Kind::Bool {
        match value {
            "1" => setting.on.as_deref().unwrap_or("on"),
            "0" => setting.off.as_deref().unwrap_or("off"),
            other => other,
        }
    } else if !setting.choices.is_empty() {
        setting
            .choice_labels
            .iter()
            .position(|label| label == value)
            .and_then(|i| setting.choices.get(i))
            .map(String::as_str)
            .unwrap_or(value)
    } else {
        value
    };
    settings::validate(catalog, key, value, false)
        .map_err(|e| anyhow::anyhow!(format!("{e:?}")))?;
    if value == setting.default {
        values.curated.remove(key);
    } else {
        values.curated.insert(
            key.into(),
            if setting.kind == Kind::Resolution {
                settings::normalise(value)
            } else {
                value.into()
            },
        );
    }
    Ok(settings::resolve_conflicts(catalog, values, key))
}

fn proton_row(install: &crate::proton::ProtonInstall) -> ProtonRow {
    let detail = match install.origin {
        crate::proton::ProtonOrigin::Managed => crate::i18n::t("Downloaded by the launcher"),
        crate::proton::ProtonOrigin::CompatTool => install.ge.map_or_else(
            || crate::i18n::t("Steam compatibility tool"),
            |version| {
                crate::i18n::tf(
                    "{version} · Steam compatibility tool",
                    &[("version", &version.name())],
                )
            },
        ),
        crate::proton::ProtonOrigin::SteamApp => install.ge.map_or_else(
            || crate::i18n::t("Steam Proton"),
            |version| crate::i18n::tf("{version} · Steam", &[("version", &version.name())]),
        ),
    };
    let label = if install.name.trim().is_empty() {
        install
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| crate::i18n::t("Unknown Proton"))
    } else {
        install.name.clone()
    };
    ProtonRow {
        path: install.path.to_string_lossy().into_owned().into(),
        label: label.into(),
        detail: detail.into(),
    }
}

fn proton_rows(installs: &[crate::proton::ProtonInstall]) -> Vec<ProtonRow> {
    installs.iter().map(proton_row).collect()
}

/// Shows `rows`, changing only the rows that differ when the page has the same rows, so the field being typed in
/// (or the one just clicked) is not recreated and keeps its focus.
fn update_rows(view: &SettingsView, rows: Vec<SettingRow>) {
    use slint::Model;
    let current = view.get_rows();
    if current.row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(i, row)| current.row_data(i).is_some_and(|old| old.key == row.key))
    {
        for (i, row) in rows.into_iter().enumerate() {
            if current.row_data(i).as_ref() != Some(&row) {
                current.set_row_data(i, row);
            }
        }
    } else {
        view.set_rows(ModelRc::new(VecModel::from(rows)));
    }
}

fn set_rows(window: &AppWindow, ctx: &AppContext) {
    if let Ok(profile) = ctx.active_profile() {
        let view = window.global::<SettingsView>();
        view.set_profile_name(profile.name.clone().into());
        view.set_profile_kicker(profile.name.to_uppercase().into());
        let section = view.get_section();
        view.set_menu_overrides(
            overrides_text(&ctx.catalog, &menu_overrides(ctx, &profile)).into(),
        );
        update_rows(&view, rows(ctx, &profile, section.as_ref()));
    }
}

fn save_curated(ctx: &AppContext, key: &str, value: &str) -> Result<()> {
    let mut profile = ctx.active_profile()?;
    let keys = apply_edit(&ctx.catalog, &mut profile.settings, key, value)?;
    ctx.profiles().save(&profile)?;
    TURNED_OFF.with_borrow_mut(|turned_off| {
        *turned_off = TurnedOff {
            keys,
            by: key.to_owned(),
        }
    });
    Ok(())
}

fn refresh_steam(window: &AppWindow) {
    window
        .global::<SettingsView>()
        .set_steam_added(crate::steam::is_added().unwrap_or(false));
}

/// Shows the active profile's settings again (opening Settings: the in-game menu may have saved new overrides).
pub fn refresh(window: &AppWindow, ctx: &AppContext) {
    set_rows(window, ctx);
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    let view = window.global::<SettingsView>();
    let clear_ctx = ctx.clone();
    let weak = window.as_weak();
    view.on_clear_menu_overrides(move || {
        if let Some(window) = weak.upgrade()
            && let Ok(profile) = clear_ctx.active_profile()
        {
            let file = clear_ctx.paths.profile(&profile.id).menu_conf();
            let message = match std::fs::remove_file(&file) {
                Ok(()) => crate::i18n::t(
                    "The in-game menu's settings are cleared: the ones here apply again.",
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(error) => crate::i18n::tf(
                    "Could not clear the in-game menu's settings: {error}",
                    &[("error", &error.to_string())],
                ),
            };
            window.global::<SettingsView>().set_message(message.into());
            set_rows(&window, &clear_ctx);
        }
    });
    let section_ctx = ctx.clone();
    let weak = window.as_weak();
    view.on_select_section(move |section| {
        if let Some(window) = weak.upgrade() {
            let v = window.global::<SettingsView>();
            TURNED_OFF.with_borrow_mut(|turned_off| *turned_off = TurnedOff::default());
            v.set_details_key("".into());
            v.set_section(section);
            set_rows(&window, &section_ctx);
        }
    });
    let weak = window.as_weak();
    let edit_ctx = ctx.clone();
    view.on_edit_setting(move |key, value| {
        if let Some(window) = weak.upgrade() {
            match save_curated(&edit_ctx, &key, &value) {
                Ok(()) => {
                    window.global::<SettingsView>().set_message("".into());
                    set_rows(&window, &edit_ctx);
                }
                Err(error) => window
                    .global::<SettingsView>()
                    .set_message(crate::i18n::t(&error.to_string()).into()),
            }
        }
    });
    let weak = window.as_weak();
    let reset_ctx = ctx.clone();
    view.on_reset_page(move || {
        if let Some(window) = weak.upgrade()
            && let Ok(mut profile) = reset_ctx.active_profile()
        {
            let section = window.global::<SettingsView>().get_section();
            TURNED_OFF.with_borrow_mut(|turned_off| *turned_off = TurnedOff::default());
            for setting in reset_ctx
                .catalog
                .setting
                .iter()
                .filter(|s| page_groups(section.as_ref()).contains(&s.group))
            {
                profile.settings.curated.remove(&setting.key);
            }
            if reset_ctx.profiles().save(&profile).is_ok() {
                window
                    .global::<SettingsView>()
                    .set_message(crate::i18n::t("Settings reset to upstream defaults.").into());
            }
            set_rows(&window, &reset_ctx);
        }
    });
    let weak = window.as_weak();
    let add_ctx = ctx.clone();
    view.on_advanced_add(move |key, value| {
        if let Some(window) = weak.upgrade() {
            let result = (|| -> Result<()> {
                settings::validate(&add_ctx.catalog, &key, &value, true)
                    .map_err(|e| anyhow::anyhow!(format!("{e:?}")))?;
                let mut profile = add_ctx.active_profile()?;
                profile
                    .settings
                    .advanced
                    .push((key.to_string(), value.to_string()));
                add_ctx.profiles().save(&profile)
            })();
            let saved = result.is_ok();
            let view = window.global::<SettingsView>();
            let error = result
                .err()
                .map_or_else(String::new, |e| crate::i18n::t(&e.to_string()));
            view.set_message(error.clone().into());
            view.set_advanced_error(error.into());
            view.set_advanced_error_index(-1);
            if saved {
                view.set_advanced_error("".into());
                set_rows(&window, &add_ctx);
            }
        }
    });
    let weak = window.as_weak();
    let edit_ctx = ctx.clone();
    view.on_advanced_edit(move |index, key, value| {
        if let Some(window) = weak.upgrade() {
            let result = (|| -> Result<()> {
                settings::validate(&edit_ctx.catalog, &key, &value, true)
                    .map_err(|e| anyhow::anyhow!(format!("{e:?}")))?;
                let mut profile = edit_ctx.active_profile()?;
                let row = profile
                    .settings
                    .advanced
                    .get_mut(index as usize)
                    .context("Advanced setting no longer exists")?;
                *row = (key.to_string(), value.to_string());
                edit_ctx.profiles().save(&profile)
            })();
            let saved = result.is_ok();
            let view = window.global::<SettingsView>();
            let error = result
                .err()
                .map_or_else(String::new, |e| crate::i18n::t(&e.to_string()));
            view.set_message(error.clone().into());
            view.set_advanced_error(error.into());
            view.set_advanced_error_index(if saved { -1 } else { index });
            if saved {
                view.set_advanced_error("".into());
                set_rows(&window, &edit_ctx);
            }
        }
    });
    let weak = window.as_weak();
    let remove_ctx = ctx.clone();
    view.on_advanced_remove(move |index| {
        if let Some(window) = weak.upgrade() {
            if let Ok(mut profile) = remove_ctx.active_profile()
                && (index as usize) < profile.settings.advanced.len()
            {
                profile.settings.advanced.remove(index as usize);
                let _ = remove_ctx.profiles().save(&profile);
            }
            let view = window.global::<SettingsView>();
            view.set_advanced_error("".into());
            view.set_advanced_error_index(-1);
            set_rows(&window, &remove_ctx);
        }
    });
    let proton_ctx = ctx.clone();
    let proton_weak = window.as_weak();
    view.on_proton_select(move |choice| {
        if choice == "latest"
            && let Ok(mut p) = proton_ctx.active_profile()
        {
            p.proton = ProtonChoice::LatestGe;
            let _ = proton_ctx.profiles().save(&p);
        } else if let Ok(mut p) = proton_ctx.active_profile() {
            let path = std::path::PathBuf::from(choice.as_str());
            if crate::proton::is_proton(&path) {
                p.proton = ProtonChoice::Path { path };
                let _ = proton_ctx.profiles().save(&p);
            }
        }
        if let Some(w) = proton_weak.upgrade() {
            w.global::<SettingsView>().set_proton_choice(choice.clone());
        }
    });
    let weak_browse = window.as_weak();
    let browse_ctx = ctx.clone();
    view.on_proton_browse(move || {
        let path = rfd::FileDialog::new()
            .set_title(crate::i18n::t("Choose a Proton folder"))
            .pick_folder();
        if let Some(path) = path {
            if crate::proton::is_proton(&path) {
                if let Ok(mut p) = browse_ctx.active_profile() {
                    p.proton = ProtonChoice::Path { path };
                    let _ = browse_ctx.profiles().save(&p);
                }
            } else if let Some(window) = weak_browse.upgrade() {
                window.global::<SettingsView>().set_message(
                    crate::i18n::t("This folder is not a Proton (it has no files/bin/wine).")
                        .into(),
                );
            }
        }
    });
    let check_ctx = ctx.clone();
    let weak = window.as_weak();
    view.on_proton_check(move || {
        if let Some(window) = weak.upgrade() {
            window
                .global::<SettingsView>()
                .set_update_status(crate::i18n::t("Checking for GE-Proton…").into());
        }
        let paths = check_ctx.paths.clone();
        let sink = check_ctx.sink.clone();
        let id = check_ctx
            .jobs
            .spawn(JobKind::ProtonInstall, sink, move |job, sink, cancel| {
                let release = crate::proton::latest_release(&paths)?;
                let latest = crate::proton::newest_managed(&paths);
                let text = if latest
                    .as_ref()
                    .is_some_and(|p| p.ge.is_some_and(|v| v >= release.version))
                {
                    crate::i18n::tf(
                        "{version} is the newest.",
                        &[("version", &release.version.name())],
                    )
                } else {
                    crate::i18n::tf(
                        "{version} is available.",
                        &[("version", &release.version.name())],
                    )
                };
                sink.send(Event::Line { job, text });
                if cancel.is_cancelled() {
                    return Ok(Outcome::Cancelled);
                }
                Ok(Outcome::Done)
            });
        if id.is_some() {
            PROTON_JOB.set(id);
        }
    });
    let install_ctx = ctx.clone();
    view.on_proton_install(move || {
        let paths = install_ctx.paths.clone();
        let sink = install_ctx.sink.clone();
        let id = install_ctx
            .jobs
            .spawn(JobKind::ProtonInstall, sink, move |job, sink, cancel| {
                let release = crate::proton::latest_release(&paths)?;
                crate::proton::install(&paths, &release, job, sink, cancel)?;
                sink.send(Event::ProtonsChanged);
                Ok(Outcome::Done)
            });
        if id.is_some() {
            PROTON_JOB.set(id);
        }
    });
    let source_ctx = ctx.clone();
    view.on_source_save(move |url, branch| {
        if source_ctx.jobs.busy() {
            if let Some(w) = source_ctx.window.upgrade() {
                w.global::<SettingsView>().set_message(
                    crate::i18n::t("Source cannot change while a build or play is running.").into(),
                );
            }
            return;
        }
        let mut prefs = source_ctx.prefs.borrow_mut();
        prefs.upstream = Upstream {
            url: url.to_string(),
            branch: branch.to_string(),
        };
        drop(prefs);
        let _ = source_ctx.save_prefs();
        if let Some(w) = source_ctx.window.upgrade() {
            let view = w.global::<SettingsView>();
            view.set_saved_repository(url);
            view.set_saved_branch(branch);
            view.set_source_edited(false);
        }
    });
    let pin_ctx = ctx.clone();
    let fsr_ctx = ctx.clone();
    let fsr_weak = window.as_weak();
    view.on_include_fsr4_changed(move |include| {
        fsr_ctx.prefs.borrow_mut().include_fsr4 = include;
        let _ = fsr_ctx.save_prefs();
        // The FSR 4 row's "downloaded on the next build" note depends on this.
        if let Some(window) = fsr_weak.upgrade() {
            set_rows(&window, &fsr_ctx);
        }
    });
    let pin_weak = window.as_weak();
    view.on_pin_change(move |enabled, sha| {
        // The page shows what was chosen: its controls display these values, they do not keep their own.
        if let Some(window) = pin_weak.upgrade() {
            let view = window.global::<SettingsView>();
            view.set_pin_enabled(enabled);
            if !sha.is_empty() {
                view.set_pin(sha.clone());
            }
        }
        pin_ctx.prefs.borrow_mut().pin = if enabled && !sha.is_empty() {
            Some(
                sha.split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            )
        } else {
            None
        };
        let _ = pin_ctx.save_prefs();
    });
    let channel_ctx = ctx.clone();
    let channel_weak = window.as_weak();
    view.on_channel_change(move |nightly| {
        if let Some(window) = channel_weak.upgrade() {
            window.global::<SettingsView>().set_nightly(nightly);
        }
        channel_ctx.prefs.borrow_mut().channel = if nightly {
            Channel::Nightly
        } else {
            Channel::Stable
        };
        let _ = channel_ctx.save_prefs();
    });
    let lang_ctx = ctx.clone();
    let lang_weak = window.as_weak();
    view.on_language_change(move |language| {
        lang_ctx.prefs.borrow_mut().language = if language.is_empty() {
            None
        } else {
            Some(language.to_string())
        };
        let active_language = if language.is_empty() {
            crate::i18n::detect()
        } else {
            language.to_string()
        };
        crate::i18n::set_language(&active_language);
        let _ = lang_ctx.save_prefs();
        if let Some(window) = lang_weak.upgrade() {
            window
                .global::<SettingsView>()
                .set_language(language.clone());
            window
                .global::<Locale>()
                .set_language(active_language.into());
        }
    });
    let update_ctx = ctx.clone();
    let update_weak = window.as_weak();
    view.on_check_updates(move || {
        if let Some(w) = update_weak.upgrade() {
            w.global::<SettingsView>()
                .set_update_status(crate::i18n::t("Checking for launcher updates…").into());
        }
        let channel = update_ctx.prefs.borrow().channel;
        let language = update_ctx
            .prefs
            .borrow()
            .language
            .clone()
            .unwrap_or_else(crate::i18n::detect);
        let sink = update_ctx.sink.clone();
        let weak = update_weak.clone();
        let cache = update_ctx.paths.cache.clone();
        std::thread::spawn(move || match crate::update::check(channel, &cache) {
            Ok(Some(release)) => {
                let tag = release.tag.clone();
                *super::home::update_release().lock().unwrap() = Some(release);
                sink.send(Event::LauncherUpdateAvailable { tag });
                let text = crate::i18n::lookup(&language, "A launcher update is available.");
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.global::<SettingsView>().set_update_status(text.into());
                    }
                });
            }
            Ok(None) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.global::<SettingsView>().set_launcher_tag("".into());
                        w.global::<SettingsView>().set_update_status(
                            crate::i18n::t("You have the newest version.").into(),
                        );
                    }
                });
            }
            Err(error) => {
                let message = error.to_string();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak.upgrade() {
                        w.global::<SettingsView>()
                            .set_update_status(crate::i18n::t(&message).into());
                    }
                });
            }
        });
    });
    let update_weak = window.as_weak();
    view.on_show_changelog(move || {
        if let Some(release) = super::home::update_release().lock().unwrap().as_ref()
            && let Some(w) = update_weak.upgrade()
        {
            w.global::<SettingsView>()
                .set_launcher_changelog(crate::update::changelog(release).into());
        }
    });
    let update_weak = window.as_weak();
    view.on_close_changelog(move || {
        if let Some(w) = update_weak.upgrade() {
            w.global::<SettingsView>().set_launcher_changelog("".into());
        }
    });
    let install_ctx = ctx.clone();
    let update_weak = window.as_weak();
    let update_job = Rc::new(std::cell::Cell::new(None::<crate::jobs::JobId>));
    let update_job_handler = update_job.clone();
    view.on_update_launcher(move || {
        let Some(release) = super::home::update_release().lock().unwrap().clone() else {
            return;
        };
        if let Some(w) = update_weak.upgrade() {
            w.global::<SettingsView>().set_launcher_update_busy(true);
            w.global::<SettingsView>().set_update_status("".into());
        }
        let paths = install_ctx.paths.clone();
        let id = install_ctx.jobs.spawn(
            JobKind::LauncherUpdate,
            install_ctx.sink.clone(),
            move |job, sink, cancel| {
                crate::update::install_job(&paths, &release, job, sink, cancel)
            },
        );
        update_job_handler.set(id);
        if id.is_none()
            && let Some(w) = update_weak.upgrade()
        {
            w.global::<SettingsView>().set_launcher_update_busy(false);
            w.global::<SettingsView>()
                .set_update_status(crate::i18n::t("A job is already running.").into());
        }
    });
    let rollback_ctx = ctx.clone();
    let rollback_weak = window.as_weak();
    view.on_rollback_launcher(move || {
        if let Err(e) = crate::update::rollback(&rollback_ctx.paths) {
            if let Some(w) = rollback_weak.upgrade() {
                w.global::<SettingsView>()
                    .set_update_status(crate::i18n::t(&e.to_string()).into());
            }
        } else {
            let _ = rollback_ctx;
            let _ = crate::update::restart();
        }
    });
    let pref_ctx = ctx.clone();
    view.on_check_on_start_change(move |enabled| {
        pref_ctx.prefs.borrow_mut().check_on_start = enabled;
        let _ = pref_ctx.save_prefs();
    });
    let pref_ctx = ctx.clone();
    view.on_close_on_play_change(move |enabled| {
        pref_ctx.prefs.borrow_mut().close_on_play = enabled;
        let _ = pref_ctx.save_prefs();
    });
    let steam_weak = window.as_weak();
    view.on_toggle_steam(move || {
        let result = if crate::steam::is_added().unwrap_or(false) {
            crate::steam::remove()
        } else {
            crate::steam::add()
        };
        if let Some(w) = steam_weak.upgrade() {
            w.global::<SettingsView>().set_message(
                result
                    .map_or_else(
                        |e| crate::i18n::t(&e.to_string()),
                        |_| crate::i18n::t("Restart Steam to see the change."),
                    )
                    .into(),
            );
            refresh_steam(&w);
        }
    });
    crate::ui_events::subscribe({
        let weak = window.as_weak();
        let update_job = update_job.clone();
        move |event| {
            if let Some(window) = weak.upgrade() {
                if let Event::LauncherUpdateAvailable { tag } = event {
                    let view = window.global::<SettingsView>();
                    view.set_launcher_tag(tag.clone().into());
                    view.set_update_status(
                        crate::i18n::t("A launcher update is available.").into(),
                    );
                }
                if let Event::Progress { job, done, total } = event
                    && update_job.get() == Some(*job)
                {
                    view_progress(&window, *done, *total);
                }
                if let Event::Finished { job, outcome } = event
                    && update_job.get() == Some(*job)
                {
                    update_job.set(None);
                    let view = window.global::<SettingsView>();
                    view.set_launcher_update_busy(false);
                    view.set_launcher_update_progress(0);
                    match outcome {
                        Outcome::Done => {
                            if let Err(error) = crate::update::restart() {
                                view.set_update_status(crate::i18n::t(&error.to_string()).into());
                            }
                        }
                        Outcome::Failed { message, .. } => {
                            view.set_update_status(crate::i18n::t(message).into())
                        }
                        Outcome::Cancelled => {
                            view.set_update_status(crate::i18n::t("Update cancelled.").into())
                        }
                    }
                }
                // Only the GE-Proton job's own output belongs here, not a build's or the game's.
                let proton_job = |job: &crate::jobs::JobId| PROTON_JOB.get() == Some(*job);
                if let Event::Line { job, text } = event
                    && proton_job(job)
                {
                    let view = window.global::<SettingsView>();
                    view.set_update_status(text.clone().into());
                    // The job's line is already translated: compare with the same sentence's ending.
                    let available = crate::i18n::tf("{version} is available.", &[("version", "")]);
                    view.set_download_available(text.ends_with(available.as_str()));
                }
                if let Event::Progress { job, done, total } = event
                    && proton_job(job)
                {
                    let percent = if *total == 0 {
                        0
                    } else {
                        (done.saturating_mul(100) / total).min(100) as i32
                    };
                    window
                        .global::<SettingsView>()
                        .set_download_progress(percent);
                }
                if let Event::Finished { job, outcome } = event
                    && proton_job(job)
                {
                    PROTON_JOB.set(None);
                    if let Outcome::Failed { message, .. } = outcome {
                        window
                            .global::<SettingsView>()
                            .set_update_status(crate::i18n::t(message).into());
                    }
                }
            }
        }
    });
    let prefs = ctx.prefs.borrow();
    view.set_repository(prefs.upstream.url.clone().into());
    view.set_branch(prefs.upstream.branch.clone().into());
    view.set_pin_enabled(prefs.pin.is_some());
    let pinned_sha = prefs.pin.clone().unwrap_or_default();
    view.set_nightly(prefs.channel == Channel::Nightly);
    view.set_check_on_start(prefs.check_on_start);
    view.set_close_on_play(prefs.close_on_play);
    view.set_language(prefs.language.clone().unwrap_or_default().into());
    drop(prefs);
    view.set_saved_repository(view.get_repository());
    view.set_saved_branch(view.get_branch());
    view.set_source_edited(false);
    view.set_launcher_version(env!("CARGO_PKG_VERSION").into());
    let appimage = crate::update::files::running();
    view.set_desktop_available(appimage.is_some());
    view.set_rollback_available(
        appimage
            .as_deref()
            .and_then(|running| crate::update::files::Layout::of(&ctx.paths, running))
            .and_then(|layout| layout.rollback_image())
            .is_some(),
    );
    refresh_steam(window);
    let proton_label =
        crate::proton::latest_ge_detail(crate::proton::newest_ge_here(&ctx.paths).as_ref());
    view.set_proton_status(proton_label.into());
    view.set_include_fsr4(ctx.prefs.borrow().include_fsr4);
    let (latest, others) =
        crate::proton::detect_besides_latest(&ctx.paths, &crate::proton::steam_home());
    view.set_proton_choice(
        match ctx
            .active_profile()
            .map(|p| crate::proton::as_latest_if_same(p.proton, latest.as_ref()))
        {
            Ok(ProtonChoice::LatestGe) => "latest".into(),
            Ok(ProtonChoice::Path { path }) => path.to_string_lossy().into_owned(),
            Err(_) => "".into(),
        }
        .into(),
    );
    let detected = proton_rows(&others);
    view.set_protons(ModelRc::new(VecModel::from(detected)));
    // The history is intentionally read on the UI thread as required by the screen contract.
    let prefs = ctx.prefs.borrow();
    let source = Source {
        paths: &ctx.paths,
        upstream: &prefs.upstream,
    };
    let commits = source.history(30).unwrap_or_default();
    let selected_pin = commits
        .iter()
        .find(|commit| commit.sha.starts_with(&pinned_sha))
        .map(|commit| {
            format!(
                "{} {}",
                &commit.sha[..commit.sha.len().min(7)],
                commit.title
            )
        })
        .unwrap_or(pinned_sha);
    let history: Vec<slint::SharedString> = commits
        .into_iter()
        .map(|c| format!("{} {}", &c.sha[..c.sha.len().min(7)], c.title).into())
        .collect();
    view.set_pin(selected_pin.into());
    view.set_history(ModelRc::new(VecModel::from(history)));
    drop(prefs);
    set_rows(window, ctx);
}

fn view_progress(window: &AppWindow, done: u64, total: u64) {
    let value = done
        .saturating_mul(100)
        .checked_div(total)
        .unwrap_or_default()
        .min(100) as i32;
    window
        .global::<SettingsView>()
        .set_launcher_update_progress(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_rows_follow_groups_and_default_edits_are_omitted() {
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let game = model_rows(
            &catalog,
            &values,
            "Game",
            false,
            &TurnedOff::default(),
            &BTreeMap::new(),
        );
        assert!(
            game.iter()
                .any(|row| row.key == "CONSOLE" && row.value == "Series X")
        );
        assert!(!game.iter().any(|row| row.key == "MUTE"));
        apply_edit(&catalog, &mut values, "CONSOLE", "Series S").unwrap();
        assert_eq!(values.curated["CONSOLE"], "series-s");
        apply_edit(&catalog, &mut values, "CONSOLE", "Series X").unwrap();
        assert!(!values.curated.contains_key("CONSOLE"));
        assert!(apply_edit(&catalog, &mut values, "CONSOLE", "Unknown").is_err());
    }

    #[test]
    fn advanced_validation_preserves_row_order_and_rejects_reserved_keys() {
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues {
            curated: Default::default(),
            advanced: vec![("A".into(), "1".into()), ("B".into(), "2".into())],
        };
        assert!(settings::validate(&catalog, "WINEPREFIX", "/tmp", true).is_err());
        settings::validate(&catalog, "CUSTOM", "ok", true).unwrap();
        values.advanced[0] = ("A".into(), "edited".into());
        let rows = model_rows(
            &catalog,
            &values,
            "Advanced",
            false,
            &TurnedOff::default(),
            &BTreeMap::new(),
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.key.to_string())
                .collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert_eq!(rows[0].value, "edited");
    }

    #[test]
    fn model_rows_are_built_from_catalog_and_include_only_the_selected_groups() {
        let catalog = Catalog::builtin().unwrap();
        let rows = model_rows(
            &catalog,
            &SettingsValues::default(),
            "Display and graphics",
            false,
            &TurnedOff::default(),
            &BTreeMap::new(),
        );
        assert!(rows.iter().any(|row| row.key == "VICTORY_OUTPUT"));
        assert!(rows.iter().any(|row| row.key == "VICTORY_FULLSCREEN"));
        assert!(!rows.iter().any(|row| row.key == "CONSOLE"));
    }

    #[test]
    fn render_size_is_a_dropdown_of_the_games_modes() {
        use slint::Model;
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let row = |values: &SettingsValues| {
            model_rows(
                &catalog,
                values,
                "Display and graphics",
                false,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
            .into_iter()
            .find(|row| row.key == "VICTORY_OUTPUT")
            .unwrap()
        };
        let shown = row(&values);
        assert_eq!(shown.kind, "choice");
        assert_eq!(shown.value, "2560 × 1440 (1440p)");
        assert_eq!(shown.options.row_count(), 6);
        apply_edit(&catalog, &mut values, "VICTORY_OUTPUT", "Game's saved size").unwrap();
        assert_eq!(values.curated["VICTORY_OUTPUT"], "native");
        assert_eq!(row(&values).value, "Game's saved size");
        apply_edit(&catalog, &mut values, "VICTORY_OUTPUT", "3840 × 2160 (4K)").unwrap();
        assert_eq!(values.curated["VICTORY_OUTPUT"], "3840x2160");
        assert!(apply_edit(&catalog, &mut values, "VICTORY_OUTPUT", "1234x567").is_err());
    }

    #[test]
    fn full_screen_size_offers_sizes_and_a_typed_custom_one() {
        use slint::Model;
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let row = |values: &SettingsValues| {
            model_rows(
                &catalog,
                values,
                "Display and graphics",
                false,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
            .into_iter()
            .find(|row| row.key == "VICTORY_FULLSCREEN_RES")
            .unwrap()
        };
        let shown = row(&values);
        assert_eq!(shown.kind, "choice-custom");
        assert_eq!(
            (shown.value.as_str(), shown.custom),
            ("Screen's size", false)
        );
        assert_eq!(
            shown
                .options
                .row_data(shown.options.row_count() - 1)
                .unwrap(),
            "Custom…"
        );
        apply_edit(
            &catalog,
            &mut values,
            "VICTORY_FULLSCREEN_RES",
            "3440 × 1440",
        )
        .unwrap();
        assert_eq!(values.curated["VICTORY_FULLSCREEN_RES"], "3440x1440");
        apply_edit(&catalog, &mut values, "VICTORY_FULLSCREEN_RES", "2880×1620").unwrap();
        let custom = row(&values);
        assert_eq!(values.curated["VICTORY_FULLSCREEN_RES"], "2880x1620");
        assert_eq!(
            (custom.value.as_str(), custom.custom, custom.text.as_str()),
            ("Custom…", true, "2880x1620")
        );
        assert!(apply_edit(&catalog, &mut values, "VICTORY_FULLSCREEN_RES", "wide").is_err());
        apply_edit(
            &catalog,
            &mut values,
            "VICTORY_FULLSCREEN_RES",
            "Screen's size",
        )
        .unwrap();
        assert!(!values.curated.contains_key("VICTORY_FULLSCREEN_RES"));
    }

    #[test]
    fn the_fsr4_note_shows_only_when_on_and_the_files_are_not_coming() {
        let catalog = Catalog::builtin().unwrap();
        let note = |values: &SettingsValues, ready: bool| {
            model_rows(
                &catalog,
                values,
                "Display and graphics",
                ready,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
            .into_iter()
            .find(|row| row.key == "upscaler")
            .unwrap()
            .note
            .to_string()
        };
        let off = SettingsValues::default();
        assert_eq!(note(&off, false), "");
        let mut on = SettingsValues::default();
        on.curated
            .insert("VICTORY_FSR_4K".into(), "performance".into());
        assert!(!note(&on, false).is_empty());
        assert_eq!(note(&on, true), "");
    }

    #[test]
    fn advanced_validation_errors_remain_player_readable() {
        let catalog = Catalog::builtin().unwrap();
        let bad_name = settings::validate(&catalog, "bad-name", "1", true).unwrap_err();
        let reserved = settings::validate(&catalog, "WINEPREFIX", "/tmp/prefix", true).unwrap_err();
        assert_eq!(format!("{bad_name:?}"), "NotAName");
        assert_eq!(format!("{reserved:?}"), "Reserved");
    }

    #[test]
    fn proton_rows_show_detected_versions_and_warn_for_unsupported_tools() {
        crate::i18n::set_language("en");
        let path = std::path::PathBuf::from("/tmp/GE-Proton11-15");
        let steam = crate::proton::ProtonInstall {
            name: "Proton-GE Latest".into(),
            path: path.clone(),
            origin: crate::proton::ProtonOrigin::CompatTool,
            ge: Some(crate::proton::GeVersion {
                major: 11,
                minor: 15,
            }),
        };
        let steam_row = proton_row(&steam);
        assert_eq!(steam_row.label, "Proton-GE Latest");
        assert_eq!(
            steam_row.detail,
            "GE-Proton11-15 · Steam compatibility tool"
        );

        let old = crate::proton::ProtonInstall {
            name: "Proton-CachyOS".into(),
            path,
            origin: crate::proton::ProtonOrigin::CompatTool,
            ge: None,
        };
        let old_row = proton_row(&old);
        assert_eq!(old_row.detail, "Steam compatibility tool");
    }

    #[test]
    fn every_detected_proton_row_has_a_title() {
        let detected = [
            crate::proton::ProtonInstall {
                name: "GE-Proton11-15".into(),
                path: std::path::PathBuf::from("/managed/GE-Proton11-15"),
                origin: crate::proton::ProtonOrigin::Managed,
                ge: Some(crate::proton::GeVersion {
                    major: 11,
                    minor: 15,
                }),
            },
            crate::proton::ProtonInstall {
                name: "Proton Experimental".into(),
                path: std::path::PathBuf::from("/steam/Proton - Experimental"),
                origin: crate::proton::ProtonOrigin::SteamApp,
                ge: None,
            },
            crate::proton::ProtonInstall {
                name: "".into(),
                path: std::path::PathBuf::from("/compat/Proton-GE Latest"),
                origin: crate::proton::ProtonOrigin::CompatTool,
                ge: Some(crate::proton::GeVersion {
                    major: 11,
                    minor: 15,
                }),
            },
        ];
        let rows = proton_rows(&detected);
        assert_eq!(rows.len(), detected.len());
        assert!(rows.iter().all(|row| !row.label.trim().is_empty()));
        assert_eq!(rows[2].label, "Proton-GE Latest");
    }

    #[test]
    fn rows_say_what_the_in_game_menu_overrides() {
        let catalog = Catalog::builtin().unwrap();
        let menu = BTreeMap::from([
            ("VICTORY_OUTPUT".to_owned(), "1920x1080".to_owned()),
            ("MUTE".to_owned(), "1".to_owned()),
            ("SOMETHING_ELSE".to_owned(), "2".to_owned()),
        ]);
        let rows = model_rows(
            &catalog,
            &SettingsValues::default(),
            "Display and graphics",
            false,
            &TurnedOff::default(),
            &menu,
        );
        let output = rows.iter().find(|r| r.key == "VICTORY_OUTPUT").unwrap();
        assert!(
            output.note.contains("1920 × 1080 (1080p)"),
            "{}",
            output.note
        );
        assert!(
            rows.iter()
                .filter(|r| r.key != "VICTORY_OUTPUT")
                .all(|r| !r.note.contains("in-game menu"))
        );
        assert_eq!(
            overrides_text(&catalog, &menu),
            "Mute: On, SOMETHING_ELSE=2, Output size: 1920 × 1080 (1080p)"
        );
    }

    #[test]
    fn groups_get_headings_and_dependent_rows_are_greyed_out() {
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let rows = |values: &SettingsValues| {
            model_rows(
                &catalog,
                values,
                "Display and graphics",
                true,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
        };
        let shown = rows(&values);
        let headings: Vec<_> = shown
            .iter()
            .filter(|r| !r.heading.is_empty())
            .map(|r| r.heading.to_string())
            .collect();
        assert_eq!(
            headings,
            [
                "DISPLAY",
                "UPSCALING",
                "FRAME GENERATION",
                "GRAPHICS",
                "LEVEL OF DETAIL",
                "ENGINE DETAIL"
            ]
        );
        let framegen = |rows: &[SettingRow]| {
            rows.iter()
                .find(|r| r.key == "VICTORY_FIDELITYFX_FRAMEGEN")
                .unwrap()
                .clone()
        };
        assert!(!framegen(&shown).enabled);
        apply_edit(&catalog, &mut values, "upscaler", "FSR 4 Quality").unwrap();
        assert!(framegen(&rows(&values)).enabled);
        // One Upscaler choice: Native replaces FSR 4, and shows as the choice.
        apply_edit(&catalog, &mut values, "upscaler", "Native (no upscaling)").unwrap();
        assert_eq!(values.curated["VICTORY_RENDER_SCALE"], "1.0");
        assert!(!values.curated.contains_key("VICTORY_FSR_4K"));
        let shown = rows(&values);
        let upscaler = shown.iter().find(|r| r.key == "upscaler").unwrap();
        assert_eq!(upscaler.value, "Native (no upscaling)");
        assert!(!framegen(&shown).enabled);
        assert!(
            shown.iter().all(|r| r.key != "VICTORY_FSR_4K"),
            "covered settings have no rows"
        );
        assert!(
            !framegen(&shown).heading_note.is_empty(),
            "the frame generation group says its rule once"
        );
        // lsfg-vk is another frame generation: naming a profile turns AMD's off.
        apply_edit(&catalog, &mut values, "upscaler", "FSR 4 Quality").unwrap();
        apply_edit(&catalog, &mut values, "VICTORY_FIDELITYFX_FRAMEGEN", "1").unwrap();
        assert_eq!(
            apply_edit(&catalog, &mut values, "LSFGVK_PROFILE", "victory").unwrap(),
            ["VICTORY_FIDELITYFX_FRAMEGEN"]
        );
    }

    #[test]
    fn the_skip_movies_warning_shows_only_where_it_applies() {
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let note = |values: &SettingsValues| {
            model_rows(
                &catalog,
                values,
                "Game",
                true,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
            .into_iter()
            .find(|row| row.key == "movies")
            .unwrap()
            .note
            .to_string()
        };
        assert_eq!(note(&values), "");
        apply_edit(&catalog, &mut values, "movies", "Intro only").unwrap();
        assert_eq!(
            note(&values),
            "",
            "the intro alone leaves the other movies playing"
        );
        apply_edit(&catalog, &mut values, "movies", "All one-time movies").unwrap();
        assert!(note(&values).contains("during play"));
    }

    #[test]
    fn engine_detail_toggles_keep_the_games_setting_until_turned_off() {
        let catalog = Catalog::builtin().unwrap();
        let mut values = SettingsValues::default();
        let grass = |values: &SettingsValues| {
            model_rows(
                &catalog,
                values,
                "Display and graphics",
                true,
                &TurnedOff::default(),
                &BTreeMap::new(),
            )
            .into_iter()
            .find(|row| row.key == "VICTORY_GRASS_SHADOWS")
            .unwrap()
            .value
            .to_string()
        };
        assert_eq!(grass(&values), "1", "on: the game's own grass shadows");
        apply_edit(&catalog, &mut values, "VICTORY_GRASS_SHADOWS", "0").unwrap();
        assert_eq!(values.curated["VICTORY_GRASS_SHADOWS"], "0");
        assert_eq!(grass(&values), "0");
        apply_edit(&catalog, &mut values, "VICTORY_GRASS_SHADOWS", "1").unwrap();
        assert!(values.curated.is_empty(), "back on writes nothing");
    }
}
