# xmem Launcher UI kit

Shared Slint controls live in `ui/widgets.slint`. Use these components across screens so controls keep the same dimensions, colours and interaction states. Palette colours and dimension tokens come from `Ink`.

## Themes

`Ink.theme` (`original`, `light`, `dark`) picks one of three `InkColours` palettes: `Ink.original` (the default), `Ink.light` and `Ink.dark`. Every colour property on `Ink` (`page`, `raised`, `accent`, `spectrum`, …) follows the chosen theme, so screens use `Ink.<colour>` and never a literal colour; a new colour token goes into `InkColours` and all three palettes. `Ink.hover-wash` is Pressable's hover tint (white on dark themes, black on Light). Settings → Launcher → Themes (`ThemeChoices` in `ui/themes.slint`, `src/views/themes.rs`) sets `Ink.theme` and saves it as `theme` in the launcher settings; the main window keeps the standard widgets' `Palette.color-scheme` in step. To render a page in another theme, put `{"set_up":true,"theme":"light"}` in `$XMEM_LAUNCHER_HOME/data/launcher/launcher-settings.json` before `--screenshot`.

## Type and spacing

| Token or role | Value | Use |
|---|---:|---|
| `Ink.page-padding` | 44 px | Home, Profiles, Logs, Progress and Setup content |
| `Ink.settings-padding` | 48 px | Settings content to the right of its navigation |
| `Ink.rhythm-1` … `Ink.rhythm-7` | 4 / 8 / 12 / 16 / 20 / 24 / 28 px | Vertical and horizontal spacing |
| `Ink.title-subtitle-gap`, `Ink.subtitle-card-gap` | 6 / 20 px | Header text and first card |
| `Ink.page-title-size`, `hero-title-size`, `section-title-size` | 34 / 52 / 22 px | Page, Home hero and section headings |
| `Ink.row-title-size`, `body-size`, `help-size`, `meta-size`, `kicker-size` | 15 / 15 / 14 / 13 / 13 px | Row and supporting text |
| `Ink.control-height` | 44 px | Buttons, fields and selects; Play is 64 px |
| `Ink.control-width` | 220 px | Right-aligned Settings controls |
| `Ink.toggle-width` × `Ink.toggle-height` | 52 × 30 px | Toggle pill; knob is 22 px |
| `Ink.card-radius` | 10 px | Card corners |
| `Ink.row-padding-y` × `Ink.row-padding-x` | 16 × 22 px | Card rows |
| `Ink.radio-size`, `Ink.icon-size` | 18 px | Radio and icon glyphs |
| page title | 34 px bold | Settings, Profiles, Logs and Progress |
| Home hero | 52 px bold | Home headline |
| section title | 22 px bold | Section heading |
| row title / body | 15 px semibold / 15 px | Card row label and standard text |
| help/detail | 14 px muted | Row help text and detail |
| meta / `Mono` | 13 px muted / monospace | Metadata, SHAs, paths and output |
| `Kicker` | 13 px semibold uppercase | Section eyebrow |

## Components

| Component | Properties and use |
|---|---|
| `PageScaffold` | `title`, `subtitle`, `settings-content`, `top-padding`, `header-action-label`, `header-action()`; adds a scrollable page, title/subtitle and 44 px or Settings 48 px inset. Use its children for page content. The optional header action is a normal-width action control. |
| `Card` | `padding`; raised fill, 1 px line border and 10 px radius. Put card content in its children. |
| `CardRow` | `title`, `help`, optional `warn-note`, `divider`; groups label/help 4 px apart, centres them against child controls, and applies 16 × 22 px row padding. |
| `Action` | `label`, `kind` (`play`, `primary`, `secondary`, `danger`), `target-height`, `horizontal-padding`; 44 px default touch target, 64 px Play. |
| `Toggle` | `checked`, `label`, `toggled(bool)`; 52 × 30 px pill with 22 px knob. |
| `TextField` | `text`, `placeholder`, `error`, `label`, `edited(string)`, `enabled`; 44 px well field with vertically centred 15 px text. |
| `NumberField` | Same field properties as `TextField`, for numeric values. |
| `Select` | `model`, `current-value`, `selected(string)`, `enabled`; 44 px field with a standard selectable model. |
| `RadioRow` | `checked`, `title`, `detail`, `warn-detail`, optional `pill`, `selected()`; 18 px accent radio and one-line supporting detail. |
| `Pill` | `label`, `variant` (`accent`, `warn`, `ok`); compact status badge. |
| `TextLink` | `label`, inherited `activate()`; 14 px link-coloured action. |
| `IconButton` | `label`, inherited `activate()`; 36 px outlined remove action. |
| `Icon` | `name`, `colour`; SVG path glyphs: `check`, `cross`, `warning`, `chevron`, `edit`, `active-dot`, `pending-ring`. |
| `DashedOutlineButton` | `label`, inherited `activate()`; dashed profile-creation action. |
| `EmptyState` | `message`; muted, centred empty-page copy. |
| `Kicker` | `text`; uppercase section eyebrow. |
| `Mono` | `text`; 13 px DejaVu Sans Mono for paths, SHAs and output. |
| `Heading`, `Body`, `PagePlaceholder`, `Pressable`, `ControllerHint` | Existing exports retained for current screen files. |

`Locale.t` is for Slint-owned text. Rust-built user-facing strings use `i18n::t` or `i18n::tf`; set the active language whenever the selected language changes. Keep English source strings as keys and add their `es` and `pt-BR` values.

## Translation glossary

Use these terms consistently in UI copy (keep product names and command names unchanged):

| English | Spanish (`es`) | Brazilian Portuguese (`pt-BR`) |
|---|---|---|
| build | compilación | compilação |
| prefix | prefijo | prefixo |
| saves | partidas guardadas | dados salvos |
| backup | copia de seguridad | backup |
| profile | perfil | perfil |
| shaders | shaders | shaders |
| settings | ajustes | configurações |

`cargo run -q -- --screenshot gallery /tmp/xmem-gallery.png` renders the component sample at 1280 × 800. `--screenshot-demo controller` on Home displays the controller hint footer.
