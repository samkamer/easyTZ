use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use adw::prelude::*;
use easytz_engine::{
    Hours, Import, Member, current_status_relative, export_roster, offset_minutes, parse_import,
    plan_merge, plan_merge_with_clears, validate_roster, zone,
};
use gtk::{gio, glib};
use jiff::{Timestamp, tz::TimeZone};

use crate::storage::{Data, Prefs};

static MEMBER_ID: AtomicU64 = AtomicU64::new(0);

pub enum RosterChange {
    Selection(BTreeSet<String>),
    Roster {
        roster: Vec<Member>,
        selected: BTreeSet<String>,
        default_hours: Option<Hours>,
        organizer_reference: Option<String>,
    },
}

pub enum SettingsChange {
    Prefs(Prefs),
    ApplyHoursAll(Hours),
}

type RosterCallback = Rc<dyn Fn(RosterChange) -> Result<(), String>>;
type SettingsCallback = Rc<dyn Fn(SettingsChange) -> Result<(), String>>;

pub fn string_expression() -> gtk::Expression {
    gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )
    .upcast()
}

pub fn show(
    parent: &adw::ApplicationWindow,
    data: Data,
    selected: BTreeSet<String>,
    instant: Timestamp,
    on_change: impl Fn(RosterChange) -> Result<(), String> + 'static,
) -> adw::Dialog {
    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Add teammate")
        .build();
    add.update_property(&[gtk::accessible::Property::Label("Add teammate")]);
    let import = gtk::Button::builder()
        .label("Import")
        .tooltip_text("Import an RC02-compatible JSON roster")
        .build();
    let export = gtk::Button::builder()
        .label("Export")
        .tooltip_text("Export roster and default hours as JSON")
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(&import);
    header.pack_start(&export);
    header.pack_end(&add);

    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search names, squads, cities, or zones")
        .hexpand(true)
        .build();
    search.update_property(&[gtk::accessible::Property::Label(
        "Filter roster by name, squad, city, or time zone",
    )]);
    let selected_only = gtk::CheckButton::with_label("Show selected only");
    let filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    filter_bar.append(&search);
    filter_bar.append(&selected_only);

    let select_all = gtk::Button::with_label("Select all");
    let clear = gtk::Button::with_label("Clear");
    let invert = gtk::Button::with_label("Invert");
    let selection_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    selection_actions.append(&select_all);
    selection_actions.append(&clear);
    selection_actions.append(&invert);

    let selected_label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    selected_label.add_css_class("dim-label");
    let explanation = gtk::Label::builder()
        .label("Checkboxes choose the scored cohort. Search, grouping, and visibility filters never change it.")
        .xalign(0.0)
        .wrap(true)
        .build();
    explanation.add_css_class("dim-label");
    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    status.add_css_class("dim-label");
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&rows)
        .hexpand(true)
        .vexpand(true)
        .min_content_height(360)
        .build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    set_margins(&body, 16);
    body.append(&filter_bar);
    body.append(&selection_actions);
    body.append(&selected_label);
    body.append(&explanation);
    body.append(&scrolled);
    body.append(&status);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    let dialog = adw::Dialog::builder()
        .title("Roster")
        .content_width(880)
        .content_height(720)
        .width_request(320)
        .height_request(360)
        .child(&toolbar)
        .build();

    let controller = Rc::new(RosterController {
        parent: parent.clone(),
        dialog: dialog.downgrade(),
        data: RefCell::new(data),
        selected: RefCell::new(selected),
        instant,
        on_change: Rc::new(on_change),
        rows,
        search: search.clone(),
        selected_only: selected_only.clone(),
        selected_label,
        status,
        focus_member_id: RefCell::new(None),
    });
    dialog.connect_closed({
        let controller = controller.clone();
        move |_| {
            let _ = &controller;
        }
    });
    controller.refresh();

    search.connect_search_changed({
        let controller = Rc::downgrade(&controller);
        move |_| {
            if let Some(controller) = controller.upgrade() {
                controller.refresh();
            }
        }
    });
    selected_only.connect_toggled({
        let controller = Rc::downgrade(&controller);
        move |_| {
            if let Some(controller) = controller.upgrade() {
                controller.refresh();
            }
        }
    });
    select_all.connect_clicked({
        let controller = Rc::downgrade(&controller);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let selected = controller
                .data
                .borrow()
                .roster
                .iter()
                .map(|member| member.id.clone())
                .collect();
            controller.change_selection(selected, "All teammates selected");
        }
    });
    clear.connect_clicked({
        let controller = Rc::downgrade(&controller);
        move |_| {
            if let Some(controller) = controller.upgrade() {
                controller.change_selection(BTreeSet::new(), "Scored cohort cleared");
            }
        }
    });
    invert.connect_clicked({
        let controller = Rc::downgrade(&controller);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let current = controller.selected.borrow();
            let selected = controller
                .data
                .borrow()
                .roster
                .iter()
                .filter(|member| !current.contains(&member.id))
                .map(|member| member.id.clone())
                .collect();
            drop(current);
            controller.change_selection(selected, "Selection inverted");
        }
    });
    add.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let dialog = dialog.downgrade();
        move |_| {
            if let (Some(controller), Some(dialog)) = (controller.upgrade(), dialog.upgrade()) {
                show_member_editor(&dialog, &controller, None);
            }
        }
    });
    import.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let dialog = dialog.downgrade();
        move |_| {
            if let (Some(controller), Some(dialog)) = (controller.upgrade(), dialog.upgrade()) {
                choose_import(&dialog, &controller);
            }
        }
    });
    export.connect_clicked({
        let controller = Rc::downgrade(&controller);
        move |_| {
            if let Some(controller) = controller.upgrade() {
                choose_export(&controller);
            }
        }
    });
    dialog.present(Some(parent));
    dialog
}

struct RosterController {
    parent: adw::ApplicationWindow,
    dialog: glib::WeakRef<adw::Dialog>,
    data: RefCell<Data>,
    selected: RefCell<BTreeSet<String>>,
    instant: Timestamp,
    on_change: RosterCallback,
    rows: gtk::Box,
    search: gtk::SearchEntry,
    selected_only: gtk::CheckButton,
    selected_label: gtk::Label,
    status: gtk::Label,
    focus_member_id: RefCell<Option<String>>,
}

