use std::rc::Rc;

use adw::prelude::*;
use adw::{gdk, glib};
use easytz_engine::{closest_start, summary, zone_typed};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};

use crate::i18n::{gettext, interpolate, zone_error};
use crate::roster_view::{self, RosterChange, SettingsChange};
use crate::state::{
    App, Planner, announce, apply_slate_class, apply_theme, dispatch_render, refresh,
    selected_action_meeting, sync_indicator, toast, upgrade,
};
use crate::storage::save;
use crate::{calendar, quick_meeting, theme};

pub(crate) fn copy_summary(app: &Rc<App>) {
    let text = {
        let state = app.state.borrow();
        selected_action_meeting(&state).map(|meeting| {
            summary(
                meeting,
                &state.data.prefs.reference,
                state.data.prefs.duration,
            )
        })
    };
    match (text, gdk::Display::default()) {
        (Some(text), Some(display)) => {
            display.clipboard().set_text(&text);
            let msg = gettext("Meeting summary copied to the clipboard");
            toast(app, &msg);
            announce(app, &msg);
        }
        (None, _) => {
            let msg = gettext("Select an available meeting before copying");
            toast(app, &msg);
            announce(app, &msg);
        }
        (_, None) => {
            let msg = gettext("Copy failed: no display clipboard is available");
            toast(app, &msg);
            announce(app, &msg);
        }
    }
}

pub(crate) fn schedule_meeting(app: &Rc<App>) {
    let state = app.state.borrow();
    let Some(meeting) = selected_action_meeting(&state) else {
        return;
    };
    let theme_name = state.data.prefs.theme.clone();
    let dialog = calendar::show(
        &app.widgets.window,
        meeting,
        &state.reference,
        &state.data.prefs.reference,
        state
            .data
            .roster
            .iter()
            .filter(|member| state.selected.contains(&member.id)),
    );
    drop(state);
    if let Some(dialog) = dialog {
        apply_slate_class(&dialog, &theme_name);
        let weak = Rc::downgrade(app);
        dialog.connect_closed(move |_| {
            upgrade(&weak, |app| {
                *app.calendar_dialog.borrow_mut() = None;
            });
        });
        *app.calendar_dialog.borrow_mut() = Some(dialog.downgrade());
    }
}

type RecoveryAction = fn(&Rc<App>);

pub(crate) fn recovery_button(app: &Rc<App>, label: &str, action: RecoveryAction) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.set_halign(gtk::Align::Start);
    button.set_valign(gtk::Align::Center);
    let weak = Rc::downgrade(app);
    button.connect_clicked(move |_| upgrade(&weak, action));
    button
}

pub(crate) fn choose_date(app: &Rc<App>) {
    app.widgets.calendar_button.grab_focus();
    app.widgets.calendar_button.popup();
}

pub(crate) fn analysis_recovery(state: &Planner) -> Option<(String, String, RecoveryAction)> {
    if state.data.roster.is_empty() {
        Some((
            gettext("Add teammates to analyze the timeline."),
            gettext("Open Roster"),
            open_roster,
        ))
    } else if let Some(error) = &state.analysis_error {
        Some((
            interpolate(
                &gettext(
                    "Unable to analyze this date: {error}. Try a different date or check the selected teammates’ time zones and hours.",
                ),
                &[("error", error)],
            ),
            gettext("Choose date"),
            choose_date,
        ))
    } else if state.analysis.is_none() {
        Some((
            gettext(
                "No participants selected. Choose a squad or select all teammates to see scored windows.",
            ),
            gettext("Select all"),
            select_all,
        ))
    } else {
        None
    }
}

pub(crate) fn empty_analysis_text(state: &Planner) -> String {
    if state.data.roster.is_empty() {
        gettext("Open Roster to add or import teammates.")
    } else if state.analysis_error.is_some() {
        gettext("Analysis failed. Try another date or check your roster.")
    } else if state.analysis.is_none() {
        gettext("Select at least one teammate to score meeting windows.")
    } else {
        gettext("Choose an available half-hour start on the timeline.")
    }
}

fn shifted_date(date: Date, delta: i64) -> Option<Date> {
    match delta.cmp(&0) {
        std::cmp::Ordering::Less => date.yesterday().ok(),
        std::cmp::Ordering::Equal => Some(date),
        std::cmp::Ordering::Greater => date.tomorrow().ok(),
    }
}

