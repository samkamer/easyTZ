use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use adw::{gio, glib};
use easytz_engine::{
    Analysis, Member, Tier, analyze_typed, current_teammate_times_typed, hero_time_range,
    zone_names,
};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

use crate::i18n::{gettext, interpolate, ngettext, schedule_error};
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
            match analyze_typed(
                state.date,
                &state.reference,
                state.data.prefs.duration,
                &members,
                state.data.prefs.penalize_weekend,
                now,
            ) {
                Ok(analysis) => state.analysis = Some(analysis),
                Err(error) => state.analysis_error = Some(schedule_error(&error)),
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
            &gettext("Change applied for this session only; existing storage was not overwritten"),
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
                &gettext("Saving failed; the latest change remains in this session"),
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
    app.widgets.indicator_banner.set_title(&gettext(
        "Status-bar indicator unavailable. Use the in-app Quick view.",
    ));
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
    slot.label.split_once(' ').map(|(_, offset)| {
        interpolate(
            &gettext("Start UTC{offset} (repeated time)"),
            &[("offset", offset)],
        )
    })
}

pub(crate) fn score_text(score: Option<u8>) -> String {
    score.map_or_else(
        || gettext("Unscored"),
        |score| interpolate(&gettext("{score}%"), &[("score", &score.to_string())]),
    )
}