impl RosterController {
    fn set_status(&self, message: &str, is_error: bool) {
        if is_error {
            self.status.add_css_class("error");
        } else {
            self.status.remove_css_class("error");
        }
        self.status.set_label(message);
        self.status
            .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn commit(
        self: &Rc<Self>,
        data: Data,
        selected: BTreeSet<String>,
        change: RosterChange,
        success: &str,
    ) -> Result<(), String> {
        match (self.on_change)(change) {
            Ok(()) => {
                *self.data.borrow_mut() = data;
                *self.selected.borrow_mut() = selected;
                self.set_status(success, false);
                self.refresh();
                Ok(())
            }
            Err(error) => {
                self.set_status(
                    &format!("Change was not saved. Existing data is unchanged: {error}"),
                    true,
                );
                self.refresh();
                Err(error)
            }
        }
    }

    fn change_selection(self: &Rc<Self>, selected: BTreeSet<String>, success: &str) {
        let data = self.data.borrow().clone();
        let change = RosterChange::Selection(selected.clone());
        let _ = self.commit(data, selected, change, success);
    }

    fn refresh(self: &Rc<Self>) {
        clear_children(&self.rows);
        let data = self.data.borrow();
        let selected = self.selected.borrow();
        self.selected_label.set_label(&format!(
            "{} of {} teammates selected for scoring",
            selected.len(),
            data.roster.len()
        ));
        let query = self.search.text().to_string().to_lowercase();
        let only_selected = self.selected_only.is_active();
        let is_filtered = !query.is_empty() || only_selected;
        let instant = self.instant;
        let mut visible: Vec<Member> = data
            .roster
            .iter()
            .filter(|member| {
                (!only_selected || selected.contains(&member.id))
                    && (query.is_empty() || {
                        let city = member.city_label();
                        [
                            member.name.as_str(),
                            member.squad.as_str(),
                            member.tz.as_str(),
                            city.as_str(),
                        ]
                        .into_iter()
                        .any(|value| value.to_lowercase().contains(&query))
                    })
            })
            .cloned()
            .collect();
        if data.roster.is_empty() {
            self.rows.append(&empty_roster(self, &query));
        } else if visible.is_empty() {
            let label = gtk::Label::new(Some(
                "No teammates match these visibility filters. The scored cohort is unchanged.",
            ));
            label.set_wrap(true);
            self.rows.append(&label);
        } else {
            let reference = zone(&data.prefs.reference).ok();
            visible.sort_by(|left, right| {
                let lo = zone(&left.tz)
                    .map(|tz| offset_minutes(&tz, instant))
                    .unwrap_or(0);
                let ro = zone(&right.tz)
                    .map(|tz| offset_minutes(&tz, instant))
                    .unwrap_or(0);
                lo.cmp(&ro)
                    .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                    .then_with(|| left.id.cmp(&right.id))
            });
            let mut groups: BTreeMap<String, Vec<Member>> = BTreeMap::new();
            for member in visible {
                groups.entry(member.squad.clone()).or_default().push(member);
            }
            for (squad_name, members) in groups {
                let visible_ids: Vec<String> = members.iter().map(|m| m.id.clone()).collect();
                let selected_in_visible = visible_ids
                    .iter()
                    .filter(|id| selected.contains(*id))
                    .count();
                let all_visible_selected = selected_in_visible == visible_ids.len();
                let header_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let title = gtk::Label::builder()
                    .label(format!(
                        "{squad_name} · {selected_in_visible}/{} selected{}",
                        visible_ids.len(),
                        if is_filtered { " (visible)" } else { "" }
                    ))
                    .xalign(0.0)
                    .hexpand(true)
                    .build();
                title.add_css_class("heading");
                let toggle_label = match (all_visible_selected, is_filtered) {
                    (true, true) => "Deselect visible",
                    (false, true) => "Select visible",
                    (true, false) => "Deselect squad",
                    (false, false) => "Select squad",
                };
                let toggle_btn = gtk::Button::with_label(toggle_label);
                toggle_btn.connect_clicked({
                    let controller = Rc::downgrade(self);
                    let ids = visible_ids.clone();
                    move |_| {
                        let Some(controller) = controller.upgrade() else {
                            return;
                        };
                        let mut next = controller.selected.borrow().clone();
                        if all_visible_selected {
                            for id in &ids {
                                next.remove(id);
                            }
                            controller.change_selection(next, "Squad deselected");
                        } else {
                            for id in &ids {
                                next.insert(id.clone());
                            }
                            controller.change_selection(next, "Squad selected");
                        }
                    }
                });
                header_row.append(&title);
                header_row.append(&toggle_btn);
                self.rows.append(&header_row);
                for member in members {
                    self.rows
                        .append(&self.member_row(&member, reference.as_ref()));
                }
            }
        }
        *self.focus_member_id.borrow_mut() = None;
    }

    fn member_row(self: &Rc<Self>, member: &Member, reference: Option<&TimeZone>) -> gtk::Widget {
        let label = if member.is_self {
            format!("{} (Self)", member.name)
        } else {
            member.name.clone()
        };
        let check = gtk::CheckButton::with_label(&label);
        check.set_active(self.selected.borrow().contains(&member.id));
        check.set_hexpand(true);
        if self.focus_member_id.borrow().as_deref() == Some(member.id.as_str()) {
            let check_ref = check.clone();
            glib::idle_add_local_once(move || {
                check_ref.grab_focus();
            });
        }
        check.connect_toggled({
            let controller = Rc::downgrade(self);
            let id = member.id.clone();
            move |check| {
                let Some(controller) = controller.upgrade() else {
                    return;
                };
                *controller.focus_member_id.borrow_mut() = Some(id.clone());
                let mut selected = controller.selected.borrow().clone();
                if check.is_active() {
                    selected.insert(id.clone());
                } else {
                    selected.remove(&id);
                }
                controller.change_selection(selected, "Scored cohort updated");
            }
        });
        check.add_css_class("roster-member-name");
        let clock_prefix = reference
            .and_then(|reference| current_status_relative(member, self.instant, reference).ok())
            .map_or_else(String::new, |(clock, _)| format!("{clock} · "));
        let primary_meta = gtk::Label::builder()
            .label(format!(
                "{clock_prefix}{} · {}",
                member.city_label(),
                member.tz.replace('_', " ")
            ))
            .xalign(0.0)
            .wrap(true)
            .build();
        primary_meta.add_css_class("roster-member-clock");
        primary_meta.set_tooltip_text(Some(crate::OFFSET_TOOLTIP));
        let hours_meta = gtk::Label::builder()
            .label(format!(
                "Working {}–{} · Stretch {}–{}",
                member.hours.core_start,
                member.hours.core_end,
                member.hours.stretch_start,
                member.hours.stretch_end
            ))
            .xalign(0.0)
            .wrap(true)
            .build();
        hours_meta.add_css_class("roster-member-hours");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.append(&check);
        text.append(&primary_meta);
        text.append(&hours_meta);
        let edit = gtk::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(format!("Edit {}", member.name))
            .valign(gtk::Align::Center)
            .build();
        edit.add_css_class("flat");
        edit.update_property(&[gtk::accessible::Property::Label(&format!(
            "Edit {}",
            member.name
        ))]);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(format!("Remove {}", member.name))
            .valign(gtk::Align::Center)
            .build();
        remove.add_css_class("flat");
        remove.add_css_class("roster-remove-btn");
        remove.update_property(&[gtk::accessible::Property::Label(&format!(
            "Remove {}",
            member.name
        ))]);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        controls.append(&edit);
        controls.append(&remove);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        line.append(&text);
        line.append(&controls);
        let frame = gtk::Frame::new(None);
        frame.set_child(Some(&line));
        set_margins(&line, 8);
        edit.connect_clicked({
            let controller = Rc::downgrade(self);
            let dialog = self.dialog.clone();
            let member = member.clone();
            move |_| {
                if let (Some(controller), Some(dialog)) = (controller.upgrade(), dialog.upgrade()) {
                    show_member_editor(&dialog, &controller, Some(member.clone()));
                }
            }
        });
        remove.connect_clicked({
            let controller = Rc::downgrade(self);
            let dialog = self.dialog.clone();
            let member = member.clone();
            move |_| {
                let Some(controller) = controller.upgrade() else {
                    return;
                };
                let Some(dialog) = dialog.upgrade() else {
                    return;
                };
                let member_id = member.id.clone();
                confirm(
                    &dialog,
                    "Remove teammate?",
                    &format!(
                        "Remove {} from the roster and scored cohort? This cannot be undone.",
                        member.name
                    ),
                    "Remove",
                    true,
                    move || {
                        let mut data = controller.data.borrow().clone();
                        data.roster.retain(|candidate| candidate.id != member_id);
                        let mut selected = controller.selected.borrow().clone();
                        selected.remove(&member_id);
                        let change = RosterChange::Roster {
                            roster: data.roster.clone(),
                            selected: selected.clone(),
                            default_hours: None,
                            organizer_reference: None,
                        };
                        let _ = controller.commit(data, selected, change, "Teammate removed");
                    },
                );
            }
        });
        frame.upcast()
    }
}

fn empty_roster(controller: &Rc<RosterController>, query: &str) -> gtk::Widget {
    let description = if !query.is_empty() || controller.selected_only.is_active() {
        "The roster is empty (active search or filter is showing no results). Add or import teammates, or load a fictional demo."
    } else {
        "Add or import a roster, or explicitly load a fictional demo. No real team data is included."
    };
    let page = adw::StatusPage::builder()
        .title("No teammates yet")
        .description(description)
        .build();
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::Center);
    let add = gtk::Button::with_label("Add teammate");
    add.add_css_class("suggested-action");
    let demo = gtk::Button::with_label("Use fictional demo roster");
    actions.append(&add);
    actions.append(&demo);
    page.set_child(Some(&actions));
    add.connect_clicked({
        let dialog = controller.dialog.clone();
        let controller = Rc::downgrade(controller);
        move |_| {
            if let (Some(controller), Some(dialog)) = (controller.upgrade(), dialog.upgrade()) {
                show_member_editor(&dialog, &controller, None);
            }
        }
    });
    demo.connect_clicked({
        let controller = Rc::downgrade(controller);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let defaults = controller.data.borrow().prefs.default_hours.clone();
            let roster = fictional_roster(defaults);
            let selected: BTreeSet<String> =
                roster.iter().map(|member| member.id.clone()).collect();
            let mut data = controller.data.borrow().clone();
            data.roster = roster;
            let change = RosterChange::Roster {
                roster: data.roster.clone(),
                selected: selected.clone(),
                default_hours: None,
                organizer_reference: None,
            };
            let _ = controller.commit(data, selected, change, "Fictional demo roster loaded");
        }
    });
    page.upcast()
}

