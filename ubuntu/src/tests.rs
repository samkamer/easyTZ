use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use adw::gio;
use adw::glib;
use adw::prelude::*;
use easytz_engine::{
    Hours, Member, PersonImpact, Tier, TimeZoneParticipant, analyze, summary, zone,
};
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};

use crate::actions::*;
use crate::app::*;
use crate::state::*;
use crate::storage::{Data, Loaded};
use crate::views::*;
use crate::widgets::*;
use crate::{APP_ID, MIN_WINDOW_WIDTH};

#[test]
fn score_text_preserves_unscored_label() {
    assert_eq!(score_text(None), "Unscored");
    assert_eq!(score_text(Some(87)), "87%");
}

#[test]
fn initial_selection_picks_only_self_or_falls_back_to_all() {
    let member = |id: &str, is_self| Member {
        id: id.into(),
        name: id.into(),
        squad: "Core".into(),
        city: "_".into(),
        tz: "UTC".into(),
        email: None,
        is_self,
        hours: Hours::default(),
    };
    assert!(initial_selection(&[]).is_empty());
    assert_eq!(
        initial_selection(&[member("a", false), member("b", false)]),
        ["a", "b"].into_iter().map(str::to_owned).collect()
    );
    assert_eq!(
        initial_selection(&[member("a", false), member("me", true), member("b", false)]),
        ["me"].into_iter().map(str::to_owned).collect()
    );
}

#[test]
fn squad_selection_isolates_with_self_and_allows_manual_self_exclusion() {
    let member = |id: &str, squad: &str, is_self| Member {
        id: id.into(),
        name: id.into(),
        squad: squad.into(),
        city: String::new(),
        tz: "UTC".into(),
        email: None,
        is_self,
        hours: Default::default(),
    };
    let roster = [
        member("me", "A", true),
        member("a", "A", false),
        member("b", "B", false),
    ];
    let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
    let all = ids(&["me", "a", "b"]);
    assert_eq!(
        squad_selection(&roster, &all, "B", false),
        ids(&["me", "b"])
    );
    assert_eq!(
        squad_selection(&roster, &ids(&["me", "a"]), "A", false),
        ids(&["me"])
    );
    assert_eq!(squad_selection(&roster, &ids(&["a"]), "B", true), all);
    assert!(squad_selection(&roster, &ids(&["b"]), "B", false).is_empty());
}

#[test]
fn date_step_boundaries_use_the_reference_zone_today() {
    let today: Date = "2026-11-29".parse().unwrap();
    let yesterday = today.yesterday().unwrap();
    let tomorrow = today.tomorrow().unwrap();
    assert!(!can_step_date(today, -1, today));
    assert!(!can_step_date(yesterday, -1, today));
    assert!(can_step_date(yesterday, 1, today));
    assert!(can_step_date(today, 1, today));
    assert!(can_step_date(tomorrow, -1, today));
    assert!(can_step_date(tomorrow, 1, today));
}

#[test]
fn date_steps_preserve_wall_clock_across_months_years_and_gaps() {
    let utc = zone("UTC").unwrap();
    let date: Date = "2026-12-31".parse().unwrap();
    let start: Timestamp = "2026-12-31T23:30:00Z".parse().unwrap();
    let wall_clock = utc.to_datetime(start);
    let (next, next_start) = stepped_wall_clock(date, wall_clock, Some(start), &utc, 1).unwrap();
    assert_eq!(next, "2027-01-01T23:30:00".parse::<DateTime>().unwrap());
    assert_eq!(next_start, Some("2027-01-01T23:30:00Z".parse().unwrap()));
    let (previous, previous_start) =
        stepped_wall_clock(next.date(), next, next_start, &utc, -1).unwrap();
    assert_eq!(previous, wall_clock);
    assert_eq!(previous_start, Some(start));

    let new_york = zone("America/New_York").unwrap();
    let date: Date = "2026-03-07".parse().unwrap();
    let start: Timestamp = "2026-03-07T07:30:00Z".parse().unwrap();
    let wall_clock = new_york.to_datetime(start);
    let (gap, gap_start) = stepped_wall_clock(date, wall_clock, Some(start), &new_york, 1).unwrap();
    assert_eq!(gap, "2026-03-08T02:30:00".parse::<DateTime>().unwrap());
    assert_eq!(gap_start, None);
    let (after_gap, after_gap_start) =
        stepped_wall_clock(gap.date(), gap, gap_start, &new_york, 1).unwrap();
    assert_eq!(
        after_gap,
        "2026-03-09T02:30:00".parse::<DateTime>().unwrap()
    );
    assert_eq!(
        after_gap_start,
        Some("2026-03-09T06:30:00Z".parse().unwrap())
    );
}

#[test]
fn date_steps_disambiguate_folds_from_the_previous_offset() {
    let reference = zone("America/New_York").unwrap();
    let date: Date = "2026-10-31".parse().unwrap();
    let start: Timestamp = "2026-10-31T05:30:00Z".parse().unwrap();
    let wall_clock = reference.to_datetime(start);
    let (_, earlier) = stepped_wall_clock(date, wall_clock, Some(start), &reference, 1).unwrap();
    assert_eq!(earlier, Some("2026-11-01T05:30:00Z".parse().unwrap()));

    let date: Date = "2026-11-02".parse().unwrap();
    let start: Timestamp = "2026-11-02T06:30:00Z".parse().unwrap();
    let wall_clock = reference.to_datetime(start);
    let (fold, later) = stepped_wall_clock(date, wall_clock, Some(start), &reference, -1).unwrap();
    assert_eq!(later, Some("2026-11-01T06:30:00Z".parse().unwrap()));
    let (_, standard) = stepped_wall_clock(fold.date(), fold, later, &reference, 1).unwrap();
    assert_eq!(standard, Some(start));
    let (_, later_again) = stepped_wall_clock(date, wall_clock, standard, &reference, -1).unwrap();
    assert_eq!(later_again, later);
}

