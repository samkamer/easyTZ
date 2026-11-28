mod heatmap;
mod roster_view;
mod storage;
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
    Analysis, Member, PersonImpact, Tier, analyze, closest_start, current_status, hero_time_range,
    summary, utc_label, zone, zone_names,
};
use gtk::pango;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use roster_view::{RosterChange, SettingsChange, string_expression};
use storage::{Data, Loaded, load, save};

const APP_ID: &str = "io.github.samkamer.EasyTZ";
const APP_LOGO_SVG: &[u8] = include_bytes!("../io.github.samkamer.EasyTZ.svg");
const APP_CSS: &str = "
.metric-tile {
  padding: 10px 12px;
  border-radius: 8px;
  background-color: alpha(currentColor, 0.05);
}
.metric-core {
  background-color: rgba(16, 185, 129, 0.14);
}
.metric-stretch {
  background-color: rgba(245, 158, 11, 0.15);
}
.metric-off {
  background-color: rgba(225, 29, 72, 0.13);
}
.hero-time-big {
  font-family: monospace;
  font-size: 1.55em;
  font-weight: 700;
  color: @accent_color;
}
.hero-utc {
  font-family: monospace;
  font-size: 0.85em;
}
.participants-panel {
  padding: 10px 12px;
  border-radius: 8px;
  background-color: alpha(currentColor, 0.035);
}
.tier-pill {
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 0.85em;
  font-weight: 700;
}
.tier-core {
  background-color: rgba(16, 185, 129, 0.18);
  color: #10b981;
}
.tier-stretch {
  background-color: rgba(245, 158, 11, 0.20);
  color: #d97706;
}
.tier-off {
  background-color: rgba(225, 29, 72, 0.16);
  color: #e11d48;
}
.tier-wknd {
  background-color: rgba(168, 85, 247, 0.18);
  color: #a855f7;
}
.legend-swatch {
  min-width: 10px;
  min-height: 10px;
  border-radius: 2px;
}
.swatch-core { background-color: #10b981; }
.swatch-stretch { background-color: #f59e0b; }
.swatch-off { background-color: rgba(225, 29, 72, 0.65); }
.swatch-gap { background-color: alpha(currentColor, 0.22); }
.planner-card {
  padding: 14px 16px;
}
";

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
    banner_dismissed: bool,
    quick: Option<tray::QuickView>,
    last_published_minute: i64,
    last_analyzed_today: Date,
    expanded_squads: BTreeSet<String>,
}

struct Widgets {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    brand_subtitle: gtk::Label,
    banner: adw::Banner,
    indicator_banner: adw::Banner,
    empty_host: gtk::Box,
    squad_flow: gtk::FlowBox,
    selection_label: gtk::Label,
    date_entry: gtk::Entry,
    date_calendar: gtk::Calendar,
    date_popover: gtk::Popover,
    date_error: gtk::Label,
    reference_dropdown: gtk::DropDown,
    duration: gtk::DropDown,
    weekend: gtk::CheckButton,
    heatmap: heatmap::Heatmap,
    timeline: gtk::DropDown,
    timeline_previous: gtk::Button,
    timeline_next: gtk::Button,
    timeline_note: gtk::Label,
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
    squad_checks: RefCell<BTreeMap<String, gtk::CheckButton>>,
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
        let (data, storage_error, startup_warning) = match load() {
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
            banner_dismissed: false,
            quick: None,
            last_published_minute: i64::MIN,
            last_analyzed_today: today,
            expanded_squads: BTreeSet::new(),
        };

        if let Some(display) = gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(APP_CSS);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let window = adw::ApplicationWindow::builder()
            .application(&application)
            .title("EasyTZ")
            .icon_name(APP_ID)
            .default_width(1240)
            .default_height(860)
            .width_request(360)
            .height_request(480)
            .build();
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let brand = horizontal_box(10);
        brand.set_valign(gtk::Align::Center);
        if let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from_static(APP_LOGO_SVG)) {
            let logo = gtk::Image::from_paintable(Some(&texture));
            logo.set_pixel_size(30);
            logo.set_valign(gtk::Align::Center);
            brand.append(&logo);
        }
        let brand_text = vertical_box(0);
        brand_text.set_valign(gtk::Align::Center);
        let brand_title = gtk::Label::new(Some("EasyTZ"));
        brand_title.set_xalign(0.0);
        brand_title.add_css_class("title-4");
        let brand_subtitle = gtk::Label::new(Some("Easy Timezone Sync for Global Teams"));
        brand_subtitle.set_xalign(0.0);
        brand_subtitle.set_ellipsize(pango::EllipsizeMode::End);
        brand_subtitle.add_css_class("caption");
        brand_subtitle.add_css_class("dim-label");
        brand_text.append(&brand_title);
        brand_text.append(&brand_subtitle);
        brand.append(&brand_text);
        header.pack_start(&brand);

        let quick_button = gtk::Button::with_label("Quick view");
        quick_button.set_tooltip_text(Some("Current squad times and ranked meeting windows"));
        header.pack_end(&quick_button);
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
        squad_flow.set_homogeneous(true);
        let selection_label = gtk::Label::new(None);
        selection_label.set_xalign(0.0);
        selection_label.add_css_class("dim-label");

        let date_entry = gtk::Entry::new();
        date_entry.set_placeholder_text(Some("YYYY-MM-DD"));
        date_entry.set_max_length(10);
        date_entry.set_width_chars(12);
        date_entry.set_tooltip_text(Some("Meeting date in the reference time zone"));
        date_entry.set_input_purpose(gtk::InputPurpose::FreeForm);
        let date_calendar = gtk::Calendar::new();
        let date_popover = gtk::Popover::new();
        date_popover.set_child(Some(&date_calendar));
        let date_error = error_label();
        date_entry.update_relation(&[gtk::accessible::Relation::DescribedBy(&[
            date_error.upcast_ref()
        ])]);

        let duration = gtk::DropDown::from_strings(&["30 minutes", "60 minutes", "90 minutes"]);
        duration.set_tooltip_text(Some("Elapsed meeting duration"));
        let weekend = gtk::CheckButton::with_label("Penalize local weekends");
        weekend.set_tooltip_text(Some(
            "Cap contributions for meetings touching Saturday or Sunday",
        ));

        let app_weak_slot: Rc<RefCell<Weak<App>>> = Rc::new(RefCell::new(Weak::new()));
        let heatmap = heatmap::Heatmap::new({
            let app_weak_slot = app_weak_slot.clone();
            move |idx| {
                let weak = app_weak_slot.borrow().clone();
                upgrade(&weak, |app| select_slot(app, idx));
            }
        });
        let timeline = gtk::DropDown::new(None::<gtk::StringList>, None::<gtk::Expression>);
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
            window,
            toasts,
            brand_subtitle,
            banner,
            indicator_banner,
            empty_host,
            squad_flow,
            selection_label,
            date_entry,
            date_calendar,
            date_popover,
            date_error,
            reference_dropdown,
            duration,
            weekend,
            heatmap,
            timeline,
            timeline_previous,
            timeline_next,
            timeline_note,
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
            squad_checks: RefCell::new(BTreeMap::new()),
        });
        *app_weak_slot.borrow_mut() = Rc::downgrade(&app);
        app.build_layout(&header);
        app.connect_controls(&quick_button, &settings_button);
        apply_theme(&app.state.borrow().data.prefs.theme);
        if indicator_enabled {
            start_indicator(&app);
        }
        Ok(app)
    }

    fn build_layout(self: &Rc<Self>, header: &adw::HeaderBar) {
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
        let top_title = gtk::Label::new(Some("Meeting Pain Scale Across Timezones"));
        top_title.set_xalign(0.0);
        top_title.set_hexpand(true);
        top_title.add_css_class("title-4");
        top_header.append(&top_title);
        self.widgets.weekend.set_valign(gtk::Align::Center);
        top_header.append(&self.widgets.weekend);
        top_card.append(&top_header);

        let controls = gtk::Grid::new();
        controls.set_column_homogeneous(true);
        controls.set_column_spacing(14);
        controls.set_row_spacing(6);
        controls.set_hexpand(true);

        self.widgets.date_entry.set_hexpand(true);
        let date_row = horizontal_box(4);
        date_row.set_hexpand(true);
        date_row.append(&self.widgets.date_entry);
        let calendar_btn = gtk::MenuButton::builder()
            .icon_name("x-office-calendar-symbolic")
            .popover(&self.widgets.date_popover)
            .tooltip_text("Pick meeting date from calendar")
            .build();
        calendar_btn.update_property(&[gtk::accessible::Property::Label("Choose meeting date")]);
        date_row.append(&calendar_btn);
        let date_control =
            control_box_labeled("Target meeting date", &date_row, &self.widgets.date_entry);
        date_control.append(&self.widgets.date_error);
        controls.attach(&date_control, 0, 0, 1, 1);

        let reference_control =
            control_box("Reference time zone", &self.widgets.reference_dropdown);
        controls.attach(&reference_control, 1, 0, 1, 1);

        self.widgets.duration.set_hexpand(true);
        controls.attach(
            &control_box("Meeting duration", &self.widgets.duration),
            2,
            0,
            1,
            1,
        );

        let now_button = gtk::Button::with_label("Show current time slot");
        now_button.set_hexpand(true);
        now_button.set_tooltip_text(Some(
            "Select the latest valid half-hour start at or before now (Ctrl+T)",
        ));
        let weak = Rc::downgrade(self);
        now_button.connect_clicked(move |_| upgrade(&weak, go_to_current_time));
        controls.attach(&control_box("Quick jump", &now_button), 3, 0, 1, 1);
        top_card.append(&controls);

        let participants_panel = vertical_box(8);
        participants_panel.add_css_class("participants-panel");
        let participant_header = horizontal_box(8);
        participant_header.set_valign(gtk::Align::Center);
        let participant_title = gtk::Label::new(Some("Proposed meeting participants"));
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
            participant_header.append(&button);
        }
        let manage_button = gtk::Button::with_label("Manage roster");
        let weak = Rc::downgrade(self);
        manage_button.connect_clicked(move |_| upgrade(&weak, open_roster));
        participant_header.append(&manage_button);
        participants_panel.append(&participant_header);
        participants_panel.append(&self.widgets.squad_flow);
        top_card.append(&participants_panel);

        let heatmap_header = horizontal_box(12);
        let heatmap_title = gtk::Label::new(Some("24-hour availability"));
        heatmap_title.add_css_class("heading");
        heatmap_title.set_hexpand(true);
        heatmap_title.set_xalign(0.0);
        heatmap_header.append(&heatmap_title);
        heatmap_header.append(&legend_item("swatch-core", "Core"));
        heatmap_header.append(&legend_item("swatch-stretch", "Stretch"));
        heatmap_header.append(&legend_item("swatch-off", "Off-Hours"));
        heatmap_header.append(&legend_item("swatch-gap", "DST gap"));
        top_card.append(&heatmap_header);
        top_card.append(self.widgets.heatmap.widget());

        let timeline_controls = horizontal_box(8);
        timeline_controls.append(&self.widgets.timeline_previous);
        timeline_controls.append(&self.widgets.timeline);
        timeline_controls.append(&self.widgets.timeline_next);
        top_card.append(&timeline_controls);
        top_card.append(&self.widgets.timeline_note);
        content.append(&top_card);

        let workspace = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        workspace.set_hexpand(true);
        let left_pane = vertical_box(12);
        left_pane.set_hexpand(false);
        left_pane.set_width_request(360);
        left_pane.append(&self.widgets.ranked_host);
        let right_pane = vertical_box(16);
        right_pane.set_hexpand(true);
        right_pane.append(&self.widgets.summary_host);
        right_pane.append(&self.widgets.impact_host);
        workspace.append(&left_pane);
        workspace.append(&right_pane);
        content.append(&workspace);

        let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            840.0,
            adw::LengthUnit::Sp,
        ));
        breakpoint.add_setter(
            &workspace,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(&left_pane, "hexpand", Some(&true.to_value()));
        self.widgets.window.add_breakpoint(breakpoint);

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
        settings_button: &gtk::Button,
    ) {
        let weak = Rc::downgrade(self);
        settings_button.connect_clicked(move |_| upgrade(&weak, open_settings));
        let weak = Rc::downgrade(self);
        quick_button.connect_clicked(move |_| upgrade(&weak, show_quick_view));

        let weak = Rc::downgrade(self);
        self.widgets.date_entry.connect_activate(move |_| {
            upgrade(&weak, commit_date);
        });
        let date_focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        date_focus.connect_leave(move |_| upgrade(&weak, commit_date));
        self.widgets.date_entry.add_controller(date_focus);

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
                    {
                        let mut state = app.state.borrow_mut();
                        state.date = date;
                        state.selected_slot = None;
                        state.selected_start = None;
                    }
                    app.widgets.date_popover.popdown();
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
        self.widgets.weekend.connect_toggled(move |check| {
            upgrade(&weak, |app| {
                if app.updating.get() {
                    return;
                }
                app.state.borrow_mut().data.prefs.penalize_weekend = check.is_active();
                persist(app);
                refresh(app);
            });
        });
        let weak = Rc::downgrade(self);
        self.widgets
            .timeline
            .connect_selected_notify(move |dropdown| {
                upgrade(&weak, |app| {
                    if app.updating.get() || dropdown.selected() == gtk::INVALID_LIST_POSITION {
                        return;
                    }
                    select_slot(app, dropdown.selected() as usize);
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
                let mut state = app.state.borrow_mut();
                state.save_error = None;
                state.banner_dismissed = true;
                drop(state);
                app.widgets.banner.set_revealed(false);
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

fn legend_item(swatch_class: &str, text: &str) -> gtk::Box {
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
    let lbl = gtk::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("caption");
    lbl.add_css_class("dim-label");
    tile.append(&val);
    tile.append(&lbl);
    tile
}

fn control_box<W: IsA<gtk::Widget>>(title: &str, widget: &W) -> gtk::Box {
    control_box_labeled(title, widget, widget)
}

fn control_box_labeled<C: IsA<gtk::Widget>, T: IsA<gtk::Widget>>(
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

fn error_label() -> gtk::Label {
    let label = wrapping_label("");
    label.add_css_class("error");
    label.add_css_class("caption");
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
        if !state.data.roster.is_empty() && !state.selected.is_empty() {
            let members = selected_members(&state);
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
            state.selected_start = None;
        }
    }
    render(app);
    app.updating.set(false);
    publish_snapshot(app);
}

fn render(app: &Rc<App>) {
    clear_box(&app.widgets.empty_host);
    clear_box(&app.widgets.ranked_host);
    clear_box(&app.widgets.summary_host);
    clear_box(&app.widgets.impact_host);
    let state = app.state.borrow();

    app.widgets.date_entry.set_text(&state.date.to_string());
    app.widgets.date_error.set_text("");
    app.widgets.date_entry.remove_css_class("error");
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
        .weekend
        .set_active(state.data.prefs.penalize_weekend);
    app.widgets.selection_label.set_text(&format!(
        "{} of {} teammates selected · selected-only scoring",
        state.selected.len(),
        state.data.roster.len()
    ));
    let brand_sub = if state.data.roster.is_empty() {
        "Easy Timezone Sync for Global Teams".to_string()
    } else {
        let zones: BTreeSet<&str> = state.data.roster.iter().map(|m| m.tz.as_str()).collect();
        let sqs: BTreeSet<&str> = state.data.roster.iter().map(|m| m.squad.as_str()).collect();
        format!(
            "Easy Timezone Sync for Global Teams · {} teammates across {} zones & {} squads",
            state.data.roster.len(),
            zones.len(),
            sqs.len()
        )
    };
    app.widgets.brand_subtitle.set_text(&brand_sub);

    if let Some(error) = &state.storage_error {
        app.widgets.banner.set_title(&format!(
            "Storage could not be loaded: {error}. Existing data has not been overwritten; changes are session-only."
        ));
        app.widgets.banner.set_button_label(Some("Dismiss"));
        app.widgets.banner.set_revealed(!state.banner_dismissed);
    } else if let Some(error) = &state.save_error {
        app.widgets.banner.set_title(&format!(
            "Could not save changes: {error}. Previous stored data was not replaced."
        ));
        app.widgets.banner.set_button_label(Some("Dismiss"));
        app.widgets.banner.set_revealed(true);
    } else if let Some(warning) = &state.startup_warning {
        app.widgets.banner.set_title(warning);
        app.widgets.banner.set_button_label(Some("Dismiss"));
        app.widgets.banner.set_revealed(!state.banner_dismissed);
    } else {
        app.widgets.banner.set_revealed(false);
    }

    if state.data.roster.is_empty() {
        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("system-users-symbolic"));
        empty.set_title("Start with your squad");
        empty.set_description(Some(
            "Add or import teammates. A fictional demo roster is available only by explicit opt-in in the Roster dialog.",
        ));
        let button = gtk::Button::with_label("Open Roster");
        button.set_halign(gtk::Align::Center);
        button.add_css_class("suggested-action");
        let weak = Rc::downgrade(app);
        button.connect_clicked(move |_| upgrade(&weak, open_roster));
        empty.set_child(Some(&button));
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
                check.set_label(Some(&format!("{squad} · {count}/{}", ids.len())));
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
            let check = gtk::CheckButton::with_label(&format!("{squad} · {count}/{}", ids.len()));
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
    let model = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
    app.widgets.timeline.set_model(Some(&model));
    app.widgets.timeline.set_selected(
        state
            .selected_slot
            .map(|index| index as u32)
            .unwrap_or(gtk::INVALID_LIST_POSITION),
    );
    let count = labels.len();
    app.widgets.timeline_previous.set_sensitive(count > 0);
    app.widgets.timeline_next.set_sensitive(count > 0);
    let note = if state.data.roster.is_empty() {
        "Add teammates to analyze the timeline.".to_string()
    } else if state.selected.is_empty() {
        "No participants selected. Choose a squad or use All to see scored windows.".to_string()
    } else if let Some(error) = &state.analysis_error {
        format!("Unable to analyze this date: {error}")
    } else {
        format!(
            "Click or drag across the heatmap, or step through {count} slots. DST gaps are unavailable; repeated fold starts are separate and include offsets."
        )
    };
    app.widgets.timeline_note.set_text(&note);
}

fn render_ranked(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Top 5 windows");
    if let Some(analysis) = &state.analysis {
        group.set_description(Some(if analysis.historical {
            "Historical results · not upcoming recommendations"
        } else {
            "Best eligible starts · expand for squad impact or click Select"
        }));
        if analysis.ranked.is_empty() {
            let row = plain_action_row();
            row.set_title("No eligible windows");
            row.set_subtitle(if analysis.historical {
                "This historical date has no rankable starts."
            } else {
                "No upcoming valid starts remain on this date. Try another date or Current time."
            });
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
            row.set_title(&format!(
                "#{} · {} · {}",
                position + 1,
                slot.label,
                score_text(meeting.totals.score())
            ));
            row.set_subtitle(&format!(
                "{}\n{}",
                meeting.local_range,
                totals_text(&meeting.totals)
            ));
            row.set_expanded(state.selected_slot == Some(slot_index));
            let select = gtk::Button::with_label(if state.selected_slot == Some(slot_index) {
                "Selected"
            } else {
                "Select"
            });
            select.set_valign(gtk::Align::Center);
            if state.selected_slot == Some(slot_index) {
                select.add_css_class("suggested-action");
            }
            let weak = Rc::downgrade(app);
            select.connect_clicked(move |_| upgrade(&weak, |app| select_slot(app, slot_index)));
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

fn render_summary(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title("Selected meeting");
    let selected = state.selected_slot.and_then(|index| {
        state
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.slots.get(index))
    });
    match selected {
        Some(slot) => {
            if let Some(meeting) = &slot.meeting {
                let copy = gtk::Button::with_label("Copy summary");
                copy.add_css_class("suggested-action");
                let text = summary(
                    meeting,
                    &state.data.prefs.reference,
                    state.data.prefs.duration,
                );
                let weak = Rc::downgrade(app);
                let copied_text = text.clone();
                copy.connect_clicked(move |_| {
                    upgrade(&weak, |app| match gdk::Display::default() {
                        Some(display) => {
                            display.clipboard().set_text(&copied_text);
                            toast(app, "Meeting summary copied to the clipboard");
                        }
                        None => toast(app, "Copy failed: no display clipboard is available"),
                    });
                });
                group.set_header_suffix(Some(&copy));
                let (hero_time_text, hero_date_text) =
                    hero_time_range(&state.reference, meeting.start, meeting.end);
                let hero_box = gtk::Box::new(gtk::Orientation::Horizontal, 14);
                hero_box.set_margin_top(10);
                hero_box.set_margin_bottom(10);
                hero_box.set_margin_start(14);
                hero_box.set_margin_end(14);

                let time_col = vertical_box(2);
                time_col.set_hexpand(false);
                time_col.set_valign(gtk::Align::Center);
                let time_big = gtk::Label::new(Some(&hero_time_text));
                time_big.set_xalign(0.0);
                time_big.add_css_class("hero-time-big");
                let date_sub = gtk::Label::new(Some(&format!(
                    "{hero_date_text} · {}",
                    state.data.prefs.reference.replace('_', " ")
                )));
                date_sub.set_xalign(0.0);
                date_sub.add_css_class("dim-label");
                let utc_sub = gtk::Label::new(Some(&format!("UTC: {}", utc_label(meeting.start))));
                utc_sub.set_xalign(0.0);
                utc_sub.add_css_class("dim-label");
                utc_sub.add_css_class("hero-utc");
                time_col.append(&time_big);
                time_col.append(&date_sub);
                time_col.append(&utc_sub);
                hero_box.append(&time_col);

                let sep = gtk::Separator::new(gtk::Orientation::Vertical);
                hero_box.append(&sep);

                let total = meeting.totals.count();
                let metrics = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                metrics.set_homogeneous(true);
                metrics.set_hexpand(true);
                metrics.set_valign(gtk::Align::Center);
                metrics.append(&metric_tile(
                    &score_text(meeting.totals.score()),
                    "Fairness",
                    None,
                ));
                metrics.append(&metric_tile(
                    &format!("{}/{total}", meeting.totals.core),
                    "Core",
                    Some("metric-core"),
                ));
                metrics.append(&metric_tile(
                    &format!("{}/{total}", meeting.totals.stretch),
                    "Stretch",
                    Some("metric-stretch"),
                ));
                metrics.append(&metric_tile(
                    &format!("{}/{total}", meeting.totals.off),
                    "Off-Hours",
                    Some("metric-off"),
                ));
                hero_box.append(&metrics);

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
                    wknd.set_subtitle(if state.data.prefs.penalize_weekend {
                        "Weekend fairness cap (0.25) is active."
                    } else {
                        "Weekend penalty is off; indicator shown for visibility."
                    });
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
                row.set_subtitle("This reference wall time does not exist because of a DST gap. Choose another half-hour start.");
                group.add(&row);
            }
        }
        None => {
            let row = plain_action_row();
            row.set_title("No meeting selected");
            row.set_subtitle(empty_analysis_text(state));
            group.add(&row);
        }
    }
    app.widgets.summary_host.append(&group);
}

fn person_impact_row(person: &PersonImpact, show_squad: bool, show_zone: bool) -> adw::ActionRow {
    let person_row = plain_action_row();
    let title = if show_squad {
        format!("{} · {}", person.name, person.squad)
    } else {
        person.name.clone()
    };
    person_row.set_title(&title);
    let subtitle = if show_zone {
        format!(
            "{} · {} ({})",
            person.local_range,
            person.tz.replace('_', " "),
            person.city
        )
    } else {
        format!("{} · {}", person.local_range, person.city)
    };
    person_row.set_subtitle(&subtitle);
    let badges = horizontal_box(6);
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
    person_row.add_suffix(&badges);
    person_row
}

fn render_impact(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    let view_mode = state.data.prefs.roster_view.as_str();
    group.set_title("Squad and named impact");
    group.set_description(Some(match view_mode {
        "zone" => "Grouped by time zone (west to east) · expand any zone for named teammates",
        "flat" => "Flat list of all scored teammates with local meeting times and impact",
        _ => "Most affected squads first · expand any squad to inspect each teammate's local time and impact",
    }));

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
    group.set_header_suffix(Some(&view_bar));

    let meeting = state.selected_slot.and_then(|index| {
        state
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.slots.get(index))
            .and_then(|slot| slot.meeting.as_ref())
    });
    if let Some(meeting) = meeting {
        match view_mode {
            "zone" => {
                let mut groups: BTreeMap<(i32, String), Vec<&PersonImpact>> = BTreeMap::new();
                for squad in &meeting.squads {
                    for person in &squad.members {
                        groups
                            .entry((person.offset_minutes, person.tz.clone()))
                            .or_default()
                            .push(person);
                    }
                }
                for (idx, ((_, tz_name), mut people)) in groups.into_iter().enumerate() {
                    people.sort_by(|a, b| {
                        b.tier
                            .cmp(&a.tier)
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                            .then_with(|| a.id.cmp(&b.id))
                    });
                    let first = people[0];
                    let core = people.iter().filter(|p| p.tier == Tier::Core).count();
                    let stretch = people.iter().filter(|p| p.tier == Tier::Stretch).count();
                    let off = people.iter().filter(|p| p.tier == Tier::Off).count();
                    let wknd = people.iter().filter(|p| p.weekend).count();
                    let row = plain_expander_row();
                    row.set_title(&format!(
                        "{} ({}) · {} {}",
                        tz_name.replace('_', " "),
                        first.offset_label,
                        people.len(),
                        if people.len() == 1 {
                            "person"
                        } else {
                            "people"
                        }
                    ));
                    row.set_subtitle(&format!(
                        "{} · Core {core} · Stretch {stretch} · Off-Hours {off}{}",
                        first.local_range,
                        if wknd > 0 {
                            format!(" · Weekend {wknd}")
                        } else {
                            String::new()
                        }
                    ));
                    let key = format!("tz:{tz_name}");
                    let has_saved = state.expanded_squads.iter().any(|k| k.starts_with("tz:"));
                    let expanded = if has_saved {
                        state.expanded_squads.contains(&key)
                    } else {
                        idx == 0
                    };
                    row.set_expanded(expanded);
                    let weak = Rc::downgrade(app);
                    row.connect_expanded_notify(move |expander| {
                        upgrade(&weak, |app| {
                            if app.updating.get() {
                                return;
                            }
                            let mut st = app.state.borrow_mut();
                            if expander.is_expanded() {
                                st.expanded_squads.insert(key.clone());
                            } else {
                                st.expanded_squads.remove(&key);
                            }
                        });
                    });
                    for person in people {
                        row.add_row(&person_impact_row(person, true, false));
                    }
                    group.add(&row);
                }
            }
            "flat" => {
                let mut people: Vec<&PersonImpact> = meeting
                    .squads
                    .iter()
                    .flat_map(|s| s.members.iter())
                    .collect();
                match state.data.prefs.flat_sort.as_str() {
                    "tier" => people.sort_by(|a, b| {
                        b.tier
                            .cmp(&a.tier)
                            .then_with(|| a.local_minutes.cmp(&b.local_minutes))
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                            .then_with(|| a.id.cmp(&b.id))
                    }),
                    "name" => people.sort_by(|a, b| {
                        a.name
                            .to_lowercase()
                            .cmp(&b.name.to_lowercase())
                            .then_with(|| a.id.cmp(&b.id))
                    }),
                    _ => people.sort_by(|a, b| {
                        a.local_minutes
                            .cmp(&b.local_minutes)
                            .then_with(|| a.offset_minutes.cmp(&b.offset_minutes))
                            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                            .then_with(|| a.id.cmp(&b.id))
                    }),
                }
                for person in people {
                    group.add(&person_impact_row(person, true, true));
                }
            }
            _ => {
                let has_saved_expansion = meeting
                    .squads
                    .iter()
                    .any(|s| state.expanded_squads.contains(&s.name));
                for (idx, squad) in meeting.squads.iter().enumerate() {
                    let row = plain_expander_row();
                    row.set_title(&format!(
                        "{} · {}",
                        squad.name,
                        score_text(squad.totals.score())
                    ));
                    row.set_subtitle(&format!(
                        "{} selected · {}",
                        squad.totals.count(),
                        totals_text(&squad.totals)
                    ));
                    let expanded = if has_saved_expansion {
                        state.expanded_squads.contains(&squad.name)
                    } else {
                        idx == 0
                    };
                    row.set_expanded(expanded);
                    let weak = Rc::downgrade(app);
                    let squad_name = squad.name.clone();
                    row.connect_expanded_notify(move |expander| {
                        upgrade(&weak, |app| {
                            if app.updating.get() {
                                return;
                            }
                            let mut st = app.state.borrow_mut();
                            if expander.is_expanded() {
                                st.expanded_squads.insert(squad_name.clone());
                            } else {
                                st.expanded_squads.remove(&squad_name);
                            }
                        });
                    });
                    for person in &squad.members {
                        row.add_row(&person_impact_row(person, false, true));
                    }
                    group.add(&row);
                }
            }
        }
    } else {
        let row = plain_action_row();
        row.set_title("No impact to show");
        row.set_subtitle("Select an available meeting with at least one scored participant.");
        group.add(&row);
    }
    app.widgets.impact_host.append(&group);
}

fn score_text(score: Option<u8>) -> String {
    score.map_or_else(|| "Unscored".to_string(), |score| format!("{score}%"))
}

fn totals_text(totals: &easytz_engine::Totals) -> String {
    format!(
        "Core {} · Stretch {} · Off-Hours {} · Weekend {}",
        totals.core, totals.stretch, totals.off, totals.weekend
    )
}

fn empty_analysis_text(state: &Planner) -> &str {
    if state.data.roster.is_empty() {
        "The roster is empty. Open Roster to add, import, or explicitly load the fictional demo."
    } else if state.selected.is_empty() {
        "No participants selected. Select at least one squad or teammate."
    } else if let Some(error) = &state.analysis_error {
        error
    } else {
        "No valid meeting windows are available for this input."
    }
}

fn select_slot(app: &Rc<App>, index: usize) {
    {
        let mut state = app.state.borrow_mut();
        let valid = state
            .analysis
            .as_ref()
            .is_some_and(|analysis| index < analysis.slots.len());
        if !valid {
            return;
        }
        state.selected_slot = Some(index);
        state.selected_start = state
            .analysis
            .as_ref()
            .and_then(|analysis| analysis.slots.get(index))
            .and_then(|slot| slot.meeting.as_ref())
            .map(|meeting| meeting.start);
    }
    refresh(app);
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

fn commit_date(app: &Rc<App>) {
    if app.updating.get() {
        return;
    }
    let text = app.widgets.date_entry.text();
    if text == app.state.borrow().date.to_string() {
        app.widgets.date_error.set_text("");
        app.widgets.date_entry.remove_css_class("error");
        return;
    }
    match text.parse::<Date>() {
        Ok(date) => {
            app.widgets.date_error.set_text("");
            app.widgets.date_entry.remove_css_class("error");
            {
                let mut state = app.state.borrow_mut();
                state.date = date;
                state.selected_slot = None;
                state.selected_start = None;
            }
            refresh(app);
            announce(app, "Meeting date updated");
        }
        Err(_) => {
            let message = "Enter a valid date as YYYY-MM-DD.";
            app.widgets.date_error.set_text(message);
            app.widgets.date_entry.add_css_class("error");
            app.widgets
                .window
                .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }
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
    announce(app, "Current time slot selected");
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
        apply_theme(&app.state.borrow().data.prefs.theme);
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
    *app.settings_dialog.borrow_mut() = Some(dialog.downgrade());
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

fn apply_theme(theme: &str) {
    let manager = adw::StyleManager::default();
    manager.set_color_scheme(match theme {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

fn toast(app: &Rc<App>, message: &str) {
    app.widgets.toasts.add_toast(adw::Toast::new(message));
}

fn announce(app: &Rc<App>, message: &str) {
    app.widgets
        .window
        .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    app.widgets.toasts.add_toast(adw::Toast::new(message));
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
    app.widgets.indicator_banner.set_title(&format!(
        "Status-bar indicator unavailable: {error}. EasyTZ remains fully usable; use the in-app Quick view."
    ));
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
    let mut squads: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for member in &state.data.roster {
        if !state.selected.contains(&member.id) {
            continue;
        }
        let status = match current_status(member, now) {
            Ok((local, tier)) => format!("{} · {} · {}", member.name, local, tier),
            Err(error) => format!("{} · current time unavailable: {error}", member.name),
        };
        squads.entry(member.squad.clone()).or_default().push(status);
    }
    let meetings = state
        .analysis
        .as_ref()
        .map(|analysis| {
            analysis
                .ranked
                .iter()
                .filter_map(|index| analysis.slots.get(*index))
                .filter_map(|slot| slot.meeting.as_ref())
                .take(5)
                .map(|meeting| {
                    let mut details = vec![totals_text(&meeting.totals)];
                    details.extend(meeting.squads.iter().map(|squad| {
                        format!(
                            "{} · {} · {}",
                            squad.name,
                            score_text(squad.totals.score()),
                            totals_text(&squad.totals)
                        )
                    }));
                    tray::Window {
                        start: meeting.start,
                        title: format!(
                            "{} · {}",
                            meeting.local_range,
                            score_text(meeting.totals.score())
                        ),
                        details,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    tray::Snapshot {
        heading: format!(
            "{} · {} · {} min · {} selected{}",
            state.date,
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
            .map(|(name, members)| tray::Squad { name, members })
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
        while let Some((action, token)) = app
            .state
            .borrow()
            .quick
            .as_ref()
            .and_then(|quick| quick.poll())
        {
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
    if snapshot.squads.is_empty() {
        let row = plain_action_row();
        row.set_title("No selected teammates");
        current_group.add(&row);
    }
    for squad in snapshot.squads {
        let row = plain_expander_row();
        row.set_title(&squad.name);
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
        row.set_subtitle("Select participants or choose another date in the planner.");
        meetings_group.add(&row);
    }
    for meeting in snapshot.meetings {
        let row = plain_expander_row();
        row.set_title(&meeting.title);
        let select = gtk::Button::with_label("Open");
        select.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(app);
        let quick_weak = window.downgrade();
        select.connect_clicked(move |_| {
            upgrade(&weak, |app| {
                let index = app.state.borrow().analysis.as_ref().and_then(|analysis| {
                    analysis.slots.iter().position(|slot| {
                        slot.meeting
                            .as_ref()
                            .is_some_and(|candidate| candidate.start == meeting.start)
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
        row.add_suffix(&select);
        for detail in meeting.details {
            let detail_row = plain_action_row();
            detail_row.set_title(&detail);
            row.add_row(&detail_row);
        }
        meetings_group.add(&row);
    }
    content.append(&meetings_group);
    let clamp = adw::Clamp::new();
    clamp.set_child(Some(&content));
    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_child(Some(&clamp));
    toolbar.set_content(Some(&scrolled));
    window.set_content(Some(&toolbar));
    window.present();
}

fn install_actions(app: &Rc<App>) {
    let copy = gio::SimpleAction::new("copy-summary", None);
    let weak = Rc::downgrade(app);
    copy.connect_activate(move |_, _| {
        upgrade(&weak, |app| {
            let text = {
                let state = app.state.borrow();
                state.selected_slot.and_then(|index| {
                    state
                        .analysis
                        .as_ref()
                        .and_then(|analysis| analysis.slots.get(index))
                        .and_then(|slot| slot.meeting.as_ref())
                        .map(|meeting| {
                            summary(
                                meeting,
                                &state.data.prefs.reference,
                                state.data.prefs.duration,
                            )
                        })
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
        });
    });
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

    let quit = gio::SimpleAction::new("quit", None);
    let application = app.application.clone();
    quit.connect_activate(move |_, _| application.quit());
    app.application.add_action(&quit);
    app.application
        .set_accels_for_action("app.quit", &["<Control>q"]);
}