pub(crate) fn fictional_roster(hours: Hours) -> Vec<Member> {
    [
        (
            "demo-tony",
            "Tony Stark",
            "Avengers",
            "New York",
            "America/New_York",
        ),
        (
            "demo-steve",
            "Steve Rogers",
            "Avengers",
            "Brooklyn",
            "America/New_York",
        ),
        (
            "demo-natasha",
            "Natasha Romanoff",
            "Avengers",
            "London",
            "Europe/London",
        ),
        (
            "demo-wanda",
            "Wanda Maximoff",
            "Avengers",
            "Berlin",
            "Europe/Berlin",
        ),
        (
            "demo-kamala",
            "Kamala Khan",
            "Avengers",
            "Mumbai",
            "Asia/Kolkata",
        ),
        (
            "demo-shang",
            "Shang-Chi",
            "Guardians",
            "Tokyo",
            "Asia/Tokyo",
        ),
        (
            "demo-peter",
            "Peter Quill",
            "Guardians",
            "Sydney",
            "Australia/Sydney",
        ),
        (
            "demo-gamora",
            "Gamora",
            "Guardians",
            "Los Angeles",
            "America/Los_Angeles",
        ),
        (
            "demo-scott",
            "Scott Lang",
            "X-Men",
            "San Francisco",
            "America/Los_Angeles",
        ),
        (
            "demo-ororo",
            "Ororo Munroe",
            "X-Men",
            "Nairobi",
            "Africa/Nairobi",
        ),
    ]
    .into_iter()
    .map(|(id, name, squad, city, tz)| Member {
        email: None,
        is_self: false,
        id: id.to_owned(),
        name: name.to_owned(),
        squad: squad.to_owned(),
        city: city.to_owned(),
        tz: tz.to_owned(),
        hours: hours.clone(),
    })
    .collect()
}

fn edited_calendar_email(saved: Option<&str>, input: &str, remove: bool) -> Option<String> {
    match (remove, input.trim()) {
        (true, _) => None,
        (false, "") => saved.map(str::to_owned),
        (false, replacement) => Some(replacement.to_owned()),
    }
}

fn calendar_email_controls(
    has_saved_email: bool,
) -> (adw::PreferencesGroup, adw::EntryRow, adw::SwitchRow) {
    let group = adw::PreferencesGroup::builder()
        .title("Calendar email")
        .description(if has_saved_email {
            "An email address is saved. It is only shown in calendar drafts. Leave this field blank to keep the saved address."
        } else {
            "Optional. Used only when preparing a calendar draft."
        })
        .build();
    let email = preference_input(
        if has_saved_email {
            "New email address"
        } else {
            "Email address"
        },
        "",
    );
    email.set_input_purpose(gtk::InputPurpose::Email);
    email.set_input_hints(gtk::InputHints::PRIVATE | gtk::InputHints::NO_SPELLCHECK);
    let remove = adw::SwitchRow::builder()
        .title("Remove saved email on save")
        .visible(has_saved_email)
        .build();
    remove
        .bind_property("active", &email, "sensitive")
        .invert_boolean()
        .sync_create()
        .build();
    group.add(&email);
    group.add(&remove);
    (group, email, remove)
}

