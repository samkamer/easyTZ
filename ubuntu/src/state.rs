use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use adw::{gio, glib};
use easytz_engine::{
    Analysis, Member, analyze, current_teammate_times, hero_time_range, zone_names,
};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

use crate::storage::{Data, save};
use crate::widgets::wrapping_label;
use crate::{heatmap, theme, tray};

pub(crate) const APP_LOGO_SVG: &[u8] = include_bytes!("../io.github.samkamer.EasyTZ.svg");

pub(crate) struct Planner {
    pub(crate) data: Data,
    pub(crate) selected: BTreeSet<String>,
    pub(crate) date: Date,
    pub(crate) reference: TimeZone,
    pub(crate) reference_zones: Vec<String>,
    pub(crate) selected_slot: Option<usize>,
    pub(crate) selected_start: Option<Timestamp>,
    pub(crate) date_step_wall_clock: Option<DateTime>,
    pub(crate) analysis: Option<Analysis>,
    pub(crate) analysis_error: Option<String>,
    pub(crate) storage_error: Option<String>,
    pub(crate) startup_warning: Option<String>,
    pub(crate) save_error: Option<String>,
    pub(crate) quick: Option<tray::QuickView>,
    pub(crate) last_published_minute: i64,
    pub(crate) last_analyzed_today: Date,
    pub(crate) collapsed_impact_groups: BTreeSet<String>,
    pub(crate) current_selection_expanded: bool,
    pub(crate) expanded_ranked_windows: BTreeMap<Timestamp, bool>,
    pub(crate) expanded_ranked_tz_lists: BTreeSet<(Timestamp, String)>,
}

pub(crate) struct Widgets {
    pub(crate) brand_subtitle: gtk::Label,
    pub(crate) window: adw::ApplicationWindow,
    pub(crate) toasts: adw::ToastOverlay,
    pub(crate) banner: adw::Banner,
    pub(crate) indicator_banner: adw::Banner,
    pub(crate) empty_host: gtk::Box,
    pub(crate) squad_flow: gtk::FlowBox,
    pub(crate) selection_label: gtk::Label,
    pub(crate) selection_actions: gtk::Box,
    pub(crate) date_label: gtk::Label,
    pub(crate) date_previous: gtk::Button,
    pub(crate) date_next: gtk::Button,
    pub(crate) calendar_button: gtk::MenuButton,
    pub(crate) date_calendar: gtk::Calendar,
    pub(crate) date_popover: gtk::Popover,
    pub(crate) reference_dropdown: gtk::DropDown,
    pub(crate) duration: gtk::DropDown,
    pub(crate) heatmap: heatmap::Heatmap,
    pub(crate) timeline: gtk::DropDown,
    pub(crate) timeline_previous: gtk::Button,
    pub(crate) timeline_next: gtk::Button,
    pub(crate) timeline_now: gtk::Button,
    pub(crate) timeline_note: gtk::Label,
    pub(crate) timeline_actions: gtk::Box,
    pub(crate) workspace: gtk::Box,
    pub(crate) ranked_host: gtk::Box,
    pub(crate) tz_overview_host: gtk::Box,
    pub(crate) summary_host: gtk::Box,
    pub(crate) impact_host: gtk::Box,
}

pub(crate) struct App {
    pub(crate) application: adw::Application,
    pub(crate) state: RefCell<Planner>,
    pub(crate) widgets: Widgets,
    pub(crate) updating: Cell<bool>,
    pub(crate) background_hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    pub(crate) roster_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    pub(crate) settings_dialog: RefCell<Option<glib::WeakRef<adw::PreferencesDialog>>>,
    pub(crate) quick_window: RefCell<Option<glib::WeakRef<adw::Window>>>,
    pub(crate) quick_view_refresh: RefCell<Option<Rc<dyn Fn()>>>,
    pub(crate) quick_meeting_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    pub(crate) calendar_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    pub(crate) squad_checks: RefCell<BTreeMap<String, gtk::CheckButton>>,
    pub(crate) focus_impact_id: RefCell<Option<String>>,
    pub(crate) focus_selected_first: Cell<bool>,
    pub(crate) reload_css: RefCell<Option<Rc<dyn Fn()>>>,
    pub(crate) renderer: fn(&Rc<App>),
}

pub(crate) fn zone_list_with(current: &str) -> Vec<String> {
    let mut zones: Vec<String> = zone_names().map(str::to_owned).collect();
    if !zones.iter().any(|zone| zone == current) {
        zones.push(current.to_owned());
    }
    zones.sort();
    zones.dedup();
    zones
}

pub(crate) fn upgrade(app: &Weak<App>, callback: impl FnOnce(&Rc<App>)) {
    if let Some(app) = app.upgrade() {
        callback(&app);
    }
}

pub(crate) fn initial_selection(roster: &[Member]) -> BTreeSet<String> {
    if let Some(self_member) = roster.iter().find(|member| member.is_self) {
        [self_member.id.clone()].into_iter().collect()
    } else {
        roster.iter().map(|member| member.id.clone()).collect()
    }
}

