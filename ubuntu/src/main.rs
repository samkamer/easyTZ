mod calendar;
mod heatmap;
mod quick_meeting;
mod roster_view;
mod storage;
mod theme;
mod tray;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::gdk;
use adw::gio;
use adw::glib;
use adw::prelude::*;
use easytz_engine::{
    Analysis, Member, PersonImpact, Tier, TimeZoneParticipant, analyze, closest_start,
    current_teammate_times, evaluate_slot, hero_time_range, meeting_timezone_groups, offset_text,
    summary, teammate_times_at, utc_label, zone, zone_names,
};
use gtk::pango;
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use roster_view::{RosterChange, SettingsChange, string_expression};
use storage::{Data, Loaded, load, save};

const APP_ID: &str = "io.github.samkamer.EasyTZ";
const OFFSET_TOOLTIP: &str = "Offset is the time difference from the selected reference time zone.";
const MIN_WINDOW_WIDTH: i32 = 360;
const STACKED_WIDTH: f64 = 840.0;
const COMPACT_WIDTH: f64 = 540.0;
const RANKED_TZ_PREVIEW_LIMIT: usize = 3;
const APP_LOGO_SVG: &[u8] = include_bytes!("../io.github.samkamer.EasyTZ.svg");

fn install_stylesheet(app: &Rc<App>) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    let weak = Rc::downgrade(app);
    let reload = {
        let provider = provider.clone();
        move || {
            let Some(app) = weak.upgrade() else {
                return;
            };
            let style = adw::StyleManager::default();
            let theme_name = app.state.borrow().data.prefs.theme.clone();
            let slate = theme::is_slate(&theme_name, style.is_high_contrast());
            if slate {
                app.widgets.window.add_css_class("theme-slate");
            } else {
                app.widgets.window.remove_css_class("theme-slate");
            }
            app.widgets.heatmap.set_slate(slate);
            provider.load_from_string(&theme::stylesheet(
                &theme_name,
                style.is_dark(),
                style.is_high_contrast(),
            ));
        }
    };
    *app.reload_css.borrow_mut() = Some(Rc::new(reload.clone()));
    reload();
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let style = adw::StyleManager::default();
    style.connect_dark_notify({
        let reload = reload.clone();
        move |_| reload()
    });
    style.connect_high_contrast_notify(move |_| reload());
}

thread_local! {
    static INSTANCE: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

struct Planner {
    data: Data,
    selected: BTreeSet<String>,
    date: Date,
    reference: TimeZone,
    reference_zones: Vec<String>,
    selected_slot: Option<usize>,
    selected_start: Option<Timestamp>,
    date_step_wall_clock: Option<DateTime>,
    analysis: Option<Analysis>,
    analysis_error: Option<String>,
    storage_error: Option<String>,
    startup_warning: Option<String>,
    save_error: Option<String>,
    quick: Option<tray::QuickView>,
    last_published_minute: i64,
    last_analyzed_today: Date,
    collapsed_impact_groups: BTreeSet<String>,
    current_selection_expanded: bool,
    expanded_ranked_windows: BTreeMap<Timestamp, bool>,
    expanded_ranked_tz_lists: BTreeSet<(Timestamp, String)>,
}

struct Widgets {
    brand_subtitle: gtk::Label,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    banner: adw::Banner,
    indicator_banner: adw::Banner,
    empty_host: gtk::Box,
    squad_flow: gtk::FlowBox,
    selection_label: gtk::Label,
    selection_actions: gtk::Box,
    date_label: gtk::Label,
    date_previous: gtk::Button,
    date_next: gtk::Button,
    calendar_button: gtk::MenuButton,
    date_calendar: gtk::Calendar,
    date_popover: gtk::Popover,
    reference_dropdown: gtk::DropDown,
    duration: gtk::DropDown,
    heatmap: heatmap::Heatmap,
    timeline: gtk::DropDown,
    timeline_previous: gtk::Button,
    timeline_next: gtk::Button,
    timeline_now: gtk::Button,
    timeline_note: gtk::Label,
    timeline_actions: gtk::Box,
    workspace: gtk::Box,
    ranked_host: gtk::Box,
    tz_overview_host: gtk::Box,
    summary_host: gtk::Box,
    impact_host: gtk::Box,
}

struct App {
    application: adw::Application,
    state: RefCell<Planner>,
    widgets: Widgets,
    updating: Cell<bool>,
    background_hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    roster_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    settings_dialog: RefCell<Option<glib::WeakRef<adw::PreferencesDialog>>>,
    quick_window: RefCell<Option<glib::WeakRef<adw::Window>>>,
    quick_view_refresh: RefCell<Option<Rc<dyn Fn()>>>,
    quick_meeting_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    calendar_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    squad_checks: RefCell<BTreeMap<String, gtk::CheckButton>>,
    focus_impact_id: RefCell<Option<String>>,
    focus_selected_first: Cell<bool>,
    reload_css: RefCell<Option<Rc<dyn Fn()>>>,
}

fn main() -> glib::ExitCode {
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
                eprintln!("Unable to start EasyTZ: {error}");
                application.quit();
            }
        }
    });
    application.connect_shutdown(|_| {
        INSTANCE.with(|instance| *instance.borrow_mut() = None);
    });
    application.run()
}

impl App {
    fn new(application: adw::Application) -> Result<(Rc<Self>, bool), String> {
        Self::with_data_and_launch(application, load())
    }

    #[cfg(test)]
    fn with_data(
        application: adw::Application,
        loaded: Result<Loaded, String>,
    ) -> Result<Rc<Self>, String> {
        Self::with_data_and_launch(application, loaded).map(|(app, _)| app)
    }

    fn with_data_and_launch(
        application: adw::Application,
        loaded: Result<Loaded, String>,
    ) -> Result<(Rc<Self>, bool), String> {
        let (data, storage_error, startup_warning, first_launch) = match loaded {
            Ok(Loaded {
                data,
                warning,
                first_launch,
            }) => (data, None, warning, first_launch),
            Err(error) => (Data::default(), Some(error), None, false),
        };
        let reference = zone(&data.prefs.reference)?;
        let reference_zones = zone_list_with(&data.prefs.reference);
        let now = Timestamp::now();
        let initial = closest_start(now, &reference, true);
        let today = reference.to_datetime(now).date();
        let date = initial
            .map(|start| start.to_zoned(reference.clone()).date())
            .unwrap_or(today);
        let selected = initial_selection(&data.roster);
        let indicator_enabled = data.prefs.indicator;
        let zone_refs: Vec<&str> = reference_zones.iter().map(String::as_str).collect();
        let initial_zone_pos = reference_zones
            .iter()
            .position(|z| z == &data.prefs.reference)
            .unwrap_or(0) as u32;
        let reference_dropdown = gtk::DropDown::builder()
            .model(&gtk::StringList::new(&zone_refs))
            .expression(string_expression())
            .selected(initial_zone_pos)
            .enable_search(true)
            .search_match_mode(gtk::StringFilterMatchMode::Substring)
            .hexpand(true)
            .tooltip_text("Reference IANA time zone (searchable)")
            .build();
        compact_dropdown(&reference_dropdown);
        let state = Planner {
            data,
            selected,
            date,
            reference,
            reference_zones,
            selected_slot: None,
            selected_start: initial,
            date_step_wall_clock: None,
            analysis: None,
            analysis_error: None,
            storage_error,
            startup_warning,
            save_error: None,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: today,
            collapsed_impact_groups: BTreeSet::new(),
            current_selection_expanded: true,
            expanded_ranked_windows: BTreeMap::new(),
            expanded_ranked_tz_lists: BTreeSet::new(),
        };

        let window = adw::ApplicationWindow::builder()
            .application(&application)
            .title("EasyTZ")
            .icon_name(APP_ID)
            .default_width(1240)
            .default_height(860)
            .width_request(MIN_WINDOW_WIDTH)
            .height_request(480)
            .build();
        let header = adw::HeaderBar::new();
        header.set_centering_policy(adw::CenteringPolicy::Strict);
        let brand = vertical_box(2);
        brand.set_hexpand(false);
        let brand_title = horizontal_box(6);
        brand_title.set_halign(gtk::Align::Center);
        let logo = match gdk::Texture::from_bytes(&glib::Bytes::from_static(APP_LOGO_SVG)) {
            Ok(texture) => gtk::Image::from_paintable(Some(&texture)),
            Err(_) => gtk::Image::from_icon_name(APP_ID),
        };
        logo.set_pixel_size(22);
        brand_title.append(&logo);
        let title = gtk::Label::new(Some("EasyTZ"));
        title.add_css_class("title");
        brand_title.append(&title);
        brand.append(&brand_title);
        let subtitle = gtk::Label::new(Some("Easy Timezone Sync for Global Teams"));
        subtitle.add_css_class("subtitle");
        subtitle.set_width_chars(1);
        subtitle.set_ellipsize(pango::EllipsizeMode::End);
        subtitle.set_tooltip_text(Some("Easy Timezone Sync for Global Teams"));
        brand.append(&subtitle);
        header.set_title_widget(Some(&brand));

        let quick_meeting_button = gtk::Button::with_label("Quick meeting");
        quick_meeting_button.set_tooltip_text(Some(
            "Plan a one-off meeting in the next 24 hours without changing your roster (Ctrl+M)",
        ));
        let quick_button = gtk::Button::with_label("Quick view");
        quick_button.set_tooltip_text(Some("Current squad times and ranked meeting windows"));
        let settings_button = gtk::Button::from_icon_name("emblem-system-symbolic");
        settings_button.set_tooltip_text(Some("Preferences"));
        settings_button.update_property(&[gtk::accessible::Property::Label("Preferences")]);
        header.pack_end(&settings_button);

        let banner = adw::Banner::new("");
        banner.set_revealed(false);
        let indicator_banner = adw::Banner::new("");
        indicator_banner.set_button_label(Some("Quick view"));
        indicator_banner.set_revealed(false);
        let empty_host = vertical_box(12);
        let squad_flow = gtk::FlowBox::new();
        squad_flow.set_selection_mode(gtk::SelectionMode::None);
        squad_flow.set_min_children_per_line(1);
        squad_flow.set_max_children_per_line(4);
        squad_flow.set_column_spacing(8);
        squad_flow.set_row_spacing(8);
        squad_flow.set_homogeneous(false);
        let selection_label = wrapping_label("");
        selection_label.add_css_class("dim-label");
        let selection_actions = horizontal_box(8);

        let date_label = gtk::Label::builder()
            .label(format_meeting_date(date))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let date_icon = gtk::Image::from_icon_name("x-office-calendar-symbolic");
        let date_button_content = horizontal_box(8);
        date_button_content.append(&date_label);
        date_button_content.append(&date_icon);
        let date_calendar = gtk::Calendar::new();
        let date_popover = gtk::Popover::new();
        date_popover.set_child(Some(&date_calendar));
        let calendar_button = gtk::MenuButton::builder()
            .child(&date_button_content)
            .popover(&date_popover)
            .hexpand(true)
            .tooltip_text("Choose meeting date in the reference time zone")
            .build();
        calendar_button.update_property(&[gtk::accessible::Property::Label("Target meeting date")]);
        let date_previous = gtk::Button::from_icon_name("go-previous-symbolic");
        date_previous.set_tooltip_text(Some(
            "Previous meeting date (unavailable today or earlier in the reference time zone)",
        ));
        date_previous.update_property(&[gtk::accessible::Property::Label("Previous meeting date")]);
        let date_next = gtk::Button::from_icon_name("go-next-symbolic");
        date_next.set_tooltip_text(Some("Next meeting date in the reference time zone"));
        date_next.update_property(&[gtk::accessible::Property::Label("Next meeting date")]);

        let duration = gtk::DropDown::from_strings(&["30 minutes", "60 minutes", "90 minutes"]);
        duration.set_tooltip_text(Some("Elapsed meeting duration"));

        let app_weak_slot: Rc<RefCell<Weak<App>>> = Rc::new(RefCell::new(Weak::new()));
        let heatmap = heatmap::Heatmap::new({
            let app_weak_slot = app_weak_slot.clone();
            move |idx| {
                let weak = app_weak_slot.borrow().clone();
                upgrade(&weak, |app| select_slot(app, idx));
            }
        });
        let timeline = gtk::DropDown::new(None::<gtk::StringList>, None::<gtk::Expression>);
        compact_dropdown(&timeline);
        timeline.update_property(&[gtk::accessible::Property::Label("Half-hour start")]);
        timeline.set_hexpand(true);
        timeline.set_tooltip_text(Some(
            "All nominal half-hour starts, including DST gaps and folds",
        ));
        let timeline_previous = gtk::Button::from_icon_name("go-previous-symbolic");
        timeline_previous.set_tooltip_text(Some("Previous half-hour start (Alt+Left)"));
        timeline_previous
            .update_property(&[gtk::accessible::Property::Label("Previous half-hour start")]);
        let timeline_next = gtk::Button::from_icon_name("go-next-symbolic");
        timeline_next.set_tooltip_text(Some("Next half-hour start (Alt+Right)"));
        timeline_next.update_property(&[gtk::accessible::Property::Label("Next half-hour start")]);
        let timeline_now = gtk::Button::with_label("Now");
        timeline_now.set_tooltip_text(Some("Jump to current half-hour slot (Ctrl+T)"));
        timeline_now.update_property(&[gtk::accessible::Property::Label(
            "Jump to current half-hour slot",
        )]);
        let timeline_note = wrapping_label("");
        timeline_note.add_css_class("dim-label");
        let ranked_host = vertical_box(12);
        let tz_overview_host = vertical_box(12);
        let summary_host = vertical_box(12);
        let impact_host = vertical_box(12);
        let toasts = adw::ToastOverlay::new();

        let widgets = Widgets {
            brand_subtitle: subtitle,
            window,
            toasts,
            banner,
            indicator_banner,
            empty_host,
            squad_flow,
            selection_label,
            selection_actions,
            date_label,
            date_previous,
            date_next,
            calendar_button,
            date_calendar,
            date_popover,
            reference_dropdown,
            duration,
            heatmap,
            timeline,
            timeline_previous,
            timeline_next,
            timeline_now,
            timeline_note,
            timeline_actions: horizontal_box(8),
            workspace: horizontal_box(16),
            ranked_host,
            tz_overview_host,
            summary_host,
            impact_host,
        };
        let app = Rc::new(Self {
            application,
            state: RefCell::new(state),
            widgets,
            updating: Cell::new(false),
            background_hold: RefCell::new(None),
            roster_dialog: RefCell::new(None),
            settings_dialog: RefCell::new(None),
            quick_window: RefCell::new(None),
            quick_view_refresh: RefCell::new(None),
            quick_meeting_dialog: RefCell::new(None),
            calendar_dialog: RefCell::new(None),
            squad_checks: RefCell::new(BTreeMap::new()),
            focus_impact_id: RefCell::new(None),
            focus_selected_first: Cell::new(false),
            reload_css: RefCell::new(None),
        });
        *app_weak_slot.borrow_mut() = Rc::downgrade(&app);
        install_stylesheet(&app);
        app.build_layout(&header, &quick_button, &quick_meeting_button);
        app.connect_controls(&quick_button, &quick_meeting_button, &settings_button);
        apply_theme(&app);
        if indicator_enabled {
            start_indicator(&app);
        }
        Ok((app, first_launch))
    }