fn show_member_editor(
    parent: &adw::Dialog,
    controller: &Rc<RosterController>,
    existing: Option<Member>,
) {
    let is_edit = existing.is_some();
    let member = existing.unwrap_or_else(|| {
        let data = controller.data.borrow();
        Member {
            email: None,
            is_self: false,
            id: next_member_id(&data.roster),
            name: String::new(),
            squad: String::new(),
            city: String::new(),
            tz: data.prefs.reference.clone(),
            hours: data.prefs.default_hours.clone(),
        }
    });
    let current_other_self = controller
        .data
        .borrow()
        .roster
        .iter()
        .find(|item| item.is_self && item.id != member.id)
        .map(|item| item.name.clone());
    let name = preference_input("Full name", &member.name);
    let squad = preference_input("Squad", &member.squad);
    let city = preference_input("City or label (optional)", &member.city);
    let is_self_row = adw::SwitchRow::builder()
        .title("This is me (Self)")
        .subtitle(match &current_other_self {
            Some(other) => format!(
                "Auto-added to Quick Meeting. Currently Self: {other} (turning this on moves Self here)."
            ),
            None => "Auto-added as the default participant when Quick Meeting opens.".to_owned(),
        })
        .active(member.is_self)
        .build();
    let (calendar_group, email, remove_email) = calendar_email_controls(member.email.is_some());
    let zones = crate::state::zone_list_with(&member.tz);
    let zone_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let zone_model = gtk::StringList::new(&zone_refs);
    let selected_zone = zones
        .iter()
        .position(|zone| zone == &member.tz)
        .unwrap_or(0) as u32;
    let zone = adw::ComboRow::builder()
        .title("IANA time zone")
        .model(&zone_model)
        .expression(string_expression())
        .selected(selected_zone)
        .enable_search(true)
        .build();
    let core_start = preference_input("Working start (HH:MM)", &member.hours.core_start);
    let core_end = preference_input("Working end (HH:MM)", &member.hours.core_end);
    let stretch_start = preference_input("Stretch start (HH:MM)", &member.hours.stretch_start);
    let stretch_end = preference_input("Stretch end (HH:MM)", &member.hours.stretch_end);

    let details_group = adw::PreferencesGroup::builder()
        .title("Teammate details")
        .build();
    details_group.add(&name);
    details_group.add(&squad);
    details_group.add(&city);
    details_group.add(&zone);
    details_group.add(&is_self_row);

    let hours_group = adw::PreferencesGroup::builder()
        .title("Working hours (24h local time)")
        .description("Working and Stretch are recurring local windows. Overnight ranges are supported; equal endpoints are invalid. Off-Hours does not mean asleep.")
        .build();
    hours_group.add(&core_start);
    hours_group.add(&core_end);
    hours_group.add(&stretch_start);
    hours_group.add(&stretch_end);

    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let form = gtk::Box::new(gtk::Orientation::Vertical, 16);
    set_margins(&form, 18);
    form.append(&details_group);
    form.append(&calendar_group);
    form.append(&hours_group);
    form.append(&status);
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&form)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(620)
        .build();
    let save = gtk::Button::with_label(if is_edit {
        "Save changes"
    } else {
        "Add teammate"
    });
    save.add_css_class("suggested-action");
    let cancel = gtk::Button::with_label("Cancel");
    let header = adw::HeaderBar::new();
    header.pack_start(&cancel);
    header.pack_end(&save);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));
    let dialog = adw::Dialog::builder()
        .title(if is_edit {
            "Edit teammate"
        } else {
            "Add teammate"
        })
        .content_width(560)
        .width_request(320)
        .height_request(360)
        .child(&toolbar)
        .build();
    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    save.connect_clicked({
        let controller = Rc::downgrade(controller);
        let dialog = dialog.downgrade();
        let original = member.clone();
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let candidate = Member {
                email: edited_calendar_email(
                    original.email.as_deref(),
                    &email.text(),
                    remove_email.is_active(),
                ),
                is_self: is_self_row.is_active(),
                id: original.id.clone(),
                name: name.text().trim().to_owned(),
                squad: squad.text().trim().to_owned(),
                city: city.text().trim().to_owned(),
                tz: selected_combo(&zone).unwrap_or_default(),
                hours: Hours {
                    core_start: core_start.text().trim().to_owned(),
                    core_end: core_end.text().trim().to_owned(),
                    stretch_start: stretch_start.text().trim().to_owned(),
                    stretch_end: stretch_end.text().trim().to_owned(),
                },
            };
            if let Err(error) = candidate.validate() {
                let message = format!(
                    "Correct this teammate before saving: {}",
                    hours_validation_label(&error)
                );
                status.add_css_class("error");
                status.set_label(&message);
                status.announce(&message, gtk::AccessibleAnnouncementPriority::Medium);
                return;
            }
            let mut data = controller.data.borrow().clone();
            let organizer_reference = candidate.is_self.then(|| candidate.tz.clone());
            let mut moved_from = None;
            if candidate.is_self {
                for existing_member in &mut data.roster {
                    if existing_member.is_self && existing_member.id != candidate.id {
                        existing_member.is_self = false;
                        moved_from = Some(existing_member.name.clone());
                    }
                }
            }
            if is_edit {
                let Some(position) = data.roster.iter().position(|item| item.id == candidate.id)
                else {
                    let message = "This teammate no longer exists. Close and reopen the editor.";
                    status.add_css_class("error");
                    status.set_label(message);
                    status.announce(message, gtk::AccessibleAnnouncementPriority::Medium);
                    return;
                };
                data.roster[position] = candidate;
            } else {
                data.roster.push(candidate);
            }
            if let Err(error) = validate_roster(&data.roster) {
                let message = format!("Roster validation failed: {error}");
                status.add_css_class("error");
                status.set_label(&message);
                status.announce(&message, gtk::AccessibleAnnouncementPriority::Medium);
                return;
            }
            let mut selected = controller.selected.borrow().clone();
            if !is_edit || organizer_reference.is_some() {
                selected.insert(original.id.clone());
            }
            if let Some(reference) = &organizer_reference {
                data.prefs.reference.clone_from(reference);
            }
            let change = RosterChange::Roster {
                roster: data.roster.clone(),
                selected: selected.clone(),
                default_hours: None,
                organizer_reference,
            };
            let success_msg = match (is_edit, moved_from) {
                (true, Some(prev)) => format!("Teammate updated (Self moved from {prev})"),
                (false, Some(prev)) => {
                    format!("Teammate added and selected (Self moved from {prev})")
                }
                (true, None) => "Teammate updated".to_owned(),
                (false, None) => "Teammate added and selected".to_owned(),
            };
            match controller.commit(data, selected, change, &success_msg) {
                Ok(()) => {
                    status.remove_css_class("error");
                    dialog.close();
                }
                Err(error) => {
                    let message = format!("Could not save teammate: {error}");
                    status.add_css_class("error");
                    status.set_label(&message);
                    status.announce(&message, gtk::AccessibleAnnouncementPriority::Medium);
                }
            }
        }
    });
    inherit_theme(&dialog, parent);
    dialog.present(Some(parent));
}

const MAX_IMPORT_BYTES: usize = easytz_engine::MAX_EXPORT_BYTES;

fn read_bounded_stream(
    stream: &impl IsA<gio::InputStream>,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = stream
            .read(&mut chunk, gio::Cancellable::NONE)
            .map_err(|error| format!("the file could not be read: {error}"))?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > max_bytes {
            return Err("the file exceeds the 10 MiB limit".to_owned());
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    Ok(bytes)
}

fn read_bounded_import(file: &gio::File, max_bytes: usize) -> Result<Vec<u8>, String> {
    if let Ok(info) = file.query_info(
        gio::FILE_ATTRIBUTE_STANDARD_SIZE,
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    ) && info.size() > max_bytes as i64
    {
        return Err("the file exceeds the 10 MiB limit".to_owned());
    }
    let stream = file
        .read(gio::Cancellable::NONE)
        .map_err(|error| format!("the file could not be read: {error}"))?;
    read_bounded_stream(&stream, max_bytes)
}

fn choose_import(parent: &adw::Dialog, controller: &Rc<RosterController>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("JSON roster"));
    filter.add_pattern("*.json");
    filter.add_mime_type("application/json");
    let chooser = gtk::FileDialog::builder()
        .title("Import EasyTZ roster")
        .accept_label("Preview import")
        .default_filter(&filter)
        .build();
    chooser.open(Some(&controller.parent), gio::Cancellable::NONE, {
        let controller = Rc::downgrade(controller);
        let parent = parent.downgrade();
        move |result| {
            let Some(controller) = controller.upgrade() else { return };
            let Some(parent) = parent.upgrade() else { return };
            match result {
                Ok(file) => match read_bounded_import(&file, MAX_IMPORT_BYTES) {
                    Ok(bytes) => match parse_import(
                        &bytes,
                        &controller.data.borrow().prefs.default_hours,
                    ) {
                        Ok(import) => show_import_preview(&parent, &controller, import),
                        Err(error) => controller.set_status(
                            &format!(
                                "Import was not applied: {error}. Correct the JSON file and preview it again."
                            ),
                            true,
                        ),
                    },
                    Err(error) => controller.set_status(
                        &format!("Import was not applied because {error}."),
                        true,
                    ),
                },
                Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                Err(error) => controller.set_status(&format!("File chooser failed: {error}"), true),
            }
        }
    });
}