pub(crate) fn squad_selection(
    roster: &[Member],
    selected: &BTreeSet<String>,
    squad: &str,
    active: bool,
) -> BTreeSet<String> {
    let isolate = !active
        && roster.iter().any(|member| member.is_self)
        && roster.iter().any(|member| member.squad != squad)
        && roster.iter().all(|member| selected.contains(&member.id));
    if isolate {
        return roster
            .iter()
            .filter(|member| member.squad == squad || member.is_self)
            .map(|member| member.id.clone())
            .collect();
    }
    let mut next = selected.clone();
    for member in roster {
        if active && (member.squad == squad || member.is_self) {
            next.insert(member.id.clone());
        } else if !active && member.squad == squad && !member.is_self {
            next.remove(&member.id);
        }
    }
    next
}

pub(crate) fn selected_members(state: &Planner) -> Vec<Member> {
    state
        .data
        .roster
        .iter()
        .filter(|member| state.selected.contains(&member.id))
        .cloned()
        .collect()
}

pub(crate) fn dispatch_render(app: &Rc<App>) {
    (app.renderer)(app);
}

pub(crate) fn refresh(app: &Rc<App>) {
    if app.updating.get() {
        return;
    }
    app.updating.set(true);
    {
        let mut state = app.state.borrow_mut();
        let now = Timestamp::now();
        state.last_analyzed_today = state.reference.to_datetime(now).date();

        state.analysis = None;
        state.analysis_error = None;
        let members = selected_members(&state);
        if !members.is_empty() {
            match analyze(
                state.date,
                &state.reference,
                state.data.prefs.duration,
                &members,
                state.data.prefs.penalize_weekend,
                now,
            ) {
                Ok(analysis) => state.analysis = Some(analysis),
                Err(error) => state.analysis_error = Some(error),
            }
        }
        if let Some(analysis) = &state.analysis {
            let mut selected_slot = state.selected_slot;
            if selected_slot.is_none() {
                if let Some(start) = state.selected_start {
                    selected_slot = analysis.slots.iter().position(|slot| {
                        slot.meeting
                            .as_ref()
                            .is_some_and(|meeting| meeting.start == start)
                    });
                }
            }
            if selected_slot.is_some_and(|index| index >= analysis.slots.len()) {
                selected_slot = None;
            }
            if selected_slot.is_none() && state.date_step_wall_clock.is_none() {
                selected_slot = analysis.ranked.first().copied().or_else(|| {
                    analysis
                        .slots
                        .iter()
                        .position(|slot| slot.meeting.is_some())
                });
            }
            let selected_start = selected_slot.and_then(|index| {
                analysis
                    .slots
                    .get(index)
                    .and_then(|slot| slot.meeting.as_ref())
                    .map(|meeting| meeting.start)
            });
            state.selected_slot = selected_slot;
            state.selected_start = selected_start;
        } else {
            state.selected_slot = None;
        }
    }
    dispatch_render(app);
    app.updating.set(false);
    publish_snapshot(app);
    refresh_quick_view(app);
}

pub(crate) fn selected_action_meeting(state: &Planner) -> Option<&easytz_engine::Meeting> {
    state
        .data
        .roster
        .iter()
        .any(|member| state.selected.contains(&member.id))
        .then(|| selected_impact_meeting(state))
        .flatten()
}

pub(crate) fn selected_impact_meeting(state: &Planner) -> Option<&easytz_engine::Meeting> {
    let index = state.selected_slot?;
    state.analysis.as_ref()?.slots.get(index)?.meeting.as_ref()
}

pub(crate) fn persist(app: &Rc<App>) {
    let state = app.state.borrow();
    if state.storage_error.is_some() {
        drop(state);
        toast(
            app,
            "Change applied for this session only; existing storage was not overwritten",
        );
        return;
    }
    let result = save(&state.data);
    drop(state);
    match result {
        Ok(()) => {
            app.state.borrow_mut().save_error = None;
        }
        Err(error) => {
            app.state.borrow_mut().save_error = Some(error);
            toast(
                app,
                "Saving failed; the latest change remains in this session",
            );
        }
    }
}

pub(crate) fn apply_slate_class(widget: &impl IsA<gtk::Widget>, theme_name: &str) {
    let slate = theme::is_slate(theme_name, adw::StyleManager::default().is_high_contrast());
    if slate {
        widget.add_css_class("theme-slate");
    } else {
        widget.remove_css_class("theme-slate");
    }
}