    fn build_layout(
        self: &Rc<Self>,
        header: &adw::HeaderBar,
        quick_button: &gtk::Button,
        quick_meeting_button: &gtk::Button,
    ) {
        let content = vertical_box(14);
        content.set_margin_top(12);
        content.set_margin_bottom(24);
        content.set_margin_start(16);
        content.set_margin_end(16);

        content.append(&self.widgets.banner);
        content.append(&self.widgets.indicator_banner);
        content.append(&self.widgets.empty_host);

        let top_card = vertical_box(12);
        top_card.add_css_class("card");
        top_card.add_css_class("planner-card");

        let top_header = horizontal_box(12);
        top_header.set_valign(gtk::Align::Center);
        let top_title = wrapping_label("Meeting Pain Scale Across Timezones");
        top_title.set_hexpand(true);
        top_title.add_css_class("title-4");
        top_header.append(&top_title);
        let top_actions = horizontal_box(8);
        top_actions.set_valign(gtk::Align::Center);
        quick_meeting_button.set_can_shrink(true);
        quick_button.set_can_shrink(true);
        top_actions.append(quick_meeting_button);
        top_actions.append(quick_button);
        top_header.append(&top_actions);
        top_card.append(&top_header);

        let controls = gtk::Grid::new();
        controls.set_column_homogeneous(true);
        controls.set_column_spacing(14);
        controls.set_row_spacing(6);
        controls.set_hexpand(true);

        let date_controls = horizontal_box(4);
        date_controls.append(&self.widgets.date_previous);
        date_controls.append(&self.widgets.calendar_button);
        date_controls.append(&self.widgets.date_next);
        let date_control = control_box_labeled(
            "Target meeting date",
            &date_controls,
            &self.widgets.calendar_button,
        );
        let duration_control = control_box("Meeting duration", &self.widgets.duration);

        let timeline_controls = horizontal_box(4);
        timeline_controls.append(&self.widgets.timeline_previous);
        timeline_controls.append(&self.widgets.timeline);
        timeline_controls.append(&self.widgets.timeline_next);
        timeline_controls.append(&self.widgets.timeline_now);
        let start_control =
            control_box_labeled("Start time", &timeline_controls, &self.widgets.timeline);
        let reference_control =
            control_box("Reference time zone", &self.widgets.reference_dropdown);
        let control_positions = [
            date_control,
            reference_control,
            duration_control,
            start_control,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, control)| {
            controls.attach(&control, i as i32, 0, 1, 1);
            controls
                .layout_manager()
                .unwrap()
                .layout_child(&control)
                .downcast::<gtk::GridLayoutChild>()
                .unwrap()
        })
        .collect::<Vec<_>>();
        top_card.append(&controls);

        let heatmap_header = horizontal_box(12);
        let heatmap_title = gtk::Label::new(Some("24-hour availability"));
        heatmap_title.add_css_class("heading");
        heatmap_title.set_hexpand(true);
        heatmap_title.set_xalign(0.0);
        heatmap_header.append(&heatmap_title);
        let legend = gtk::FlowBox::new();
        legend.set_selection_mode(gtk::SelectionMode::None);
        legend.set_min_children_per_line(2);
        legend.set_max_children_per_line(4);
        legend.set_column_spacing(10);
        legend.set_row_spacing(4);
        for item in [
            legend_item("swatch-core", "Working"),
            legend_item("swatch-stretch", "Stretch"),
            legend_item("swatch-off", "Off-Hours"),
            legend_item("swatch-gap", "DST gap"),
        ] {
            legend.insert(&item, -1);
            if let Some(child) = legend.last_child() {
                child.set_focusable(false);
            }
        }
        heatmap_header.append(&legend);

        let participants_panel = vertical_box(8);
        participants_panel.add_css_class("participants-panel");
        let participant_header = horizontal_box(8);
        participant_header.set_valign(gtk::Align::Center);
        let participant_title = wrapping_label("Proposed meeting participants");
        participant_title.add_css_class("heading");
        participant_header.append(&participant_title);
        self.widgets.selection_label.set_hexpand(true);
        participant_header.append(&self.widgets.selection_label);
        for (label, callback) in [
            ("All", select_all as fn(&Rc<App>)),
            ("Clear", clear_selection as fn(&Rc<App>)),
            ("Invert", invert_selection as fn(&Rc<App>)),
        ] {
            let button = gtk::Button::with_label(label);
            button.set_can_shrink(true);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| upgrade(&weak, callback));
            self.widgets.selection_actions.append(&button);
        }
        let manage_button = gtk::Button::with_label("Manage roster");
        manage_button.set_can_shrink(true);
        let weak = Rc::downgrade(self);
        manage_button.connect_clicked(move |_| upgrade(&weak, open_roster));
        let participant_buttons = horizontal_box(8);
        participant_buttons.append(&self.widgets.selection_actions);
        participant_buttons.append(&manage_button);
        participant_header.append(&participant_buttons);
        participants_panel.append(&participant_header);
        participants_panel.append(&self.widgets.squad_flow);
        top_card.append(&participants_panel);
        top_card.append(&heatmap_header);
        top_card.append(self.widgets.heatmap.widget());
        top_card.append(&self.widgets.timeline_note);
        top_card.append(&self.widgets.timeline_actions);
        content.append(&top_card);

        let workspace = &self.widgets.workspace;
        workspace.set_hexpand(true);
        let left_pane = vertical_box(16);
        left_pane.set_hexpand(true);
        left_pane.append(&self.widgets.summary_host);
        left_pane.append(&self.widgets.ranked_host);
        left_pane.append(&self.widgets.tz_overview_host);
        let initial_left_width = left_pane_target_width(1240);
        let left_clamp = adw::Clamp::builder()
            .maximum_size(initial_left_width)
            .tightening_threshold(initial_left_width)
            .width_request(initial_left_width)
            .hexpand(false)
            .child(&left_pane)
            .build();
        let right_pane = vertical_box(16);
        right_pane.set_hexpand(true);
        right_pane.append(&self.widgets.impact_host);
        workspace.append(&left_clamp);
        workspace.append(&right_pane);
        content.append(workspace);

        let left_clamp_for_surface = left_clamp.clone();
        let ws_for_surface = workspace.clone();
        self.widgets.window.connect_realize(move |win| {
            if let Some(surface) = win.surface() {
                let left_clamp = left_clamp_for_surface.clone();
                let ws = ws_for_surface.clone();
                surface.connect_layout(move |_, width, _| {
                    if ws.orientation() == gtk::Orientation::Horizontal && width > 0 {
                        let target = left_pane_target_width(width);
                        if left_clamp.maximum_size() != target {
                            left_clamp.set_maximum_size(target);
                            left_clamp.set_tightening_threshold(target);
                            left_clamp.set_width_request(target);
                        }
                    }
                });
            }
        });

        let left_ref = left_pane.clone();
        let left_clamp_ref = left_clamp.clone();
        let right_ref = right_pane.clone();
        let summary_ref = self.widgets.summary_host.clone();
        let ranked_ref = self.widgets.ranked_host.clone();
        let impact_ref = self.widgets.impact_host.clone();
        workspace.connect_orientation_notify(move |ws| {
            let ws = ws.clone();
            let left = left_ref.clone();
            let left_clamp = left_clamp_ref.clone();
            let right = right_ref.clone();
            let summary = summary_ref.clone();
            let ranked = ranked_ref.clone();
            let impact = impact_ref.clone();
            glib::idle_add_local_once(move || {
                if ws.orientation() == gtk::Orientation::Vertical {
                    left.reorder_child_after(&ranked, None::<&gtk::Widget>);
                    if let Some(parent) = summary.parent().and_downcast::<gtk::Box>() {
                        parent.remove(&summary);
                    }
                    if let Some(parent) = impact.parent().and_downcast::<gtk::Box>() {
                        parent.remove(&impact);
                    }
                    right.append(&summary);
                    right.append(&impact);
                    ws.reorder_child_after(&right, None::<&gtk::Widget>);
                } else {
                    if let Some(parent) = summary.parent().and_downcast::<gtk::Box>() {
                        parent.remove(&summary);
                    }
                    if let Some(parent) = impact.parent().and_downcast::<gtk::Box>() {
                        parent.remove(&impact);
                    }
                    left.append(&summary);
                    left.reorder_child_after(&ranked, Some(&summary));
                    right.append(&impact);
                    ws.reorder_child_after(&left_clamp, None::<&gtk::Widget>);
                }
            });
        });

        for (width, columns) in [(STACKED_WIDTH, 2), (COMPACT_WIDTH, 1)] {
            let breakpoint = max_width_breakpoint(width);
            breakpoint.add_setter(
                header,
                "centering-policy",
                Some(&adw::CenteringPolicy::Loose.to_value()),
            );
            for container in [workspace, &participant_header, &heatmap_header] {
                stack_at(&breakpoint, container);
            }
            breakpoint.add_setter(&left_clamp, "width-request", Some(&(-1).to_value()));
            breakpoint.add_setter(&left_clamp, "maximum-size", Some(&10_000i32.to_value()));
            breakpoint.add_setter(
                &left_clamp,
                "tightening-threshold",
                Some(&10_000i32.to_value()),
            );
            breakpoint.add_setter(&left_clamp, "hexpand", Some(&true.to_value()));
            breakpoint.add_setter(
                &self.widgets.squad_flow,
                "max-children-per-line",
                Some(&2u32.to_value()),
            );
            for (index, position) in control_positions.iter().enumerate() {
                let index = index as i32;
                breakpoint.add_setter(position, "column", Some(&(index % columns).to_value()));
                breakpoint.add_setter(position, "row", Some(&(index / columns).to_value()));
            }
            if columns == 1 {
                stack_at(&breakpoint, &top_header);
                stack_at(&breakpoint, &top_actions);
                stack_at(&breakpoint, &participant_buttons);
                manage_button.set_halign(gtk::Align::Start);
                breakpoint.add_setter(&content, "spacing", Some(&10i32.to_value()));
                breakpoint.add_setter(&content, "margin-start", Some(&8i32.to_value()));
                breakpoint.add_setter(&content, "margin-end", Some(&8i32.to_value()));
                breakpoint.add_setter(&content, "margin-top", Some(&8i32.to_value()));
                breakpoint.add_setter(&top_card, "spacing", Some(&8i32.to_value()));
                breakpoint.add_setter(&controls, "row-spacing", Some(&4i32.to_value()));
                let weak = Rc::downgrade(self);
                breakpoint.connect_apply(move |_| {
                    upgrade(&weak, |app| {
                        app.widgets.heatmap.set_compact(true);
                    });
                });
                let weak = Rc::downgrade(self);
                breakpoint.connect_unapply(move |_| {
                    upgrade(&weak, |app| {
                        app.widgets.heatmap.set_compact(false);
                    });
                });
            }
            self.widgets.window.add_breakpoint(breakpoint);
        }

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_child(Some(&content));
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(header);
        toolbar.set_content(Some(&scrolled));
        self.widgets.toasts.set_child(Some(&toolbar));
        self.widgets.window.set_content(Some(&self.widgets.toasts));
    }

    fn connect_controls(
        self: &Rc<Self>,
        quick_button: &gtk::Button,
        quick_meeting_button: &gtk::Button,
        settings_button: &gtk::Button,
    ) {
        let weak = Rc::downgrade(self);
        settings_button.connect_clicked(move |_| upgrade(&weak, open_settings));
        let weak = Rc::downgrade(self);
        quick_button.connect_clicked(move |_| upgrade(&weak, show_quick_view));
        let weak = Rc::downgrade(self);
        quick_meeting_button.connect_clicked(move |_| upgrade(&weak, open_quick_meeting));

        let weak = Rc::downgrade(self);
        self.widgets.date_calendar.connect_day_selected(move |cal| {
            upgrade(&weak, |app| {
                if app.updating.get() {
                    return;
                }
                let dt = cal.date();
                if let Ok(date) =
                    Date::new(dt.year() as i16, dt.month() as i8, dt.day_of_month() as i8)
                {
                    let today = app
                        .state
                        .borrow()
                        .reference
                        .to_datetime(Timestamp::now())
                        .date();
                    if date < today {
                        app.widgets.date_popover.popdown();
                        refresh(app);
                        toast(
                            app,
                            "Past dates are disabled; choose today or a future date.",
                        );
                        announce(app, "Past dates are disabled");
                        return;
                    }
                    let same_month = {
                        let mut state = app.state.borrow_mut();
                        let same =
                            state.date.year() == date.year() && state.date.month() == date.month();
                        state.date = date;
                        state.selected_slot = None;
                        state.selected_start = None;
                        state.date_step_wall_clock = None;
                        same
                    };
                    if same_month {
                        app.widgets.date_popover.popdown();
                    }
                    refresh(app);
                    announce(app, "Meeting date updated");
                }
            });
        });

        let weak = Rc::downgrade(self);
        self.widgets.date_previous.connect_clicked(move |_| {
            upgrade(&weak, |app| step_date(app, -1));
        });
        let weak = Rc::downgrade(self);
        self.widgets.date_next.connect_clicked(move |_| {
            upgrade(&weak, |app| step_date(app, 1));
        });

        let weak = Rc::downgrade(self);
        self.widgets
            .reference_dropdown
            .connect_selected_notify(move |dropdown| {
                upgrade(&weak, |app| {
                    if app.updating.get() {
                        return;
                    }
                    let Some(name) = dropdown
                        .selected_item()
                        .and_downcast::<gtk::StringObject>()
                        .map(|item| item.string().to_string())
                    else {
                        return;
                    };
                    if name == app.state.borrow().data.prefs.reference {
                        return;
                    }
                    if let Ok(reference) = zone(&name) {
                        {
                            let mut state = app.state.borrow_mut();
                            state.startup_warning = None;
                            state.data.prefs.reference = name;
                            state.reference = reference;
                            state.selected_slot = None;
                            state.date_step_wall_clock = None;
                        }
                        persist(app);
                        refresh(app);
                        announce(app, "Reference time zone updated");
                    }
                });
            });

        let weak = Rc::downgrade(self);
        self.widgets
            .duration
            .connect_selected_notify(move |dropdown| {
                upgrade(&weak, |app| {
                    if app.updating.get() {
                        return;
                    }
                    let duration = match dropdown.selected() {
                        1 => 60,
                        2 => 90,
                        _ => 30,
                    };
                    app.state.borrow_mut().data.prefs.duration = duration;
                    persist(app);
                    refresh(app);
                });
            });
        let weak = Rc::downgrade(self);
        self.widgets
            .timeline
            .connect_selected_notify(move |dropdown| {
                upgrade(&weak, |app| {
                    let selected = dropdown.selected();
                    if selected != gtk::INVALID_LIST_POSITION {
                        select_slot(app, selected as usize);
                    }
                });
            });
        let weak = Rc::downgrade(self);
        self.widgets.timeline_previous.connect_clicked(move |_| {
            upgrade(&weak, |app| step_timeline(app, -1));
        });
        let weak = Rc::downgrade(self);
        self.widgets.timeline_next.connect_clicked(move |_| {
            upgrade(&weak, |app| step_timeline(app, 1));
        });
        let weak = Rc::downgrade(self);
        self.widgets.timeline_now.connect_clicked(move |_| {
            upgrade(&weak, go_to_current_time);
        });
        let weak = Rc::downgrade(self);
        self.widgets.banner.connect_button_clicked(move |_| {
            upgrade(&weak, |app| {
                let (storage_error, save_error) = {
                    let state = app.state.borrow();
                    (state.storage_error.clone(), state.save_error.clone())
                };
                if let Some(error) = storage_error {
                    show_storage_error(app, &error, false);
                } else if let Some(error) = save_error {
                    show_storage_error(app, &error, true);
                } else {
                    app.widgets.reference_dropdown.activate();
                }
            });
        });
        let weak = Rc::downgrade(self);
        self.widgets
            .indicator_banner
            .connect_button_clicked(move |_| {
                upgrade(&weak, show_quick_view);
            });
        let weak = Rc::downgrade(self);
        self.widgets.window.connect_close_request(move |window| {
            if let Some(app) = weak.upgrade() {
                let hide = {
                    let state = app.state.borrow();
                    state.data.prefs.background
                        && state
                            .quick
                            .as_ref()
                            .is_some_and(tray::QuickView::is_available)
                };
                if hide {
                    if app.background_hold.borrow().is_none() {
                        *app.background_hold.borrow_mut() = Some(app.application.hold());
                    }
                    window.set_visible(false);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
    }
}

fn plain_action_row() -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row
}

fn plain_expander_row() -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_use_markup(false);
    row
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

fn left_pane_target_width(total_width: i32) -> i32 {
    (total_width / 3).clamp(280, 420)
}

fn vertical_box(spacing: i32) -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    container.set_hexpand(true);
    container
}

fn horizontal_box(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub(crate) fn max_width_breakpoint(width: f64) -> adw::Breakpoint {
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        width,
        adw::LengthUnit::Sp,
    ))
}