pub(crate) fn can_step_date(date: Date, delta: i64, today: Date) -> bool {
    (delta >= 0 || date > today) && shifted_date(date, delta).is_some()
}

pub(crate) fn stepped_wall_clock(
    date: Date,
    wall_clock: DateTime,
    previous_start: Option<Timestamp>,
    reference: &TimeZone,
    delta: i64,
) -> Option<(DateTime, Option<Timestamp>)> {
    let date = shifted_date(date, delta)?;
    let wall_clock = date.at(
        wall_clock.hour(),
        wall_clock.minute(),
        wall_clock.second(),
        wall_clock.subsec_nanosecond(),
    );
    let previous_offset = previous_start.map(|start| start.to_zoned(reference.clone()).offset());
    let ambiguous = reference.to_ambiguous_timestamp(wall_clock);
    let start = match ambiguous.offset() {
        AmbiguousOffset::Gap { .. } => None,
        AmbiguousOffset::Fold { before, after }
            if previous_offset == Some(after) && before != after =>
        {
            ambiguous.later().ok()
        }
        _ => ambiguous.earlier().ok(),
    };
    Some((wall_clock, start))
}

pub(crate) fn step_date(app: &Rc<App>, delta: i64) {
    {
        let mut state = app.state.borrow_mut();
        let today = state.reference.to_datetime(Timestamp::now()).date();
        if !can_step_date(state.date, delta, today) {
            return;
        }
        let wall_clock = state.date_step_wall_clock.or_else(|| {
            state
                .selected_start
                .map(|start| state.reference.to_datetime(start))
        });
        if let Some(wall_clock) = wall_clock {
            let Some((wall_clock, start)) = stepped_wall_clock(
                state.date,
                wall_clock,
                state.selected_start,
                &state.reference,
                delta,
            ) else {
                return;
            };
            state.date = wall_clock.date();
            state.date_step_wall_clock = Some(wall_clock);
            state.selected_start = start;
        } else {
            let Some(date) = shifted_date(state.date, delta) else {
                return;
            };
            state.date = date;
            state.date_step_wall_clock = None;
            state.selected_start = None;
        }
        state.selected_slot = None;
    }
    refresh(app);
    let gap = {
        let state = app.state.borrow();
        state.date_step_wall_clock.is_some()
            && state.selected_start.is_none()
            && state.analysis.is_some()
    };
    if gap {
        announce(
            app,
            &gettext("Meeting date updated; the selected wall time is unavailable in a DST gap"),
        );
    } else {
        announce(app, &gettext("Meeting date updated"));
    }
}

pub(crate) fn select_slot(app: &Rc<App>, index: usize) {
    if app.updating.get() {
        return;
    }
    {
        let mut state = app.state.borrow_mut();
        if state.selected_slot == Some(index) {
            return;
        }
        let Some(slot) = state
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.slots.get(index))
        else {
            return;
        };
        let start = slot.meeting.as_ref().map(|meeting| meeting.start);
        state.selected_slot = Some(index);
        state.selected_start = start;
        state.date_step_wall_clock = None;
    }
    dispatch_render(app);
    announce(app, &gettext("Selected meeting start updated"));
}

pub(crate) fn step_timeline(app: &Rc<App>, delta: i32) {
    let selected = app.widgets.timeline.selected();
    if selected == gtk::INVALID_LIST_POSITION {
        return;
    }
    let next = selected as i64 + i64::from(delta);
    if next >= 0
        && (next as u32)
            < app
                .widgets
                .timeline
                .model()
                .map_or(0, |model| model.n_items())
    {
        select_slot(app, next as usize);
    }
}

pub(crate) fn select_all(app: &Rc<App>) {
    let mut state = app.state.borrow_mut();
    state.selected = state
        .data
        .roster
        .iter()
        .map(|member| member.id.clone())
        .collect();
    drop(state);
    refresh(app);
}

pub(crate) fn clear_selection(app: &Rc<App>) {
    app.state.borrow_mut().selected.clear();
    refresh(app);
}

pub(crate) fn invert_selection(app: &Rc<App>) {
    let mut state = app.state.borrow_mut();
    let ids: Vec<String> = state
        .data
        .roster
        .iter()
        .map(|member| member.id.clone())
        .collect();
    for id in ids {
        if !state.selected.remove(&id) {
            state.selected.insert(id);
        }
    }
    drop(state);
    refresh(app);
}