pub(crate) fn apply_theme(app: &Rc<App>) {
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(match theme_name.as_str() {
        "light" => adw::ColorScheme::ForceLight,
        "dark" | "slate" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
    apply_slate_class(&app.widgets.window, &theme_name);
    if let Some(dialog) = app
        .roster_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
    {
        apply_slate_class(&dialog, &theme_name);
    }
    if let Some(dialog) = app
        .settings_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
    {
        apply_slate_class(&dialog, &theme_name);
    }
    if let Some(window) = app
        .quick_window
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
    {
        apply_slate_class(&window, &theme_name);
    }
    if let Some(dialog) = app
        .quick_meeting_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
    {
        apply_slate_class(&dialog, &theme_name);
    }
    if let Some(dialog) = app
        .calendar_dialog
        .borrow()
        .as_ref()
        .and_then(glib::WeakRef::upgrade)
    {
        apply_slate_class(&dialog, &theme_name);
    }
    if let Some(reload) = app.reload_css.borrow().as_ref().cloned() {
        reload();
    }
}

pub(crate) fn toast(app: &Rc<App>, message: &str) {
    let toast = adw::Toast::new(message);
    let label = wrapping_label(message);
    label.set_max_width_chars(34);
    toast.set_custom_title(Some(&label));
    app.widgets.toasts.add_toast(toast);
}

pub(crate) fn announce(app: &Rc<App>, message: &str) {
    app.widgets
        .window
        .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    toast(app, message);
}

pub(crate) fn start_indicator(app: &Rc<App>) {
    if !app.state.borrow().data.prefs.indicator {
        return;
    }
    match tray::QuickView::start() {
        Ok(quick) => {
            app.state.borrow_mut().quick = Some(quick);
            app.widgets.indicator_banner.set_revealed(false);
            publish_snapshot(app);
        }
        Err(error) => report_indicator_unavailable(app, &error),
    }
}

pub(crate) fn report_indicator_unavailable(app: &Rc<App>, error: &str) {
    app.widgets
        .indicator_banner
        .set_title("Status-bar indicator unavailable. Use the in-app Quick view.");
    app.widgets.indicator_banner.set_tooltip_text(Some(error));
    app.widgets.indicator_banner.set_revealed(true);
}

pub(crate) fn sync_indicator(app: &Rc<App>) {
    if app.state.borrow().data.prefs.indicator {
        if app.state.borrow().quick.is_none() {
            start_indicator(app);
        }
    } else {
        app.state.borrow_mut().quick = None;
        app.widgets.indicator_banner.set_revealed(false);
    }
}

pub(crate) fn format_meeting_date(date: Date) -> String {
    date.strftime("%a %d %b %Y").to_string()
}

pub(crate) fn fold_start_label(slot: &easytz_engine::Slot) -> Option<String> {
    slot.label
        .split_once(' ')
        .map(|(_, offset)| format!("Start UTC{offset} (repeated time)"))
}

pub(crate) fn score_text(score: Option<u8>) -> String {
    score.map_or_else(|| "Unscored".to_string(), |score| format!("{score}%"))
}

pub(crate) fn make_snapshot(state: &Planner, now: Timestamp) -> tray::Snapshot {
    let teammates = current_teammate_times(now, &state.data.roster)
        .into_iter()
        .map(|entry| match entry.status {
            Ok(tier) => format!(
                "{} · {} {} · {tier}",
                entry.name, entry.local_time, entry.weekday
            ),
            Err(error) => format!("{} · current time unavailable: {error}", entry.name),
        })
        .collect();
    let meetings = state
        .analysis
        .as_ref()
        .map(|analysis| {
            analysis
                .ranked
                .iter()
                .filter_map(|index| analysis.slots.get(*index))
                .filter_map(|slot| slot.meeting.as_ref().map(|meeting| (slot, meeting)))
                .take(5)
                .enumerate()
                .map(|(index, (slot, meeting))| {
                    let (range, _) = hero_time_range(&state.reference, meeting.start, meeting.end);
                    tray::Window {
                        start: meeting.start,
                        title: format!(
                            "#{} · {range}{} · {}",
                            index + 1,
                            fold_start_label(slot)
                                .map(|label| format!(" · {label}"))
                                .unwrap_or_default(),
                            score_text(meeting.totals.score())
                        ),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    tray::Snapshot {
        heading: format!(
            "Meeting date: {} · Reference: {} · {} min · {} selected{}",
            format_meeting_date(state.date),
            state.data.prefs.reference,
            state.data.prefs.duration,
            state.selected.len(),
            if state
                .analysis
                .as_ref()
                .is_some_and(|analysis| analysis.historical)
            {
                " · Historical"
            } else {
                ""
            }
        ),
        historical: state
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.historical),
        meetings,
        teammates,
    }
}

pub(crate) fn publish_snapshot(app: &Rc<App>) {
    let mut state = app.state.borrow_mut();
    let Some(quick) = &state.quick else {
        return;
    };
    let now = Timestamp::now();
    quick.publish(make_snapshot(&state, now));
    state.last_published_minute = now.as_second().div_euclid(60);
}

pub(crate) fn refresh_quick_view(app: &Rc<App>) {
    let updater = app.quick_view_refresh.borrow().clone();
    if let Some(updater) = updater {
        updater();
    }
}