#[test]
fn meeting_actions_require_a_real_selected_member_and_available_start() {
    let date: Date = "2026-03-08".parse().unwrap();
    let now: Timestamp = "2026-03-08T14:00:00Z".parse().unwrap();
    let reference = zone("America/New_York").unwrap();
    let mut data = Data::default();
    data.roster.push(Member {
        id: "alice".into(),
        name: "Alice".into(),
        squad: "Design".into(),
        city: "New York".into(),
        tz: "America/New_York".into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    });
    let analysis = analyze(date, &reference, 30, &data.roster, true, now).unwrap();
    let valid = analysis
        .slots
        .iter()
        .position(|slot| slot.meeting.is_some())
        .unwrap();
    let gap = analysis
        .slots
        .iter()
        .position(|slot| slot.label == "02:00")
        .unwrap();
    let mut state = Planner {
        data,
        selected: ["alice".to_owned()].into_iter().collect(),
        date,
        reference,
        reference_zones: Vec::new(),
        selected_slot: Some(valid),
        selected_start: None,
        date_step_wall_clock: None,
        analysis: Some(analysis),
        analysis_error: None,
        storage_error: None,
        startup_warning: None,
        save_error: None,
        quick: None,
        last_published_minute: i64::MIN,
        last_analyzed_today: date,
        collapsed_impact_groups: BTreeSet::new(),
        current_selection_expanded: true,
        expanded_ranked_windows: BTreeMap::new(),
        expanded_ranked_tz_lists: BTreeSet::new(),
    };
    assert!(selected_action_meeting(&state).is_some());
    for slot in [None, Some(gap), Some(usize::MAX)] {
        state.selected_slot = slot;
        assert!(selected_action_meeting(&state).is_none());
    }
    state.selected_slot = Some(valid);
    state.selected.clear();
    assert!(selected_action_meeting(&state).is_none());
    state.selected.insert("missing".into());
    assert!(selected_action_meeting(&state).is_none());
    state.selected.insert("alice".into());
    assert!(selected_action_meeting(&state).is_some());
    state.analysis = None;
    assert!(selected_action_meeting(&state).is_none());
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn planner_header_actions_follow_selection_and_breakpoints() {
    fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut widgets = Vec::new();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.extend(descendants(&widget));
            widgets.push(widget);
        }
        widgets
    }

    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.penalize_weekend = true;
    data.prefs.reference = "America/New_York".into();
    data.roster.push(Member {
        id: "alice".into(),
        name: "Alice".into(),
        squad: "Design".into(),
        city: "New York".into(),
        tz: "America/New_York".into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    });
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    install_actions(&app);
    {
        let mut state = app.state.borrow_mut();
        state.date = "2026-03-08".parse().unwrap();
        state.selected_slot = None;
        state.selected_start = None;
    }
    refresh(&app);
    app.widgets.window.set_default_size(MIN_WINDOW_WIDTH, 650);
    app.widgets.window.present();
    settle_layout();

    let all = descendants(app.widgets.window.upcast_ref());
    let quick = all
        .iter()
        .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
        .find(|button| {
            button.label().as_deref() == Some("Quick view")
                && button
                    .parent()
                    .is_some_and(|parent| parent.is::<gtk::Box>())
        })
        .unwrap();
    assert!(quick.ancestor(adw::HeaderBar::static_type()).is_none());
    let top_actions = quick.parent().and_downcast::<gtk::Box>().unwrap();
    let title_row = top_actions.parent().and_downcast::<gtk::Box>().unwrap();
    let title = title_row
        .first_child()
        .and_downcast::<gtk::Label>()
        .unwrap();
    assert_eq!(title.text(), "Meeting Pain Scale Across Timezones");
    assert_eq!(title_row.orientation(), gtk::Orientation::Vertical);
    assert_eq!(top_actions.orientation(), gtk::Orientation::Vertical);
    assert!(!all.iter().any(|widget| {
        widget
            .downcast_ref::<gtk::CheckButton>()
            .is_some_and(|check| check.label().as_deref() == Some("Penalize local weekends"))
    }));
    assert!(app.state.borrow().data.prefs.penalize_weekend);
    let accels = app.application.accels_for_action("app.quick-view");
    assert_eq!(accels.len(), 1);
    let accel = accels[0].to_ascii_lowercase();
    assert!(accel.contains("shift") && accel.contains('q'));
    assert!(accel.contains("control") || accel.contains("primary"));
    let close_quick = || {
        settle_layout();
        let quick_window = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|item| item.downcast::<gtk::Window>().ok())
            .find(|window| window.title().as_deref() == Some("EasyTZ Quick View"))
            .unwrap();
        quick_window.close();
    };
    quick.emit_clicked();
    close_quick();
    app.widgets
        .indicator_banner
        .emit_by_name::<()>("button-clicked", &[]);
    close_quick();
    gio::prelude::ActionGroupExt::activate_action(&app.application, "quick-view", None);
    close_quick();

    let actions = || {
        descendants(app.widgets.summary_host.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Box>().ok())
            .find(|bx| {
                bx.first_child()
                    .and_downcast::<gtk::Button>()
                    .is_some_and(|b| b.label().as_deref() == Some("Copy summary"))
            })
            .unwrap()
    };
    let buttons = || {
        let actions = actions();
        let copy = actions.first_child().and_downcast::<gtk::Button>().unwrap();
        let schedule = copy.next_sibling().and_downcast::<gtk::Button>().unwrap();
        assert_eq!(copy.label().as_deref(), Some("Copy summary"));
        assert_eq!(schedule.label().as_deref(), Some("Schedule meeting"));
        assert!(schedule.next_sibling().is_none());
        assert!(
            app.widgets
                .summary_host
                .first_child()
                .unwrap()
                .next_sibling()
                .is_none()
        );
        (copy, schedule)
    };
    let (copy, schedule) = buttons();
    assert!(copy.is_sensitive() && schedule.is_sensitive());
    assert_eq!(actions().orientation(), gtk::Orientation::Horizontal);
    let scrolled = app
        .widgets
        .timeline
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let horizontal = scrolled.hadjustment();
    assert!(horizontal.upper() <= horizontal.page_size());
    assert!(app.widgets.window.width() <= MIN_WINDOW_WIDTH);

    let (gap, valid) = {
        let state = app.state.borrow();
        let slots = &state.analysis.as_ref().unwrap().slots;
        (
            slots.iter().position(|slot| slot.label == "02:00").unwrap(),
            slots
                .iter()
                .position(|slot| slot.meeting.is_some())
                .unwrap(),
        )
    };
    select_slot(&app, gap);
    let (copy, schedule) = buttons();
    assert!(!copy.is_sensitive() && !schedule.is_sensitive());
    select_slot(&app, valid);
    let (copy, schedule) = buttons();
    assert!(copy.is_sensitive() && schedule.is_sensitive());
    for index in [None, Some(usize::MAX)] {
        app.state.borrow_mut().selected_slot = index;
        app.updating.set(true);
        render(&app);
        app.updating.set(false);
        let (copy, schedule) = buttons();
        assert!(!copy.is_sensitive() && !schedule.is_sensitive());
    }
    select_slot(&app, valid);
    clear_selection(&app);
    let (copy, schedule) = buttons();
    assert!(!copy.is_sensitive() && !schedule.is_sensitive());
    select_all(&app);
    {
        let mut state = app.state.borrow_mut();
        state.selected = ["missing".to_owned()].into_iter().collect();
    }
    app.updating.set(true);
    render(&app);
    app.updating.set(false);
    let (copy, schedule) = buttons();
    assert!(!copy.is_sensitive() && !schedule.is_sensitive());
    select_all(&app);
    app.widgets.window.set_visible(false);
    app.widgets.window.set_default_size(1240, 650);
    app.widgets.window.present();
    let left_pane = app.widgets.ranked_host.parent().unwrap();
    assert!(wait_until(Duration::from_secs(5), || {
        title_row.orientation() == gtk::Orientation::Horizontal
            && app.widgets.summary_host.parent().as_ref() == Some(&left_pane)
    }));
    assert_eq!(title_row.orientation(), gtk::Orientation::Horizontal);
    let actions = actions();
    assert_eq!(actions.orientation(), gtk::Orientation::Horizontal);
    let (copy, schedule) = buttons();
    assert!(copy.is_sensitive() && schedule.is_sensitive());
    assert_eq!(app.widgets.summary_host.parent().as_ref(), Some(&left_pane));
    assert_eq!(
        app.widgets.summary_host.next_sibling().as_ref(),
        Some(app.widgets.ranked_host.upcast_ref())
    );
    app.widgets.window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn impact_checkboxes_keep_the_full_roster_available() {
    fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut widgets = Vec::new();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.extend(descendants(&widget));
            widgets.push(widget);
        }
        widgets
    }

    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = "America/New_York".into();
    data.roster = [("alice", "Alice", "Design"), ("bob", "Bob", "Engineering")]
        .into_iter()
        .map(|(id, name, squad)| Member {
            id: id.into(),
            name: name.into(),
            squad: squad.into(),
            city: "New York".into(),
            tz: "America/New_York".into(),
            email: None,
            hours: Default::default(),
            is_self: false,
        })
        .collect();
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    let rows = || -> BTreeMap<String, adw::PreferencesRow> {
        descendants(app.widgets.impact_host.upcast_ref())
            .into_iter()
            .filter(|widget| widget.has_css_class("impact-person"))
            .filter_map(|widget| widget.downcast::<adw::PreferencesRow>().ok())
            .map(|row| {
                let name = descendants(row.upcast_ref())
                    .into_iter()
                    .filter(|w| w.has_css_class("person-name"))
                    .filter_map(|w| w.downcast::<gtk::Label>().ok())
                    .next()
                    .unwrap()
                    .text()
                    .to_string();
                (name, row)
            })
            .collect()
    };
    let check = |row: &adw::PreferencesRow| {
        descendants(row.upcast_ref())
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::CheckButton>().ok())
            .next()
            .unwrap()
    };
    let line2 = |row: &adw::PreferencesRow| -> String {
        descendants(row.upcast_ref())
            .into_iter()
            .filter(|w| w.has_css_class("person-line2"))
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .next()
            .unwrap_or_default()
    };

    for mode in ["zone", "squad", "flat"] {
        {
            let mut state = app.state.borrow_mut();
            state.data.prefs.roster_view = mode.into();
            state.date = "2026-03-08".parse().unwrap();
            state.selected_start = Some("2026-03-08T14:00:00Z".parse().unwrap());
            state.selected_slot = None;
            state.selected = ["alice".to_owned()].into_iter().collect();
        }
        refresh(&app);
        assert_eq!(rows().len(), 2);
        assert!(check(&rows()["Alice"]).is_active());
        assert!(!check(&rows()["Bob"]).is_active());
        assert!(line2(&rows()["Bob"]).contains("Sun 10:00"));
        let tz_rows: Vec<_> = descendants(app.widgets.tz_overview_host.upcast_ref())
            .into_iter()
            .filter(|w| w.has_css_class("tz-overview-row"))
            .filter_map(|w| w.downcast::<adw::ActionRow>().ok())
            .collect();
        assert_eq!(tz_rows.len(), 2);
        assert_eq!(tz_rows[0].title(), "Alice");
        assert_eq!(tz_rows[1].title(), "Bob");
        let gap = {
            let state = app.state.borrow();
            assert_eq!(selected_impact_meeting(&state).unwrap().totals.count(), 1);
            state
                .analysis
                .as_ref()
                .unwrap()
                .slots
                .iter()
                .position(|slot| slot.label == "02:00")
                .unwrap()
        };
        select_slot(&app, gap);
        assert_eq!(rows().len(), 2);
        let bob = &rows()["Bob"];
        assert!(!line2(bob).contains("Sun 10:00"));
        check(bob).set_active(true);
        assert!(app.state.borrow().selected.contains("bob"));
        assert!(selected_impact_meeting(&app.state.borrow()).is_none());

        clear_selection(&app);
        assert_eq!(rows().len(), 2);
        assert!(!check(&rows()["Bob"]).is_active());
        check(&rows()["Bob"]).set_active(true);
        let state = app.state.borrow();
        assert!(state.selected.contains("bob"));
        assert_eq!(selected_impact_meeting(&state).unwrap().totals.count(), 1);
    }
    app.state.borrow_mut().storage_error = Some("test: session only".into());
    let buttons = |label: &str| {
        descendants(app.widgets.impact_host.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .filter(|button| button.label().as_deref() == Some(label))
            .collect::<Vec<_>>()
    };
    assert_eq!(buttons("Me").len(), 2);
    buttons("Me")[0].emit_clicked();
    assert!(buttons("Me").is_empty());
    assert_eq!(buttons("Unset Me").len(), 1);
    assert_eq!(
        app.state
            .borrow()
            .data
            .roster
            .iter()
            .filter(|m| m.is_self)
            .count(),
        1
    );
    buttons("Unset Me")[0].emit_clicked();
    assert_eq!(buttons("Me").len(), 2);
    assert!(buttons("Unset Me").is_empty());
    assert!(app.state.borrow().data.roster.iter().all(|m| !m.is_self));
}

#[test]
fn snapshot_uses_reference_relative_status_and_preserves_fold_instants() {
    let now: Timestamp = "2026-11-01T05:00:00Z".parse().unwrap();
    let date: Date = "2026-11-01".parse().unwrap();
    let reference = zone("America/New_York").unwrap();
    let member = Member {
        id: "k".into(),
        name: "Kathmandu".into(),
        squad: "Team".into(),
        city: "Kathmandu".into(),
        tz: "Asia/Kathmandu".into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    };
    let mut data = Data::default();
    data.prefs.reference = "America/New_York".into();
    data.prefs.duration = 30;
    data.roster.push(member);
    let mut analysis = analyze(date, &reference, 30, &data.roster, false, now).unwrap();
    let folds: Vec<usize> = analysis
        .slots
        .iter()
        .enumerate()
        .filter_map(|(i, slot)| slot.label.starts_with("01:00 ").then_some(i))
        .collect();
    assert_eq!(folds.len(), 2);
    analysis.ranked = folds.clone();
    let state = Planner {
        data,
        selected: ["k".to_owned()].into_iter().collect(),
        date,
        reference,
        reference_zones: Vec::new(),
        selected_slot: None,
        selected_start: None,
        date_step_wall_clock: None,
        analysis: Some(analysis),
        analysis_error: None,
        storage_error: None,
        startup_warning: None,
        save_error: None,
        quick: None,
        last_published_minute: i64::MIN,
        last_analyzed_today: date,
        collapsed_impact_groups: BTreeSet::new(),
        current_selection_expanded: true,
        expanded_ranked_windows: BTreeMap::new(),
        expanded_ranked_tz_lists: BTreeSet::new(),
    };
    let snapshot = make_snapshot(&state, now);
    assert!(snapshot.heading.contains("Reference: America/New_York"));
    assert_eq!(snapshot.teammates.len(), 1);
    assert!(snapshot.teammates[0].contains("Kathmandu · 10:45 Sun · Off-Hours"));
    assert!(!snapshot.teammates[0].contains("Offset"));
    assert!(snapshot.meetings[0].title.contains("Start UTC-04:00"));
    assert!(snapshot.meetings[1].title.contains("Start UTC-05:00"));
    assert_ne!(snapshot.meetings[0].start, snapshot.meetings[1].start);
    for (index, utc_start, utc_end) in [
        (folds[0], "05:00 UTC", "05:30 UTC"),
        (folds[1], "06:00 UTC", "06:30 UTC"),
    ] {
        let meeting = state.analysis.as_ref().unwrap().slots[index]
            .meeting
            .as_ref()
            .unwrap();
        let text = summary(meeting, &state.data.prefs.reference, 30);
        assert!(text.contains(&format!("UTC start: Sun 2026-11-01 {utc_start}")));
        assert!(text.contains(&format!("UTC end: Sun 2026-11-01 {utc_end}")));
    }
    let later: Timestamp = "2026-11-01T06:00:00Z".parse().unwrap();
    assert!(
        make_snapshot(&state, later).teammates[0].contains("Kathmandu · 11:45 Sun · Off-Hours")
    );
}