pub(crate) fn go_to_current_time(app: &Rc<App>) {
    {
        let mut state = app.state.borrow_mut();
        let now = Timestamp::now();
        let start = closest_start(now, &state.reference, false);
        state.selected_slot = None;
        state.selected_start = start;
        state.date_step_wall_clock = None;
        if let Some(start) = start {
            state.date = start.to_zoned(state.reference.clone()).date();
        }
    }
    refresh(app);
    if app.state.borrow().selected_start.is_some() && app.state.borrow().selected_slot.is_some() {
        announce(app, &gettext("Current time slot selected"));
    } else {
        announce(
            app,
            &gettext("Meeting date reset to the current slot’s date"),
        );
    }
}

fn sync_organizer_reference(state: &mut Planner, name: String, reference: TimeZone) {
    if state.data.prefs.reference != name {
        state.data.prefs.reference = name;
        state.reference = reference;
        state.startup_warning = None;
        state.selected_slot = None;
        state.date_step_wall_clock = None;
    }
}

pub(crate) fn set_organizer(app: &Rc<App>, id: Option<&str>) {
    let (mut data, storage_blocked) = {
        let state = app.state.borrow();
        (state.data.clone(), state.storage_error.is_some())
    };
    let organizer = if let Some(id) = id {
        let Some(member) = data.roster.iter().find(|member| member.id == id) else {
            return;
        };
        let Ok(reference) = zone_typed(&member.tz) else {
            toast(
                app,
                &gettext("Could not use this teammate’s reference time zone"),
            );
            return;
        };
        data.prefs.reference.clone_from(&member.tz);
        Some((member.name.clone(), member.tz.clone(), reference))
    } else {
        None
    };
    for member in &mut data.roster {
        member.is_self = id == Some(member.id.as_str());
    }
    if !storage_blocked && let Err(error) = save(&data) {
        toast(
            app,
            &interpolate(
                &gettext("Could not save the Self marker: {error}"),
                &[("error", &error)],
            ),
        );
        return;
    }
    {
        let mut state = app.state.borrow_mut();
        if let Some(id) = id {
            state.selected.insert(id.to_owned());
        }
        if let Some((_, name, reference)) = &organizer {
            sync_organizer_reference(&mut state, name.clone(), reference.clone());
        }
        state.data = data;
        if !storage_blocked {
            state.save_error = None;
        }
    }
    refresh(app);
    let message = match (organizer, storage_blocked) {
        (Some((person, name, _)), false) => interpolate(
            &gettext("Marked {person} as Self · Reference time zone: {name}"),
            &[("person", &person), ("name", &name)],
        ),
        (Some((person, name, _)), true) => interpolate(
            &gettext("Marked {person} as Self · Reference time zone: {name} (this session only)"),
            &[("person", &person), ("name", &name)],
        ),
        (None, false) => gettext("Cleared the Self marker"),
        (None, true) => gettext("Cleared the Self marker (this session only)"),
    };
    toast(app, &message);
}

pub(crate) fn open_quick_meeting(app: &Rc<App>) {
    if app
        .quick_meeting_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
        .is_some()
    {
        return;
    }
    let (roster, reference_name, slate) = {
        let state = app.state.borrow();
        let high_contrast = adw::StyleManager::default().is_high_contrast();
        (
            state.data.roster.clone(),
            state.data.prefs.reference.clone(),
            theme::is_slate(&state.data.prefs.theme, high_contrast),
        )
    };
    let dialog = quick_meeting::show(&app.widgets.window, &roster, &reference_name, slate);
    let weak = Rc::downgrade(app);
    dialog.connect_closed(move |_| {
        upgrade(&weak, |app| {
            *app.quick_meeting_dialog.borrow_mut() = None;
        });
    });
    *app.quick_meeting_dialog.borrow_mut() = Some(dialog.downgrade());
}