pub(crate) fn stack_at(breakpoint: &adw::Breakpoint, container: &gtk::Box) {
    breakpoint.add_setter(
        container,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
}

pub(crate) fn compact_dropdown(dropdown: &gtk::DropDown) {
    dropdown.set_list_factory(dropdown.factory().as_ref());
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .hexpand(true)
            .build();
        item.set_child(Some(&label));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        if let Some(value) = item.item().and_downcast::<gtk::StringObject>() {
            label.set_text(&value.string());
            label.set_tooltip_text(Some(&value.string()));
        }
    });
    dropdown.set_factory(Some(&factory));
}

pub(crate) fn legend_item(swatch_class: &str, text: &str) -> gtk::Box {
    let item = horizontal_box(5);
    item.set_valign(gtk::Align::Center);
    let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    swatch.add_css_class("legend-swatch");
    swatch.add_css_class(swatch_class);
    swatch.set_valign(gtk::Align::Center);
    let label = gtk::Label::new(Some(text));
    label.add_css_class("caption");
    label.add_css_class("dim-label");
    item.append(&swatch);
    item.append(&label);
    item
}

fn metric_tile(value: &str, label: &str, css_class: Option<&str>) -> gtk::Box {
    let tile = vertical_box(2);
    tile.add_css_class("metric-tile");
    if let Some(class) = css_class {
        tile.add_css_class(class);
    }
    let val = gtk::Label::new(Some(value));
    val.set_xalign(0.0);
    val.add_css_class("title-3");
    let lbl = wrapping_label(label);
    lbl.add_css_class("caption");
    lbl.add_css_class("dim-label");
    tile.append(&val);
    tile.append(&lbl);
    tile
}

pub(crate) fn control_box<W: IsA<gtk::Widget>>(title: &str, widget: &W) -> gtk::Box {
    control_box_labeled(title, widget, widget)
}

pub(crate) fn control_box_labeled<C: IsA<gtk::Widget>, T: IsA<gtk::Widget>>(
    title: &str,
    content: &C,
    target: &T,
) -> gtk::Box {
    let container = vertical_box(5);
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.add_css_class("caption-heading");
    label.set_mnemonic_widget(Some(target));
    target
        .as_ref()
        .update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
    container.append(&label);
    container.append(content);
    container
}

fn wrapping_label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label
}