fn show_import_preview(parent: &adw::Dialog, controller: &Rc<RosterController>, import: Import) {
    let import = Rc::new(import);
    let current = controller.data.borrow().clone();
    let merge_plan = plan_merge(&current.roster, &import.roster);
    let replace_validation = validate_roster(&import.roster);
    let current_self = current
        .roster
        .iter()
        .find(|m| m.is_self)
        .map(|m| m.name.as_str());
    let incoming_self = import
        .roster
        .iter()
        .find(|m| m.is_self)
        .map(|m| m.name.as_str());
    let has_explicit_clears = !import.cleared_emails.is_empty() || !import.cleared_self.is_empty();
    let summary = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .build();
    let mut text = format!("Preview: {} imported teammate(s).\n", import.roster.len());
    let mut self_moved_pair: Option<(String, String)> = None;
    match &merge_plan {
        Ok(merge) => {
            text.push_str(&format!(
                "Merge: {} new, {} updated. Existing IDs and selections are preserved; new teammates are selected.\n",
                merge.added.len(),
                merge.updated
            ));
            if let Some((old_name, new_name)) = &merge.self_moved {
                text.push_str(&format!(
                    "Self conflict: {old_name} is currently marked Self, while the import marks {new_name} as Self. Confirm moving Self below to merge.\n"
                ));
                self_moved_pair = Some((old_name.clone(), new_name.clone()));
            }
        }
        Err(error) => text.push_str(&format!(
            "Merge unavailable: {error}\nCorrect conflicting or ambiguous IDs/names in the import file, or explicitly choose Replace.\n"
        )),
    }
    match &replace_validation {
        Ok(()) => {
            text.push_str(
                "Replace: discard the current roster and select every imported teammate.\n",
            );
            match (current_self, incoming_self) {
                (Some(old_name), None) => text.push_str(&format!(
                    "Note: Replace removes the Self marker from {old_name} (no Self in imported file).\n"
                )),
                (Some(old_name), Some(new_name)) if old_name != new_name => text.push_str(&format!(
                    "Note: Replace moves the Self marker from {old_name} to {new_name}.\n"
                )),
                (None, Some(new_name)) => text.push_str(&format!(
                    "Note: Replace marks {new_name} as Self.\n"
                )),
                _ => {}
            }
        }
        Err(error) => text.push_str(&format!("Replace unavailable: {error}\n")),
    }
    if !import.notes.is_empty() {
        text.push_str("\nImport notes:\n");
        for note in &import.notes {
            text.push_str(&format!("• {note}\n"));
        }
    }
    summary.set_label(&text);
    let restore = gtk::CheckButton::with_label("Also restore imported default hours");
    restore.set_sensitive(import.default_hours.is_some());
    if let Some(hours) = &import.default_hours {
        restore.set_tooltip_text(Some(&format!(
            "Working {}–{}; Stretch {}–{}",
            hours.core_start, hours.core_end, hours.stretch_start, hours.stretch_end
        )));
    } else {
        restore.set_tooltip_text(Some("This file contains no default hours"));
    }
    let confirm_self_move = gtk::CheckButton::with_label(
        &self_moved_pair
            .as_ref()
            .map(|(old_name, new_name)| {
                format!("Confirm moving Self from {old_name} to {new_name}")
            })
            .unwrap_or_default(),
    );
    confirm_self_move.set_visible(self_moved_pair.is_some());
    let apply_clears = gtk::CheckButton::with_label(
        "Also clear existing email or Self flags where explicitly removed in this file",
    );
    apply_clears.set_visible(has_explicit_clears && merge_plan.is_ok());
    let privacy = gtk::Label::builder()
        .label("Nothing changes until you confirm Merge or Replace. Replace overwrites the current roster.")
        .xalign(0.0)
        .wrap(true)
        .build();
    privacy.add_css_class("dim-label");
    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let merge = gtk::Button::with_label("Merge with current roster");
    merge.add_css_class("suggested-action");
    merge.set_sensitive(merge_plan.is_ok() && self_moved_pair.is_none());
    if self_moved_pair.is_some() {
        confirm_self_move.connect_toggled({
            let merge = merge.clone();
            move |check| {
                merge.set_sensitive(check.is_active());
            }
        });
    }
    let replace = gtk::Button::with_label("Replace entire roster");
    replace.add_css_class("destructive-action");
    replace.set_sensitive(replace_validation.is_ok());
    let cancel = gtk::Button::with_label("Cancel");
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.append(&cancel);
    actions.append(&replace);
    actions.append(&merge);
    let summary_scroll = gtk::ScrolledWindow::builder()
        .child(&summary)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(260)
        .build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 14);
    set_margins(&body, 20);
    body.append(&summary_scroll);
    body.append(&restore);
    body.append(&confirm_self_move);
    body.append(&apply_clears);
    body.append(&privacy);
    body.append(&actions);
    body.append(&status);
    let header = adw::HeaderBar::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&body));
    let dialog = adw::Dialog::builder()
        .title("Import preview")
        .content_width(680)
        .width_request(320)
        .height_request(360)
        .child(&toolbar)
        .build();
    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    merge.connect_clicked({
        let controller = Rc::downgrade(controller);
        let dialog = dialog.downgrade();
        let import = import.clone();
        let restore = restore.clone();
        let apply_clears = apply_clears.clone();
        let status = status.clone();
        move |_| {
            let Some(controller) = controller.upgrade() else { return };
            let Some(dialog) = dialog.upgrade() else { return };
            let mut data = controller.data.borrow().clone();
            let (cleared_emails, cleared_self) = if apply_clears.is_active() {
                (import.cleared_emails.as_slice(), import.cleared_self.as_slice())
            } else {
                (&[][..], &[][..])
            };
            let merge = match plan_merge_with_clears(
                &data.roster,
                &import.roster,
                cleared_emails,
                cleared_self,
            ) {
                Ok(merge) => merge,
                Err(error) => {
                    let message = format!(
                        "Merge blocked: {error}. Correct the file or choose Replace; nothing was changed."
                    );
                    status.set_label(&message);
                    status.announce(&message, gtk::AccessibleAnnouncementPriority::Medium);
                    return;
                }
            };
            let mut selected = controller.selected.borrow().clone();
            selected.extend(merge.added.iter().cloned());
            data.roster = merge.roster;
            let restored_hours = if restore.is_active() {
                import.default_hours.clone()
            } else {
                None
            };
            if let Some(hours) = &restored_hours {
                data.prefs.default_hours = hours.clone();
            }
            let change = RosterChange::Roster {
                roster: data.roster.clone(),
                selected: selected.clone(),
                default_hours: restored_hours,
                organizer_reference: None,
            };
            match controller.commit(data, selected, change, "Roster merged successfully") {
                Ok(()) => {
                    dialog.close();
                }
                Err(error) => {
                    status.add_css_class("error");
                    status.set_label(&format!(
                        "Save failed. The import was not applied; existing data is unchanged: {error}"
                    ));
                }
            }
        }
    });
    replace.connect_clicked({
        let controller = Rc::downgrade(controller);
        let dialog = dialog.downgrade();
        let import = import.clone();
        let restore = restore.clone();
        let status = status.clone();
        move |_| {
            let Some(controller) = controller.upgrade() else { return };
            let Some(dialog) = dialog.upgrade() else { return };
            if let Err(error) = validate_roster(&import.roster) {
                status.add_css_class("error");
                status.set_label(&format!("Replace blocked: {error}. Correct the file; nothing changed."));
                return;
            }
            let mut data = controller.data.borrow().clone();
            data.roster = import.roster.clone();
            let selected: BTreeSet<String> = import.roster.iter().map(|member| member.id.clone()).collect();
            let restored_hours = if restore.is_active() {
                import.default_hours.clone()
            } else {
                None
            };
            if let Some(hours) = &restored_hours {
                data.prefs.default_hours = hours.clone();
            }
            let change = RosterChange::Roster {
                roster: data.roster.clone(),
                selected: selected.clone(),
                default_hours: restored_hours,
                organizer_reference: None,
            };
            let preview = dialog.clone();
            let preview_status = status.clone();
            confirm(
                &dialog,
                "Replace the entire roster?",
                &format!(
                    "This permanently replaces all {} current teammate(s) with {} imported teammate(s). Cancel leaves the roster untouched.",
                    controller.data.borrow().roster.len(),
                    data.roster.len()
                ),
                "Replace roster",
                true,
                move || {
                    match controller.commit(data, selected, change, "Roster replaced successfully") {
                        Ok(()) => {
                            preview.close();
                        }
                        Err(error) => {
                            preview_status.add_css_class("error");
                            preview_status.set_label(&format!(
                                "Save failed. Replace was not applied; existing data is unchanged: {error}"
                            ));
                        }
                    }
                },
            );
        }
    });
    inherit_theme(&dialog, parent);
    dialog.present(Some(parent));
}

