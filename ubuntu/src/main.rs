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
    Analysis, Member, PersonImpact, Tier, analyze, closest_start, current_status_relative,
    hero_time_range, summary, zone, zone_names,
};
use gtk::pango;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use roster_view::{RosterChange, SettingsChange, string_expression};
use storage::{Data, Loaded, load, save};

const APP_ID: &str = "io.github.samkamer.EasyTZ";
const MIN_WINDOW_WIDTH: i32 = 360;
const STACKED_WIDTH: f64 = 840.0;
const COMPACT_WIDTH: f64 = 540.0;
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
    analysis: Option<Analysis>,
    analysis_error: Option<String>,
    storage_error: Option<String>,
    startup_warning: Option<String>,
    save_error: Option<String>,
    quick: Option<tray::QuickView>,
    last_published_minute: i64,
    last_analyzed_today: Date,
    collapsed_impact_groups: BTreeSet<String>,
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
    calendar_button: gtk::MenuButton,
    date_calendar: gtk::Calendar,
    date_popover: gtk::Popover,
    reference_dropdown: gtk::DropDown,
    duration: gtk::DropDown,
    heatmap: heatmap::Heatmap,
    timeline: gtk::DropDown,
    timeline_previous: gtk::Button,
    timeline_next: gtk::Button,
    timeline_note: gtk::Label,
    timeline_actions: gtk::Box,
    workspace: gtk::Box,
    ranked_host: gtk::Box,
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
    quick_meeting_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    calendar_dialog: RefCell<Option<glib::WeakRef<adw::Dialog>>>,
    squad_checks: RefCell<BTreeMap<String, gtk::CheckButton>>,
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
            Ok(app) => {
                INSTANCE.with(|instance| *instance.borrow_mut() = Some(app.clone()));
                install_actions(&app);
                start_tray_timer(&app);
                refresh(&app);
                app.widgets.window.present();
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
    fn new(application: adw::Application) -> Result<Rc<Self>, String> {
        Self::with_data(application, load())
    }

    fn with_data(
        application: adw::Application,
        loaded: Result<Loaded, String>,
    ) -> Result<Rc<Self>, String> {
        let (data, storage_error, startup_warning) = match loaded {
            Ok(Loaded { data, warning }) => (data, None, warning),
            Err(error) => (Data::default(), Some(error), None),
        };
        let reference = zone(&data.prefs.reference)?;
        let mut reference_zones: Vec<String> = zone_names().map(str::to_owned).collect();
        if !reference_zones.iter().any(|z| z == &data.prefs.reference) {
            reference_zones.push(data.prefs.reference.clone());
        }
        reference_zones.sort();
        let now = Timestamp::now();
        let initial = closest_start(now, &reference, true);
        let today = reference.to_datetime(now).date();
        let date = initial
            .map(|start| start.to_zoned(reference.clone()).date())
            .unwrap_or(today);
        let selected = data.roster.iter().map(|member| member.id.clone()).collect();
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
            analysis: None,
            analysis_error: None,
            storage_error,
            startup_warning,
            save_error: None,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: today,
            collapsed_impact_groups: BTreeSet::new(),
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
        let timeline_note = wrapping_label("");
        timeline_note.add_css_class("dim-label");
        let ranked_host = vertical_box(12);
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
            calendar_button,
            date_calendar,
            date_popover,
            reference_dropdown,
            duration,
            heatmap,
            timeline,
            timeline_previous,
            timeline_next,
            timeline_note,
            timeline_actions: horizontal_box(8),
            workspace: horizontal_box(16),
            ranked_host,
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
            quick_meeting_dialog: RefCell::new(None),
            calendar_dialog: RefCell::new(None),
            squad_checks: RefCell::new(BTreeMap::new()),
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
        Ok(app)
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
        top_actions.append(quick_meeting_button);
        top_actions.append(quick_button);
        top_header.append(&top_actions);
        top_card.append(&top_header);

        let controls = gtk::Grid::new();
        controls.set_column_homogeneous(true);
        controls.set_column_spacing(14);
        controls.set_row_spacing(6);
        controls.set_hexpand(true);

        let date_control = control_box("Target meeting date", &self.widgets.calendar_button);
        let duration_control = control_box("Meeting duration", &self.widgets.duration);

        let timeline_controls = horizontal_box(4);
        timeline_controls.append(&self.widgets.timeline_previous);
        timeline_controls.append(&self.widgets.timeline);
        timeline_controls.append(&self.widgets.timeline_next);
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
        let legend = horizontal_box(10);
        legend.append(&legend_item("swatch-core", "Working"));
        legend.append(&legend_item("swatch-stretch", "Stretch"));
        legend.append(&legend_item("swatch-off", "Off-Hours"));
        legend.append(&legend_item("swatch-gap", "DST gap"));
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
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| upgrade(&weak, callback));
            self.widgets.selection_actions.append(&button);
        }
        let manage_button = gtk::Button::with_label("Manage roster");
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
        left_pane.set_hexpand(false);
        left_pane.set_width_request(380);
        left_pane.append(&self.widgets.summary_host);
        left_pane.append(&self.widgets.ranked_host);
        let right_pane = vertical_box(16);
        right_pane.set_hexpand(true);
        right_pane.append(&self.widgets.impact_host);
        workspace.append(&left_pane);
        workspace.append(&right_pane);
        content.append(workspace);

        let left_ref = left_pane.clone();
        let right_ref = right_pane.clone();
        let summary_ref = self.widgets.summary_host.clone();
        let ranked_ref = self.widgets.ranked_host.clone();
        let impact_ref = self.widgets.impact_host.clone();
        workspace.connect_orientation_notify(move |ws| {
            let ws = ws.clone();
            let left = left_ref.clone();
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
                    ws.reorder_child_after(&left, None::<&gtk::Widget>);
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
            breakpoint.add_setter(&left_pane, "width-request", Some(&(-1).to_value()));
            breakpoint.add_setter(&left_pane, "hexpand", Some(&true.to_value()));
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
                    let same_month = {
                        let mut state = app.state.borrow_mut();
                        let same =
                            state.date.year() == date.year() && state.date.month() == date.month();
                        state.date = date;
                        state.selected_slot = None;
                        state.selected_start = None;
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
            if selected_slot.is_none() {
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
    clear_box(&app.widgets.empty_host);
    clear_box(&app.widgets.ranked_host);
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
                "Select or deselect the entire {squad} squad"
            )));
            let weak = Rc::downgrade(app);
            let squad_name = squad.clone();
            check.connect_toggled(move |check| {
                upgrade(&weak, |app| {
                    if app.updating.get() {
                        return;
                    }
                    let mut state = app.state.borrow_mut();
                    let member_ids: Vec<String> = state
                        .data
                        .roster
                        .iter()
                        .filter(|m| m.squad == squad_name)
                        .map(|m| m.id.clone())
                        .collect();
                    let active = check.is_active();
                    for id in member_ids {
                        if active {
                            state.selected.insert(id);
                        } else {
                            state.selected.remove(&id);
                        }
                    }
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
    render_summary(app, &state);
    render_impact(app, &state);
}

fn render_timeline(app: &Rc<App>, state: &Planner) {
    app.widgets.heatmap.update(
        state.analysis.as_ref(),
        state.selected_slot,
        state.data.prefs.duration,
    );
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

fn render_ranked(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Top 5 windows");
    if let Some(analysis) = &state.analysis {
        group.set_description(Some(if analysis.historical {
            "Historical results · not upcoming recommendations"
        } else {
            "Best eligible starts · check one to select it or expand for squad impact"
        }));
        if analysis.ranked.is_empty() {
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
        for (position, slot_index) in analysis.ranked.iter().copied().take(5).enumerate() {
            let Some(slot) = analysis.slots.get(slot_index) else {
                continue;
            };
            let Some(meeting) = &slot.meeting else {
                continue;
            };
            let row = plain_expander_row();
            let (mut range, _) = hero_time_range(&state.reference, meeting.start, meeting.end);
            let start_offset = easytz_engine::offset_text(&state.reference, meeting.start);
            let end_offset = easytz_engine::offset_text(&state.reference, meeting.end);
            if start_offset != end_offset {
                range.push_str(&format!(" ({start_offset} → {end_offset})"));
            } else if slot.label.contains(' ') {
                range.push_str(&format!(" ({start_offset})"));
            }
            let title = format!(
                "#{} · {range} · {}",
                position + 1,
                score_text(meeting.totals.score())
            );
            row.set_title(&title);
            row.set_subtitle(&totals_text(&meeting.totals));
            let selected = state.selected_slot == Some(slot_index);
            row.set_expanded(selected);
            let select = gtk::CheckButton::new();
            select.set_valign(gtk::Align::Center);
            select.set_active(selected);
            select.set_tooltip_text(Some("Select meeting window"));
            select.update_property(&[gtk::accessible::Property::Label(&format!(
                "Select meeting window {title}"
            ))]);
            let weak = Rc::downgrade(app);
            select.connect_toggled(move |check| {
                if !selected && check.is_active() {
                    upgrade(&weak, |app| select_slot(app, slot_index));
                } else if selected && !check.is_active() {
                    check.set_active(true);
                }
            });
            row.add_suffix(&select);
            for squad in &meeting.squads {
                let squad_row = plain_action_row();
                squad_row.set_title(&format!(
                    "{} · {}",
                    squad.name,
                    score_text(squad.totals.score())
                ));
                squad_row.set_subtitle(&totals_text(&squad.totals));
                row.add_row(&squad_row);
            }
            group.add(&row);
        }
    } else {
        let row = plain_action_row();
        row.set_title("No ranked windows");
        row.set_subtitle(empty_analysis_text(state));
        group.add(&row);
    }
    app.widgets.ranked_host.append(&group);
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
            toast(app, "Meeting summary copied to the clipboard");
        }
        (None, _) => toast(app, "Select an available meeting before copying"),
        (_, None) => toast(app, "Copy failed: no display clipboard is available"),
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
    copy.set_sensitive(enabled);
    let weak = Rc::downgrade(app);
    copy.connect_clicked(move |_| upgrade(&weak, copy_summary));
    actions.append(&copy);
    let schedule = gtk::Button::with_label("Schedule meeting");
    schedule.add_css_class("suggested-action");
    schedule.set_sensitive(enabled);
    schedule.set_tooltip_text(Some("Review a draft to open in Google Calendar"));
    let weak = Rc::downgrade(app);
    schedule.connect_clicked(move |_| upgrade(&weak, schedule_meeting));
    actions.append(&schedule);
    match selected {
        Some(slot) => {
            if let Some(meeting) = &slot.meeting {
                let (hero_time_text, relative_offset) =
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
                let reference_sub = wrapping_label(&format!(
                    "{} · {relative_offset} (reference)",
                    state.data.prefs.reference.replace('_', " ")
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
            row.set_subtitle(empty_analysis_text(state));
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

fn person_impact_row(
    app: &Rc<App>,
    member: &Member,
    impact: Option<&PersonImpact>,
    selected: bool,
    view_mode: &str,
) -> adw::ActionRow {
    let row = plain_action_row();
    row.add_css_class("impact-person");
    row.set_title(&member.name);
    let mut details = vec![member.city_label()];
    if view_mode != "zone" {
        details.push(member.tz.replace('_', " "));
    }
    if view_mode != "squad" {
        details.push(member.squad.clone());
    }
    let details = details.join(" · ");
    if let Some(person) = impact {
        row.set_subtitle(&format!("{}\n{details}", person.local_range));
    } else {
        row.set_subtitle(&details);
    }

    let check = gtk::CheckButton::new();
    check.set_valign(gtk::Align::Center);
    check.set_active(selected);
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
    row.add_prefix(&check);
    row.set_activatable_widget(Some(&check));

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
        row.add_suffix(&badges);
    }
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

fn render_impact(app: &Rc<App>, state: &Planner) {
    let view_mode = state.data.prefs.roster_view.as_str();
    let header = wrapping_label("Teammate impact · Only checked teammates count toward scoring");
    header.add_css_class("caption-heading");
    header.add_css_class("dim-label");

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
    }
    view_bar.set_halign(gtk::Align::Start);
    app.widgets
        .workspace
        .bind_property("orientation", &view_bar, "orientation")
        .sync_create()
        .build();
    let group = adw::PreferencesGroup::new();
    let host = vertical_box(8);
    host.append(&header);
    host.append(&view_bar);
    host.append(&group);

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
    let member_row = |member: &Member| {
        person_impact_row(app, member, impact(member), is_selected(member), view_mode)
    };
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
        group.add(&row);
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
            zones.sort_by_key(|(_, people)| {
                let offset = people
                    .iter()
                    .find_map(|member| impact(member).map(|p| p.offset_minutes));
                (offset.is_none(), offset)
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
                group.add(&row);
            }
        }
        "flat" => {
            match state.data.prefs.flat_sort.as_str() {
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
            for member in people {
                group.add(&member_row(member));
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
                    group.add(&row);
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
    analyze(
        state.date,
        &state.reference,
        state.data.prefs.duration,
        &state.data.roster,
        state.data.prefs.penalize_weekend,
        meeting.start,
    )
    .ok()?
    .slots
    .into_iter()
    .filter_map(|slot| slot.meeting)
    .find(|preview| preview.start == meeting.start)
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
    }
    app.updating.set(true);
    render(app);
    app.updating.set(false);
    publish_snapshot(app);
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
                save(&candidate)?;
            }
            {
                let mut state = app.state.borrow_mut();
                match change {
                    RosterChange::Selection(selected) => {
                        state.selected = selected;
                    }
                    RosterChange::Roster {
                        roster,
                        selected,
                        default_hours,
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
        if !storage_blocked {
            save(&candidate)?;
        }
        let old_reference = app.state.borrow().data.prefs.reference.clone();
        {
            let mut state = app.state.borrow_mut();
            state.data = candidate;
        }
        apply_theme(&app);
        if app.state.borrow().data.prefs.reference != old_reference {
            let name = app.state.borrow().data.prefs.reference.clone();
            match zone(&name) {
                Ok(reference) => {
                    let mut state = app.state.borrow_mut();
                    state.startup_warning = None;
                    state.reference = reference;
                    state.selected_slot = None;
                }
                Err(error) => {
                    toast(
                        &app,
                        &format!("Saved reference zone is unsupported: {error}"),
                    );
                }
            }
        }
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
    let mut squads: BTreeMap<String, (usize, usize, usize, Vec<String>)> = BTreeMap::new();
    for member in &state.data.roster {
        if !state.selected.contains(&member.id) {
            continue;
        }
        let entry = squads.entry(member.squad.clone()).or_default();
        let status = match current_status_relative(member, now, &state.reference) {
            Ok((local, tier)) => {
                match tier {
                    Tier::Core => entry.0 += 1,
                    Tier::Stretch => entry.1 += 1,
                    Tier::Off => entry.2 += 1,
                }
                format!("{} · {} · {}", member.name, local, tier)
            }
            Err(error) => format!("{} · current time unavailable: {error}", member.name),
        };
        entry.3.push(status);
    }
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
            "Meeting date: {} · Reference: {} · {} min · {} selected{} · offsets relative to reference",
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
        squads: squads
            .into_iter()
            .map(
                |(name, (working, stretch, off_hours, members))| tray::Squad {
                    name,
                    working,
                    stretch,
                    off_hours,
                    members,
                },
            )
            .collect(),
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
            }
        }
        glib::ControlFlow::Continue
    });
}

fn present_planner(app: &Rc<App>, token: Option<&str>) {
    if let Some(token) = token {
        app.widgets.window.set_startup_id(token);
    }
    app.widgets.window.present();
    app.background_hold.borrow_mut().take();
}

fn show_quick_view(app: &Rc<App>) {
    let snapshot = make_snapshot(&app.state.borrow(), Timestamp::now());
    let window = adw::Window::builder()
        .transient_for(&app.widgets.window)
        .title("EasyTZ Quick View")
        .default_width(480)
        .default_height(640)
        .build();
    let header = adw::HeaderBar::new();
    let planner_action = |label| {
        let button = recovery_button(app, label, |app| present_planner(app, None));
        let window = window.downgrade();
        button.connect_clicked(move |_| {
            if let Some(window) = window.upgrade() {
                window.close();
            }
        });
        button
    };
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    let content = vertical_box(12);
    content.set_margin_top(12);
    content.set_margin_bottom(18);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let heading = wrapping_label(&snapshot.heading);
    heading.add_css_class("title-4");
    content.append(&heading);
    let current_note =
        wrapping_label("Current-time working-hour status, not full-duration meeting impact.");
    current_note.add_css_class("dim-label");
    content.append(&current_note);
    let current_group = adw::PreferencesGroup::new();
    current_group.set_title("Squads now");
    let has_selected = !snapshot.squads.is_empty();
    if !has_selected {
        let row = plain_action_row();
        row.set_title("No selected teammates");
        row.set_subtitle(if app.state.borrow().data.roster.is_empty() {
            "Add or import teammates in the planner."
        } else {
            "Select teammates in the planner to see local times."
        });
        row.add_suffix(&planner_action("Open planner"));
        current_group.add(&row);
    }
    for squad in snapshot.squads {
        let row = plain_expander_row();
        row.set_title(&squad.label());
        for member in squad.members {
            let member_row = plain_action_row();
            member_row.set_title(&member);
            row.add_row(&member_row);
        }
        current_group.add(&row);
    }
    content.append(&current_group);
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
        let weak = Rc::downgrade(app);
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
    let clamp = adw::Clamp::new();
    clamp.set_child(Some(&content));
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_child(Some(&clamp));
    toolbar.set_content(Some(&scrolled));
    window.set_content(Some(&toolbar));
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&window, &theme_name);
    let weak = Rc::downgrade(app);
    window.connect_close_request(move |_| {
        upgrade(&weak, |app| {
            *app.quick_window.borrow_mut() = None;
        });
        glib::Propagation::Proceed
    });
    *app.quick_window.borrow_mut() = Some(window.downgrade());
    window.present();
    apply_slate_class(&window, &theme_name);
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
            analysis: Some(analysis),
            analysis_error: None,
            storage_error: None,
            startup_warning: None,
            save_error: None,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: date,
            collapsed_impact_groups: BTreeSet::new(),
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
        assert_eq!(app.widgets.window.width(), MIN_WINDOW_WIDTH);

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
        settle_layout();
        assert_eq!(title_row.orientation(), gtk::Orientation::Horizontal);
        let actions = actions();
        assert_eq!(actions.orientation(), gtk::Orientation::Horizontal);
        let (copy, schedule) = buttons();
        assert!(copy.is_sensitive() && schedule.is_sensitive());
        let left_pane = app.widgets.ranked_host.parent().unwrap();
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
            }),
        )
        .unwrap();
        let rows = || -> BTreeMap<String, adw::ActionRow> {
            descendants(app.widgets.impact_host.upcast_ref())
                .into_iter()
                .filter(|widget| widget.has_css_class("impact-person"))
                .filter_map(|widget| widget.downcast::<adw::ActionRow>().ok())
                .map(|row| (row.title().to_string(), row))
                .collect()
        };
        let check = |row: &adw::ActionRow| {
            row.activatable_widget()
                .and_downcast::<gtk::CheckButton>()
                .unwrap()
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
            assert!(rows()["Bob"].subtitle().unwrap().contains("Sun 10:00"));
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
            assert!(!bob.subtitle().unwrap().contains("Sun 10:00"));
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
            analysis: Some(analysis),
            analysis_error: None,
            storage_error: None,
            startup_warning: None,
            save_error: None,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: date,
            collapsed_impact_groups: BTreeSet::new(),
        };
        let snapshot = make_snapshot(&state, now);
        assert!(snapshot.heading.contains("offsets relative to reference"));
        assert_eq!(
            snapshot.squads[0].label(),
            "Team · Working 0 · Stretch 0 · Off-Hours 1"
        );
        assert!(snapshot.squads[0].members[0].contains("Sun 10:45 ref time +09:45"));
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
            make_snapshot(&state, later).squads[0].members[0].contains("Sun 11:45 ref time +10:45")
        );
    }

    #[test]
    fn snapshot_counts_current_working_stretch_and_off_hours_per_squad() {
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
            analysis: None,
            analysis_error: None,
            storage_error: None,
            startup_warning: None,
            save_error: None,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: date,
            collapsed_impact_groups: BTreeSet::new(),
        };
        let snapshot = make_snapshot(&state, now);
        assert_eq!(snapshot.squads.len(), 2);
        assert_eq!(
            snapshot.squads[0].label(),
            "Alpha · Working 1 · Stretch 1 · Off-Hours 1"
        );
        assert_eq!(snapshot.squads[0].members.len(), 4);
        assert_eq!(
            snapshot.squads[1].label(),
            "Beta · Working 0 · Stretch 0 · Off-Hours 1"
        );
        assert_eq!(snapshot.squads[1].members.len(), 1);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn quick_view_shows_squad_counts_and_activates_ranked_rows_without_open_button() {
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
        data.roster = vec![Member {
            id: "alice".into(),
            name: "Alice".into(),
            squad: "Design".into(),
            city: "London".into(),
            tz: "UTC".into(),
            email: None,
            is_self: false,
            hours: Default::default(),
        }];
        let app = App::with_data(
            application,
            Ok(Loaded {
                data,
                warning: None,
            }),
        )
        .unwrap();
        {
            let mut state = app.state.borrow_mut();
            state.date = "2026-11-27".parse().unwrap();
            state.selected_slot = None;
            state.selected_start = None;
        }
        refresh(&app);
        let second_ranked = app.state.borrow().analysis.as_ref().unwrap().ranked[1];
        let expected_title = make_snapshot(&app.state.borrow(), Timestamp::now()).meetings[1]
            .title
            .clone();
        show_quick_view(&app);
        settle_layout();
        let quick = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|item| item.downcast::<gtk::Window>().ok())
            .find(|win| win.title().as_deref() == Some("EasyTZ Quick View"))
            .unwrap();
        let all = descendants(quick.upcast_ref());
        assert!(all.iter().any(|widget| {
            widget
                .downcast_ref::<adw::ExpanderRow>()
                .is_some_and(|row| {
                    let title = row.title();
                    title.starts_with("Design · Working ")
                        && title.contains(" · Stretch ")
                        && title.contains(" · Off-Hours ")
                })
        }));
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

    fn settle_layout() {
        let context = glib::MainContext::default();
        let until = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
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
        assert_eq!(widgets.window.width(), MIN_WINDOW_WIDTH);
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
        let picked = glib::DateTime::from_utc(2026, 11, 29, 12, 0, 0.0).unwrap();
        widgets.date_calendar.select_day(&picked);
        assert_eq!(widgets.date_label.text(), "Sun 29 Nov 2026");
        go_to_current_time(&app);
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
        settle_layout();
        assert_eq!(
            widgets.workspace.orientation(),
            gtk::Orientation::Horizontal
        );
        widgets.window.close();
    }
}