fn clear_box(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn clear_flow(container: &gtk::FlowBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn upgrade(app: &Weak<App>, callback: impl FnOnce(&Rc<App>)) {
    if let Some(app) = app.upgrade() {
        callback(&app);
    }
}

fn current_app() -> Option<Rc<App>> {
    INSTANCE.with(|instance| instance.borrow().clone())
}

fn initial_selection(roster: &[Member]) -> BTreeSet<String> {
    if let Some(self_member) = roster.iter().find(|member| member.is_self) {
        [self_member.id.clone()].into_iter().collect()
    } else {
        roster.iter().map(|member| member.id.clone()).collect()
    }
}

fn squad_selection(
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

fn selected_members(state: &Planner) -> Vec<Member> {
    state
        .data
        .roster
        .iter()
        .filter(|member| state.selected.contains(&member.id))
        .cloned()
        .collect()
}

fn refresh(app: &Rc<App>) {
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
    render(app);
    app.updating.set(false);
    publish_snapshot(app);
    refresh_quick_view(app);
}

fn update_squad_label(check: &gtk::CheckButton, squad: &str, count: usize, total: usize) {
    let text = format!("{squad} · {count}/{total}");
    check
        .child()
        .and_downcast::<gtk::Label>()
        .unwrap()
        .set_text(&text);
    check.update_property(&[gtk::accessible::Property::Label(&text)]);
}

fn render(app: &Rc<App>) {
    let was_updating = app.updating.replace(true);
    clear_box(&app.widgets.empty_host);
    clear_box(&app.widgets.ranked_host);
    clear_box(&app.widgets.tz_overview_host);
    clear_box(&app.widgets.summary_host);
    clear_box(&app.widgets.impact_host);
    let state = app.state.borrow();

    let zones: BTreeSet<_> = state.data.roster.iter().map(|member| &member.tz).collect();
    let squads: BTreeSet<_> = state
        .data
        .roster
        .iter()
        .map(|member| &member.squad)
        .collect();
    let subtitle = format!(
        "Easy Timezone Sync for Global Teams · {} teammates across {} time zones & {} squads",
        state.data.roster.len(),
        zones.len(),
        squads.len()
    );
    app.widgets.brand_subtitle.set_text(&subtitle);
    app.widgets.brand_subtitle.set_tooltip_text(Some(&subtitle));

    app.widgets
        .date_label
        .set_text(&format_meeting_date(state.date));
    let today = state.reference.to_datetime(Timestamp::now()).date();
    app.widgets
        .date_previous
        .set_sensitive(can_step_date(state.date, -1, today));
    app.widgets
        .date_next
        .set_sensitive(can_step_date(state.date, 1, today));
    if let Ok(dt) = glib::DateTime::from_utc(
        i32::from(state.date.year()),
        i32::from(state.date.month()),
        i32::from(state.date.day()),
        12,
        0,
        0.0,
    ) {
        app.widgets.date_calendar.select_day(&dt);
    }
    if let Some(pos) = state
        .reference_zones
        .iter()
        .position(|z| z == &state.data.prefs.reference)
    {
        app.widgets.reference_dropdown.set_selected(pos as u32);
    }
    app.widgets
        .duration
        .set_selected(match state.data.prefs.duration {
            60 => 1,
            90 => 2,
            _ => 0,
        });
    app.widgets
        .selection_actions
        .set_sensitive(!state.data.roster.is_empty());
    app.widgets
        .squad_flow
        .set_visible(!state.data.roster.is_empty());
    app.widgets
        .empty_host
        .set_visible(state.data.roster.is_empty());
    app.widgets.selection_label.set_text(&format!(
        "{} of {} teammates selected · selected-only scoring",
        state.selected.len(),
        state.data.roster.len()
    ));
    if state.storage_error.is_some() {
        app.widgets
            .banner
            .set_title("Saved data is unavailable. Changes are session-only.");
        app.widgets.banner.set_button_label(Some("Details"));
        app.widgets.banner.set_revealed(true);
    } else if state.save_error.is_some() {
        app.widgets
            .banner
            .set_title("Could not confirm saving. Changes are available in this session.");
        app.widgets.banner.set_button_label(Some("Details"));
        app.widgets.banner.set_revealed(true);
    } else if state.startup_warning.is_some() {
        app.widgets
            .banner
            .set_title("Saved reference zone is unsupported. Using UTC.");
        app.widgets.banner.set_button_label(Some("Choose zone"));
        app.widgets.banner.set_revealed(true);
    } else {
        app.widgets.banner.set_revealed(false);
    }

    if state.data.roster.is_empty() {
        let empty = adw::StatusPage::new();
        empty.add_css_class("compact");
        empty.set_title("Start with your squad");
        empty.set_description(Some(
            "Easy Timezone Sync for Global Teams\n\nAdd or import teammates. A fictional demo roster is available only by explicit opt-in in the Roster dialog.",
        ));
        let welcome = vertical_box(12);
        if let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from_static(APP_LOGO_SVG)) {
            let logo = gtk::Image::from_paintable(Some(&texture));
            logo.set_pixel_size(64);
            welcome.append(&logo);
        }
        let button = gtk::Button::with_label("Open Roster");
        button.set_halign(gtk::Align::Center);
        button.add_css_class("suggested-action");
        let weak = Rc::downgrade(app);
        button.connect_clicked(move |_| upgrade(&weak, open_roster));
        welcome.append(&button);
        empty.set_child(Some(&welcome));
        app.widgets.empty_host.append(&empty);
    }

    let mut squads: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for member in &state.data.roster {
        squads
            .entry(member.squad.clone())
            .or_default()
            .push(member.id.clone());
    }
    let same_squad_keys = {
        let existing = app.squad_checks.borrow();
        existing.len() == squads.len() && existing.keys().eq(squads.keys())
    };
    if same_squad_keys {
        let existing = app.squad_checks.borrow();
        for (squad, ids) in &squads {
            if let Some(check) = existing.get(squad) {
                let count = ids.iter().filter(|id| state.selected.contains(*id)).count();
                update_squad_label(check, squad, count, ids.len());
                let partial = count > 0 && count < ids.len();
                check.set_inconsistent(partial);
                check.set_active(count == ids.len());
            }
        }
    } else {
        clear_flow(&app.widgets.squad_flow);
        let mut new_checks = BTreeMap::new();
        for (squad, ids) in squads {
            let count = ids.iter().filter(|id| state.selected.contains(*id)).count();
            let check = gtk::CheckButton::new();
            let label = gtk::Label::builder()
                .ellipsize(pango::EllipsizeMode::End)
                .xalign(0.0)
                .build();
            check.set_child(Some(&label));
            update_squad_label(&check, &squad, count, ids.len());
            let partial = count > 0 && count < ids.len();
            check.set_inconsistent(partial);
            check.set_active(count == ids.len());
            check.set_tooltip_text(Some(&format!(
                "Select or deselect the {squad} squad. Selecting a squad includes Self; when everyone is selected, choose a squad to focus on it and Self."
            )));
            let weak = Rc::downgrade(app);
            let squad_name = squad.clone();
            check.connect_toggled(move |check| {
                upgrade(&weak, |app| {
                    if app.updating.get() {
                        return;
                    }
                    let mut state = app.state.borrow_mut();
                    state.selected = squad_selection(
                        &state.data.roster,
                        &state.selected,
                        &squad_name,
                        check.is_active(),
                    );
                    drop(state);
                    refresh(app);
                });
            });
            app.widgets.squad_flow.append(&check);
            new_checks.insert(squad, check);
        }
        *app.squad_checks.borrow_mut() = new_checks;
    }

    render_timeline(app, &state);
    render_ranked(app, &state);
    render_tz_overview(app, &state);
    render_summary(app, &state);
    render_impact(app, &state);
    *app.focus_impact_id.borrow_mut() = None;
    app.updating.set(was_updating);
}

fn render_timeline(app: &Rc<App>, state: &Planner) {
    app.widgets
        .heatmap
        .update(state.analysis.as_ref(), state.selected_slot);
    let labels: Vec<String> = state
        .analysis
        .as_ref()
        .map(|analysis| {
            analysis
                .slots
                .iter()
                .map(|slot| {
                    if let Some(meeting) = &slot.meeting {
                        let prefix = if slot.is_now { "NOW · " } else { "" };
                        format!(
                            "{prefix}{} · {}",
                            slot.label,
                            score_text(meeting.totals.score())
                        )
                    } else {
                        format!("{} · unavailable (DST gap)", slot.label)
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let dropdown = &app.widgets.timeline;
    let count = labels.len();
    let model_matches = dropdown
        .model()
        .and_downcast::<gtk::StringList>()
        .is_some_and(|model| {
            model.n_items() as usize == count
                && labels.iter().enumerate().all(|(index, label)| {
                    model.string(index as u32).as_deref() == Some(label.as_str())
                })
        });
    if !model_matches {
        let model = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        dropdown.set_model(Some(&model));
    }
    let selected = state.selected_slot.filter(|&index| index < count);
    let position = selected.map_or(gtk::INVALID_LIST_POSITION, |index| index as u32);
    if dropdown.selected() != position {
        dropdown.set_selected(position);
    }
    dropdown.set_sensitive(count > 0);
    app.widgets.heatmap.widget().set_sensitive(count > 0);
    app.widgets
        .timeline_previous
        .set_sensitive(selected.is_some_and(|index| index > 0));
    app.widgets
        .timeline_next
        .set_sensitive(selected.is_some_and(|index| index + 1 < count));
    clear_box(&app.widgets.timeline_actions);
    if let Some((message, label, action)) = analysis_recovery(state) {
        app.widgets.timeline_note.set_text(&message);
        app.widgets
            .timeline_actions
            .append(&recovery_button(app, label, action));
    } else {
        app.widgets.timeline_note.set_text(&format!(
            "Click or drag across the heatmap, or step through {count} slots. DST gaps are unavailable; repeated fold starts are separate and include offsets."
        ));
    }
    app.widgets
        .timeline_actions
        .set_visible(app.widgets.timeline_actions.first_child().is_some());
}

fn ranked_range_label(
    reference: &TimeZone,
    slot: &easytz_engine::Slot,
    meeting: &easytz_engine::Meeting,
) -> String {
    let (mut range, _) = hero_time_range(reference, meeting.start, meeting.end);
    let start_offset = easytz_engine::offset_text(reference, meeting.start);
    let end_offset = easytz_engine::offset_text(reference, meeting.end);
    if start_offset != end_offset {
        range.push_str(&format!(" ({start_offset} → {end_offset})"));
    } else if slot.label.contains(' ') {
        range.push_str(&format!(" ({start_offset})"));
    }
    range
}

fn current_selection_title(
    range: &str,
    score: &str,
    rank: Option<usize>,
    historical: bool,
    is_now: bool,
    is_past: bool,
) -> String {
    let tag = if historical {
        Some("Historical".to_owned())
    } else if is_now {
        Some("Now".to_owned())
    } else if is_past {
        Some("Elapsed".to_owned())
    } else {
        rank.map(|position| format!("#{position}"))
    };
    match tag {
        Some(tag) => format!("Selected ({tag}) · {range} · {score}"),
        None => format!("Selected · {range} · {score}"),
    }
}

fn render_ranked(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Current vs Top 5 Windows");
    if let Some(analysis) = &state.analysis {
        group.set_description(Some(if analysis.historical {
            "Current selection and historical results · not upcoming recommendations"
        } else {
            "Compare your current selection against the top recommendations."
        }));
        let ranked_top5: Vec<usize> = analysis.ranked.iter().copied().take(5).collect();
        match state.selected_slot.and_then(|slot_index| {
            analysis
                .slots
                .get(slot_index)
                .map(|slot| (slot_index, slot))
        }) {
            Some((slot_index, slot)) => {
                if let Some(meeting) = &slot.meeting {
                    let current_row = plain_expander_row();
                    current_row.add_css_class("current-selection-row");
                    let range = ranked_range_label(&state.reference, slot, meeting);
                    let rank = ranked_top5
                        .iter()
                        .position(|&idx| idx == slot_index)
                        .map(|position| position + 1);
                    let title = current_selection_title(
                        &range,
                        &score_text(meeting.totals.score()),
                        rank,
                        analysis.historical,
                        slot.is_now,
                        slot.is_past,
                    );
                    current_row.set_title(&title);
                    current_row.set_subtitle(&totals_text(&meeting.totals));
                    current_row.set_expanded(state.current_selection_expanded);
                    let weak_expand = Rc::downgrade(app);
                    current_row.connect_expanded_notify(move |expander| {
                        if let Some(app) = weak_expand.upgrade() {
                            if app.updating.get() {
                                return;
                            }
                            app.state.borrow_mut().current_selection_expanded =
                                expander.is_expanded();
                        }
                    });
                    append_ranked_timezone_rows(app, state, meeting, &current_row);
                    group.add(&current_row);
                } else {
                    let row = plain_action_row();
                    row.add_css_class("current-selection-row");
                    row.set_title(&format!("Selected · {} · Unavailable", slot.label));
                    row.set_subtitle(
                        "Unavailable (DST gap) · cannot be scheduled. Choose another start time.",
                    );
                    group.add(&row);
                }
            }
            None => {
                let row = plain_action_row();
                row.add_css_class("current-selection-row");
                row.set_title("No window selected");
                row.set_subtitle(if state.date_step_wall_clock.is_some() {
                    "The previous start time is unavailable in a DST gap. Choose another start time."
                } else {
                    "Choose a start time on the heatmap, timeline, or below."
                });
                group.add(&row);
            }
        }
        if ranked_top5.is_empty() {
            let row = plain_action_row();
            row.set_title("No eligible windows");
            row.set_subtitle(if analysis.historical {
                "This historical date has no rankable starts."
            } else {
                "No upcoming valid starts remain on this date. Try another date or inspect the timeline."
            });
            row.add_suffix(&recovery_button(app, "Choose date", choose_date));
            group.add(&row);
        }
        for (position, slot_index) in ranked_top5.into_iter().enumerate() {
            let Some(slot) = analysis.slots.get(slot_index) else {
                continue;
            };
            let Some(meeting) = &slot.meeting else {
                continue;
            };
            let row = plain_expander_row();
            let range = ranked_range_label(&state.reference, slot, meeting);
            let title = format!(
                "#{} · {range} · {}",
                position + 1,
                score_text(meeting.totals.score())
            );
            let selected = state.selected_slot == Some(slot_index);
            row.set_title(&title);
            row.set_subtitle(&if selected {
                format!("Current selection · {}", totals_text(&meeting.totals))
            } else {
                totals_text(&meeting.totals)
            });
            if selected {
                row.add_css_class("ranked-current-match");
            }
            let expanded = state
                .expanded_ranked_windows
                .get(&meeting.start)
                .copied()
                .unwrap_or(false);
            row.set_expanded(expanded);
            let start_key = meeting.start;
            let weak_expand = Rc::downgrade(app);
            row.connect_expanded_notify(move |expander| {
                if let Some(app) = weak_expand.upgrade() {
                    if app.updating.get() {
                        return;
                    }
                    app.state
                        .borrow_mut()
                        .expanded_ranked_windows
                        .insert(start_key, expander.is_expanded());
                }
            });
            let select = gtk::CheckButton::new();
            select.set_valign(gtk::Align::Center);
            select.set_active(selected);
            select.set_tooltip_text(Some(if selected {
                "Current selection"
            } else {
                "Select meeting window"
            }));
            select.update_property(&[gtk::accessible::Property::Label(&if selected {
                format!("Current selection: {title}")
            } else {
                format!("Select meeting window {title}")
            })]);
            let weak = Rc::downgrade(app);
            select.connect_toggled(move |check| {
                if !selected && check.is_active() {
                    upgrade(&weak, |app| select_slot(app, slot_index));
                } else if selected && !check.is_active() {
                    check.set_active(true);
                }
            });
            row.add_suffix(&select);
            append_ranked_timezone_rows(app, state, meeting, &row);
            group.add(&row);
        }
    } else {
        let row = plain_action_row();
        row.add_css_class("current-selection-row");
        row.set_title("No window selected");
        row.set_subtitle(empty_analysis_text(state));
        group.add(&row);
    }
    app.widgets.ranked_host.append(&group);
}

fn previewed_participants(
    participants: &[TimeZoneParticipant],
    limit: usize,
    revealed: bool,
) -> &[TimeZoneParticipant] {
    if revealed {
        participants
    } else {
        &participants[..participants.len().min(limit)]
    }
}

fn compact_name(display_name: &str) -> String {
    let base = match display_name.rfind(" (") {
        Some(idx) if display_name.ends_with(')') => &display_name[..idx],
        _ => display_name,
    };
    let first = base.split_whitespace().next().unwrap_or(base);
    match display_name.rfind(" (") {
        Some(idx) if display_name.ends_with(')') => format!("{first}{}", &display_name[idx..]),
        _ => first.to_owned(),
    }
}

fn participant_badge_label(participant: &TimeZoneParticipant) -> String {
    let tier = match participant.tier {
        Tier::Core => "Working",
        Tier::Stretch => "Stretch",
        Tier::Off => "Off-Hours",
    };
    let close = if participant.weekend {
        " · Weekend"
    } else {
        ""
    };
    format!(
        "{} · {tier}{close}",
        compact_name(&participant.display_name)
    )
}

fn participant_a11y_label(participant: &TimeZoneParticipant) -> String {
    let tier = match participant.tier {
        Tier::Core => "working",
        Tier::Stretch => "stretch",
        Tier::Off => "off-hours",
    };
    let close = if participant.weekend { ", weekend" } else { "" };
    format!("{}, {tier}{close}", participant.display_name)
}

fn repopulate_participant_flow(
    flow: &gtk::FlowBox,
    participants: &[TimeZoneParticipant],
    limit: usize,
    revealed: bool,
) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
    for participant in previewed_participants(participants, limit, revealed) {
        let pill = gtk::Label::new(Some(&participant_badge_label(participant)));
        pill.set_valign(gtk::Align::Center);
        pill.set_xalign(0.0);
        pill.set_ellipsize(pango::EllipsizeMode::End);
        pill.set_max_width_chars(22);
        pill.add_css_class("participant-pill");
        pill.add_css_class(match participant.tier {
            Tier::Core => "tier-core",
            Tier::Stretch => "tier-stretch",
            Tier::Off => "tier-off",
        });
        if participant.weekend {
            pill.remove_css_class("tier-off");
            pill.add_css_class("tier-wknd");
        }
        pill.update_property(&[gtk::accessible::Property::Label(&participant_a11y_label(
            participant,
        ))]);
        pill.set_tooltip_text(Some(&participant_a11y_label(participant)));
        flow.insert(&pill, -1);
    }
}

fn append_ranked_timezone_rows(
    app: &Rc<App>,
    state: &Planner,
    meeting: &easytz_engine::Meeting,
    expander: &adw::ExpanderRow,
) {
    let groups = meeting_timezone_groups(meeting);
    for group in groups {
        let total = group.participants.len();
        let zone_display = group.tz.replace('_', " ");
        let count_text = if total == 1 {
            "1 person".to_owned()
        } else {
            format!("{total} people")
        };

        let zone_label = wrapping_label(&zone_display);
        zone_label.set_hexpand(true);
        zone_label.set_width_chars(1);
        zone_label.add_css_class("ranked-tz-name");

        let count_label = gtk::Label::new(Some(&count_text));
        count_label.set_valign(gtk::Align::Start);
        count_label.add_css_class("caption");
        count_label.add_css_class("dim-label");

        let header = horizontal_box(8);
        header.append(&zone_label);
        header.append(&count_label);

        let range_label = wrapping_label(&group.local_range);
        range_label.set_width_chars(1);
        range_label.add_css_class("caption");
        range_label.add_css_class("dim-label");
        range_label.add_css_class("numeric");

        let key = (meeting.start, group.tz.clone());
        let revealed = state.expanded_ranked_tz_lists.contains(&key);
        let participants_flow = gtk::FlowBox::new();
        participants_flow.set_halign(gtk::Align::Fill);
        participants_flow.set_selection_mode(gtk::SelectionMode::None);
        participants_flow.set_min_children_per_line(1);
        participants_flow.set_max_children_per_line(2);
        participants_flow.set_column_spacing(4);
        participants_flow.set_row_spacing(4);
        participants_flow.add_css_class("ranked-tz-participants");
        repopulate_participant_flow(
            &participants_flow,
            &group.participants,
            RANKED_TZ_PREVIEW_LIMIT,
            revealed,
        );

        let body = vertical_box(4);
        body.set_margin_top(8);
        body.set_margin_bottom(8);
        body.set_margin_start(12);
        body.set_margin_end(12);
        body.append(&header);
        body.append(&range_label);
        body.append(&participants_flow);

        if total > RANKED_TZ_PREVIEW_LIMIT {
            let toggle = gtk::Button::with_label(&if revealed {
                "Show fewer".to_owned()
            } else {
                format!("Show all {total}")
            });
            toggle.add_css_class("flat");
            toggle.add_css_class("ranked-tz-toggle");
            toggle.set_halign(gtk::Align::Start);
            toggle.set_can_shrink(true);
            let a11y_label = if revealed {
                format!("Show fewer participants in {zone_display}")
            } else {
                format!("Show all {total} participants in {zone_display}")
            };
            toggle.update_property(&[gtk::accessible::Property::Label(&a11y_label)]);
            toggle.update_state(&[gtk::accessible::State::Expanded(Some(revealed))]);
            toggle.update_relation(&[gtk::accessible::Relation::Controls(&[
                participants_flow.upcast_ref()
            ])]);

            let weak = Rc::downgrade(app);
            let participants = group.participants;
            let zone_display_cb = zone_display;
            let participants_flow_cb = participants_flow.clone();
            toggle.connect_clicked(move |button| {
                let Some(app) = weak.upgrade() else {
                    return;
                };
                let next_revealed = {
                    let mut st = app.state.borrow_mut();
                    if st.expanded_ranked_tz_lists.contains(&key) {
                        st.expanded_ranked_tz_lists.remove(&key);
                        false
                    } else {
                        st.expanded_ranked_tz_lists.insert(key.clone());
                        true
                    }
                };
                repopulate_participant_flow(
                    &participants_flow_cb,
                    &participants,
                    RANKED_TZ_PREVIEW_LIMIT,
                    next_revealed,
                );
                button.set_label(&if next_revealed {
                    "Show fewer".to_owned()
                } else {
                    format!("Show all {total}")
                });
                let next_a11y = if next_revealed {
                    format!("Show fewer participants in {zone_display_cb}")
                } else {
                    format!("Show all {total} participants in {zone_display_cb}")
                };
                button.update_property(&[gtk::accessible::Property::Label(&next_a11y)]);
                button.update_state(&[gtk::accessible::State::Expanded(Some(next_revealed))]);
                participants_flow_cb.announce(
                    &if next_revealed {
                        format!("Showing all {total} participants in {zone_display_cb}")
                    } else {
                        format!(
                            "Showing {RANKED_TZ_PREVIEW_LIMIT} of {total} participants in {zone_display_cb}"
                        )
                    },
                    gtk::AccessibleAnnouncementPriority::Medium,
                );
            });
            body.append(&toggle);
        }

        let row = adw::PreferencesRow::builder()
            .activatable(false)
            .child(&body)
            .build();
        row.add_css_class("ranked-tz-row");
        expander.add_row(&row);
    }
}

fn render_tz_overview(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Teammates’ time");
    if state.data.roster.is_empty() {
        group.set_description(Some("Local start time for each teammate in your roster."));
        let row = plain_action_row();
        row.set_activatable(false);
        row.set_title("No teammates in roster");
        row.set_subtitle(empty_analysis_text(state));
        group.add(&row);
    } else if let Some(meeting) = selected_impact_meeting(state) {
        let ref_dt = state.reference.to_datetime(meeting.start);
        let ref_clock = format!("{:02}:{:02}", ref_dt.hour(), ref_dt.minute());
        let ref_off = offset_text(&state.reference, meeting.start);
        group.set_description(Some(&format!(
            "Local time at {ref_clock} ({ref_off}) across your roster."
        )));
        let entries = teammate_times_at(meeting.start, &state.reference, &state.data.roster);
        if entries.is_empty() {
            let row = plain_action_row();
            row.set_activatable(false);
            row.set_title("No valid time zones in roster");
            row.set_subtitle("Check your teammates’ time zones in Manage Roster.");
            group.add(&row);
        } else {
            let list = gtk::ListBox::new();
            list.add_css_class("boxed-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            for entry in entries {
                let row = plain_action_row();
                row.add_css_class("tz-overview-row");
                row.set_activatable(false);
                row.set_title(&entry.name);
                row.set_tooltip_text(Some(&format!(
                    "{} — {} ({})\n{}",
                    entry.name,
                    entry.tz.replace('_', " "),
                    entry.offset_label,
                    OFFSET_TOOLTIP
                )));
                let time_box = horizontal_box(6);
                time_box.set_valign(gtk::Align::Center);
                let clock = gtk::Label::new(Some(&entry.local_time));
                clock.add_css_class("heading");
                let day = gtk::Label::new(Some(&entry.weekday));
                day.add_css_class("tier-pill");
                time_box.append(&clock);
                time_box.append(&day);
                row.add_suffix(&time_box);
                list.append(&row);
            }
            let scroll = gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .min_content_height(220)
                .max_content_height(220)
                .build();
            group.add(&scroll);
        }
    } else {
        group.set_description(Some("Local start time for each teammate in your roster."));
        let row = plain_action_row();
        row.set_activatable(false);
        row.set_title("No start time selected");
        row.set_subtitle(
            if state.analysis.is_some() && state.selected_slot.is_some() {
                "This start falls in a DST gap. Choose an available start on the timeline."
            } else {
                empty_analysis_text(state)
            },
        );
        group.add(&row);
    }
    app.widgets.tz_overview_host.append(&group);
}

fn fold_start_label(slot: &easytz_engine::Slot) -> Option<String> {
    slot.label
        .split_once(' ')
        .map(|(_, offset)| format!("Start UTC{offset} (repeated time)"))
}

fn selected_action_meeting(state: &Planner) -> Option<&easytz_engine::Meeting> {
    state
        .data
        .roster
        .iter()
        .any(|member| state.selected.contains(&member.id))
        .then(|| selected_impact_meeting(state))
        .flatten()
}

fn copy_summary(app: &Rc<App>) {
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
            let msg = "Meeting summary copied to the clipboard";
            toast(app, msg);
            announce(app, msg);
        }
        (None, _) => {
            let msg = "Select an available meeting before copying";
            toast(app, msg);
            announce(app, msg);
        }
        (_, None) => {
            let msg = "Copy failed: no display clipboard is available";
            toast(app, msg);
            announce(app, msg);
        }
    }
}

fn schedule_meeting(app: &Rc<App>) {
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

fn render_summary(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Selected meeting");
    group.set_description(Some("Offsets are relative to the reference time zone."));
    let selected = state.selected_slot.and_then(|index| {
        state
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.slots.get(index))
    });
    let actions = horizontal_box(8);
    actions.set_valign(gtk::Align::Center);
    actions.set_halign(gtk::Align::End);
    let enabled = selected_action_meeting(state).is_some();
    let copy = gtk::Button::with_label("Copy summary");
    copy.set_can_shrink(true);
    copy.set_sensitive(enabled);
    let weak = Rc::downgrade(app);
    copy.connect_clicked(move |_| upgrade(&weak, copy_summary));
    actions.append(&copy);
    let schedule = gtk::Button::with_label("Schedule meeting");
    schedule.set_can_shrink(true);
    schedule.add_css_class("suggested-action");
    schedule.set_sensitive(enabled);
    schedule.set_tooltip_text(Some("Review a draft to open in Google Calendar"));
    let weak = Rc::downgrade(app);
    schedule.connect_clicked(move |_| upgrade(&weak, schedule_meeting));
    actions.append(&schedule);
    match selected {
        Some(slot) => {
            if let Some(meeting) = &slot.meeting {
                let (hero_time_text, _) =
                    hero_time_range(&state.reference, meeting.start, meeting.end);
                let hero_box = vertical_box(10);
                hero_box.set_margin_top(10);
                hero_box.set_margin_bottom(10);
                hero_box.set_margin_start(14);
                hero_box.set_margin_end(14);

                let time_col = vertical_box(2);
                time_col.set_valign(gtk::Align::Center);
                let time_big = wrapping_label(&hero_time_text);
                time_big.add_css_class("hero-time-big");
                let ref_date =
                    format_meeting_date(state.reference.to_datetime(meeting.start).date());
                let start_off = offset_text(&state.reference, meeting.start);
                let end_off = offset_text(&state.reference, meeting.end);
                let utc_text = utc_label(meeting.start);
                let ref_offset_text = if start_off == end_off {
                    start_off
                } else {
                    format!("{start_off} → {end_off}")
                };
                let reference_sub = wrapping_label(&format!(
                    "{ref_date} · {} ({ref_offset_text})\n{utc_text}",
                    state.data.prefs.reference.replace('_', " "),
                ));
                reference_sub.add_css_class("dim-label");
                time_col.append(&time_big);
                time_col.append(&reference_sub);
                if let Some(fold_label) = fold_start_label(slot) {
                    let fold_sub = wrapping_label(&fold_label);
                    fold_sub.add_css_class("dim-label");
                    time_col.append(&fold_sub);
                }
                hero_box.append(&time_col);

                let total = meeting.totals.count();
                let metrics = gtk::FlowBox::new();
                metrics.set_selection_mode(gtk::SelectionMode::None);
                metrics.set_homogeneous(true);
                metrics.set_min_children_per_line(2);
                metrics.set_max_children_per_line(2);
                metrics.set_column_spacing(8);
                metrics.set_row_spacing(8);
                metrics.set_hexpand(true);
                for tile in [
                    metric_tile(&score_text(meeting.totals.score()), "Fairness", None),
                    metric_tile(
                        &format!("{}/{total}", meeting.totals.core),
                        "Working",
                        Some("metric-core"),
                    ),
                    metric_tile(
                        &format!("{}/{total}", meeting.totals.stretch),
                        "Stretch",
                        Some("metric-stretch"),
                    ),
                    metric_tile(
                        &format!("{}/{total}", meeting.totals.off),
                        "Off-Hours",
                        Some("metric-off"),
                    ),
                ] {
                    metrics.append(&tile);
                    if let Some(child) = metrics.last_child() {
                        child.set_focusable(false);
                    }
                }
                hero_box.append(&metrics);
                hero_box.append(&actions);

                let hero_row = adw::PreferencesRow::new();
                hero_row.set_activatable(false);
                hero_row.set_child(Some(&hero_box));
                group.add(&hero_row);
                if meeting.totals.weekend > 0 {
                    let wknd = plain_action_row();
                    wknd.set_title(&format!(
                        "{} attendee(s) impacted by local weekend",
                        meeting.totals.weekend
                    ));
                    group.add(&wknd);
                }
                if state
                    .analysis
                    .as_ref()
                    .is_some_and(|analysis| analysis.historical)
                {
                    let historical = plain_action_row();
                    historical.set_title("Historical meeting");
                    historical.set_subtitle(
                        "This start is shown for inspection, not as an upcoming recommendation.",
                    );
                    group.add(&historical);
                }
            } else {
                let row = plain_action_row();
                row.set_title("Unavailable start");
                row.set_subtitle("This reference wall time does not exist because of a DST gap. Choose another half-hour start on the timeline.");
                group.add(&row);
                let action_row = adw::PreferencesRow::new();
                action_row.set_activatable(false);
                actions.set_margin_top(6);
                actions.set_margin_bottom(8);
                actions.set_margin_end(12);
                action_row.set_child(Some(&actions));
                group.add(&action_row);
            }
        }
        None => {
            let row = plain_action_row();
            row.set_title("No meeting selected");
            if state.date_step_wall_clock.is_some() && state.analysis.is_some() {
                row.set_subtitle("The previous start time does not exist on this date because of a DST gap. Choose another start time.");
            } else {
                row.set_subtitle(empty_analysis_text(state));
            }
            group.add(&row);
            let action_row = adw::PreferencesRow::new();
            action_row.set_activatable(false);
            actions.set_margin_top(6);
            actions.set_margin_bottom(8);
            actions.set_margin_end(12);
            action_row.set_child(Some(&actions));
            group.add(&action_row);
        }
    }
    app.widgets.summary_host.append(&group);
}

fn person_line1_meta(member: &Member, view_mode: &str, pinned: bool) -> String {
    let mut parts = Vec::new();
    if view_mode != "squad" {
        parts.push(member.squad.clone());
    }
    let city = member.city_label();
    if city != "Not shared" {
        parts.push(city);
    }
    if member.is_self && !pinned {
        parts.push("Self".to_owned());
    }
    parts.join(" · ")
}

fn person_line2_text(member: &Member, impact: Option<&PersonImpact>, view_mode: &str) -> String {
    let mut parts = Vec::new();
    if let Some(person) = impact {
        parts.push(person.local_range.clone());
    }
    if view_mode != "zone" {
        parts.push(member.tz.replace('_', " "));
    }
    parts.join(" · ")
}

fn person_impact_row(
    app: &Rc<App>,
    member: &Member,
    impact: Option<&PersonImpact>,
    selected: bool,
    view_mode: &str,
    has_self: bool,
) -> adw::PreferencesRow {
    let pinned = view_mode == "organizer";
    let row = adw::PreferencesRow::builder().activatable(true).build();
    row.add_css_class(if pinned {
        "organizer-person"
    } else {
        "impact-person"
    });

    let check = gtk::CheckButton::new();
    check.set_valign(gtk::Align::Center);
    check.set_active(selected);
    if !pinned && app.focus_impact_id.borrow().as_deref() == Some(member.id.as_str()) {
        let check_ref = check.clone();
        glib::idle_add_local_once(move || {
            check_ref.grab_focus();
        });
    }
    let label = format!("Include {} in scoring", member.name);
    check.update_property(&[gtk::accessible::Property::Label(&label)]);
    check.set_tooltip_text(Some(&label));
    let weak = Rc::downgrade(app);
    let id = member.id.clone();
    check.connect_toggled(move |check| {
        upgrade(&weak, |app| {
            if app.updating.get() {
                return;
            }
            if !pinned {
                *app.focus_impact_id.borrow_mut() = Some(id.clone());
            }
            let changed = if check.is_active() {
                app.state.borrow_mut().selected.insert(id.clone())
            } else {
                app.state.borrow_mut().selected.remove(&id)
            };
            if changed {
                refresh(app);
            }
        });
    });

    let name_label = gtk::Label::new(Some(&member.name));
    name_label.set_xalign(0.0);
    name_label.set_ellipsize(pango::EllipsizeMode::End);
    name_label.set_single_line_mode(true);
    name_label.add_css_class("person-name");

    let meta_text = person_line1_meta(member, view_mode, pinned);
    let line1 = horizontal_box(6);
    line1.append(&name_label);
    if !meta_text.is_empty() {
        let meta_label = gtk::Label::new(Some(&meta_text));
        meta_label.set_xalign(0.0);
        meta_label.set_hexpand(true);
        meta_label.set_width_chars(1);
        meta_label.set_ellipsize(pango::EllipsizeMode::End);
        meta_label.set_single_line_mode(true);
        meta_label.add_css_class("person-meta");
        line1.append(&meta_label);
    }

    let line2_text = person_line2_text(member, impact, view_mode);
    let text_col = vertical_box(2);
    text_col.set_valign(gtk::Align::Center);
    text_col.set_hexpand(true);
    text_col.append(&line1);
    if !line2_text.is_empty() {
        let line2_label = gtk::Label::new(Some(&line2_text));
        line2_label.set_xalign(0.0);
        line2_label.set_width_chars(1);
        line2_label.set_ellipsize(pango::EllipsizeMode::End);
        line2_label.set_single_line_mode(true);
        line2_label.add_css_class("person-line2");
        text_col.append(&line2_label);
    }

    let click = gtk::GestureClick::new();
    let check_for_click = check.clone();
    click.connect_released(move |_, _, _, _| {
        check_for_click.set_active(!check_for_click.is_active());
    });
    text_col.add_controller(click);

    let outer = horizontal_box(10);
    outer.set_margin_top(8);
    outer.set_margin_bottom(8);
    outer.set_margin_start(12);
    outer.set_margin_end(12);
    outer.append(&check);
    outer.append(&text_col);

    if !pinned && !has_self && !member.is_self {
        let action_label = format!(
            "Mark {} as Self and use their reference time zone",
            member.name
        );
        let organizer = gtk::Button::with_label("Me");
        organizer.set_valign(gtk::Align::Center);
        organizer.add_css_class("flat");
        organizer.set_tooltip_text(Some(&action_label));
        organizer.update_property(&[gtk::accessible::Property::Label(&action_label)]);
        let weak = Rc::downgrade(app);
        let id = member.id.clone();
        organizer.connect_clicked(move |_| {
            upgrade(&weak, |app| set_organizer(app, Some(&id)));
        });
        outer.append(&organizer);
    }

    if let Some(person) = impact {
        let badges = gtk::Box::new(gtk::Orientation::Vertical, 4);
        badges.set_valign(gtk::Align::Center);
        let tier_pill = gtk::Label::new(Some(&person.tier.to_string()));
        tier_pill.add_css_class("tier-pill");
        tier_pill.add_css_class(match person.tier {
            Tier::Core => "tier-core",
            Tier::Stretch => "tier-stretch",
            Tier::Off => "tier-off",
        });
        badges.append(&tier_pill);
        if person.weekend {
            let wknd_pill = gtk::Label::new(Some("Weekend"));
            wknd_pill.add_css_class("tier-pill");
            wknd_pill.add_css_class("tier-wknd");
            badges.append(&wknd_pill);
        }
        outer.append(&badges);
    }

    let mut tooltip_parts = vec![if meta_text.is_empty() {
        member.name.clone()
    } else {
        format!("{} · {meta_text}", member.name)
    }];
    if !line2_text.is_empty() {
        tooltip_parts.push(line2_text.clone());
    }
    if impact.is_some() {
        tooltip_parts.push(OFFSET_TOOLTIP.to_owned());
    }
    let full_tooltip = tooltip_parts.join("\n");
    row.set_tooltip_text(Some(&full_tooltip));
    row.update_property(&[gtk::accessible::Property::Label(&full_tooltip)]);
    row.set_child(Some(&outer));
    row
}

fn impact_group_row(app: &Rc<App>, state: &Planner, key: String) -> adw::ExpanderRow {
    let row = plain_expander_row();
    row.add_css_class("impact-group-row");
    row.set_expanded(!state.collapsed_impact_groups.contains(&key));
    let weak = Rc::downgrade(app);
    row.connect_expanded_notify(move |row| {
        upgrade(&weak, |app| {
            if app.updating.get() {
                return;
            }
            let mut state = app.state.borrow_mut();
            if row.is_expanded() {
                state.collapsed_impact_groups.remove(&key);
            } else {
                state.collapsed_impact_groups.insert(key.clone());
            }
        });
    });
    row
}

fn sort_flat_members<'a>(
    people: &mut [&'a Member],
    flat_sort: &str,
    selected_first: bool,
    is_selected: impl Fn(&Member) -> bool,
    impact: impl Fn(&Member) -> Option<&'a PersonImpact>,
) {
    people.sort_by_cached_key(|member| (member.name.to_lowercase(), member.id.as_str()));
    match flat_sort {
        "tier" => people.sort_by_key(|member| {
            let key = impact(member).map(|p| (std::cmp::Reverse(p.tier), p.local_minutes));
            (key.is_none(), key)
        }),
        "name" => {}
        _ => people.sort_by_key(|member| {
            let key = impact(member).map(|p| (p.local_minutes, p.offset_minutes));
            (key.is_none(), key)
        }),
    }
    if selected_first {
        people.sort_by_key(|member| !is_selected(member));
    }
}

fn render_impact(app: &Rc<App>, state: &Planner) {
    let view_mode = state.data.prefs.roster_view.as_str();
    let title = wrapping_label("Teammate impact");
    title.add_css_class("heading");
    let description = wrapping_label("Only checked teammates count toward scoring.");
    description.add_css_class("dim-label");
    let title_col = vertical_box(6);
    title_col.set_hexpand(true);
    title_col.append(&title);
    title_col.append(&description);

    let view_bar = horizontal_box(8);
    view_bar.set_valign(gtk::Align::Center);
    let segmented = horizontal_box(0);
    segmented.add_css_class("linked");
    let mut first_toggle: Option<gtk::ToggleButton> = None;
    for (mode, label) in [
        ("zone", "By Time Zone"),
        ("squad", "By Squad"),
        ("flat", "Flat List"),
    ] {
        let btn = gtk::ToggleButton::with_label(label);
        btn.set_can_shrink(true);
        if let Some(ref group_btn) = first_toggle {
            btn.set_group(Some(group_btn));
        } else {
            first_toggle = Some(btn.clone());
        }
        btn.set_active(view_mode == mode);
        let weak = Rc::downgrade(app);
        btn.connect_toggled(move |toggle| {
            if !toggle.is_active() {
                return;
            }
            upgrade(&weak, |app| {
                if app.updating.get() || app.state.borrow().data.prefs.roster_view == mode {
                    return;
                }
                app.state.borrow_mut().data.prefs.roster_view = mode.to_owned();
                persist(app);
                refresh(app);
            });
        });
        segmented.append(&btn);
    }
    view_bar.append(&segmented);

    if view_mode == "flat" {
        let sort_dropdown = gtk::DropDown::from_strings(&[
            "Sort: Local time",
            "Sort: Availability tier",
            "Sort: Name (A–Z)",
        ]);
        compact_dropdown(&sort_dropdown);
        sort_dropdown.set_selected(match state.data.prefs.flat_sort.as_str() {
            "tier" => 1,
            "name" => 2,
            _ => 0,
        });
        sort_dropdown.update_property(&[gtk::accessible::Property::Label("Flat list sort order")]);
        let weak = Rc::downgrade(app);
        sort_dropdown.connect_selected_notify(move |dropdown| {
            upgrade(&weak, |app| {
                if app.updating.get() {
                    return;
                }
                let next = match dropdown.selected() {
                    1 => "tier",
                    2 => "name",
                    _ => "local_time",
                };
                if app.state.borrow().data.prefs.flat_sort == next {
                    return;
                }
                app.state.borrow_mut().data.prefs.flat_sort = next.to_owned();
                persist(app);
                refresh(app);
            });
        });
        view_bar.append(&sort_dropdown);
        let selected_first = gtk::CheckButton::with_label("Selected first");
        selected_first.set_active(state.data.prefs.flat_selected_first);
        selected_first
            .set_tooltip_text(Some("Show selected teammates at the top of the flat list"));
        selected_first.update_property(&[gtk::accessible::Property::Label(
            "Show selected teammates first in flat list",
        )]);
        if app.focus_selected_first.take() {
            let check_ref = selected_first.clone();
            glib::idle_add_local_once(move || {
                check_ref.grab_focus();
            });
        }
        let weak = Rc::downgrade(app);
        selected_first.connect_toggled(move |check| {
            upgrade(&weak, |app| {
                if app.updating.get() {
                    return;
                }
                let next = check.is_active();
                if app.state.borrow().data.prefs.flat_selected_first == next {
                    return;
                }
                app.focus_selected_first.set(true);
                app.state.borrow_mut().data.prefs.flat_selected_first = next;
                persist(app);
                refresh(app);
            });
        });
        view_bar.append(&selected_first);
    }
    view_bar.set_halign(gtk::Align::End);
    let header_row = horizontal_box(12);
    header_row.set_hexpand(true);
    header_row.append(&title_col);
    header_row.append(&view_bar);
    app.widgets
        .workspace
        .bind_property("orientation", &header_row, "orientation")
        .sync_create()
        .build();
    app.widgets
        .workspace
        .bind_property("orientation", &view_bar, "orientation")
        .sync_create()
        .build();
    app.widgets
        .workspace
        .bind_property("orientation", &view_bar, "halign")
        .transform_to(|_, orientation: gtk::Orientation| {
            Some(if orientation == gtk::Orientation::Vertical {
                gtk::Align::Start
            } else {
                gtk::Align::End
            })
        })
        .sync_create()
        .build();

    let host = vertical_box(12);
    host.set_vexpand(true);
    host.append(&header_row);

    let meeting = selected_impact_meeting(state);
    let roster_preview = meeting.and_then(|meeting| roster_impact_preview(state, meeting));
    let details = roster_preview.as_ref().or(meeting);
    let impacts: BTreeMap<_, _> = details
        .into_iter()
        .flat_map(|meeting| &meeting.squads)
        .flat_map(|squad| &squad.members)
        .enumerate()
        .map(|(order, person)| (person.id.as_str(), (order, person)))
        .collect();
    let impact = |member: &Member| impacts.get(member.id.as_str()).map(|(_, person)| *person);
    let is_selected = |member: &Member| state.selected.contains(&member.id);
    let self_member = state.data.roster.iter().find(|member| member.is_self);
    let member_row = |member: &Member| {
        person_impact_row(
            app,
            member,
            impact(member),
            is_selected(member),
            view_mode,
            self_member.is_some(),
        )
    };
    if let Some(member) = self_member {
        let organizer_card = gtk::ListBox::new();
        organizer_card.add_css_class("boxed-list");
        organizer_card.add_css_class("organizer-card");
        organizer_card.set_selection_mode(gtk::SelectionMode::None);

        let header = plain_action_row();
        header.add_css_class("organizer-header");
        header.set_activatable(false);
        header.set_title("You (Organizer)");
        let action_label = format!("Clear Self marker for {}", member.name);
        let unset = gtk::Button::with_label("Unset Me");
        unset.set_valign(gtk::Align::Center);
        unset.add_css_class("flat");
        unset.set_tooltip_text(Some(&action_label));
        unset.update_property(&[gtk::accessible::Property::Label(&action_label)]);
        let weak = Rc::downgrade(app);
        unset.connect_clicked(move |_| {
            upgrade(&weak, |app| set_organizer(app, None));
        });
        header.add_suffix(&unset);
        organizer_card.append(&header);

        let row = person_impact_row(
            app,
            member,
            impact(member),
            is_selected(member),
            "organizer",
            true,
        );
        organizer_card.append(&row);
        host.append(&organizer_card);
    }

    let roster_list = gtk::ListBox::new();
    roster_list.add_css_class("boxed-list");
    roster_list.set_selection_mode(gtk::SelectionMode::None);
    let mut people: Vec<_> = state.data.roster.iter().collect();
    people.sort_by_cached_key(|member| (member.name.to_lowercase(), member.id.as_str()));

    if meeting.is_none() {
        let row = plain_action_row();
        row.set_activatable(false);
        row.set_title("Meeting impact unavailable");
        row.set_subtitle(
            if state.analysis.is_some() && state.selected_slot.is_some() {
                "This start falls in a DST gap. Choose an available start on the timeline."
            } else {
                empty_analysis_text(state)
            },
        );
        roster_list.append(&row);
    }

    match view_mode {
        "zone" => {
            let mut zones: BTreeMap<&str, Vec<_>> = BTreeMap::new();
            for member in people {
                zones.entry(&member.tz).or_default().push(member);
            }
            let mut selected_totals: BTreeMap<&str, easytz_engine::Totals> = BTreeMap::new();
            for person in meeting
                .into_iter()
                .flat_map(|meeting| &meeting.squads)
                .flat_map(|squad| &squad.members)
            {
                let totals = selected_totals.entry(&person.tz).or_default();
                match person.tier {
                    Tier::Core => totals.core += 1,
                    Tier::Stretch => totals.stretch += 1,
                    Tier::Off => totals.off += 1,
                }
                totals.weekend += usize::from(person.weekend);
            }
            let mut zones: Vec<_> = zones.into_iter().collect();
            zones.sort_by_key(|(tz, people)| {
                let any_selected = people.iter().any(|member| is_selected(member));
                let offset = people
                    .iter()
                    .find_map(|member| impact(member).map(|p| p.offset_minutes));
                (!any_selected, offset.is_none(), offset, *tz)
            });
            for (tz, mut people) in zones {
                people.sort_by_key(|member| {
                    let tier = impact(member).map(|p| std::cmp::Reverse(p.tier));
                    (tier.is_none(), tier)
                });
                let selected_count = people.iter().filter(|member| is_selected(member)).count();
                let selection = format!("{selected_count}/{} selected", people.len());
                let row = impact_group_row(app, state, format!("zone:{tz}"));
                let name = tz.replace('_', " ");
                if let Some(first) = people.iter().find_map(|member| impact(member)) {
                    row.set_title(&format!("{name} ({})", first.offset_label));
                    row.set_tooltip_text(Some(OFFSET_TOOLTIP));
                } else {
                    row.set_title(&name);
                }
                if let Some(totals) = selected_totals.get(tz) {
                    row.set_subtitle(&format!("{selection} · {}", totals_text(totals)));
                } else {
                    row.set_subtitle(&selection);
                }
                for member in people {
                    row.add_row(&member_row(member));
                }
                roster_list.append(&row);
            }
        }
        "flat" => {
            sort_flat_members(
                &mut people,
                &state.data.prefs.flat_sort,
                state.data.prefs.flat_selected_first,
                is_selected,
                impact,
            );
            for member in people {
                roster_list.append(&member_row(member));
            }
        }
        _ => {
            let mut squads: BTreeMap<&str, Vec<_>> = BTreeMap::new();
            for member in people {
                squads.entry(&member.squad).or_default().push(member);
            }
            let render_squad =
                |name: &str, mut people: Vec<&Member>, totals: Option<&easytz_engine::Totals>| {
                    people.sort_by_key(|member| {
                        impacts
                            .get(member.id.as_str())
                            .map_or(usize::MAX, |(order, _)| *order)
                    });
                    let selected_count = people.iter().filter(|member| is_selected(member)).count();
                    let selection = format!("{selected_count}/{} selected", people.len());
                    let row = impact_group_row(app, state, format!("squad:{name}"));
                    if let Some(totals) = totals {
                        row.set_title(&format!("{name} · {}", score_text(totals.score())));
                        row.set_subtitle(&format!("{selection} · {}", totals_text(totals)));
                    } else {
                        row.set_title(name);
                        row.set_subtitle(&selection);
                    }
                    for member in people {
                        row.add_row(&member_row(member));
                    }
                    roster_list.append(&row);
                };
            for squad in meeting.into_iter().flat_map(|meeting| &meeting.squads) {
                if let Some(people) = squads.remove(squad.name.as_str()) {
                    render_squad(&squad.name, people, Some(&squad.totals));
                }
            }
            for (name, people) in squads {
                render_squad(name, people, None);
            }
        }
    }
    let roster_scroll = gtk::ScrolledWindow::builder()
        .child(&roster_list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_height(420)
        .vexpand(true)
        .build();
    host.append(&roster_scroll);
    app.widgets.impact_host.set_vexpand(true);
    app.widgets.impact_host.append(&host);
}

fn selected_impact_meeting(state: &Planner) -> Option<&easytz_engine::Meeting> {
    let index = state.selected_slot?;
    state.analysis.as_ref()?.slots.get(index)?.meeting.as_ref()
}

fn roster_impact_preview(
    state: &Planner,
    meeting: &easytz_engine::Meeting,
) -> Option<easytz_engine::Meeting> {
    if meeting.totals.count() == state.data.roster.len() {
        return None;
    }
    evaluate_slot(
        meeting.start,
        &state.reference,
        state.data.prefs.duration,
        &state.data.roster,
    )
    .ok()
}

fn score_text(score: Option<u8>) -> String {
    score.map_or_else(|| "Unscored".to_string(), |score| format!("{score}%"))
}

fn totals_text(totals: &easytz_engine::Totals) -> String {
    format!(
        "Working {} · Stretch {} · Off-Hours {} · Weekend {}",
        totals.core, totals.stretch, totals.off, totals.weekend
    )
}

type RecoveryAction = fn(&Rc<App>);

fn recovery_button(app: &Rc<App>, label: &str, action: RecoveryAction) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.set_halign(gtk::Align::Start);
    button.set_valign(gtk::Align::Center);
    let weak = Rc::downgrade(app);
    button.connect_clicked(move |_| upgrade(&weak, action));
    button
}

fn choose_date(app: &Rc<App>) {
    app.widgets.calendar_button.grab_focus();
    app.widgets.calendar_button.popup();
}

fn analysis_recovery(state: &Planner) -> Option<(String, &'static str, RecoveryAction)> {
    if state.data.roster.is_empty() {
        Some((
            "Add teammates to analyze the timeline.".into(),
            "Open Roster",
            open_roster,
        ))
    } else if let Some(error) = &state.analysis_error {
        Some((
            format!(
                "Unable to analyze this date: {error}. Try a different date or check the selected teammates’ time zones and hours."
            ),
            "Choose date",
            choose_date,
        ))
    } else if state.analysis.is_none() {
        Some(("No participants selected. Choose a squad or select all teammates to see scored windows.".into(), "Select all", select_all))
    } else {
        None
    }
}

fn empty_analysis_text(state: &Planner) -> &'static str {
    if state.data.roster.is_empty() {
        "Open Roster to add or import teammates."
    } else if state.analysis_error.is_some() {
        "Analysis failed. Try another date or check your roster."
    } else if state.analysis.is_none() {
        "Select at least one teammate to score meeting windows."
    } else {
        "Choose an available half-hour start on the timeline."
    }
}

fn shifted_date(date: Date, delta: i64) -> Option<Date> {
    match delta.cmp(&0) {
        std::cmp::Ordering::Less => date.yesterday().ok(),
        std::cmp::Ordering::Equal => Some(date),
        std::cmp::Ordering::Greater => date.tomorrow().ok(),
    }
}

fn can_step_date(date: Date, delta: i64, today: Date) -> bool {
    (delta >= 0 || date > today) && shifted_date(date, delta).is_some()
}

fn stepped_wall_clock(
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

fn step_date(app: &Rc<App>, delta: i64) {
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
            "Meeting date updated; the selected wall time is unavailable in a DST gap",
        );
    } else {
        announce(app, "Meeting date updated");
    }
}

fn select_slot(app: &Rc<App>, index: usize) {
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
    render(app);
    announce(app, "Selected meeting start updated");
}

fn step_timeline(app: &Rc<App>, delta: i32) {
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

fn select_all(app: &Rc<App>) {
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

fn clear_selection(app: &Rc<App>) {
    app.state.borrow_mut().selected.clear();
    refresh(app);
}

fn invert_selection(app: &Rc<App>) {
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

fn format_meeting_date(date: Date) -> String {
    date.strftime("%a %d %b %Y").to_string()
}

fn go_to_current_time(app: &Rc<App>) {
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
        announce(app, "Current time slot selected");
    } else {
        announce(app, "Meeting date reset to the current slot’s date");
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

fn set_organizer(app: &Rc<App>, id: Option<&str>) {
    let (mut data, storage_blocked) = {
        let state = app.state.borrow();
        (state.data.clone(), state.storage_error.is_some())
    };
    let organizer = if let Some(id) = id {
        let Some(member) = data.roster.iter().find(|member| member.id == id) else {
            return;
        };
        let Ok(reference) = zone(&member.tz) else {
            toast(app, "Could not use this teammate’s reference time zone");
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
        toast(app, &format!("Could not save the Self marker: {error}"));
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
    let message = match organizer {
        Some((person, name, _)) => format!("Marked {person} as Self · Reference time zone: {name}"),
        None => "Cleared the Self marker".to_owned(),
    };
    if storage_blocked {
        toast(app, &format!("{message} (this session only)"));
    } else {
        toast(app, &message);
    }
}

fn open_quick_meeting(app: &Rc<App>) {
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

fn open_roster(app: &Rc<App>) {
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
                return Err("The planner is no longer available".to_string());
            };
            let organizer_reference = match &change {
                RosterChange::Roster {
                    organizer_reference: Some(name),
                    ..
                } => Some((name.clone(), zone(name)?)),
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
                    "Change applied for this session only; existing storage was not overwritten",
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

fn open_settings(app: &Rc<App>) {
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
            return Err("The planner is no longer available".to_string());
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
            Some(zone(&candidate.prefs.reference)?)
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
                "Change applied for this session only; existing storage was not overwritten",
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

fn show_storage_error(app: &Rc<App>, error: &str, can_retry: bool) {
    let (title, guidance) = if can_retry {
        (
            "Could not confirm saving",
            "Check available disk space and permissions for the EasyTZ data folder, then retry. You can export the roster before closing EasyTZ.",
        )
    } else {
        (
            "Saved data is unavailable",
            "EasyTZ will not overwrite existing data in this session. Check the data file and its permissions, then restart. Export any roster changes before closing EasyTZ.",
        )
    };
    let dialog = adw::AlertDialog::new(Some(title), Some(&format!("{error}\n\n{guidance}")));
    dialog.add_response("close", "Close");
    dialog.add_response("roster", "Open Roster");
    if can_retry {
        dialog.add_response("retry", "Retry save");
        dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
    }
    dialog.set_close_response("close");
    let weak = Rc::downgrade(app);
    dialog.connect_response(None, move |_, response| {
        upgrade(&weak, |app| match response {
            "roster" => open_roster(app),
            "retry" => {
                persist(app);
                refresh(app);
                if app.state.borrow().save_error.is_none() {
                    announce(app, "Changes saved");
                }
            }
            _ => {}
        });
    });
    dialog.present(Some(&app.widgets.window));
}

fn persist(app: &Rc<App>) {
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

fn apply_slate_class(widget: &impl IsA<gtk::Widget>, theme_name: &str) {
    let slate = theme::is_slate(theme_name, adw::StyleManager::default().is_high_contrast());
    if slate {
        widget.add_css_class("theme-slate");
    } else {
        widget.remove_css_class("theme-slate");
    }
}

fn apply_theme(app: &Rc<App>) {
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

fn toast(app: &Rc<App>, message: &str) {
    let toast = adw::Toast::new(message);
    let label = wrapping_label(message);
    label.set_max_width_chars(34);
    toast.set_custom_title(Some(&label));
    app.widgets.toasts.add_toast(toast);
}

fn announce(app: &Rc<App>, message: &str) {
    app.widgets
        .window
        .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    toast(app, message);
}

fn start_indicator(app: &Rc<App>) {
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

fn report_indicator_unavailable(app: &Rc<App>, error: &str) {
    app.widgets
        .indicator_banner
        .set_title("Status-bar indicator unavailable. Use the in-app Quick view.");
    app.widgets.indicator_banner.set_tooltip_text(Some(error));
    app.widgets.indicator_banner.set_revealed(true);
}

fn sync_indicator(app: &Rc<App>) {
    if app.state.borrow().data.prefs.indicator {
        if app.state.borrow().quick.is_none() {
            start_indicator(app);
        }
    } else {
        app.state.borrow_mut().quick = None;
        app.widgets.indicator_banner.set_revealed(false);
    }
}

fn make_snapshot(state: &Planner, now: Timestamp) -> tray::Snapshot {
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

fn publish_snapshot(app: &Rc<App>) {
    let mut state = app.state.borrow_mut();
    let Some(quick) = &state.quick else {
        return;
    };
    let now = Timestamp::now();
    quick.publish(make_snapshot(&state, now));
    state.last_published_minute = now.as_second().div_euclid(60);
}

fn start_tray_timer(app: &Rc<App>) {
    let weak = Rc::downgrade(app);
    glib::timeout_add_local(Duration::from_millis(500), move || {
        let Some(app) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let unavailable = app
            .state
            .borrow()
            .quick
            .as_ref()
            .is_some_and(|quick| !quick.is_available());
        if unavailable {
            app.state.borrow_mut().quick = None;
            report_indicator_unavailable(&app, "the desktop indicator service disconnected");
            let was_hidden = app.background_hold.borrow().is_some();
            if was_hidden {
                present_planner(&app, None);
            }
        }
        loop {
            let pending = app
                .state
                .borrow()
                .quick
                .as_ref()
                .and_then(|quick| quick.poll());
            let Some((action, token)) = pending else {
                break;
            };
            match action {
                tray::Action::Open => present_planner(&app, token.as_deref()),
                tray::Action::Select(start) => {
                    let index = app.state.borrow().analysis.as_ref().and_then(|analysis| {
                        analysis.slots.iter().position(|slot| {
                            slot.meeting
                                .as_ref()
                                .is_some_and(|meeting| meeting.start == start)
                        })
                    });
                    if let Some(index) = index {
                        select_slot(&app, index);
                        present_planner(&app, token.as_deref());
                    } else {
                        present_planner(&app, token.as_deref());
                        toast(
                            &app,
                            "That quick-view window is no longer in the current plan",
                        );
                    }
                }
                tray::Action::Quit => {
                    app.application.quit();
                    return glib::ControlFlow::Break;
                }
            }
        }
        let now = Timestamp::now();
        let minute = now.as_second().div_euclid(60);
        let should_refresh = {
            let state = app.state.borrow();
            let current_today = state.reference.to_datetime(now).date();
            let date_rolled = current_today != state.last_analyzed_today;
            let current_now_start = if state.date == current_today {
                closest_start(now, &state.reference, false)
            } else {
                None
            };
            let slot_changed = state.analysis.as_ref().is_some_and(|analysis| {
                let ranked_expired = !analysis.historical
                    && analysis.ranked.iter().any(|index| {
                        analysis.slots.get(*index).is_some_and(|slot| {
                            slot.meeting
                                .as_ref()
                                .is_some_and(|meeting| meeting.start < now)
                        })
                    });
                let now_marker_stale = current_now_start.is_some_and(|now_ts| {
                    !analysis.slots.iter().any(|slot| {
                        slot.is_now && slot.meeting.as_ref().is_some_and(|m| m.start == now_ts)
                    })
                });
                ranked_expired || now_marker_stale
            });
            date_rolled || slot_changed
        };
        if should_refresh {
            refresh(&app);
        } else {
            let should_publish = {
                let state = app.state.borrow();
                state.quick.is_some() && state.last_published_minute != minute
            };
            if should_publish {
                publish_snapshot(&app);
                refresh_quick_view(&app);
            }
        }
        glib::ControlFlow::Continue
    });
}

fn refresh_quick_view(app: &Rc<App>) {
    let updater = app.quick_view_refresh.borrow().clone();
    if let Some(updater) = updater {
        updater();
    }
}

fn prompt_first_launch_demo(app: &Rc<App>) {
    let dialog = adw::AlertDialog::builder()
        .heading("Start with a demo roster?")
        .body("No saved roster was found. Load a fictional 10-person Marvel demo roster across 6+ time zones to explore EasyTZ, or start with an empty roster.")
        .build();
    dialog.add_response("empty", "Start empty");
    dialog.add_response("demo", "Load demo roster");
    dialog.set_response_appearance("demo", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("demo"));
    dialog.set_close_response("empty");
    let weak = Rc::downgrade(app);
    dialog.connect_response(Some("demo"), move |_, _| {
        upgrade(&weak, |app| {
            let roster = {
                let state = app.state.borrow();
                roster_view::fictional_roster(state.data.prefs.default_hours.clone())
            };
            let selected = roster.iter().map(|member| member.id.clone()).collect();
            {
                let mut state = app.state.borrow_mut();
                state.data.roster = roster;
                state.selected = selected;
            }
            persist(app);
            refresh(app);
            toast(app, "Loaded fictional demo roster");
        });
    });
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&dialog, &theme_name);
    dialog.present(Some(&app.widgets.window));
}

fn present_planner(app: &Rc<App>, token: Option<&str>) {
    if let Some(token) = token {
        app.widgets.window.set_startup_id(token);
    }
    app.widgets.window.present();
    app.background_hold.borrow_mut().take();
}

fn show_quick_view(app: &Rc<App>) {
    let existing = app
        .quick_window
        .borrow_mut()
        .take()
        .and_then(|weak| weak.upgrade());
    if let Some(existing) = existing {
        existing.close();
    }
    let window = adw::Window::builder()
        .transient_for(&app.widgets.window)
        .title("EasyTZ Quick View")
        .default_width(480)
        .default_height(640)
        .build();
    let header = adw::HeaderBar::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    let content = vertical_box(12);
    content.set_margin_top(12);
    content.set_margin_bottom(18);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let populate: Rc<dyn Fn()> = {
        let app = Rc::downgrade(app);
        let window_weak = window.downgrade();
        let content = content.clone();
        Rc::new(move || {
            let Some(app) = app.upgrade() else {
                return;
            };
            let Some(window) = window_weak.upgrade() else {
                return;
            };
            clear_box(&content);
            let snapshot = make_snapshot(&app.state.borrow(), Timestamp::now());
            let planner_action = |label| {
                let button = recovery_button(&app, label, |app| present_planner(app, None));
                let window = window.downgrade();
                button.connect_clicked(move |_| {
                    if let Some(window) = window.upgrade() {
                        window.close();
                    }
                });
                button
            };
            let heading = wrapping_label(&snapshot.heading);
            heading.add_css_class("title-4");
            content.append(&heading);
            let teammates_group = adw::PreferencesGroup::new();
            teammates_group.set_title("Teammates’ time");
            let (has_selected, selected_meeting_info) = {
                let state = app.state.borrow();
                let selected = selected_members(&state);
                let has_selected = !selected.is_empty();
                let info = if selected.is_empty() {
                    None
                } else {
                    selected_impact_meeting(&state).map(|meeting| {
                        let ref_dt = state.reference.to_datetime(meeting.start);
                        let ref_clock = format!("{:02}:{:02}", ref_dt.hour(), ref_dt.minute());
                        let ref_off = offset_text(&state.reference, meeting.start);
                        let entries = teammate_times_at(meeting.start, &state.reference, &selected);
                        let impacts: BTreeMap<&str, (Tier, bool)> = meeting
                            .squads
                            .iter()
                            .flat_map(|squad| &squad.members)
                            .map(|person| (person.id.as_str(), (person.tier, person.weekend)))
                            .collect();
                        let items: Vec<_> = entries
                            .into_iter()
                            .map(|entry| {
                                let impact = impacts.get(entry.id.as_str()).copied();
                                (entry, impact)
                            })
                            .collect();
                        (ref_clock, ref_off, items)
                    })
                };
                (has_selected, info)
            };
            if let Some((ref_clock, ref_off, items)) = selected_meeting_info {
                teammates_group.set_description(Some(&format!(
                    "Local time at {ref_clock} ({ref_off}) for selected participants."
                )));
                if items.is_empty() {
                    let row = plain_action_row();
                    row.set_title("No valid time zones selected");
                    row.set_subtitle("Check your teammates’ time zones in the planner.");
                    row.add_suffix(&planner_action("Open planner"));
                    teammates_group.add(&row);
                } else {
                    for (entry, impact) in items {
                        let row = plain_action_row();
                        row.add_css_class("quick-view-teammate");
                        row.set_activatable(false);
                        row.set_title(&entry.name);
                        let status_suffix = match impact {
                            Some((tier, true)) => format!(" · {tier} · Weekend"),
                            Some((tier, false)) => format!(" · {tier}"),
                            None => String::new(),
                        };
                        row.set_tooltip_text(Some(&format!(
                            "{} — {} ({}){status_suffix}\n{}",
                            entry.name,
                            entry.tz.replace('_', " "),
                            entry.offset_label,
                            OFFSET_TOOLTIP
                        )));
                        let time_box = horizontal_box(6);
                        time_box.set_valign(gtk::Align::Center);
                        let clock = gtk::Label::new(Some(&entry.local_time));
                        clock.add_css_class("heading");
                        let day = gtk::Label::new(Some(&entry.weekday));
                        day.add_css_class("tier-pill");
                        time_box.append(&clock);
                        time_box.append(&day);
                        row.add_suffix(&time_box);
                        teammates_group.add(&row);
                    }
                }
            } else if !has_selected {
                teammates_group
                    .set_description(Some("Local start time for selected participants."));
                let row = plain_action_row();
                row.set_title("No selected teammates");
                row.set_subtitle(if app.state.borrow().data.roster.is_empty() {
                    "Add or import teammates in the planner."
                } else {
                    "Select teammates in the planner to see local times."
                });
                row.add_suffix(&planner_action("Open planner"));
                teammates_group.add(&row);
            } else {
                teammates_group
                    .set_description(Some("Local start time for selected participants."));
                let row = plain_action_row();
                row.set_title("No start time selected");
                let state = app.state.borrow();
                row.set_subtitle(
                    if state.analysis.is_some() && state.selected_slot.is_some() {
                        "This start falls in a DST gap. Choose an available start in the planner."
                    } else {
                        empty_analysis_text(&state)
                    },
                );
                row.add_suffix(&planner_action("Open planner"));
                teammates_group.add(&row);
            }
            content.append(&teammates_group);
            let meetings_group = adw::PreferencesGroup::new();
            meetings_group.set_title(if snapshot.historical {
                "Historical meeting windows"
            } else {
                "Ranked meeting windows"
            });
            if snapshot.meetings.is_empty() {
                let row = plain_action_row();
                row.set_title("No ranked windows");
                let state = app.state.borrow();
                row.set_subtitle(if state.analysis.is_none() {
                    empty_analysis_text(&state)
                } else if snapshot.historical {
                    "This historical date has no rankable starts. Try another date in the planner."
                } else {
                    "No upcoming starts remain. Choose another date in the planner."
                });
                if has_selected {
                    row.add_suffix(&planner_action("Open planner"));
                }
                meetings_group.add(&row);
            }
            for meeting in snapshot.meetings {
                let row = plain_action_row();
                row.set_title(&meeting.title);
                row.set_activatable(true);
                let weak = Rc::downgrade(&app);
                let quick_weak = window.downgrade();
                let start = meeting.start;
                row.connect_activated(move |_| {
                    upgrade(&weak, |app| {
                        let index = app.state.borrow().analysis.as_ref().and_then(|analysis| {
                            analysis.slots.iter().position(|slot| {
                                slot.meeting
                                    .as_ref()
                                    .is_some_and(|candidate| candidate.start == start)
                            })
                        });
                        if let Some(index) = index {
                            select_slot(app, index);
                            present_planner(app, None);
                            if let Some(quick) = quick_weak.upgrade() {
                                quick.close();
                            }
                        }
                    });
                });
                meetings_group.add(&row);
            }
            content.append(&meetings_group);
        })
    };
    populate();
    *app.quick_view_refresh.borrow_mut() = Some(populate);
    let clamp = adw::Clamp::new();
    clamp.set_child(Some(&content));
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_child(Some(&clamp));
    toolbar.set_content(Some(&scrolled));
    window.set_content(Some(&toolbar));
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&window, &theme_name);
    let weak = Rc::downgrade(app);
    let this_window = window.downgrade();
    window.connect_close_request(move |_| {
        upgrade(&weak, |app| {
            let mut slot = app.quick_window.borrow_mut();
            if slot
                .as_ref()
                .and_then(glib::WeakRef::upgrade)
                .is_some_and(|current| this_window.upgrade().is_some_and(|w| current == w))
            {
                *slot = None;
                *app.quick_view_refresh.borrow_mut() = None;
            }
        });
        glib::Propagation::Proceed
    });
    *app.quick_window.borrow_mut() = Some(window.downgrade());
    window.present();
}

fn install_actions(app: &Rc<App>) {
    let copy = gio::SimpleAction::new("copy-summary", None);
    let weak = Rc::downgrade(app);
    copy.connect_activate(move |_, _| upgrade(&weak, copy_summary));
    app.application.add_action(&copy);
    app.application
        .set_accels_for_action("app.copy-summary", &["<Control><Shift>c"]);

    let roster = gio::SimpleAction::new("roster", None);
    let weak = Rc::downgrade(app);
    roster.connect_activate(move |_, _| upgrade(&weak, open_roster));
    app.application.add_action(&roster);
    app.application
        .set_accels_for_action("app.roster", &["<Control>r"]);

    let preferences = gio::SimpleAction::new("preferences", None);
    let weak = Rc::downgrade(app);
    preferences.connect_activate(move |_, _| upgrade(&weak, open_settings));
    app.application.add_action(&preferences);
    app.application
        .set_accels_for_action("app.preferences", &["<Control>comma"]);

    let prev_slot = gio::SimpleAction::new("previous-slot", None);
    let weak = Rc::downgrade(app);
    prev_slot.connect_activate(move |_, _| upgrade(&weak, |app| step_timeline(app, -1)));
    app.application.add_action(&prev_slot);
    app.application
        .set_accels_for_action("app.previous-slot", &["<Alt>Left"]);

    let next_slot = gio::SimpleAction::new("next-slot", None);
    let weak = Rc::downgrade(app);
    next_slot.connect_activate(move |_, _| upgrade(&weak, |app| step_timeline(app, 1)));
    app.application.add_action(&next_slot);
    app.application
        .set_accels_for_action("app.next-slot", &["<Alt>Right"]);

    let current_time = gio::SimpleAction::new("current-time", None);
    let weak = Rc::downgrade(app);
    current_time.connect_activate(move |_, _| upgrade(&weak, go_to_current_time));
    app.application.add_action(&current_time);
    app.application
        .set_accels_for_action("app.current-time", &["<Control>t"]);

    let quick_view = gio::SimpleAction::new("quick-view", None);
    let weak = Rc::downgrade(app);
    quick_view.connect_activate(move |_, _| upgrade(&weak, show_quick_view));
    app.application.add_action(&quick_view);
    app.application
        .set_accels_for_action("app.quick-view", &["<Control><Shift>q"]);

    let quick_meeting_action = gio::SimpleAction::new("quick-meeting", None);
    let weak = Rc::downgrade(app);
    quick_meeting_action.connect_activate(move |_, _| upgrade(&weak, open_quick_meeting));
    app.application.add_action(&quick_meeting_action);
    app.application
        .set_accels_for_action("app.quick-meeting", &["<Control>m"]);

    let quit = gio::SimpleAction::new("quit", None);
    let application = app.application.clone();
    quit.connect_activate(move |_, _| application.quit());
    app.application.add_action(&quit);
    app.application
        .set_accels_for_action("app.quit", &["<Control>q"]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use easytz_engine::Hours;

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
        let (next, next_start) =
            stepped_wall_clock(date, wall_clock, Some(start), &utc, 1).unwrap();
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
        let (gap, gap_start) =
            stepped_wall_clock(date, wall_clock, Some(start), &new_york, 1).unwrap();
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
        let (_, earlier) =
            stepped_wall_clock(date, wall_clock, Some(start), &reference, 1).unwrap();
        assert_eq!(earlier, Some("2026-11-01T05:30:00Z".parse().unwrap()));

        let date: Date = "2026-11-02".parse().unwrap();
        let start: Timestamp = "2026-11-02T06:30:00Z".parse().unwrap();
        let wall_clock = reference.to_datetime(start);
        let (fold, later) =
            stepped_wall_clock(date, wall_clock, Some(start), &reference, -1).unwrap();
        assert_eq!(later, Some("2026-11-01T06:30:00Z".parse().unwrap()));
        let (_, standard) = stepped_wall_clock(fold.date(), fold, later, &reference, 1).unwrap();
        assert_eq!(standard, Some(start));
        let (_, later_again) =
            stepped_wall_clock(date, wall_clock, standard, &reference, -1).unwrap();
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

    fn wait_until(timeout: Duration, predicate: impl Fn() -> bool) -> bool {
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
        let p = |id: &str, name: &str, tier: Tier, local_minutes: u16, offset_minutes: i32| {
            PersonImpact {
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
            }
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
        let names =
            |list: &[&Member]| -> Vec<String> { list.iter().map(|m| m.name.clone()).collect() };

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
}