fn choose_export(controller: &Rc<RosterController>) {
    let data = controller.data.borrow().clone();
    if !data.roster.iter().any(|member| member.email.is_some()) {
        save_export(controller, data);
        return;
    }

    let include_email = gtk::CheckButton::with_label("Include calendar email addresses");
    let dialog = adw::AlertDialog::builder()
        .heading("Export roster")
        .body("This roster contains calendar email addresses. Include them only if you intend to share them. The exported JSON is not encrypted by EasyTZ.")
        .extra_child(&include_email)
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("continue", "Continue to export");
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("continue"), {
        let controller = Rc::downgrade(controller);
        move |_, _| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let mut data = data.clone();
            if !include_email.is_active() {
                for member in &mut data.roster {
                    member.email = None;
                }
            }
            save_export(&controller, data);
        }
    });
    inherit_theme(&dialog, &controller.parent);
    dialog.present(Some(&controller.parent));
}

fn save_export(controller: &Rc<RosterController>, data: Data) {
    let bytes = match export_roster(&data.roster, &data.prefs.default_hours) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("Export failed: {error}");
            controller.set_status(&message, true);
            return;
        }
    };
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("JSON roster"));
    filter.add_pattern("*.json");
    let chooser = gtk::FileDialog::builder()
        .title("Export EasyTZ roster")
        .accept_label("Export")
        .initial_name("easytz-roster.json")
        .default_filter(&filter)
        .build();
    chooser.save(Some(&controller.parent), gio::Cancellable::NONE, {
        let controller = Rc::downgrade(controller);
        move |result| {
            let Some(controller) = controller.upgrade() else { return };
            match result {
                Ok(file) => match file.replace_contents(
                    &bytes,
                    None,
                    false,
                    gio::FileCreateFlags::REPLACE_DESTINATION,
                    gio::Cancellable::NONE,
                ) {
                    Ok(_) => controller.set_status(
                        &format!(
                            "Exported {} teammate(s). Exported JSON contains names, zones, and working hours and is not necessarily encrypted. RC02 may reject empty rosters or unsupported zone aliases.",
                            data.roster.len()
                        ),
                        false,
                    ),
                    Err(error) => controller.set_status(&format!("Export failed: {error}"), true),
                },
                Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                Err(error) => controller.set_status(&format!("File chooser failed: {error}"), true),
            }
        }
    });
}

