use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::gdk;
use adw::gio;
use adw::glib;
use adw::prelude::*;
use easytz_engine::{Tier, closest_start, offset_text, teammate_times_at, zone_typed};
use gtk::pango;
use jiff::Timestamp;
use jiff::civil::Date;

use crate::actions::{
    clear_selection, copy_summary, empty_analysis_text, go_to_current_time, invert_selection,
    open_quick_meeting, open_roster, open_settings, recovery_button, select_all, select_slot,
    step_date, step_timeline,
};
use crate::i18n::{gettext, interpolate, zone_error};
use crate::roster_view::string_expression;
use crate::state::{
    APP_LOGO_SVG, App, Planner, announce, apply_slate_class, apply_theme, format_meeting_date,
    initial_selection, make_snapshot, persist, publish_snapshot, refresh, refresh_quick_view,
    report_indicator_unavailable, selected_impact_meeting, selected_members, start_indicator,
    toast, upgrade, zone_list_with,
};
use crate::storage::{Data, Loaded, load};
use crate::views::render as render_view;
use crate::widgets::{
    clear_box, compact_dropdown, control_box, control_box_labeled, horizontal_box,
    left_pane_target_width, legend_item, max_width_breakpoint, plain_action_row, stack_at,
    vertical_box, wrapping_label,
};
use crate::{APP_ID, MIN_WINDOW_WIDTH, heatmap, roster_view, theme, tray};

const STACKED_WIDTH: f64 = 840.0;
const COMPACT_WIDTH: f64 = 540.0;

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
    pub(crate) static INSTANCE: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

impl App {
    pub(crate) fn new(application: adw::Application) -> Result<(Rc<Self>, bool), String> {
        Self::with_data_and_launch(application, load())
    }

