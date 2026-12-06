mod actions;
mod app;
mod calendar;
mod heatmap;
mod i18n;
mod quick_meeting;
mod roster_view;
mod state;
mod storage;
mod theme;
mod tray;
mod views;
mod widgets;

#[cfg(test)]
mod tests;

use adw::glib;
use adw::prelude::*;

pub(crate) const APP_ID: &str = "io.github.samkamer.EasyTZ";
pub(crate) const OFFSET_TOOLTIP: &str =
    "Offset is the time difference from the selected reference time zone.";
pub(crate) const MIN_WINDOW_WIDTH: i32 = 360;

use crate::app::{
    INSTANCE, current_app, install_actions, present_planner, prompt_first_launch_demo,
    start_tray_timer,
};
use crate::i18n::{gettext, interpolate};
use crate::state::{App, refresh};

fn main() -> glib::ExitCode {
    if let Err(error) = i18n::init(std::path::Path::new("/usr/share/locale")) {
        let message = interpolate(
            &gettext("Unable to initialize translations: {error}"),
            &[("error", &error.to_string())],
        );
        eprintln!("{message}");
    }
    let application = adw::Application::builder().application_id(APP_ID).build();
    application.connect_activate(|application| {
        if let Some(app) = current_app() {
            present_planner(&app, None);
            return;
        }
        match App::new(application.clone()) {
            Ok((app, first_launch)) => {
                INSTANCE.with(|instance| *instance.borrow_mut() = Some(app.clone()));
                install_actions(&app);
                start_tray_timer(&app);
                refresh(&app);
                app.widgets.window.present();
                if first_launch
                    && app.state.borrow().data.roster.is_empty()
                    && app.state.borrow().storage_error.is_none()
                {
                    prompt_first_launch_demo(&app);
                }
            }
            Err(error) => {
                let message = interpolate(
                    &gettext("Unable to start EasyTZ: {error}"),
                    &[("error", &error)],
                );
                eprintln!("{message}");
                application.quit();
            }
        }
    });
    application.connect_shutdown(|_| {
        INSTANCE.with(|instance| *instance.borrow_mut() = None);
    });
    application.run()
}
