//! The Shortcuts dialog (Settings → Steam and desktop → Create shortcuts…): applications-menu and desktop shortcuts
//! that open the launcher, or play the active profile straight away (`--play`). They start the AppImage in use by its
//! fixed name (`update::files`), so updates never leave them behind. Nothing is created until the player asks.
use std::rc::Rc;

use launcher_ui::{AppWindow, SettingsView, ShortcutsView};
use slint::ComponentHandle;

use crate::app::AppContext;
use crate::desktop::{self, Folders, Opens, Place};

fn play_for(ctx: &AppContext) -> Option<Opens> {
    let profile = ctx.active_profile().ok()?;
    Some(Opens::Play {
        id: profile.id.as_str().to_owned(),
        name: profile.name,
    })
}

fn open(window: &AppWindow, ctx: &AppContext) {
    let view = window.global::<ShortcutsView>();
    view.set_error("".into());
    let folders = match Folders::discover() {
        Ok(folders) => folders,
        Err(error) => {
            view.set_error(format!("{error:#}").into());
            view.set_visible(true);
            return;
        }
    };
    let play = play_for(ctx);
    let exists = |opens: Option<&Opens>, place| {
        opens.is_some_and(|opens| desktop::shortcut_exists(&folders, opens, place))
    };
    let first_time = !exists(Some(&Opens::Launcher), Place::Menu)
        && !exists(Some(&Opens::Launcher), Place::Desktop)
        && !exists(play.as_ref(), Place::Menu)
        && !exists(play.as_ref(), Place::Desktop);
    // Ticked: what is there now. The first time, the launcher in the applications menu is suggested.
    view.set_launcher_menu(first_time || exists(Some(&Opens::Launcher), Place::Menu));
    view.set_launcher_desktop(exists(Some(&Opens::Launcher), Place::Desktop));
    view.set_game_menu(exists(play.as_ref(), Place::Menu));
    view.set_game_desktop(exists(play.as_ref(), Place::Desktop));
    view.set_has_desktop(folders.desktop.is_some());
    view.set_game_available(
        crate::builder::BuildRecord::load(&ctx.paths)
            .ok()
            .flatten()
            .is_some(),
    );
    view.set_profile_name(
        ctx.active_profile()
            .map(|p| p.name)
            .unwrap_or_default()
            .into(),
    );
    let target = crate::update::files::running();
    view.set_target(
        target
            .map(|p| crate::views::home::short_path(&p))
            .unwrap_or_default()
            .into(),
    );
    view.set_visible(true);
}

/// Creates the ticked shortcuts and removes the unticked ones that are there.
fn save(window: &AppWindow, ctx: &AppContext) -> anyhow::Result<()> {
    use anyhow::Context;
    let view = window.global::<ShortcutsView>();
    let folders = Folders::discover()?;
    let exe =
        crate::update::files::running().context("Shortcuts apply to the AppImage build only.")?;
    let mut wanted = vec![
        (Opens::Launcher, Place::Menu, view.get_launcher_menu()),
        (Opens::Launcher, Place::Desktop, view.get_launcher_desktop()),
    ];
    if let Some(play) = play_for(ctx) {
        let game = view.get_game_available();
        wanted.push((play.clone(), Place::Menu, game && view.get_game_menu()));
        wanted.push((play, Place::Desktop, game && view.get_game_desktop()));
    }
    for (opens, place, on) in wanted {
        if place == Place::Desktop && folders.desktop.is_none() {
            continue;
        }
        if on || desktop::shortcut_exists(&folders, &opens, place) {
            desktop::set_shortcut(&folders, &opens, place, &exe, on)?;
        }
    }
    Ok(())
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    let view = window.global::<ShortcutsView>();
    let weak = window.as_weak();
    let open_ctx = ctx.clone();
    view.on_open(move || {
        if let Some(window) = weak.upgrade() {
            open(&window, &open_ctx);
        }
    });
    let weak = window.as_weak();
    let save_ctx = ctx.clone();
    view.on_confirm(move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        match save(&window, &save_ctx) {
            Ok(()) => {
                window.global::<ShortcutsView>().set_visible(false);
                window
                    .global::<SettingsView>()
                    .set_message(crate::i18n::t("Shortcuts saved.").into());
            }
            Err(error) => window
                .global::<ShortcutsView>()
                .set_error(crate::i18n::t(&format!("{error:#}")).into()),
        }
    });
    let weak = window.as_weak();
    view.on_dismiss(move || {
        if let Some(window) = weak.upgrade() {
            window.global::<ShortcutsView>().set_visible(false);
        }
    });
}