#[test]
fn snapshot_lists_all_roster_teammates_at_now_with_status_and_no_offset() {
    let now: Timestamp = "2026-11-27T10:00:00Z".parse().unwrap();
    let date: Date = "2026-11-27".parse().unwrap();
    let reference = zone("UTC").unwrap();
    let member = |id: &str, squad: &str, tz: &str| Member {
        id: id.into(),
        name: id.into(),
        squad: squad.into(),
        city: String::new(),
        tz: tz.into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    };
    let mut data = Data::default();
    data.prefs.reference = "UTC".into();
    data.roster = vec![
        member("working", "Alpha", "UTC"),
        member("stretch", "Alpha", "Europe/Athens"),
        member("off", "Alpha", "America/New_York"),
        member("unselected", "Alpha", "UTC"),
        member("broken", "Alpha", "Not/A_Zone"),
        member("beta_off", "Beta", "America/New_York"),
    ];
    data.roster[1].hours.core_start = "13:00".into();
    data.roster[1].hours.core_end = "17:00".into();
    data.roster[1].hours.stretch_start = "11:00".into();
    data.roster[1].hours.stretch_end = "18:00".into();
    let state = Planner {
        data,
        selected: ["working", "stretch", "off", "broken", "beta_off"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        date,
        reference,
        reference_zones: Vec::new(),
        selected_slot: None,
        selected_start: None,
        date_step_wall_clock: None,
        analysis: None,
        analysis_error: None,
        storage_error: None,
        startup_warning: None,
        save_error: None,
        quick: None,
        last_published_minute: i64::MIN,
        last_analyzed_today: date,
        collapsed_impact_groups: BTreeSet::new(),
        current_selection_expanded: true,
        expanded_ranked_windows: BTreeMap::new(),
        expanded_ranked_tz_lists: BTreeSet::new(),
    };
    let snapshot = make_snapshot(&state, now);
    assert_eq!(snapshot.teammates.len(), 6);
    assert!(snapshot.teammates.iter().all(|row| !row.contains("Offset")));
    assert_eq!(snapshot.teammates[0], "beta_off · 05:00 Fri · Off-Hours");
    assert_eq!(snapshot.teammates[1], "off · 05:00 Fri · Off-Hours");
    assert_eq!(snapshot.teammates[2], "unselected · 10:00 Fri · Working");
    assert_eq!(snapshot.teammates[3], "working · 10:00 Fri · Working");
    assert_eq!(snapshot.teammates[4], "stretch · 12:00 Fri · Stretch");
    assert!(snapshot.teammates[5].starts_with("broken · current time unavailable:"));
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn quick_view_shows_selected_teammate_times_and_activates_ranked_rows_without_open_button() {
    fn descendants(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        let mut widgets = Vec::new();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.extend(descendants(&widget));
            widgets.push(widget);
        }
        widgets
    }

    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = "UTC".into();
    data.roster = vec![
        Member {
            id: "alice".into(),
            name: "Alice".into(),
            squad: "Design".into(),
            city: "London".into(),
            tz: "UTC".into(),
            email: None,
            is_self: false,
            hours: Default::default(),
        },
        Member {
            id: "bob".into(),
            name: "Bob".into(),
            squad: "Design".into(),
            city: "Tokyo".into(),
            tz: "Asia/Tokyo".into(),
            email: None,
            is_self: false,
            hours: Default::default(),
        },
    ];
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    {
        let mut state = app.state.borrow_mut();
        state.date = "2026-11-27".parse().unwrap();
        state.selected = ["alice".to_owned()].into_iter().collect();
        state.selected_slot = None;
        state.selected_start = None;
    }
    refresh(&app);
    let second_ranked = app.state.borrow().analysis.as_ref().unwrap().ranked[1];
    let expected_title = make_snapshot(&app.state.borrow(), Timestamp::now()).meetings[1]
        .title
        .clone();
    show_quick_view(&app);
    show_quick_view(&app);
    settle_layout();
    let quick_windows: Vec<_> = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|item| item.downcast::<gtk::Window>().ok())
        .filter(|win| win.title().as_deref() == Some("EasyTZ Quick View") && win.is_visible())
        .collect();
    assert_eq!(quick_windows.len(), 1);
    let quick = quick_windows.into_iter().next().unwrap();
    let all = descendants(quick.upcast_ref());
    let qv_rows: Vec<_> = all
        .iter()
        .filter(|widget| widget.has_css_class("quick-view-teammate"))
        .filter_map(|widget| widget.downcast_ref::<adw::ActionRow>())
        .collect();
    assert_eq!(qv_rows.len(), 1);
    assert_eq!(qv_rows[0].title(), "Alice");
    assert!(!all.iter().any(|widget| {
        widget
            .downcast_ref::<gtk::Button>()
            .is_some_and(|button| button.label().as_deref() == Some("Open"))
    }));
    let ranked_row = all
        .iter()
        .filter_map(|widget| widget.downcast_ref::<adw::ActionRow>())
        .find(|row| row.title().as_str() == expected_title)
        .unwrap();
    assert!(ranked_row.title().starts_with("#2 · "));
    assert!(ranked_row.subtitle().is_none_or(|text| text.is_empty()));
    assert!(ranked_row.is_activatable());
    adw::prelude::ActionRowExt::activate(ranked_row);
    settle_layout();
    assert_eq!(app.state.borrow().selected_slot, Some(second_ranked));
    assert!(!quick.is_visible());
    app.widgets.window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn planner_date_arrows_preserve_selection_and_respect_today() {
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = "America/New_York".into();
    data.roster.push(Member {
        id: "alice".into(),
        name: "Alice".into(),
        squad: "Design".into(),
        city: "New York".into(),
        tz: "America/New_York".into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    });
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    {
        let mut state = app.state.borrow_mut();
        state.date = "2026-03-07".parse().unwrap();
        state.selected_slot = None;
        state.selected_start = Some("2026-03-07T07:30:00Z".parse().unwrap());
        state.date_step_wall_clock = None;
    }
    refresh(&app);
    assert!(app.widgets.date_next.is_sensitive());
    app.widgets.date_next.emit_clicked();
    {
        let state = app.state.borrow();
        assert_eq!(state.date, "2026-03-08".parse().unwrap());
        assert_eq!(state.selected_slot, None);
        assert_eq!(state.selected_start, None);
        assert_eq!(
            state.date_step_wall_clock,
            Some("2026-03-08T02:30:00".parse().unwrap())
        );
    }
    app.widgets.date_next.emit_clicked();
    {
        let state = app.state.borrow();
        assert_eq!(state.date, "2026-03-09".parse().unwrap());
        assert_eq!(
            state.selected_start,
            Some("2026-03-09T06:30:00Z".parse().unwrap())
        );
        assert!(state.selected_slot.is_some());
    }

    let reference = app.state.borrow().reference.clone();
    let today = reference.to_datetime(Timestamp::now()).date();
    let start = today
        .at(10, 30, 0, 0)
        .to_zoned(reference.clone())
        .unwrap()
        .timestamp();
    {
        let mut state = app.state.borrow_mut();
        state.date = today;
        state.selected_slot = None;
        state.selected_start = Some(start);
        state.date_step_wall_clock = None;
    }
    refresh(&app);
    assert!(!app.widgets.date_previous.is_sensitive());
    assert!(app.widgets.date_next.is_sensitive());
    app.widgets.date_next.emit_clicked();
    assert_eq!(app.state.borrow().date, today.tomorrow().unwrap());
    assert!(app.widgets.date_previous.is_sensitive());
    assert_eq!(
        reference.to_datetime(app.state.borrow().selected_start.unwrap()),
        today.tomorrow().unwrap().at(10, 30, 0, 0)
    );
    app.widgets.date_previous.emit_clicked();
    assert_eq!(app.state.borrow().date, today);
    assert!(!app.widgets.date_previous.is_sensitive());

    {
        let mut state = app.state.borrow_mut();
        state.date = today.yesterday().unwrap();
        state.selected_slot = None;
        state.selected_start = None;
        state.date_step_wall_clock = None;
    }
    refresh(&app);
    assert!(!app.widgets.date_previous.is_sensitive());
    assert!(app.widgets.date_next.is_sensitive());
    app.widgets.date_next.emit_clicked();
    assert_eq!(app.state.borrow().date, today);
    assert!(app.widgets.date_previous.tooltip_text().is_some());
    assert!(app.widgets.date_next.tooltip_text().is_some());
    app.widgets.window.close();
}

fn settle_layout() {
    let context = glib::MainContext::default();
    let until = std::time::Instant::now() + Duration::from_millis(250);
    while std::time::Instant::now() < until {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let context = glib::MainContext::default();
    let until = std::time::Instant::now() + timeout;
    loop {
        while context.iteration(false) {}
        if predicate() {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn planner_gtk_smoke() {
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = "America/Argentina/ComodRivadavia".into();
    data.prefs.roster_view = "flat".into();
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    let widgets = &app.widgets;
    widgets.window.set_default_size(MIN_WINDOW_WIDTH, 600);
    refresh(&app);
    widgets.window.present();
    settle_layout();
    assert_eq!(widgets.workspace.orientation(), gtk::Orientation::Vertical);
    assert!(widgets.window.has_css_class("theme-slate"));
    assert!(widgets.empty_host.is_visible());
    assert!(!widgets.timeline.is_sensitive());
    assert!(!widgets.selection_actions.is_sensitive());
    let controls = widgets.timeline.ancestor(gtk::Grid::static_type()).unwrap();
    let participants = controls.next_sibling().unwrap();
    assert!(participants.has_css_class("participants-panel"));
    assert_eq!(
        participants.next_sibling().unwrap().next_sibling(),
        Some(widgets.heatmap.widget().clone().upcast())
    );

    app.state.borrow_mut().data.roster.push(Member {
        id: "teammate".into(),
        name: "A very long teammate name ".repeat(10),
        squad: "LongSquadName".repeat(16),
        city: "A very long city name ".repeat(12),
        tz: "America/Argentina/ComodRivadavia".into(),
        email: None,
        is_self: false,
        hours: Default::default(),
    });
    refresh(&app);
    assert!(!widgets.empty_host.is_visible());
    let select = widgets
        .timeline_actions
        .first_child()
        .and_downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(select.label().as_deref(), Some("Select all"));
    select.emit_clicked();
    settle_layout();
    assert!(widgets.timeline.is_sensitive());
    assert!(widgets.window.width() <= MIN_WINDOW_WIDTH);
    let scrolled = widgets
        .timeline
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let horizontal = scrolled.hadjustment();
    assert!(
        horizontal.upper() <= horizontal.page_size(),
        "planner content overflows horizontally"
    );

    go_to_current_time(&app);
    let model = widgets.timeline.model().unwrap();
    let now = widgets.timeline.selected();
    assert!(now < model.n_items());
    let now_label = widgets
        .timeline
        .selected_item()
        .and_downcast::<gtk::StringObject>()
        .unwrap();
    assert!(now_label.string().starts_with("NOW · "));
    let now_start = app.state.borrow().selected_start.unwrap();
    let other = (now + 1) % model.n_items();
    widgets.timeline.set_selected(other);
    assert_eq!(app.state.borrow().selected_slot, Some(other as usize));
    assert_eq!(widgets.timeline.model().as_ref(), Some(&model));
    widgets.timeline.set_selected(now);
    assert_eq!(widgets.timeline.selected(), now);
    assert_eq!(widgets.timeline.model().as_ref(), Some(&model));
    assert_eq!(app.state.borrow().selected_slot, Some(now as usize));
    assert_eq!(app.state.borrow().selected_start, Some(now_start));
    assert_eq!(widgets.timeline_previous.is_sensitive(), now > 0);
    assert_eq!(
        widgets.timeline_next.is_sensitive(),
        now + 1 < model.n_items()
    );

    assert_eq!(
        widgets.date_label.text(),
        format_meeting_date(app.state.borrow().date)
    );
    let before_date = app.state.borrow().date;
    let past = glib::DateTime::from_utc(2020, 1, 1, 12, 0, 0.0).unwrap();
    widgets.date_calendar.select_day(&past);
    assert_eq!(app.state.borrow().date, before_date);
    let future = before_date.tomorrow().unwrap().tomorrow().unwrap();
    let picked = glib::DateTime::from_utc(
        i32::from(future.year()),
        i32::from(future.month()),
        i32::from(future.day()),
        12,
        0,
        0.0,
    )
    .unwrap();
    widgets.date_calendar.select_day(&picked);
    assert_eq!(widgets.date_label.text(), format_meeting_date(future));
    widgets.timeline_now.emit_clicked();
    assert_eq!(
        widgets.date_label.text(),
        format_meeting_date(app.state.borrow().date)
    );

    app.state.borrow_mut().data.roster[0].tz = "Not/A_Zone".into();
    refresh(&app);
    assert!(widgets.timeline_note.text().contains("Unable to analyze"));
    assert_eq!(widgets.timeline.selected(), gtk::INVALID_LIST_POSITION);
    assert!(!widgets.timeline_previous.is_sensitive());
    assert!(!widgets.timeline_next.is_sensitive());
    assert!(app.state.borrow().selected_slot.is_none());

    widgets.window.set_visible(false);
    widgets.window.set_default_size(1240, 650);
    widgets.window.present();
    assert!(wait_until(Duration::from_secs(5), || {
        widgets.workspace.orientation() == gtk::Orientation::Horizontal
    }));
}

#[test]
fn ranked_participant_helpers_format_and_preview_correctly() {
    let make = |name: &str, tier: Tier, weekend: bool| TimeZoneParticipant {
        id: name.to_owned(),
        name: name.to_owned(),
        display_name: name.to_owned(),
        city: "Not shared".to_owned(),
        squad: "Core".to_owned(),
        tier,
        weekend,
    };
    let mut disambiguated = make("Ada Lovelace", Tier::Core, false);
    disambiguated.display_name = "Ada Lovelace (Core)".to_owned();
    assert_eq!(compact_name(&disambiguated.display_name), "Ada (Core)");
    assert_eq!(
        participant_badge_label(&make("Bob Ray", Tier::Stretch, false)),
        "Bob · Stretch"
    );
    assert_eq!(
        participant_badge_label(&make("Cam", Tier::Off, true)),
        "Cam · Off-Hours · Weekend"
    );
    let three = vec![
        make("Ada", Tier::Core, false),
        make("Bob", Tier::Stretch, false),
        make("Cam", Tier::Off, false),
    ];
    assert_eq!(
        previewed_participants(&three, 3, false)
            .iter()
            .map(|p| p.display_name.as_str())
            .collect::<Vec<_>>(),
        ["Ada", "Bob", "Cam"]
    );
    let five = vec![
        make("Ada", Tier::Core, false),
        make("Bob", Tier::Stretch, false),
        make("Cam", Tier::Off, false),
        make("Dan", Tier::Core, false),
        make("Eli", Tier::Core, false),
    ];
    assert_eq!(previewed_participants(&five, 3, false).len(), 3);
    assert_eq!(previewed_participants(&five, 3, false)[2].id, "Cam");
    assert_eq!(previewed_participants(&five, 3, true).len(), 5);
}

fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(w) = stack.pop() {
        out.push(w.clone());
        let mut children = Vec::new();
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            children.push(c);
        }
        for c in children.into_iter().rev() {
            stack.push(c);
        }
    }
    out
}

#[test]
#[ignore = "requires a graphical GTK session and the full pseudo-locale catalog"]
fn full_pseudo_locale_ui_and_english_fallback() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const LOCALE_DIR: &str = "EASYTZ_TEST_LOCALE_DIR";
    const MODE: &str = "EASYTZ_TEST_FULL_PSEUDO_UI_MODE";
    if let Ok(mode) = std::env::var(MODE) {
        let directory = std::env::var_os(LOCALE_DIR).unwrap();
        crate::i18n::init(Path::new(&directory)).unwrap();
        match mode.as_str() {
            "pseudo" => check_localized_ui(true),
            "fallback" => check_localized_ui(false),
            _ => panic!("unknown locale test mode: {mode}"),
        }
        return;
    }

    let directory = std::env::var_os(LOCALE_DIR)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/i18n"));
    assert!(
        directory.join("zz/LC_MESSAGES/easytz.mo").is_file(),
        "generate the full pseudo catalog with `python3 ubuntu/po/i18n.py pseudo` (without --only)"
    );
    for (mode, directory) in [
        ("pseudo", directory.clone()),
        ("fallback", directory.join("missing")),
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tests::full_pseudo_locale_ui_and_english_fallback",
            ])
            .env(MODE, mode)
            .env(LOCALE_DIR, directory)
            .env("LC_ALL", "en_US.UTF-8")
            .env("LANGUAGE", "zz")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.lines().any(|line| line == "running 1 test")
                && stdout
                    .lines()
                    .any(|line| line.starts_with("test result: ok. 1 passed;")),
            "{mode}: {}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn check_localized_ui(translated: bool) {
    const NAME: &str = "Ada <b>& Bob</b> {name}";
    let expected = |english, pseudo| if translated { pseudo } else { english };
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = "UTC".into();
    data.roster.push(Member {
        id: "ada".into(),
        name: NAME.into(),
        squad: "Design".into(),
        city: String::new(),
        tz: "UTC".into(),
        email: None,
        is_self: true,
        hours: Hours::default(),
    });
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    let window = &app.widgets.window;
    assert_eq!(
        app.widgets.indicator_banner.button_label().as_deref(),
        Some(expected("Quick view", "⟦Qúíćķćķ víéww⟧"))
    );
    let off_hours = expected("Off-Hours", "⟦Ófff-Hóúŕśŕś⟧");
    assert_off_hours_legend(window.upcast_ref(), off_hours);

    window.present();
    let quick_meeting = descendants(window.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| {
            button.label().as_deref() == Some(expected("Quick meeting", "⟦Qúíćķćķ méétínǵnǵ⟧"))
        })
        .expect("Quick meeting button with the expected translation");
    quick_meeting.emit_clicked();
    assert!(wait_until(Duration::from_secs(5), || window
        .visible_dialog()
        .is_some()));
    let dialog = window.visible_dialog().unwrap();
    assert_eq!(
        dialog.title(),
        expected("Quick Meeting", "⟦Qúíćķćķ Méétínǵnǵ⟧")
    );
    let content = dialog.child().unwrap();
    assert_off_hours_legend(&content, off_hours);
    let widgets = descendants(&content);
    let heading = expected("Participants (1)", "⟦Páŕtíćípántśntś (1)⟧");
    assert!(
        widgets.iter().any(|widget| widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == heading)),
        "missing heading {heading}"
    );

    let participant = widgets
        .iter()
        .filter_map(|widget| widget.downcast_ref::<adw::ActionRow>())
        .find(|row| row.title() == NAME)
        .expect("Quick Meeting participant row");
    assert!(!participant.uses_markup());
    let remove = descendants(participant.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.icon_name().as_deref() == Some("user-trash-symbolic"))
        .expect("remove participant button");
    let remove_tooltip = if translated {
        format!("⟦Ŕémóvévé {NAME}⟧")
    } else {
        format!("Remove {NAME}")
    };
    let markup = remove.tooltip_markup().unwrap();
    let (_, text, _) = gtk::pango::parse_markup(&markup, '\0').unwrap();
    assert_eq!(text, remove_tooltip);
    dialog.force_close();

    {
        let mut state = app.state.borrow_mut();
        state.selected.insert("ada".into());
        state.date = "2026-03-09".parse().unwrap();
        state.selected_start = Some("2026-03-09T09:30:00Z".parse().unwrap());
        state.selected_slot = None;
    }
    refresh(&app);
    let expected_summary = {
        let state = app.state.borrow();
        let meeting = selected_action_meeting(&state).expect("selected meeting to copy");
        summary(
            meeting,
            &state.data.prefs.reference,
            state.data.prefs.duration,
        )
    };
    copy_summary(&app);
    let copied = gtk::gdk::Display::default()
        .unwrap()
        .clipboard()
        .content()
        .expect("copied summary on the clipboard")
        .value(glib::Type::STRING)
        .unwrap()
        .get::<String>()
        .unwrap();
    assert_eq!(copied, expected_summary);
    for english in ["UTC start:", "Overall:", "Working", "Off-Hours", "Design:"] {
        assert!(copied.contains(english), "missing {english:?} in {copied}");
    }
    assert!(
        !copied.contains('⟦'),
        "copied summary was localized: {copied}"
    );

    use easytz_engine::{MemberField, ValidationError};
    assert_eq!(
        crate::i18n::validation_error(&ValidationError::Blank(MemberField::Name)),
        expected(
            "Full name must not be blank",
            "⟦⟦Fúĺĺĺ náméé⟧ múśtt nótt béé bĺánķnķ⟧"
        )
    );
    assert_eq!(
        crate::i18n::validation_error(&ValidationError::SameCoreHours),
        expected(
            "Working start and Working end must differ",
            "⟦⟦Wóŕķínǵnǵ śtáŕtŕt⟧ ándd ⟦Wóŕķínǵnǵ éndd⟧ múśtt dífféŕéŕ⟧",
        )
    );
    assert_eq!(
        crate::i18n::validation_error(&ValidationError::Record {
            index: 1,
            error: Box::new(ValidationError::Blank(MemberField::Name)),
        }),
        expected(
            "Roster record 2: Full name must not be blank",
            "⟦Ŕóśtéŕéŕ ŕéćóŕdŕd 2: ⟦⟦Fúĺĺĺ náméé⟧ múśtt nótt béé bĺánķnķ⟧⟧",
        )
    );
    window.close();
}