    #[cfg(test)]
    pub(crate) fn with_data(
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
        let reference = zone_typed(&data.prefs.reference).map_err(|error| zone_error(&error))?;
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
            .tooltip_text(gettext("Reference IANA time zone (searchable)"))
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
        let subtitle = gtk::Label::new(Some(&gettext("Easy Timezone Sync for Global Teams")));
        subtitle.add_css_class("subtitle");
        subtitle.set_width_chars(1);
        subtitle.set_ellipsize(pango::EllipsizeMode::End);
        subtitle.set_tooltip_text(Some(&gettext("Easy Timezone Sync for Global Teams")));
        brand.append(&subtitle);
        header.set_title_widget(Some(&brand));

        let quick_meeting_button = gtk::Button::with_label(&gettext("Quick meeting"));
        quick_meeting_button.set_tooltip_text(Some(&gettext(
            "Plan a one-off meeting in the next 24 hours without changing your roster (Ctrl+M)",
        )));
        let quick_button = gtk::Button::with_label(&gettext("Quick view"));
        quick_button.set_tooltip_text(Some(&gettext(
            "Current squad times and ranked meeting windows",
        )));
        let settings_button = gtk::Button::from_icon_name("emblem-system-symbolic");
        settings_button.set_tooltip_text(Some(&gettext("Preferences")));
        settings_button
            .update_property(&[gtk::accessible::Property::Label(&gettext("Preferences"))]);
        header.pack_end(&settings_button);

        let banner = adw::Banner::new("");
        banner.set_revealed(false);
        let indicator_banner = adw::Banner::new("");
        indicator_banner.set_use_markup(false);
        indicator_banner.set_button_label(Some(&gettext("Quick view")));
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
            .tooltip_text(gettext("Choose meeting date in the reference time zone"))
            .build();
        calendar_button.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Target meeting date",
        ))]);
        let date_previous = gtk::Button::from_icon_name("go-previous-symbolic");
        date_previous.set_tooltip_text(Some(&gettext(
            "Previous meeting date (unavailable today or earlier in the reference time zone)",
        )));
        date_previous.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Previous meeting date",
        ))]);
        let date_next = gtk::Button::from_icon_name("go-next-symbolic");
        date_next.set_tooltip_text(Some(&gettext(
            "Next meeting date in the reference time zone",
        )));
        date_next.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Next meeting date",
        ))]);

        let duration_labels = [
            gettext("30 minutes"),
            gettext("60 minutes"),
            gettext("90 minutes"),
        ];
        let duration = gtk::DropDown::from_strings(
            &duration_labels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        duration.set_tooltip_text(Some(&gettext("Elapsed meeting duration")));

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
        timeline.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Half-hour start",
        ))]);
        timeline.set_hexpand(true);
        timeline.set_tooltip_text(Some(&gettext(
            "All nominal half-hour starts, including DST gaps and folds",
        )));
        let timeline_previous = gtk::Button::from_icon_name("go-previous-symbolic");
        timeline_previous.set_tooltip_text(Some(&gettext("Previous half-hour start (Alt+Left)")));
        timeline_previous.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Previous half-hour start",
        ))]);
        let timeline_next = gtk::Button::from_icon_name("go-next-symbolic");
        timeline_next.set_tooltip_text(Some(&gettext("Next half-hour start (Alt+Right)")));
        timeline_next.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Next half-hour start",
        ))]);
        let timeline_now = gtk::Button::with_label(&gettext("Now"));
        timeline_now.set_tooltip_text(Some(&gettext("Jump to current half-hour slot (Ctrl+T)")));
        timeline_now.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Jump to current half-hour slot",
        ))]);
        let timeline_note = wrapping_label("");
        timeline_note.add_css_class("dim-label");
        let ranked_host = vertical_box(12);
        let tz_overview_host = vertical_box(12);
        let summary_host = vertical_box(12);
        let impact_host = vertical_box(12);
        let toasts = adw::ToastOverlay::new();

        let widgets = crate::state::Widgets {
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
            renderer: render_view,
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
        let top_title = wrapping_label(&gettext("Meeting Pain Scale Across Timezones"));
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
            &gettext("Target meeting date"),
            &date_controls,
            &self.widgets.calendar_button,
        );
        let duration_control = control_box(&gettext("Meeting duration"), &self.widgets.duration);

        let timeline_controls = horizontal_box(4);
        timeline_controls.append(&self.widgets.timeline_previous);
        timeline_controls.append(&self.widgets.timeline);
        timeline_controls.append(&self.widgets.timeline_next);
        timeline_controls.append(&self.widgets.timeline_now);
        let start_control = control_box_labeled(
            &gettext("Start time"),
            &timeline_controls,
            &self.widgets.timeline,
        );
        let reference_control = control_box(
            &gettext("Reference time zone"),
            &self.widgets.reference_dropdown,
        );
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
        let heatmap_title = gtk::Label::new(Some(&gettext("24-hour availability")));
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
            legend_item("swatch-core", &gettext("Working")),
            legend_item("swatch-stretch", &gettext("Stretch")),
            legend_item("swatch-off", &gettext("Off-Hours")),
            legend_item("swatch-gap", &gettext("DST gap")),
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
        let participant_title = wrapping_label(&gettext("Proposed meeting participants"));
        participant_title.add_css_class("heading");
        participant_header.append(&participant_title);
        self.widgets.selection_label.set_hexpand(true);
        participant_header.append(&self.widgets.selection_label);
        for (label, callback) in [
            (gettext("All"), select_all as fn(&Rc<App>)),
            (gettext("Clear"), clear_selection as fn(&Rc<App>)),
            (gettext("Invert"), invert_selection as fn(&Rc<App>)),
        ] {
            let button = gtk::Button::with_label(&label);
            button.set_can_shrink(true);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| upgrade(&weak, callback));
            self.widgets.selection_actions.append(&button);
        }
        let manage_button = gtk::Button::with_label(&gettext("Manage roster"));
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
                            &gettext("Past dates are disabled; choose today or a future date."),
                        );
                        announce(app, &gettext("Past dates are disabled"));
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
                    announce(app, &gettext("Meeting date updated"));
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
                    if let Ok(reference) = zone_typed(&name) {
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
                        announce(app, &gettext("Reference time zone updated"));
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

pub(crate) fn current_app() -> Option<Rc<App>> {
    INSTANCE.with(|instance| instance.borrow().clone())
}

fn show_storage_error(app: &Rc<App>, error: &str, can_retry: bool) {
    let (title, guidance) = if can_retry {
        (
            gettext("Could not confirm saving"),
            gettext(
                "Check available disk space and permissions for the EasyTZ data folder, then retry. You can export the roster before closing EasyTZ.",
            ),
        )
    } else {
        (
            gettext("Saved data is unavailable"),
            gettext(
                "EasyTZ will not overwrite existing data in this session. Check the data file and its permissions, then restart. Export any roster changes before closing EasyTZ.",
            ),
        )
    };
    let body = interpolate(
        &gettext("{error}\n\n{guidance}"),
        &[("error", error), ("guidance", &guidance)],
    );
    let dialog = adw::AlertDialog::new(Some(&title), Some(&body));
    dialog.add_response("close", &gettext("Close"));
    dialog.add_response("roster", &gettext("Open Roster"));
    if can_retry {
        dialog.add_response("retry", &gettext("Retry save"));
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
                    announce(app, &gettext("Changes saved"));
                }
            }
            _ => {}
        });
    });
    dialog.present(Some(&app.widgets.window));
}

pub(crate) fn start_tray_timer(app: &Rc<App>) {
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
            report_indicator_unavailable(
                &app,
                &gettext("the desktop indicator service disconnected"),
            );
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
                            &gettext("That quick-view window is no longer in the current plan"),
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

pub(crate) fn prompt_first_launch_demo(app: &Rc<App>) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Start with a demo roster?"))
        .body(gettext("No saved roster was found. Load a fictional 10-person Marvel demo roster across 6+ time zones to explore EasyTZ, or start with an empty roster."))
        .build();
    dialog.add_response("empty", &gettext("Start empty"));
    dialog.add_response("demo", &gettext("Load demo roster"));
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
            toast(app, &gettext("Loaded fictional demo roster"));
        });
    });
    let theme_name = app.state.borrow().data.prefs.theme.clone();
    apply_slate_class(&dialog, &theme_name);
    dialog.present(Some(&app.widgets.window));
}