pub fn show_settings(
    parent: &adw::ApplicationWindow,
    data: Data,
    on_change: impl Fn(SettingsChange) -> Result<(), String> + 'static,
) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder()
        .title("EasyTZ preferences")
        .content_width(680)
        .content_height(720)
        .build();
    let page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();
    dialog.add(&page);

    let planning = adw::PreferencesGroup::builder()
        .title("Planning")
        .description("Changes apply immediately and are saved locally with the roster.")
        .build();
    page.add(&planning);
    let zones = crate::state::zone_list_with(&data.prefs.reference);
    let zone_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let reference = adw::ComboRow::builder()
        .title("Reference time zone")
        .model(&gtk::StringList::new(&zone_refs))
        .expression(string_expression())
        .selected(
            zones
                .iter()
                .position(|zone| zone == &data.prefs.reference)
                .unwrap_or(0) as u32,
        )
        .enable_search(true)
        .build();
    planning.add(&reference);
    let duration = adw::ComboRow::builder()
        .title("Meeting duration")
        .model(&string_list(&["30 minutes", "60 minutes", "90 minutes"]))
        .selected(match data.prefs.duration {
            30 => 0,
            90 => 2,
            _ => 1,
        })
        .build();
    planning.add(&duration);

    let appearance = adw::PreferencesGroup::builder()
        .title("Appearance and roster")
        .build();
    page.add(&appearance);
    let theme = adw::ComboRow::builder()
        .title("Theme")
        .model(&string_list(&[
            "EasyTZ Slate",
            "System",
            "GNOME Light",
            "GNOME Dark",
        ]))
        .selected(match data.prefs.theme.as_str() {
            "system" => 1,
            "light" => 2,
            "dark" => 3,
            _ => 0,
        })
        .build();
    appearance.add(&theme);
    let roster_view = adw::ComboRow::builder()
        .title("Default roster view")
        .model(&string_list(&[
            "Group by time zone",
            "Group by squad",
            "Flat list",
        ]))
        .selected(match data.prefs.roster_view.as_str() {
            "squad" => 1,
            "flat" => 2,
            _ => 0,
        })
        .build();
    appearance.add(&roster_view);
    let flat_sort = adw::ComboRow::builder()
        .title("Default flat list sort")
        .model(&string_list(&[
            "Local time",
            "Availability tier",
            "Name (A–Z)",
        ]))
        .selected(match data.prefs.flat_sort.as_str() {
            "tier" => 1,
            "name" => 2,
            _ => 0,
        })
        .build();
    appearance.add(&flat_sort);

    let integration = adw::PreferencesGroup::builder()
        .title("Desktop integration")
        .description(
            "Indicator availability depends on the Ubuntu desktop and AppIndicator support.",
        )
        .build();
    page.add(&integration);
    let indicator = adw::SwitchRow::builder()
        .title("Show status-bar indicator")
        .active(data.prefs.indicator)
        .build();
    integration.add(&indicator);
    let background = adw::SwitchRow::builder()
        .title("Continue in background")
        .subtitle(if data.prefs.indicator {
            "Keep the indicator running after the main window closes; launching at sign-in remains a separate system choice"
        } else {
            "Requires the status-bar indicator to be enabled"
        })
        .active(data.prefs.background)
        .sensitive(data.prefs.indicator)
        .build();
    integration.add(&background);

    let hours_group = adw::PreferencesGroup::builder()
        .title("Default working hours")
        .description("Saving defaults affects new teammates only. Applying to existing teammates is separate and requires confirmation.")
        .build();
    page.add(&hours_group);
    let core_start = preference_input(
        "Working start (HH:MM)",
        &data.prefs.default_hours.core_start,
    );
    let core_end = preference_input("Working end (HH:MM)", &data.prefs.default_hours.core_end);
    let stretch_start = preference_input(
        "Stretch start (HH:MM)",
        &data.prefs.default_hours.stretch_start,
    );
    let stretch_end =
        preference_input("Stretch end (HH:MM)", &data.prefs.default_hours.stretch_end);
    for row in [&core_start, &core_end, &stretch_start, &stretch_end] {
        hours_group.add(row);
    }
    let save_defaults = gtk::Button::with_label("Save as default for new teammates");
    let defaults_row = adw::ActionRow::builder()
        .title("New teammate template")
        .subtitle("Does not modify existing teammates")
        .build();
    defaults_row.add_suffix(&save_defaults);
    defaults_row.set_activatable_widget(Some(&save_defaults));
    hours_group.add(&defaults_row);
    let apply_all =
        gtk::Button::with_label(&format!("Apply to all {} teammates", data.roster.len()));
    apply_all.add_css_class("destructive-action");
    apply_all.set_sensitive(!data.roster.is_empty());
    let apply_row = adw::ActionRow::builder()
        .title("Overwrite every teammate's hours")
        .subtitle("Also saves these values as the new-teammate default")
        .build();
    apply_row.add_suffix(&apply_all);
    apply_row.set_activatable_widget(Some(&apply_all));
    hours_group.add(&apply_row);

    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    set_margins(&status, 12);
    let status_group = adw::PreferencesGroup::new();
    status_group.add(&status);
    page.add(&status_group);

    let controller = Rc::new(SettingsController {
        data: RefCell::new(data),
        on_change: Rc::new(on_change),
        status,
        syncing: Cell::new(false),
    });
    dialog.connect_closed({
        let controller = controller.clone();
        move |_| {
            let _ = &controller;
        }
    });

    let sync_controls = {
        let reference = reference.clone();
        let zones = Rc::new(zones);
        let duration = duration.clone();
        let theme = theme.clone();
        let roster_view = roster_view.clone();
        let flat_sort = flat_sort.clone();
        let indicator = indicator.clone();
        let background = background.clone();
        Rc::new(move |controller: &Rc<SettingsController>| {
            controller.syncing.set(true);
            let data = controller.data.borrow();
            if let Some(pos) = zones.iter().position(|z| z == &data.prefs.reference) {
                reference.set_selected(pos as u32);
            }
            duration.set_selected(match data.prefs.duration {
                30 => 0,
                90 => 2,
                _ => 1,
            });
            theme.set_selected(match data.prefs.theme.as_str() {
                "system" => 1,
                "light" => 2,
                "dark" => 3,
                _ => 0,
            });
            roster_view.set_selected(match data.prefs.roster_view.as_str() {
                "squad" => 1,
                "flat" => 2,
                _ => 0,
            });
            flat_sort.set_selected(match data.prefs.flat_sort.as_str() {
                "tier" => 1,
                "name" => 2,
                _ => 0,
            });
            indicator.set_active(data.prefs.indicator);
            background.set_active(data.prefs.background);
            background.set_sensitive(data.prefs.indicator);
            background.set_subtitle(if data.prefs.indicator {
                "Keep the indicator running after the main window closes; launching at sign-in remains a separate system choice"
            } else {
                "Requires the status-bar indicator to be enabled"
            });
            controller.syncing.set(false);
        })
    };

    let apply_pref = {
        let controller = Rc::downgrade(&controller);
        let sync_controls = sync_controls.clone();
        let reference = reference.clone();
        let duration = duration.clone();
        let theme = theme.clone();
        let roster_view = roster_view.clone();
        let flat_sort = flat_sort.clone();
        let indicator = indicator.clone();
        let background = background.clone();
        Rc::new(move |message: &str| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            if controller.syncing.get() {
                return;
            }
            let mut data = controller.data.borrow().clone();
            if let Some(tz) = selected_combo(&reference) {
                data.prefs.reference = tz;
            }
            data.prefs.duration = match duration.selected() {
                0 => 30,
                2 => 90,
                _ => 60,
            };
            data.prefs.theme = match theme.selected() {
                1 => "system",
                2 => "light",
                3 => "dark",
                _ => "slate",
            }
            .to_owned();
            data.prefs.roster_view = match roster_view.selected() {
                1 => "squad",
                2 => "flat",
                _ => "zone",
            }
            .to_owned();
            data.prefs.flat_sort = match flat_sort.selected() {
                1 => "tier",
                2 => "name",
                _ => "local_time",
            }
            .to_owned();
            data.prefs.indicator = indicator.is_active();
            data.prefs.background = background.is_active();
            let change = SettingsChange::Prefs(data.prefs.clone());
            controller.commit(data, change, message);
            sync_controls(&controller);
        })
    };

    reference.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply("Reference time zone updated")
    });
    duration.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply("Meeting duration updated")
    });
    theme.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply("Theme updated")
    });
    roster_view.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply("Default roster view updated")
    });
    flat_sort.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply("Default flat list sort updated")
    });
    indicator.connect_active_notify({
        let apply = apply_pref.clone();
        move |_| apply("Status-bar indicator preference updated")
    });
    background.connect_active_notify({
        let apply = apply_pref.clone();
        move |_| apply("Background preference updated")
    });

    save_defaults.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let entries = [&core_start, &core_end, &stretch_start, &stretch_end].map(Clone::clone);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let hours = preference_hours(&entries);
            if let Err(error) = hours.validate() {
                controller.set_status(
                    &format!(
                        "Correct default hours before saving: {}",
                        hours_validation_label(&error)
                    ),
                    true,
                );
                return;
            }
            let mut data = controller.data.borrow().clone();
            data.prefs.default_hours = hours;
            let change = SettingsChange::Prefs(data.prefs.clone());
            controller.commit(
                data,
                change,
                "Default hours saved for new teammates; existing teammates unchanged",
            );
        }
    });
    apply_all.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let dialog = dialog.downgrade();
        let entries = [&core_start, &core_end, &stretch_start, &stretch_end].map(Clone::clone);
        move |_| {
            let Some(controller) = controller.upgrade() else { return };
            let Some(dialog) = dialog.upgrade() else { return };
            let hours = preference_hours(&entries);
            if let Err(error) = hours.validate() {
                controller.set_status(
                    &format!("Correct hours before applying them: {}", hours_validation_label(&error)),
                    true,
                );
                return;
            }
            let count = controller.data.borrow().roster.len();
            confirm(
                &dialog,
                "Apply hours to every teammate?",
                &format!("Overwrite Working and Stretch hours for all {count} teammates and save them as the new-teammate default? This cannot be undone."),
                &format!("Apply to all {count}"),
                true,
                move || {
                    let mut data = controller.data.borrow().clone();
                    data.prefs.default_hours = hours.clone();
                    for member in &mut data.roster {
                        member.hours = hours.clone();
                    }
                    controller.commit(
                        data,
                        SettingsChange::ApplyHoursAll(hours.clone()),
                        &format!("Default hours saved and applied to all {count} teammates"),
                    );
                },
            );
        }
    });
    dialog.present(Some(parent));
    dialog
}