pub(crate) fn open_roster(app: &Rc<App>) {
    if app
        .roster_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
        .is_some()
    {
        return;
    }
    if let Some(existing) = app
        .settings_dialog
        .borrow_mut()
        .take()
        .and_then(|weak| weak.upgrade())
    {
        existing.close();
    }
    let state = app.state.borrow();
    let data = state.data.clone();
    let selected = state.selected.clone();
    let instant = state.selected_start.unwrap_or_else(Timestamp::now);
    drop(state);
    let weak = Rc::downgrade(app);
    let dialog = roster_view::show(
        &app.widgets.window,
        data,
        selected,
        instant,
        move |change| {
            let Some(app) = weak.upgrade() else {
                return Err(gettext("The planner is no longer available"));
            };
            let organizer_reference = match &change {
                RosterChange::Roster {
                    organizer_reference: Some(name),
                    ..
                } => Some((
                    name.clone(),
                    zone_typed(name).map_err(|error| zone_error(&error))?,
                )),
                _ => None,
            };
            let persist_data = !matches!(change, RosterChange::Selection(_));
            let storage_blocked = app.state.borrow().storage_error.is_some();
            if persist_data && !storage_blocked {
                let mut candidate = app.state.borrow().data.clone();
                match &change {
                    RosterChange::Selection(_) => {}
                    RosterChange::Roster {
                        roster,
                        default_hours,
                        ..
                    } => {
                        candidate.roster = roster.clone();
                        if let Some(hours) = default_hours {
                            candidate.prefs.default_hours = hours.clone();
                        }
                    }
                }
                if let Some((name, _)) = &organizer_reference {
                    candidate.prefs.reference.clone_from(name);
                }
                save(&candidate)?;
                app.state.borrow_mut().save_error = None;
            }
            {
                let mut state = app.state.borrow_mut();
                if let Some((name, reference)) = organizer_reference {
                    sync_organizer_reference(&mut state, name, reference);
                }
                match change {
                    RosterChange::Selection(selected) => {
                        state.selected = selected;
                    }
                    RosterChange::Roster {
                        roster,
                        selected,
                        default_hours,
                        ..
                    } => {
                        state.data.roster = roster;
                        state.selected = selected;
                        if let Some(hours) = default_hours {
                            state.data.prefs.default_hours = hours;
                        }
                    }
                }
            }
            refresh(&app);
            if persist_data && storage_blocked {
                toast(
                    &app,
                    &gettext(
                        "Change applied for this session only; existing storage was not overwritten",
                    ),
                );
            }
            Ok(())
        },
    );
    let weak = Rc::downgrade(app);
    dialog.connect_closed(move |_| {
        upgrade(&weak, |app| {
            *app.roster_dialog.borrow_mut() = None;
        });
    });
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&dialog, &theme_name);
    *app.roster_dialog.borrow_mut() = Some(dialog.downgrade());
}

pub(crate) fn open_settings(app: &Rc<App>) {
    if app
        .settings_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
        .is_some()
    {
        return;
    }
    if let Some(existing) = app
        .roster_dialog
        .borrow_mut()
        .take()
        .and_then(|weak| weak.upgrade())
    {
        existing.close();
    }
    let data = app.state.borrow().data.clone();
    let weak = Rc::downgrade(app);
    let dialog = roster_view::show_settings(&app.widgets.window, data, move |change| {
        let Some(app) = weak.upgrade() else {
            return Err(gettext("The planner is no longer available"));
        };
        let storage_blocked = app.state.borrow().storage_error.is_some();
        let mut candidate = app.state.borrow().data.clone();
        match &change {
            SettingsChange::Prefs(prefs) => {
                candidate.prefs = prefs.clone();
            }
            SettingsChange::ApplyHoursAll(hours) => {
                candidate.prefs.default_hours = hours.clone();
                for member in &mut candidate.roster {
                    member.hours = hours.clone();
                }
            }
        }
        let old_reference = app.state.borrow().data.prefs.reference.clone();
        let new_reference = if candidate.prefs.reference != old_reference {
            Some(zone_typed(&candidate.prefs.reference).map_err(|error| zone_error(&error))?)
        } else {
            None
        };
        if !storage_blocked {
            save(&candidate)?;
        }
        {
            let mut state = app.state.borrow_mut();
            if !storage_blocked {
                state.save_error = None;
            }
            state.data = candidate;
            if let Some(reference) = new_reference {
                state.startup_warning = None;
                state.reference = reference;
                state.selected_slot = None;
                state.date_step_wall_clock = None;
            }
        }
        apply_theme(&app);
        sync_indicator(&app);
        refresh(&app);
        if storage_blocked {
            toast(
                &app,
                &gettext(
                    "Change applied for this session only; existing storage was not overwritten",
                ),
            );
        }
        Ok(())
    });
    let weak = Rc::downgrade(app);
    dialog.connect_closed(move |_| {
        upgrade(&weak, |app| {
            *app.settings_dialog.borrow_mut() = None;
        });
    });
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&dialog, &theme_name);
    *app.settings_dialog.borrow_mut() = Some(dialog.downgrade());
}