pub(crate) fn make_snapshot(state: &Planner, now: Timestamp) -> tray::Snapshot {
    let teammates = current_teammate_times_typed(now, &state.data.roster)
        .into_iter()
        .map(|entry| match entry.status {
            Ok(tier) => interpolate(
                &gettext("{name} · {time} {weekday} · {status}"),
                &[
                    ("name", &entry.name),
                    ("time", &entry.local_time),
                    ("weekday", &entry.weekday),
                    (
                        "status",
                        &match tier {
                            Tier::Core => gettext("Working"),
                            Tier::Stretch => gettext("Stretch"),
                            Tier::Off => gettext("Off-Hours"),
                        },
                    ),
                ],
            ),
            Err(error) => interpolate(
                &gettext("{name} · current time unavailable: {error}"),
                &[("name", &entry.name), ("error", &schedule_error(&error))],
            ),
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
                    let rank = (index + 1).to_string();
                    let score = score_text(meeting.totals.score());
                    let title = match fold_start_label(slot) {
                        Some(fold) => interpolate(
                            &gettext("#{rank} · {range} · {fold} · {score}"),
                            &[
                                ("rank", &rank),
                                ("range", &range),
                                ("fold", &fold),
                                ("score", &score),
                            ],
                        ),
                        None => interpolate(
                            &gettext("#{rank} · {range} · {score}"),
                            &[("rank", &rank), ("range", &range), ("score", &score)],
                        ),
                    };
                    tray::Window {
                        start: meeting.start,
                        title,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let historical = state
        .analysis
        .as_ref()
        .is_some_and(|analysis| analysis.historical);
    let count = state.selected.len();
    let heading_template = if historical {
        ngettext(
            "Meeting date: {date} · Reference: {reference} · {duration} min · {count} selected · Historical",
            "Meeting date: {date} · Reference: {reference} · {duration} min · {count} selected · Historical",
            count as u32,
        )
    } else {
        ngettext(
            "Meeting date: {date} · Reference: {reference} · {duration} min · {count} selected",
            "Meeting date: {date} · Reference: {reference} · {duration} min · {count} selected",
            count as u32,
        )
    };
    tray::Snapshot {
        heading: interpolate(
            &heading_template,
            &[
                ("date", &format_meeting_date(state.date)),
                ("reference", &state.data.prefs.reference),
                ("duration", &state.data.prefs.duration.to_string()),
                ("count", &state.selected.len().to_string()),
            ],
        ),
        historical,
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

#[cfg(test)]
mod i18n_tests {
    use super::*;
    use crate::actions::{analysis_recovery, empty_analysis_text};
    use crate::storage::Loaded;
    use std::process::Command;

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn translations_are_not_cached_and_plain_group_text_is_escaped() {
        if let Some(dir) = std::env::var_os("EASYTZ_STATE_TEST_CATALOG") {
            adw::init().unwrap();
            let application = adw::Application::builder()
                .application_id(crate::APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let mut data = Data::default();
            data.prefs.indicator = false;
            let app = App::with_data(
                application,
                Ok(Loaded {
                    data,
                    warning: None,
                    first_launch: false,
                }),
            )
            .unwrap();
            assert_eq!(
                empty_analysis_text(&app.state.borrow()),
                "Open Roster to add or import teammates."
            );
            assert_eq!(
                analysis_recovery(&app.state.borrow()).unwrap().1,
                "Open Roster"
            );
            crate::i18n::init(std::path::Path::new(&dir)).unwrap();
            assert_eq!(empty_analysis_text(&app.state.borrow()), "Translated empty");
            assert_eq!(
                analysis_recovery(&app.state.borrow()).unwrap().1,
                "Translated roster"
            );
            assert!(!app.widgets.indicator_banner.uses_markup());
            app.state.borrow_mut().data.roster.push(Member {
                id: "test".into(),
                name: "Test".into(),
                squad: "A".into(),
                city: String::new(),
                tz: "UTC".into(),
                email: None,
                is_self: false,
                hours: Default::default(),
            });
            let snapshot =
                make_snapshot(&app.state.borrow(), "2026-11-27T02:00:00Z".parse().unwrap());
            assert!(snapshot.teammates[0].contains("Translated off"));
            refresh(&app);
            fn has_label(widget: &gtk::Widget, text: &str) -> bool {
                if widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.text() == text)
                {
                    return true;
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    if has_label(&widget, text) {
                        return true;
                    }
                    child = widget.next_sibling();
                }
                false
            }
            assert!(has_label(
                app.widgets.window.upcast_ref(),
                "Teams & <people>"
            ));
            app.widgets.window.close();
            return;
        }
        let directory =
            std::env::temp_dir().join(format!("easytz-state-i18n-{}", std::process::id()));
        let messages = directory.join("zz/LC_MESSAGES");
        std::fs::create_dir_all(&messages).unwrap();
        let originals = [
            "",
            "Off-Hours",
            "Open Roster",
            "Open Roster to add or import teammates.",
            "Teammates’ time",
        ];
        let translations = [
            "Content-Type: text/plain; charset=UTF-8\n",
            "Translated off",
            "Translated roster",
            "Translated empty",
            "Teams & <people>",
        ];
        let count = originals.len() as u32;
        let mut offset = 28 + count * 16;
        let mut original_table = Vec::new();
        let mut translation_table = Vec::new();
        let mut strings = Vec::new();
        for (entries, table) in [
            (&originals, &mut original_table),
            (&translations, &mut translation_table),
        ] {
            for entry in entries {
                table.extend_from_slice(&(entry.len() as u32).to_le_bytes());
                table.extend_from_slice(&offset.to_le_bytes());
                strings.extend_from_slice(entry.as_bytes());
                strings.push(0);
                offset += entry.len() as u32 + 1;
            }
        }
        let mut catalog = Vec::new();
        for value in [0x950412de_u32, 0, count, 28, 28 + count * 8, 0, 0] {
            catalog.extend_from_slice(&value.to_le_bytes());
        }
        catalog.extend(original_table);
        catalog.extend(translation_table);
        catalog.extend(strings);
        std::fs::write(messages.join("easytz.mo"), catalog).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "state::i18n_tests::translations_are_not_cached_and_plain_group_text_is_escaped",
            ])
            .env("EASYTZ_STATE_TEST_CATALOG", &directory)
            .env("LC_ALL", "en_US.UTF-8")
            .env("LANGUAGE", "zz")
            .output()
            .unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;"),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