struct SettingsController {
    data: RefCell<Data>,
    on_change: SettingsCallback,
    status: gtk::Label,
    syncing: Cell<bool>,
}

impl SettingsController {
    fn set_status(&self, message: &str, is_error: bool) {
        if is_error {
            self.status.add_css_class("error");
        } else {
            self.status.remove_css_class("error");
        }
        self.status.set_label(message);
        self.status
            .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    }

    fn commit(&self, data: Data, change: SettingsChange, success: &str) -> bool {
        match (self.on_change)(change) {
            Ok(()) => {
                *self.data.borrow_mut() = data;
                self.set_status(success, false);
                true
            }
            Err(error) => {
                self.set_status(
                    &format!("Preferences were not saved. Existing data is unchanged: {error}"),
                    true,
                );
                false
            }
        }
    }
}

fn hours_validation_label(error: &str) -> String {
    if error == "coreStart and coreEnd must differ" {
        return "Working start and Working end must differ".to_owned();
    }
    for (field, label) in [
        ("coreStart: ", "Working start: "),
        ("coreEnd: ", "Working end: "),
    ] {
        if let Some(detail) = error.strip_prefix(field) {
            return format!("{label}{detail}");
        }
    }
    error.to_owned()
}

fn preference_input(title: &str, value: &str) -> adw::EntryRow {
    adw::EntryRow::builder().title(title).text(value).build()
}

fn preference_hours(entries: &[adw::EntryRow; 4]) -> Hours {
    Hours {
        core_start: entries[0].text().trim().to_owned(),
        core_end: entries[1].text().trim().to_owned(),
        stretch_start: entries[2].text().trim().to_owned(),
        stretch_end: entries[3].text().trim().to_owned(),
    }
}

fn string_list(values: &[&str]) -> gtk::StringList {
    gtk::StringList::new(values)
}

fn selected_combo(row: &adw::ComboRow) -> Option<String> {
    row.selected_item()
        .and_downcast::<gtk::StringObject>()
        .map(|value| value.string().to_string())
}

fn next_member_id(roster: &[Member]) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    loop {
        let serial = MEMBER_ID.fetch_add(1, Ordering::Relaxed);
        let id = format!("member-{timestamp}-{serial}");
        if roster.iter().all(|member| member.id != id) {
            return id;
        }
    }
}

fn inherit_theme(dialog: &impl IsA<gtk::Widget>, parent: &impl IsA<gtk::Widget>) {
    if parent.has_css_class("theme-slate") {
        dialog.add_css_class("theme-slate");
    } else {
        dialog.remove_css_class("theme-slate");
    }
}

fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: impl FnOnce() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_responses(&[("cancel", "Cancel"), ("confirm", confirm_label)]);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    if destructive {
        dialog.set_response_appearance("confirm", adw::ResponseAppearance::Destructive);
    } else {
        dialog.set_response_appearance("confirm", adw::ResponseAppearance::Suggested);
    }
    let callback = RefCell::new(Some(on_confirm));
    dialog.connect_response(None, move |_, response| {
        if response == "confirm"
            && let Some(callback) = callback.borrow_mut().take()
        {
            callback();
        }
    });
    inherit_theme(&dialog, parent);
    dialog.present(Some(parent));
}

fn clear_children(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn set_margins(widget: &impl IsA<gtk::Widget>, margin: i32) {
    widget.set_margin_top(margin);
    widget.set_margin_bottom(margin);
    widget.set_margin_start(margin);
    widget.set_margin_end(margin);
}

#[cfg(test)]
mod tests {
    use super::{calendar_email_controls, edited_calendar_email, hours_validation_label};
    use adw::prelude::*;

    #[test]
    fn calendar_email_is_kept_replaced_or_explicitly_removed() {
        let saved = Some("saved@example.org");
        assert_eq!(edited_calendar_email(saved, "  ", false).as_deref(), saved);
        assert_eq!(edited_calendar_email(None, "", false), None);
        assert_eq!(
            edited_calendar_email(saved, "  new@example.org ", false).as_deref(),
            Some("new@example.org")
        );
        assert_eq!(edited_calendar_email(saved, "new@example.org", true), None);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn calendar_email_editor_does_not_populate_saved_address() {
        adw::init().unwrap();
        let (_, new_email, new_remove) = calendar_email_controls(false);
        assert!(new_email.text().is_empty());
        assert!(!new_remove.is_visible());

        let (_, email, remove) = calendar_email_controls(true);
        assert!(email.text().is_empty());
        assert!(remove.is_visible());
        assert!(email.is_sensitive());
        remove.set_active(true);
        assert!(!email.is_sensitive());
        remove.set_active(false);
        assert!(email.is_sensitive());
    }

    #[test]
    fn working_hour_errors_use_display_labels() {
        assert_eq!(
            hours_validation_label("coreStart: invalid"),
            "Working start: invalid"
        );
        assert_eq!(
            hours_validation_label("coreEnd: invalid"),
            "Working end: invalid"
        );
        assert_eq!(
            hours_validation_label("coreStart and coreEnd must differ"),
            "Working start and Working end must differ"
        );
        assert_eq!(hours_validation_label("name: coreStart"), "name: coreStart");
    }

    #[test]
    fn fictional_demo_roster_has_ten_heroes_across_at_least_six_valid_zones() {
        let roster = super::fictional_roster(super::Hours::default());
        assert_eq!(roster.len(), 10);
        assert!(super::validate_roster(&roster).is_ok());
        let zones: std::collections::BTreeSet<&str> =
            roster.iter().map(|m| m.tz.as_str()).collect();
        assert!(zones.len() >= 6);
        assert!(roster.iter().all(|m| !m.is_self && m.email.is_none()));
    }

    #[test]
    fn bounded_import_rejects_oversized_files_and_reads_within_limit() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "easytz-import-bound-{}-{stamp}.json",
            std::process::id()
        ));
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        let file = super::gio::File::for_path(&path);
        assert_eq!(
            super::read_bounded_import(&file, 16).unwrap(),
            b"0123456789abcdef"
        );
        let err = super::read_bounded_import(&file, 15).unwrap_err();
        assert!(err.contains("10 MiB limit"));
        std::fs::remove_file(&path).unwrap();

        let stream = super::gio::MemoryInputStream::from_bytes(&gtk::glib::Bytes::from_static(
            b"0123456789abcdef",
        ));
        assert_eq!(
            super::read_bounded_stream(&stream, 16).unwrap(),
            b"0123456789abcdef"
        );
        let stream_over = super::gio::MemoryInputStream::from_bytes(
            &gtk::glib::Bytes::from_static(b"0123456789abcdef"),
        );
        assert!(
            super::read_bounded_stream(&stream_over, 15)
                .unwrap_err()
                .contains("10 MiB limit")
        );
    }
}