fn assert_off_hours_legend(root: &gtk::Widget, expected: &str) {
    let label = descendants(root)
        .into_iter()
        .find(|widget| widget.has_css_class("swatch-off"))
        .and_then(|swatch| swatch.next_sibling())
        .and_downcast::<gtk::Label>()
        .expect("Off-Hours legend label");
    assert_eq!(label.text(), expected);
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn ranked_windows_group_selected_participants_by_timezone_and_preserve_reveal() {
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id("io.github.samkamer.EasyTZ.RankedTzTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.reference = "UTC".into();
    for (id, name, tz) in [
        ("m1", "Ada", "UTC"),
        ("m2", "Bob", "UTC"),
        ("m3", "Cam", "UTC"),
        ("m4", "Dan", "UTC"),
        ("m5", "Eli", "UTC"),
        ("m6", "Fay", "Europe/London"),
        ("m7", "Unselected", "Asia/Tokyo"),
    ] {
        let hours = match id {
            "m1" => Hours {
                core_start: "09:00".into(),
                core_end: "17:00".into(),
                stretch_start: "07:00".into(),
                stretch_end: "20:00".into(),
            },
            "m2" => Hours {
                core_start: "06:00".into(),
                core_end: "07:00".into(),
                stretch_start: "07:00".into(),
                stretch_end: "20:00".into(),
            },
            _ => Hours::default(),
        };
        data.roster.push(Member {
            id: id.into(),
            name: name.into(),
            squad: "Core".into(),
            city: "_".into(),
            tz: tz.into(),
            email: None,
            is_self: false,
            hours,
        });
    }
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    app.state.borrow_mut().selected.remove("m7");
    {
        let mut state = app.state.borrow_mut();
        state.date = "2026-03-09".parse().unwrap();
        state.selected_start = Some("2026-03-09T09:30:00Z".parse().unwrap());
        state.selected_slot = None;
    }
    refresh(&app);

    let ranked_host = app.widgets.ranked_host.upcast_ref::<gtk::Widget>();
    let tz_rows: Vec<gtk::Widget> = descendants(ranked_host)
        .into_iter()
        .filter(|w| w.has_css_class("ranked-tz-row"))
        .collect();
    assert!(!tz_rows.is_empty());
    let text_in = |w: &gtk::Widget| -> String {
        descendants(w)
            .into_iter()
            .filter_map(|c| c.downcast::<gtk::Label>().ok())
            .map(|l| l.text().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let combined: String = tz_rows.iter().map(text_in).collect::<Vec<_>>().join("\n");
    assert!(combined.contains("Europe/London"));
    assert!(combined.contains("UTC"));
    assert!(!combined.contains("Asia/Tokyo"));
    assert!(!combined.contains("Unselected"));
    assert!(combined.contains("Ada · Working"));
    assert!(combined.contains("Bob · Stretch"));
    assert!(combined.contains("Cam · Working"));
    assert!(!combined.contains("Dan · Working"));
    assert!(!combined.contains("Eli · Working"));

    let toggle = descendants(ranked_host)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.has_css_class("ranked-tz-toggle"))
        .unwrap();
    assert_eq!(toggle.label().as_deref(), Some("Show all 5"));
    toggle.grab_focus();
    toggle.emit_clicked();
    assert_eq!(toggle.label().as_deref(), Some("Show fewer"));
    let revealed_text = descendants(ranked_host)
        .into_iter()
        .filter(|w| w.has_css_class("ranked-tz-participants"))
        .flat_map(|w| descendants(&w))
        .filter_map(|w| w.downcast::<gtk::Label>().ok())
        .map(|l| l.text().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(revealed_text.contains("Dan · Working"));
    assert!(revealed_text.contains("Eli · Working"));

    refresh(&app);
    let refreshed_toggle = descendants(ranked_host)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Button>().ok())
        .find(|b| b.has_css_class("ranked-tz-toggle"))
        .unwrap();
    assert_eq!(refreshed_toggle.label().as_deref(), Some("Show fewer"));
}

#[test]
fn left_pane_target_width_is_one_third_clamped_to_bounds() {
    assert_eq!(left_pane_target_width(841), 280);
    assert_eq!(left_pane_target_width(1240), 413);
    assert_eq!(left_pane_target_width(1920), 420);
    assert_eq!(left_pane_target_width(600), 280);
}

#[test]
fn current_selection_title_formats_rank_and_status_tags() {
    assert_eq!(
        current_selection_title("Fri 10:00–11:00", "85%", None, false, false, false),
        "Selected · Fri 10:00–11:00 · 85%"
    );
    assert_eq!(
        current_selection_title("Fri 10:00–11:00", "100%", Some(2), false, false, false),
        "Selected (#2) · Fri 10:00–11:00 · 100%"
    );
    assert_eq!(
        current_selection_title("Fri 10:00–11:00", "75%", None, false, true, false),
        "Selected (Now) · Fri 10:00–11:00 · 75%"
    );
    assert_eq!(
        current_selection_title("Fri 08:00–09:00", "50%", None, false, false, true),
        "Selected (Elapsed) · Fri 08:00–09:00 · 50%"
    );
    assert_eq!(
        current_selection_title("Fri 10:00–11:00", "100%", Some(1), true, false, true),
        "Selected (Historical) · Fri 10:00–11:00 · 100%"
    );
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn current_vs_top_5_handles_ranked_unranked_empty_and_gap_selections() {
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id("io.github.samkamer.EasyTZ.CurrentVsTop5Test")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.reference = "America/New_York".into();
    data.roster.push(Member {
        id: "m1".into(),
        name: "Ada".into(),
        squad: "Core".into(),
        city: "New York".into(),
        tz: "America/New_York".into(),
        email: None,
        is_self: false,
        hours: Hours::default(),
    });
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();

    {
        let mut state = app.state.borrow_mut();
        state.date = "2027-03-09".parse().unwrap();
        state.selected_start = Some("2027-03-09T05:00:00Z".parse().unwrap());
        state.selected_slot = None;
    }
    refresh(&app);

    let ranked_host = app.widgets.ranked_host.upcast_ref::<gtk::Widget>();
    let group = app
        .widgets
        .ranked_host
        .first_child()
        .and_downcast::<adw::PreferencesGroup>()
        .unwrap();
    assert_eq!(group.title(), "Current vs Top 5 Windows");

    let expanders = || -> Vec<adw::ExpanderRow> {
        descendants(ranked_host)
            .into_iter()
            .filter_map(|w| w.downcast::<adw::ExpanderRow>().ok())
            .collect()
    };
    let rows = expanders();
    assert_eq!(rows.len(), 6);
    assert!(rows[0].has_css_class("current-selection-row"));
    assert!(rows[0].is_expanded());
    assert!(rows[0].title().starts_with("Selected"));
    assert!(
        rows[1..]
            .iter()
            .all(|r| !r.has_css_class("ranked-current-match") && !r.is_expanded())
    );

    let second_ranked_slot = app.state.borrow().analysis.as_ref().unwrap().ranked[1];
    select_slot(&app, second_ranked_slot);
    let rows = expanders();
    assert_eq!(rows.len(), 6);
    assert!(rows[0].has_css_class("current-selection-row"));
    assert!(rows[0].is_expanded());
    assert!(rows[0].title().contains("(#2)"));
    assert!(rows[2].has_css_class("ranked-current-match"));
    assert!(rows[2].subtitle().starts_with("Current selection"));
    assert!(!rows[2].is_expanded());

    {
        let mut state = app.state.borrow_mut();
        state.selected_slot = None;
        state.selected_start = None;
    }
    render(&app);
    let current_action = descendants(ranked_host)
        .into_iter()
        .filter(|w| w.has_css_class("current-selection-row"))
        .filter_map(|w| w.downcast::<adw::ActionRow>().ok())
        .next()
        .unwrap();
    assert_eq!(current_action.title(), "No window selected");

    {
        let mut state = app.state.borrow_mut();
        state.date = "2027-03-14".parse().unwrap();
        state.selected_slot = None;
        state.selected_start = None;
    }
    refresh(&app);
    let gap_idx = app
        .state
        .borrow()
        .analysis
        .as_ref()
        .unwrap()
        .slots
        .iter()
        .position(|slot| slot.meeting.is_none())
        .unwrap();
    select_slot(&app, gap_idx);
    let gap_action = descendants(ranked_host)
        .into_iter()
        .filter(|w| w.has_css_class("current-selection-row"))
        .filter_map(|w| w.downcast::<adw::ActionRow>().ok())
        .next()
        .unwrap();
    assert!(gap_action.title().contains("Unavailable"));
    assert!(gap_action.subtitle().unwrap().contains("DST gap"));

    {
        let mut state = app.state.borrow_mut();
        if let Some(analysis) = state.analysis.as_mut() {
            analysis.ranked.clear();
        }
    }
    render(&app);
    assert!(
        descendants(ranked_host)
            .into_iter()
            .filter_map(|w| w.downcast::<adw::ActionRow>().ok())
            .any(|row| row.title() == "No eligible windows")
    );
}

#[test]
fn sort_flat_members_partitions_selected_and_preserves_secondary_sort() {
    let m = |id: &str, name: &str| Member {
        id: id.into(),
        name: name.into(),
        squad: "Core".into(),
        city: "_".into(),
        tz: "UTC".into(),
        email: None,
        is_self: false,
        hours: Hours::default(),
    };
    let p =
        |id: &str, name: &str, tier: Tier, local_minutes: u16, offset_minutes: i32| PersonImpact {
            id: id.into(),
            name: name.into(),
            city: "Not shared".into(),
            tz: "UTC".into(),
            offset_minutes,
            offset_label: "Offset +00:00".into(),
            local_minutes,
            local_range: "Fri 09:00–10:00 Offset +00:00".into(),
            tier,
            weekend: false,
        };
    let a = m("1", "Ada");
    let b = m("2", "Bob");
    let c = m("3", "Cam");
    let d = m("4", "Dan");
    let impacts: BTreeMap<&str, PersonImpact> = [
        ("1", p("1", "Ada", Tier::Off, 600, 0)),
        ("2", p("2", "Bob", Tier::Core, 540, 0)),
        ("3", p("3", "Cam", Tier::Stretch, 480, 0)),
        ("4", p("4", "Dan", Tier::Core, 660, 0)),
    ]
    .into_iter()
    .collect();
    let selected: BTreeSet<&str> = ["1", "4"].into_iter().collect();
    let names = |list: &[&Member]| -> Vec<String> { list.iter().map(|m| m.name.clone()).collect() };

    for (mode, off_expected, on_expected) in [
        (
            "local_time",
            ["Cam", "Bob", "Ada", "Dan"],
            ["Ada", "Dan", "Cam", "Bob"],
        ),
        (
            "tier",
            ["Ada", "Cam", "Bob", "Dan"],
            ["Ada", "Dan", "Cam", "Bob"],
        ),
        (
            "name",
            ["Ada", "Bob", "Cam", "Dan"],
            ["Ada", "Dan", "Bob", "Cam"],
        ),
    ] {
        let mut list = vec![&d, &c, &b, &a];
        sort_flat_members(
            &mut list,
            mode,
            false,
            |member| selected.contains(member.id.as_str()),
            |member| impacts.get(member.id.as_str()),
        );
        assert_eq!(names(&list), off_expected, "mode={mode} off");

        sort_flat_members(
            &mut list,
            mode,
            true,
            |member| selected.contains(member.id.as_str()),
            |member| impacts.get(member.id.as_str()),
        );
        assert_eq!(names(&list), on_expected, "mode={mode} on");
    }

    let mut no_impact = vec![&d, &c, &b, &a];
    sort_flat_members(
        &mut no_impact,
        "local_time",
        true,
        |member| selected.contains(member.id.as_str()),
        |_| None,
    );
    assert_eq!(names(&no_impact), ["Ada", "Dan", "Bob", "Cam"]);
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn selected_first_flat_list_and_by_zone_float_selected_groups() {
    adw::init().unwrap();
    let application = adw::Application::builder()
        .application_id("io.github.samkamer.EasyTZ.SelectedFirstTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.reference = "UTC".into();
    data.prefs.roster_view = "zone".into();
    data.prefs.flat_sort = "name".into();
    data.roster = vec![
        Member {
            id: "ny".into(),
            name: "Ada".into(),
            squad: "Core".into(),
            city: "_".into(),
            tz: "America/New_York".into(),
            email: None,
            is_self: false,
            hours: Hours::default(),
        },
        Member {
            id: "tok".into(),
            name: "Zoe".into(),
            squad: "Core".into(),
            city: "_".into(),
            tz: "Asia/Tokyo".into(),
            email: None,
            is_self: false,
            hours: Hours::default(),
        },
    ];
    let app = App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap();
    {
        let mut state = app.state.borrow_mut();
        state.selected.clear();
        state.selected.insert("tok".into());
    }
    refresh(&app);

    let impact_host = app.widgets.impact_host.upcast_ref::<gtk::Widget>();
    let zone_titles: Vec<String> = descendants(impact_host)
        .into_iter()
        .filter(|w| w.has_css_class("impact-group-row"))
        .filter_map(|w| w.downcast::<adw::ExpanderRow>().ok())
        .map(|r| r.title().to_string())
        .collect();
    assert!(zone_titles[0].starts_with("Asia/Tokyo"));
    assert!(zone_titles[1].starts_with("America/New York"));

    {
        let mut state = app.state.borrow_mut();
        state.data.prefs.roster_view = "flat".into();
    }
    refresh(&app);
    let flat_names = || -> Vec<String> {
        descendants(impact_host)
            .into_iter()
            .filter(|w| w.has_css_class("person-name"))
            .filter_map(|w| w.downcast::<gtk::Label>().ok())
            .map(|l| l.text().to_string())
            .collect()
    };
    assert_eq!(flat_names(), ["Ada", "Zoe"]);

    let toggle = descendants(impact_host)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::CheckButton>().ok())
        .find(|b| b.label().as_deref() == Some("Selected first"))
        .unwrap();
    assert!(!toggle.is_active());
    toggle.set_active(true);
    assert_eq!(flat_names(), ["Zoe", "Ada"]);
    assert!(app.state.borrow().data.prefs.flat_selected_first);
}

const QUICK_MEETING_WIDTHS: [i32; 4] = [MIN_WINDOW_WIDTH, 480, 640, 1240];

fn layout_test_app(
    direction: gtk::TextDirection,
    application_id: &str,
    tz: &str,
) -> std::rc::Rc<App> {
    adw::init().unwrap();
    gtk::Widget::set_default_direction(direction);
    let application = adw::Application::builder()
        .application_id(application_id)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(gio::Cancellable::NONE).unwrap();
    let mut data = Data::default();
    data.prefs.indicator = false;
    data.prefs.reference = tz.into();
    data.roster.push(Member {
        id: "ada".into(),
        name: "Ada Lovelace".into(),
        squad: "Engineering".into(),
        city: "London".into(),
        tz: tz.into(),
        email: None,
        is_self: true,
        hours: Hours::default(),
    });
    App::with_data(
        application,
        Ok(Loaded {
            data,
            warning: None,
            first_launch: false,
        }),
    )
    .unwrap()
}

fn resize_open_planner(window: &adw::ApplicationWindow, width: i32) -> i32 {
    window.set_default_size(width, 650);
    window.present();
    settle_layout();
    let mut previous = -1;
    let mut stable_since = std::time::Instant::now();
    assert!(
        wait_until(Duration::from_secs(5), || {
            let current = window.width();
            if current == width {
                return true;
            }
            if current != previous {
                previous = current;
                stable_since = std::time::Instant::now();
            }
            current > 0 && stable_since.elapsed() >= Duration::from_millis(500)
        }),
        "planner did not settle after resizing to {width}px, got {}",
        window.width()
    );
    settle_layout();
    assert!(window.width() > 0 && window.width() <= width);
    window.width()
}

fn resize_planner(window: &adw::ApplicationWindow, width: i32) -> i32 {
    window.set_visible(false);
    resize_open_planner(window, width)
}

struct QuickMeetingRows {
    date: gtk::Box,
    time: gtk::Box,
    actions: gtk::Box,
    participants: gtk::Box,
}

fn quick_meeting_rows(dialog: &adw::Dialog) -> QuickMeetingRows {
    fn child(container: &gtk::Box, index: i32) -> gtk::Box {
        let mut child = container.first_child();
        for _ in 0..index {
            child = child.and_then(|widget| widget.next_sibling());
        }
        child.and_downcast::<gtk::Box>().unwrap()
    }

    let body = descendants(dialog.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Box>().ok())
        .find(|container| {
            container
                .parent()
                .is_some_and(|parent| parent.type_().name() == "GtkViewport")
        })
        .unwrap();
    let controls = child(&body, 1);
    let participants = child(&body, 2);
    let add_column = child(&participants, 0);
    QuickMeetingRows {
        date: child(&controls, 0),
        time: child(&controls, 1),
        actions: child(&add_column, 3),
        participants,
    }
}

fn assert_quick_meeting_orientations(dialog: &adw::Dialog) {
    let content = dialog.child().unwrap();
    let rows = quick_meeting_rows(dialog);
    let controls = if content.width() >= 520 {
        gtk::Orientation::Horizontal
    } else {
        gtk::Orientation::Vertical
    };
    let participants = if content.width() >= 640 {
        gtk::Orientation::Horizontal
    } else {
        gtk::Orientation::Vertical
    };
    let expected = [
        (&rows.date, controls),
        (&rows.time, controls),
        (&rows.actions, controls),
        (&rows.participants, participants),
    ];
    assert!(
        wait_until(Duration::from_secs(5), || {
            expected
                .iter()
                .all(|(row, orientation)| row.orientation() == *orientation)
        }),
        "row orientations did not match sheet width {}: date={:?} time={:?} actions={:?} participants={:?}",
        content.width(),
        rows.date.orientation(),
        rows.time.orientation(),
        rows.actions.orientation(),
        rows.participants.orientation()
    );
}

fn assert_quick_meeting_fits(
    window: &adw::ApplicationWindow,
    dialog: &adw::Dialog,
    direction: gtk::TextDirection,
    width: i32,
) {
    let content = dialog.child().unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            dialog.is_mapped()
                && content.width() > 0
                && dialog.width() <= window.width()
                && content.width() <= dialog.width()
                && content.width() <= window.width()
        }),
        "Quick Meeting at {width}px used dialog width {} in window width {}",
        dialog.width(),
        window.width()
    );
    settle_layout();
    assert_eq!(window.width(), width);
    let dialog_bounds = dialog.compute_bounds(window).unwrap();
    assert!(
        dialog_bounds.x() >= -1.0
            && dialog_bounds.x() + dialog_bounds.width() <= window.width() as f32 + 1.0,
        "Quick Meeting at x={} width={} exceeds {width}px window",
        dialog_bounds.x(),
        dialog_bounds.width()
    );
    let (content_minimum, ..) = content.measure(gtk::Orientation::Horizontal, -1);
    assert!(
        content_minimum <= content.width(),
        "Quick Meeting at {width}px needs {content_minimum}px but has {}px",
        content.width()
    );
    let content_bounds = content.compute_bounds(window).unwrap();
    assert!(
        content_bounds.x() >= -1.0
            && content_bounds.x() + content_bounds.width() <= window.width() as f32 + 1.0,
        "Quick Meeting sheet at x={} width={} overflows window width={} at {width}px",
        content_bounds.x(),
        content_bounds.width(),
        window.width()
    );
    let sheet_bounds = content
        .compute_bounds(dialog.upcast_ref::<gtk::Widget>())
        .unwrap();
    assert!(
        sheet_bounds.x() >= -1.0
            && sheet_bounds.x() + sheet_bounds.width() <= dialog.width() as f32 + 1.0,
        "Quick Meeting sheet at x={} width={} overflows dialog width={} at {width}px",
        sheet_bounds.x(),
        sheet_bounds.width(),
        dialog.width()
    );
    assert_quick_meeting_orientations(dialog);
    let mut checked = 0;
    for widget in descendants(&content) {
        if !widget.is_visible() || widget.width() == 0 {
            continue;
        }
        assert_eq!(
            widget.direction(),
            direction,
            "{} did not inherit {direction:?} at {width}px",
            widget.type_().name()
        );
        let Some(parent) = widget
            .parent()
            .filter(|_| widget != content)
            .filter(|parent| parent.type_().name() != "GtkGizmo")
        else {
            continue;
        };
        let bounds = widget.compute_bounds(&parent).unwrap();
        assert!(
            bounds.x() >= -1.0 && bounds.x() + bounds.width() <= parent.width() as f32 + 1.0,
            "{} {:?} at x={} width={} overflows {} width={} at {width}px {direction:?}",
            widget.type_().name(),
            widget
                .downcast_ref::<gtk::Label>()
                .map(|label| label.text().to_string()),
            bounds.x(),
            bounds.width(),
            parent.type_().name(),
            parent.width()
        );
        checked += 1;
    }
    assert!(
        checked > 50,
        "only {checked} Quick Meeting widgets were checked"
    );
}

fn close_quick_meeting(window: &adw::ApplicationWindow, dialog: &adw::Dialog) {
    dialog.force_close();
    assert!(wait_until(Duration::from_secs(5), || window
        .visible_dialog()
        .is_none()));
}

fn quick_meeting_dropdown(dialog: &adw::Dialog, title: &str) -> gtk::DropDown {
    descendants(dialog.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Label>().ok())
        .find(|label| label.text() == title)
        .unwrap()
        .parent()
        .and_downcast::<gtk::Box>()
        .unwrap()
        .last_child()
        .and_downcast::<gtk::DropDown>()
        .unwrap()
}

fn assert_folded_times_visible(dialog: &adw::Dialog, width: i32) -> gtk::Button {
    let widgets = descendants(dialog.upcast_ref());
    let folds: Vec<gtk::Label> = widgets
        .iter()
        .filter_map(|widget| widget.downcast_ref::<gtk::Label>())
        .filter(|label| {
            label.is_visible() && label.width() > 0 && label.text().starts_with("UTC-0")
        })
        .cloned()
        .collect();
    assert!(
        folds.len() >= 2,
        "only {} folded times were visible at {width}px",
        folds.len()
    );
    for label in &folds {
        let (minimum_height, ..) = label.measure(gtk::Orientation::Vertical, label.width());
        assert!(
            label.height() >= minimum_height && !label.layout().is_ellipsized(),
            "folded time {} clipped to {}x{}px (needs {minimum_height}px height) at {width}px",
            label.text(),
            label.width(),
            label.height()
        );
    }
    widgets
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| {
            button.is_visible()
                && button
                    .tooltip_text()
                    .is_some_and(|text| text.contains("UTC-04:00"))
        })
        .unwrap()
}

fn quick_meeting_folded_times_fit(direction: gtk::TextDirection, application_id: &str) {
    let app = layout_test_app(direction, application_id, "America/New_York");
    let window = &app.widgets.window;
    let before_fold: Timestamp = "2026-11-01T04:15:00Z".parse().unwrap();
    let roster = app.state.borrow().data.roster.clone();
    let initial_width = resize_planner(window, 1240);
    let dialog =
        crate::quick_meeting::show_at(window, &roster, "America/New_York", false, before_fold);
    assert_quick_meeting_fits(window, &dialog, direction, initial_width);
    let widgets = descendants(dialog.upcast_ref());
    let name = widgets
        .iter()
        .filter_map(|widget| widget.downcast_ref::<adw::EntryRow>())
        .find(|entry| entry.title() == "Name (required)")
        .unwrap();
    name.set_text("Dana");
    widgets
        .iter()
        .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
        .find(|button| button.label().as_deref() == Some("Add person"))
        .unwrap()
        .emit_clicked();
    settle_layout();
    assert!(descendants(dialog.upcast_ref()).iter().any(|widget| {
        widget
            .downcast_ref::<gtk::Label>()
            .is_some_and(|label| label.text() == "Participants (2)")
    }));
    let folded_slot = assert_folded_times_visible(&dialog, initial_width);
    folded_slot.emit_clicked();
    assert!(folded_slot.grab_focus());
    settle_layout();
    let start = quick_meeting_dropdown(&dialog, "Start time");
    let selected = start.selected();
    assert_ne!(selected, 0);
    assert_eq!(dialog.focus(), Some(folded_slot.clone().upcast()));
    for width in [640, 480, MIN_WINDOW_WIDTH, 640, 1240] {
        let actual = resize_open_planner(window, width);
        assert_eq!(window.visible_dialog(), Some(dialog.clone()));
        assert_quick_meeting_fits(window, &dialog, direction, actual);
        assert_folded_times_visible(&dialog, actual);
        assert_eq!(
            start.selected(),
            selected,
            "selection changed at {actual}px"
        );
        assert_eq!(dialog.focus(), Some(folded_slot.clone().upcast()));
        assert!(descendants(dialog.upcast_ref()).iter().any(|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == "Participants (2)")
        }));
        assert!(descendants(dialog.upcast_ref()).iter().any(|widget| {
            widget
                .downcast_ref::<gtk::Label>()
                .is_some_and(|label| label.text() == "Dana")
        }));
    }
    close_quick_meeting(window, &dialog);
    window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn ltr_quick_meeting_fits_compact_widths() {
    let app = layout_test_app(
        gtk::TextDirection::Ltr,
        "io.github.samkamer.EasyTZ.LtrQuickMeetingTest",
        "UTC",
    );
    let window = &app.widgets.window;
    let quick_meeting = descendants(window.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Quick meeting"))
        .unwrap();
    for width in QUICK_MEETING_WIDTHS {
        let actual = resize_planner(window, width);
        quick_meeting.emit_clicked();
        assert!(wait_until(Duration::from_secs(5), || window
            .visible_dialog()
            .is_some()));
        let dialog = window.visible_dialog().unwrap();
        assert_quick_meeting_fits(window, &dialog, gtk::TextDirection::Ltr, actual);
        close_quick_meeting(window, &dialog);
    }
    window.close();
}

#[test]
#[ignore = "requires a graphical GTK session and the full pseudo-locale catalog"]
fn pseudo_quick_meeting_fits_compact_widths() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const LOCALE_DIR: &str = "EASYTZ_TEST_COMPACT_LOCALE_DIR";
    const MODE: &str = "EASYTZ_TEST_COMPACT_PSEUDO_MODE";
    if std::env::var_os(MODE).is_some() {
        let directory = std::env::var_os(LOCALE_DIR).unwrap();
        crate::i18n::init(Path::new(&directory)).unwrap();
        let app = layout_test_app(
            gtk::TextDirection::Ltr,
            "io.github.samkamer.EasyTZ.PseudoQuickMeetingTest",
            "UTC",
        );
        let window = &app.widgets.window;
        for width in QUICK_MEETING_WIDTHS {
            let actual = resize_planner(window, width);
            open_quick_meeting(&app);
            assert!(wait_until(Duration::from_secs(5), || window
                .visible_dialog()
                .is_some()));
            let dialog = window.visible_dialog().unwrap();
            assert_ne!(dialog.title(), "Quick Meeting");
            assert!(dialog.title().starts_with('⟦'));
            assert_quick_meeting_fits(window, &dialog, gtk::TextDirection::Ltr, actual);
            close_quick_meeting(window, &dialog);
        }
        window.close();
        return;
    }

    let directory = std::env::var_os(LOCALE_DIR)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/i18n"));
    assert!(
        directory.join("zz/LC_MESSAGES/easytz.mo").is_file(),
        "generate the full pseudo catalog with `python3 ubuntu/po/i18n.py pseudo` (without --only)"
    );
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::pseudo_quick_meeting_fits_compact_widths",
        ])
        .env(MODE, "1")
        .env(LOCALE_DIR, directory)
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANGUAGE", "zz")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "pseudo compact Quick Meeting: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires a graphical GTK session, msgfmt, and en_US.UTF-8"]
fn french_gtk_workflow() {
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    const LOCALE_DIR: &str = "EASYTZ_TEST_FRENCH_LOCALE_DIR";
    if let Some(directory) = std::env::var_os(LOCALE_DIR) {
        crate::i18n::init(Path::new(&directory)).unwrap();
        check_french_gtk_workflow();
        return;
    }

    struct LocaleDir(PathBuf);
    impl Drop for LocaleDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("easytz-french-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let directory = LocaleDir(directory);
    let messages = directory.0.join("fr/LC_MESSAGES");
    std::fs::create_dir_all(&messages).unwrap();
    let compiled = Command::new("msgfmt")
        .args(["--check", "-o"])
        .arg(messages.join("easytz.mo"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("po/fr.po"))
        .output()
        .expect("run msgfmt to compile ubuntu/po/fr.po");
    assert!(
        compiled.status.success(),
        "msgfmt failed: {}\n{}",
        compiled.status,
        String::from_utf8_lossy(&compiled.stderr)
    );

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::french_gtk_workflow",
            "--color=never",
        ])
        .env(LOCALE_DIR, &directory.0)
        .env("XDG_DATA_HOME", directory.0.join("data"))
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANGUAGE", "fr")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "French GTK workflow: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn check_french_gtk_workflow() {
    use crate::i18n::gettext;

    let french = |english: &str| {
        let translated = gettext(english);
        assert_ne!(
            translated, english,
            "French catalog fell back for {english:?}"
        );
        translated
    };
    let button = |root: &gtk::Widget, label: &str| {
        descendants(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing button {label:?}"))
    };
    let direction = gtk::TextDirection::Ltr;
    let app = layout_test_app(direction, "io.github.samkamer.EasyTZ.FrenchGtkTest", "UTC");
    refresh(&app);
    let window = &app.widgets.window;
    let quick_meeting = button(window.upcast_ref(), "Réunion express");
    let quick_view = quick_meeting
        .next_sibling()
        .and_downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(quick_view.label().as_deref(), Some("Aperçu"));

    for width in QUICK_MEETING_WIDTHS {
        let actual = resize_planner(window, width);
        quick_meeting.emit_clicked();
        assert!(wait_until(Duration::from_secs(5), || window
            .visible_dialog()
            .is_some()));
        let dialog = window.visible_dialog().unwrap();
        assert_eq!(dialog.title(), "Réunion express");
        assert_quick_meeting_fits(window, &dialog, direction, actual);
        close_quick_meeting(window, &dialog);

        if !matches!(width, 480 | 1240) {
            continue;
        }
        let impact = app.widgets.impact_host.upcast_ref();
        let group = descendants(impact)
            .into_iter()
            .filter(|widget| widget.has_css_class("impact-group-row"))
            .find_map(|widget| widget.downcast::<adw::ExpanderRow>().ok())
            .expect("grouped roster expander");
        assert!(group.is_expanded());
        group.set_expanded(false);
        assert!(
            app.state
                .borrow()
                .collapsed_impact_groups
                .contains("squad:Engineering")
        );
        group.set_expanded(true);
        assert!(app.state.borrow().collapsed_impact_groups.is_empty());

        button(impact, &french("Flat List")).emit_clicked();
        let sort = descendants(impact)
            .into_iter()
            .find_map(|widget| widget.downcast::<gtk::DropDown>().ok())
            .expect("flat roster sort menu");
        let options = sort.model().and_downcast::<gtk::StringList>().unwrap();
        let sorted_labels = [
            "Sort: Local time",
            "Sort: Availability tier",
            "Sort: Name (A–Z)",
        ];
        assert_eq!(options.n_items(), sorted_labels.len() as u32);
        for (i, english) in sorted_labels.into_iter().enumerate() {
            assert_eq!(options.string(i as u32).unwrap(), french(english));
        }
        let (index, key) = if sort.selected() == 2 {
            (0, "local_time")
        } else {
            (2, "name")
        };
        sort.set_selected(index);
        assert_eq!(app.state.borrow().data.prefs.flat_sort, key);
        button(impact, &french("By Squad")).emit_clicked();
    }
    button(window.upcast_ref(), &french("Manage roster")).emit_clicked();
    assert!(wait_until(Duration::from_secs(5), || window
        .visible_dialog()
        .is_some_and(|dialog| dialog.is_mapped())));
    let roster = window.visible_dialog().unwrap();
    assert_eq!(roster.title(), french("Roster"));
    let edit = descendants(roster.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.icon_name().as_deref() == Some("document-edit-symbolic"))
        .expect("roster edit button");
    let tooltip = crate::i18n::interpolate(&french("Edit {name}"), &[("name", "Ada Lovelace")]);
    assert_eq!(edit.tooltip_text().as_deref(), Some(tooltip.as_str()));
    roster.force_close();
    window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn arabic_gtk_workflow() {
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    const LOCALE_DIR: &str = "EASYTZ_TEST_ARABIC_LOCALE_DIR";
    if let Some(directory) = std::env::var_os(LOCALE_DIR) {
        crate::i18n::init(Path::new(&directory)).unwrap();
        check_arabic_gtk_workflow();
        return;
    }

    struct LocaleDir(PathBuf);
    impl Drop for LocaleDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("easytz-arabic-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let directory = LocaleDir(directory);
    let messages = directory.0.join("ar/LC_MESSAGES");
    std::fs::create_dir_all(&messages).unwrap();
    let compiled = Command::new("msgfmt")
        .args(["--check", "-o"])
        .arg(messages.join("easytz.mo"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("po/ar.po"))
        .output()
        .expect("run msgfmt to compile ubuntu/po/ar.po");
    assert!(
        compiled.status.success(),
        "msgfmt failed: {}\n{}",
        compiled.status,
        String::from_utf8_lossy(&compiled.stderr)
    );

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::arabic_gtk_workflow",
            "--color=never",
        ])
        .env(LOCALE_DIR, &directory.0)
        .env("XDG_DATA_HOME", directory.0.join("data"))
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANGUAGE", "ar")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "Arabic GTK workflow: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn check_arabic_gtk_workflow() {
    use crate::i18n::gettext;

    let arabic = |english: &str| {
        let translated = gettext(english);
        assert_ne!(
            translated, english,
            "Arabic catalog fell back for {english:?}"
        );
        translated
    };
    let button = |root: &gtk::Widget, label: &str| {
        descendants(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing button {label:?}"))
    };
    let direction = gtk::TextDirection::Rtl;
    let app = layout_test_app(direction, "io.github.samkamer.EasyTZ.ArabicGtkTest", "UTC");
    refresh(&app);
    let window = &app.widgets.window;
    // Verify RTL direction is set
    assert_eq!(
        window.direction(),
        gtk::TextDirection::Rtl,
        "Arabic window did not inherit RTL direction"
    );

    for width in QUICK_MEETING_WIDTHS {
        let actual = resize_planner(window, width);
        let quick_meeting_button = descendants(window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref().map(|l| l.starts_with("اجتماع") || l.starts_with("Quick meeting")).unwrap_or(false));

        if let Some(quick_meeting) = quick_meeting_button {
            quick_meeting.emit_clicked();
            assert!(wait_until(Duration::from_secs(5), || window
                .visible_dialog()
                .is_some()));
            let dialog = window.visible_dialog().unwrap();
            assert_quick_meeting_fits(window, &dialog, direction, actual);
            close_quick_meeting(window, &dialog);
        }
    }
    window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn hebrew_gtk_workflow() {
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    const LOCALE_DIR: &str = "EASYTZ_TEST_HEBREW_LOCALE_DIR";
    if let Some(directory) = std::env::var_os(LOCALE_DIR) {
        crate::i18n::init(Path::new(&directory)).unwrap();
        check_hebrew_gtk_workflow();
        return;
    }

    struct LocaleDir(PathBuf);
    impl Drop for LocaleDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("easytz-hebrew-{}-{nonce}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let directory = LocaleDir(directory);
    let messages = directory.0.join("he/LC_MESSAGES");
    std::fs::create_dir_all(&messages).unwrap();
    let compiled = Command::new("msgfmt")
        .args(["--check", "-o"])
        .arg(messages.join("easytz.mo"))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("po/he.po"))
        .output()
        .expect("run msgfmt to compile ubuntu/po/he.po");
    assert!(
        compiled.status.success(),
        "msgfmt failed: {}\n{}",
        compiled.status,
        String::from_utf8_lossy(&compiled.stderr)
    );

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::hebrew_gtk_workflow",
            "--color=never",
        ])
        .env(LOCALE_DIR, &directory.0)
        .env("XDG_DATA_HOME", directory.0.join("data"))
        .env("LC_ALL", "en_US.UTF-8")
        .env("LANGUAGE", "he")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed;")),
        "Hebrew GTK workflow: {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn check_hebrew_gtk_workflow() {
    use crate::i18n::gettext;

    let hebrew = |english: &str| {
        let translated = gettext(english);
        assert_ne!(
            translated, english,
            "Hebrew catalog fell back for {english:?}"
        );
        translated
    };
    let button = |root: &gtk::Widget, label: &str| {
        descendants(root)
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing button {label:?}"))
    };
    let direction = gtk::TextDirection::Rtl;
    let app = layout_test_app(direction, "io.github.samkamer.EasyTZ.HebrewGtkTest", "UTC");
    refresh(&app);
    let window = &app.widgets.window;
    // Verify RTL direction is set
    assert_eq!(
        window.direction(),
        gtk::TextDirection::Rtl,
        "Hebrew window did not inherit RTL direction"
    );

    for width in QUICK_MEETING_WIDTHS {
        let actual = resize_planner(window, width);
        let quick_meeting_button = descendants(window.upcast_ref())
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref().map(|l| l.starts_with("פגישה") || l.starts_with("Quick meeting")).unwrap_or(false));

        if let Some(quick_meeting) = quick_meeting_button {
            quick_meeting.emit_clicked();
            assert!(wait_until(Duration::from_secs(5), || window
                .visible_dialog()
                .is_some()));
            let dialog = window.visible_dialog().unwrap();
            assert_quick_meeting_fits(window, &dialog, direction, actual);
            close_quick_meeting(window, &dialog);
        }
    }
    window.close();
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn ltr_quick_meeting_folded_times_fit_compact_widths() {
    quick_meeting_folded_times_fit(
        gtk::TextDirection::Ltr,
        "io.github.samkamer.EasyTZ.LtrQuickMeetingFoldTest",
    );
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn rtl_quick_meeting_folded_times_fit_compact_widths() {
    quick_meeting_folded_times_fit(
        gtk::TextDirection::Rtl,
        "io.github.samkamer.EasyTZ.RtlQuickMeetingFoldTest",
    );
}

#[test]
#[ignore = "requires a graphical GTK session"]
fn rtl_planner_and_quick_meeting_layout() {
    fn assert_rtl(widget: &gtk::Widget) {
        assert_eq!(
            widget.direction(),
            gtk::TextDirection::Rtl,
            "{} did not inherit RTL direction",
            widget.type_().name()
        );
    }

    fn x(widget: &gtk::Widget, root: &gtk::Widget) -> f32 {
        widget.compute_bounds(root).unwrap().x()
    }

    fn assert_fits_horizontally(widget: &gtk::Widget, root: &gtk::Widget) {
        let bounds = widget.compute_bounds(root).unwrap();
        assert!(bounds.x() >= -1.0);
        assert!(
            bounds.x() + bounds.width() <= root.width() as f32 + 1.0,
            "{} at x={} width={} exceeds {} width={}",
            widget.type_().name(),
            bounds.x(),
            bounds.width(),
            root.type_().name(),
            root.width()
        );
    }

    let app = layout_test_app(
        gtk::TextDirection::Rtl,
        "io.github.samkamer.EasyTZ.RtlWorkflowTest",
        "UTC",
    );
    {
        let mut state = app.state.borrow_mut();
        state.date = "2027-03-09".parse().unwrap();
        state.selected_start = Some("2027-03-09T09:30:00Z".parse().unwrap());
        state.selected_slot = None;
    }
    refresh(&app);
    let window = &app.widgets.window;

    for width in [MIN_WINDOW_WIDTH, 640, 1240] {
        let actual = resize_planner(window, width);
        let expected_orientation = if actual < 1000 {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        assert!(wait_until(Duration::from_secs(5), || {
            app.widgets.workspace.orientation() == expected_orientation
        }));
        assert_eq!(window.width(), actual);
        for widget in [
            app.widgets.workspace.upcast_ref::<gtk::Widget>(),
            app.widgets.date_previous.upcast_ref::<gtk::Widget>(),
            app.widgets.date_next.upcast_ref::<gtk::Widget>(),
            app.widgets.timeline.upcast_ref::<gtk::Widget>(),
            app.widgets.heatmap.widget().upcast_ref::<gtk::Widget>(),
            app.widgets.impact_host.upcast_ref::<gtk::Widget>(),
        ] {
            assert_rtl(widget);
        }
        let previous = x(app.widgets.date_previous.upcast_ref(), window.upcast_ref());
        let next = x(app.widgets.date_next.upcast_ref(), window.upcast_ref());
        assert!(
            previous > next,
            "date navigation was not mirrored at {width}px"
        );
        assert_fits_horizontally(app.widgets.workspace.upcast_ref(), window.upcast_ref());
        let scrolled = app
            .widgets
            .timeline
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
            .unwrap();
        let horizontal = scrolled.hadjustment();
        assert!(horizontal.upper() <= horizontal.page_size());
    }

    let quick_meeting = descendants(window.upcast_ref())
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Quick meeting"))
        .unwrap();
    for width in QUICK_MEETING_WIDTHS {
        let actual = resize_planner(window, width);
        quick_meeting.emit_clicked();
        assert!(wait_until(Duration::from_secs(5), || window
            .visible_dialog()
            .is_some()));
        let dialog = window.visible_dialog().unwrap();
        assert_quick_meeting_fits(window, &dialog, gtk::TextDirection::Rtl, actual);
        let dialog_content = dialog.child().unwrap();
        let widgets = descendants(dialog.upcast_ref());
        let previous = widgets
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
            .find(|button| button.tooltip_text().as_deref() == Some("Previous 4 hours"))
            .unwrap()
            .clone();
        let next = widgets
            .iter()
            .filter_map(|widget| widget.downcast_ref::<gtk::Button>())
            .find(|button| button.tooltip_text().as_deref() == Some("Next 4 hours"))
            .unwrap()
            .clone();
        let participants_row = quick_meeting_rows(&dialog).participants;
        assert_rtl(dialog.upcast_ref());
        assert_rtl(&dialog_content);
        assert_rtl(participants_row.upcast_ref());
        assert_rtl(previous.upcast_ref());
        assert_rtl(next.upcast_ref());
        assert!(
            x(previous.upcast_ref(), dialog.upcast_ref())
                > x(next.upcast_ref(), dialog.upcast_ref()),
            "Quick Meeting navigation was not mirrored at {width}px"
        );
        assert_fits_horizontally(&dialog_content, dialog.upcast_ref());
        assert_fits_horizontally(participants_row.upcast_ref(), &dialog_content);
        close_quick_meeting(window, &dialog);
    }

    window.close();
}
