//! Themes (Settings → Launcher → Themes): applies the chosen look (`Ink.theme`) and saves it in the launcher's settings.
use launcher_ui::{AppWindow, Ink, ThemesView};
use slint::ComponentHandle;
use std::rc::Rc;

use crate::app::AppContext;
use crate::prefs::Theme;

/// The Slint value for a saved theme.
pub fn to_ui(theme: Theme) -> launcher_ui::Theme {
    match theme {
        Theme::Original => launcher_ui::Theme::Original,
        Theme::Light => launcher_ui::Theme::Light,
        Theme::Dark => launcher_ui::Theme::Dark,
    }
}

fn from_ui(theme: launcher_ui::Theme) -> Theme {
    match theme {
        launcher_ui::Theme::Light => Theme::Light,
        launcher_ui::Theme::Dark => Theme::Dark,
        _ => Theme::Original,
    }
}

pub fn install(window: &AppWindow, ctx: &Rc<AppContext>) {
    window
        .global::<Ink>()
        .set_theme(to_ui(ctx.prefs.borrow().theme));
    let ctx = Rc::clone(ctx);
    window.global::<ThemesView>().on_choose(move |theme| {
        let Some(window) = ctx.window.upgrade() else {
            return;
        };
        window.global::<Ink>().set_theme(theme);
        let theme = from_ui(theme);
        if ctx.prefs.borrow().theme == theme {
            return;
        }
        ctx.prefs.borrow_mut().theme = theme;
        if let Err(error) = ctx.save_prefs() {
            eprintln!("Could not save the theme: {error:#}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_round_trips_through_the_ui() {
        for theme in [Theme::Original, Theme::Light, Theme::Dark] {
            assert_eq!(from_ui(to_ui(theme)), theme);
        }
    }
}