pub(crate) fn present_planner(app: &Rc<App>, token: Option<&str>) {
    if let Some(token) = token {
        app.widgets.window.set_startup_id(token);
    }
    app.widgets.window.present();
    app.background_hold.borrow_mut().take();
}

fn tier_label(tier: Tier) -> String {
    match tier {
        Tier::Core => gettext("Working"),
        Tier::Stretch => gettext("Stretch"),
        Tier::Off => gettext("Off-Hours"),
    }
}

pub(crate) fn show_quick_view(app: &Rc<App>) {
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
        .title(gettext("EasyTZ Quick View"))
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
            let open_planner = gettext("Open planner");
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
            teammates_group.set_title(&glib::markup_escape_text(&gettext("Teammates’ time")));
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
                teammates_group.set_description(Some(&glib::markup_escape_text(&interpolate(
                    &gettext("Local time at {ref_clock} ({ref_off}) for selected participants."),
                    &[("ref_clock", &ref_clock), ("ref_off", &ref_off)],
                ))));
                if items.is_empty() {
                    let row = plain_action_row();
                    row.set_title(&gettext("No valid time zones selected"));
                    row.set_subtitle(&gettext("Check your teammates’ time zones in the planner."));
                    row.add_suffix(&planner_action(&open_planner));
                    teammates_group.add(&row);
                } else {
                    for (entry, impact) in items {
                        let row = plain_action_row();
                        row.add_css_class("quick-view-teammate");
                        row.set_activatable(false);
                        row.set_title(&entry.name);
                        let template = match impact {
                            Some((_, true)) => gettext(
                                "{name} — {zone} ({offset}) · {tier} · Weekend\n{offset_help}",
                            ),
                            Some((_, false)) => {
                                gettext("{name} — {zone} ({offset}) · {tier}\n{offset_help}")
                            }
                            None => gettext("{name} — {zone} ({offset})\n{offset_help}"),
                        };
                        let tier = impact.map(|(tier, _)| tier_label(tier)).unwrap_or_default();
                        row.set_tooltip_text(Some(&interpolate(
                            &template,
                            &[
                                ("name", &entry.name),
                                ("zone", &entry.tz.replace('_', " ")),
                                ("offset", &entry.offset_label),
                                ("tier", &tier),
                                (
                                    "offset_help",
                                    &gettext(
                                        "Offset is the time difference from the selected reference time zone.",
                                    ),
                                ),
                            ],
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
                teammates_group.set_description(Some(&glib::markup_escape_text(&gettext(
                    "Local start time for selected participants.",
                ))));
                let row = plain_action_row();
                row.set_title(&gettext("No selected teammates"));
                row.set_subtitle(&if app.state.borrow().data.roster.is_empty() {
                    gettext("Add or import teammates in the planner.")
                } else {
                    gettext("Select teammates in the planner to see local times.")
                });
                row.add_suffix(&planner_action(&open_planner));
                teammates_group.add(&row);
            } else {
                teammates_group.set_description(Some(&glib::markup_escape_text(&gettext(
                    "Local start time for selected participants.",
                ))));
                let row = plain_action_row();
                row.set_title(&gettext("No start time selected"));
                let state = app.state.borrow();
                if state.analysis.is_some() && state.selected_slot.is_some() {
                    row.set_subtitle(&gettext(
                        "This start falls in a DST gap. Choose an available start in the planner.",
                    ));
                } else {
                    row.set_subtitle(&empty_analysis_text(&state));
                }
                row.add_suffix(&planner_action(&open_planner));
                teammates_group.add(&row);
            }
            content.append(&teammates_group);
            let meetings_group = adw::PreferencesGroup::new();
            let meetings_title = if snapshot.historical {
                gettext("Historical meeting windows")
            } else {
                gettext("Ranked meeting windows")
            };
            meetings_group.set_title(&glib::markup_escape_text(&meetings_title));
            if snapshot.meetings.is_empty() {
                let row = plain_action_row();
                row.set_title(&gettext("No ranked windows"));
                let state = app.state.borrow();
                if state.analysis.is_none() {
                    row.set_subtitle(&empty_analysis_text(&state));
                } else if snapshot.historical {
                    row.set_subtitle(&gettext(
                        "This historical date has no rankable starts. Try another date in the planner.",
                    ));
                } else {
                    row.set_subtitle(&gettext(
                        "No upcoming starts remain. Choose another date in the planner.",
                    ));
                }
                if has_selected {
                    row.add_suffix(&planner_action(&open_planner));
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

pub(crate) fn install_actions(app: &Rc<App>) {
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
