//! One module per screen. Each has `install(window, ctx)`, called once by app.rs before the window opens: it sets
//! its Slint global's properties, connects its callbacks, and subscribes to job events (ui_events::subscribe).
//! A view never blocks the UI thread: anything slow goes through `ctx.jobs.spawn`.
pub mod home;
pub mod launch;
pub mod logs;
pub mod profiles;
pub mod settings;
pub mod setup;
pub mod shortcuts;
pub mod storage;
pub mod themes;
