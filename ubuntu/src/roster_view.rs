use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use adw::prelude::*;
use easytz_engine::{
    Hours, Member, TypedImport, current_status_relative, export_roster_typed, offset_minutes,
    parse_import_typed, plan_merge_typed, plan_merge_with_clears_typed, validate_roster_typed,
    zone,
};
use gtk::{gio, glib};
use jiff::{Timestamp, tz::TimeZone};

use crate::i18n::{
    export_error, gettext, import_error, import_note, interpolate, merge_error, ngettext,
    validation_error,
};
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
        .tooltip_text(gettext("Add teammate"))
        .build();
    add.update_property(&[gtk::accessible::Property::Label(&gettext("Add teammate"))]);
    let import = gtk::Button::builder()
        .label(gettext("Import"))
        .tooltip_text(gettext("Import an RC02-compatible JSON roster"))
        .build();
    let export = gtk::Button::builder()
        .label(gettext("Export"))
        .tooltip_text(gettext("Export roster and default hours as JSON"))
        .build();
    let header = adw::HeaderBar::new();
    header.pack_start(&import);
    header.pack_start(&export);
    header.pack_end(&add);

    let search = gtk::SearchEntry::builder()
        .placeholder_text(gettext("Search names, squads, cities, or zones"))
        .hexpand(true)
        .build();
    search.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Filter roster by name, squad, city, or time zone",
    ))]);
    let selected_only = gtk::CheckButton::with_label(&gettext("Show selected only"));
    let filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    filter_bar.append(&search);
    filter_bar.append(&selected_only);

    let select_all = gtk::Button::with_label(&gettext("Select all"));
    let clear = gtk::Button::with_label(&gettext("Clear"));
    let invert = gtk::Button::with_label(&gettext("Invert"));
    let selection_actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    selection_actions.append(&select_all);
    selection_actions.append(&clear);
    selection_actions.append(&invert);

    let selected_label = gtk::Label::builder().xalign(0.0).wrap(true).build();
    selected_label.add_css_class("dim-label");
    let explanation = gtk::Label::builder()
        .label(gettext(
            "Checkboxes choose the scored cohort. Search, grouping, and visibility filters never change it.",
        ))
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
        .title(gettext("Roster"))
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
            controller.change_selection(selected, &gettext("All teammates selected"));
        }
    });
    clear.connect_clicked({
        let controller = Rc::downgrade(&controller);
        move |_| {
            if let Some(controller) = controller.upgrade() {
                controller.change_selection(BTreeSet::new(), &gettext("Scored cohort cleared"));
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
            controller.change_selection(selected, &gettext("Selection inverted"));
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

fn roster_city_label(city: &str) -> String {
    let city = city.trim();
    if city.is_empty() || city == "_" || city.eq_ignore_ascii_case("none") {
        gettext("Not shared")
    } else {
        city.to_owned()
    }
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
                    &interpolate(
                        &gettext("Change was not saved. Existing data is unchanged: {error}"),
                        &[("error", &error)],
                    ),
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
        self.selected_label.set_label(&interpolate(
            &ngettext(
                "{selected} of {total} teammate selected for scoring",
                "{selected} of {total} teammates selected for scoring",
                data.roster.len() as u32,
            ),
            &[
                ("selected", &selected.len().to_string()),
                ("total", &data.roster.len().to_string()),
            ],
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
                        let city = roster_city_label(&member.city);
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
            let label = gtk::Label::new(Some(&gettext(
                "No teammates match these visibility filters. The scored cohort is unchanged.",
            )));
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
                let title_template = if is_filtered {
                    gettext("{squad} · {selected}/{total} selected (visible)")
                } else {
                    gettext("{squad} · {selected}/{total} selected")
                };
                let title = gtk::Label::builder()
                    .label(interpolate(
                        &title_template,
                        &[
                            ("squad", &squad_name),
                            ("selected", &selected_in_visible.to_string()),
                            ("total", &visible_ids.len().to_string()),
                        ],
                    ))
                    .xalign(0.0)
                    .hexpand(true)
                    .build();
                title.add_css_class("heading");
                let toggle_label = match (all_visible_selected, is_filtered) {
                    (true, true) => gettext("Deselect visible"),
                    (false, true) => gettext("Select visible"),
                    (true, false) => gettext("Deselect squad"),
                    (false, false) => gettext("Select squad"),
                };
                let toggle_btn = gtk::Button::with_label(&toggle_label);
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
                            controller.change_selection(next, &gettext("Squad deselected"));
                        } else {
                            for id in &ids {
                                next.insert(id.clone());
                            }
                            controller.change_selection(next, &gettext("Squad selected"));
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
            interpolate(&gettext("{name} (Self)"), &[("name", &member.name)])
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
                controller.change_selection(selected, &gettext("Scored cohort updated"));
            }
        });
        check.add_css_class("roster-member-name");
        let clock = reference
            .and_then(|reference| current_status_relative(member, self.instant, reference).ok())
            .map(|(clock, _)| clock);
        let city = roster_city_label(&member.city);
        let zone = member.tz.replace('_', " ");
        let primary_meta_text = if let Some(clock) = clock {
            interpolate(
                &gettext("{clock} · {city} · {zone}"),
                &[("clock", &clock), ("city", &city), ("zone", &zone)],
            )
        } else {
            interpolate(
                &gettext("{city} · {zone}"),
                &[("city", &city), ("zone", &zone)],
            )
        };
        let primary_meta = gtk::Label::builder()
            .label(primary_meta_text)
            .xalign(0.0)
            .wrap(true)
            .build();
        primary_meta.add_css_class("roster-member-clock");
        primary_meta.set_tooltip_text(Some(&gettext(crate::OFFSET_TOOLTIP)));
        let hours_meta = gtk::Label::builder()
            .label(interpolate(
                &gettext("Working {core_start}–{core_end} · Stretch {stretch_start}–{stretch_end}"),
                &[
                    ("core_start", &member.hours.core_start),
                    ("core_end", &member.hours.core_end),
                    ("stretch_start", &member.hours.stretch_start),
                    ("stretch_end", &member.hours.stretch_end),
                ],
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
        let edit_label = interpolate(&gettext("Edit {name}"), &[("name", &member.name)]);
        let edit = gtk::Button::builder()
            .icon_name("document-edit-symbolic")
            .tooltip_text(&edit_label)
            .valign(gtk::Align::Center)
            .build();
        edit.add_css_class("flat");
        edit.update_property(&[gtk::accessible::Property::Label(&edit_label)]);
        let remove_label = interpolate(&gettext("Remove {name}"), &[("name", &member.name)]);
        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(&remove_label)
            .valign(gtk::Align::Center)
            .build();
        remove.add_css_class("flat");
        remove.add_css_class("roster-remove-btn");
        remove.update_property(&[gtk::accessible::Property::Label(&remove_label)]);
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
                    &gettext("Remove teammate?"),
                    &interpolate(
                        &gettext(
                            "Remove {name} from the roster and scored cohort? This cannot be undone.",
                        ),
                        &[("name", &member.name)],
                    ),
                    &gettext("Remove"),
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
                        let _ = controller.commit(
                            data,
                            selected,
                            change,
                            &gettext("Teammate removed"),
                        );
                    },
                );
            }
        });
        frame.upcast()
    }
}

fn empty_roster(controller: &Rc<RosterController>, query: &str) -> gtk::Widget {
    let description = if !query.is_empty() || controller.selected_only.is_active() {
        gettext(
            "The roster is empty (active search or filter is showing no results). Add or import teammates, or load a fictional demo.",
        )
    } else {
        gettext(
            "Add or import a roster, or explicitly load a fictional demo. No real team data is included.",
        )
    };
    let page = adw::StatusPage::builder()
        .title(gettext("No teammates yet"))
        .description(glib::markup_escape_text(&description))
        .build();
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::Center);
    let add = gtk::Button::with_label(&gettext("Add teammate"));
    add.add_css_class("suggested-action");
    let demo = gtk::Button::with_label(&gettext("Use fictional demo roster"));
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
            let _ = controller.commit(
                data,
                selected,
                change,
                &gettext("Fictional demo roster loaded"),
            );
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
        .title(glib::markup_escape_text(&gettext("Calendar email")))
        .description(glib::markup_escape_text(&if has_saved_email {
            gettext(
                "An email address is saved. It is only shown in calendar drafts. Leave this field blank to keep the saved address.",
            )
        } else {
            gettext("Optional. Used only when preparing a calendar draft.")
        }))
        .build();
    let email = preference_input(
        &if has_saved_email {
            gettext("New email address")
        } else {
            gettext("Email address")
        },
        "",
    );
    email.set_input_purpose(gtk::InputPurpose::Email);
    email.set_input_hints(gtk::InputHints::PRIVATE | gtk::InputHints::NO_SPELLCHECK);
    let remove = adw::SwitchRow::builder()
        .use_markup(false)
        .visible(has_saved_email)
        .build();
    remove.set_title(&gettext("Remove saved email on save"));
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
    let name = preference_input(&gettext("Full name"), &member.name);
    let squad = preference_input(&gettext("Squad"), &member.squad);
    let city = preference_input(&gettext("City or label (optional)"), &member.city);
    let is_self_row = adw::SwitchRow::builder()
        .use_markup(false)
        .active(member.is_self)
        .build();
    is_self_row.set_title(&gettext("This is me (Self)"));
    is_self_row.set_subtitle(&match &current_other_self {
        Some(other) => interpolate(
            &gettext(
                "Auto-added to Quick Meeting. Currently Self: {name} (turning this on moves Self here).",
            ),
            &[("name", other)],
        ),
        None => gettext("Auto-added as the default participant when Quick Meeting opens."),
    });
    let (calendar_group, email, remove_email) = calendar_email_controls(member.email.is_some());
    let zones = crate::state::zone_list_with(&member.tz);
    let zone_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let zone_model = gtk::StringList::new(&zone_refs);
    let selected_zone = zones
        .iter()
        .position(|zone| zone == &member.tz)
        .unwrap_or(0) as u32;
    let zone = adw::ComboRow::builder()
        .use_markup(false)
        .model(&zone_model)
        .expression(string_expression())
        .selected(selected_zone)
        .enable_search(true)
        .build();
    zone.set_title(&gettext("IANA time zone"));
    let core_start = preference_input(&gettext("Working start (HH:MM)"), &member.hours.core_start);
    let core_end = preference_input(&gettext("Working end (HH:MM)"), &member.hours.core_end);
    let stretch_start = preference_input(
        &gettext("Stretch start (HH:MM)"),
        &member.hours.stretch_start,
    );
    let stretch_end = preference_input(&gettext("Stretch end (HH:MM)"), &member.hours.stretch_end);

    let details_group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Teammate details")))
        .build();
    details_group.add(&name);
    details_group.add(&squad);
    details_group.add(&city);
    details_group.add(&zone);
    details_group.add(&is_self_row);

    let hours_group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Working hours (24h local time)")))
        .description(glib::markup_escape_text(&gettext(
            "Working and Stretch are recurring local windows. Overnight ranges are supported; equal endpoints are invalid. Off-Hours does not mean asleep.",
        )))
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
    let save = gtk::Button::with_label(&if is_edit {
        gettext("Save changes")
    } else {
        gettext("Add teammate")
    });
    save.add_css_class("suggested-action");
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let header = adw::HeaderBar::new();
    header.pack_start(&cancel);
    header.pack_end(&save);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));
    let dialog = adw::Dialog::builder()
        .title(if is_edit {
            gettext("Edit teammate")
        } else {
            gettext("Add teammate")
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
            if let Err(error) = candidate.validate_typed() {
                let message = interpolate(
                    &gettext("Correct this teammate before saving: {error}"),
                    &[("error", &validation_error(&error))],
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
                    let message =
                        gettext("This teammate no longer exists. Close and reopen the editor.");
                    status.add_css_class("error");
                    status.set_label(&message);
                    status.announce(&message, gtk::AccessibleAnnouncementPriority::Medium);
                    return;
                };
                data.roster[position] = candidate;
            } else {
                data.roster.push(candidate);
            }
            if let Err(error) = validate_roster_typed(&data.roster) {
                let message = interpolate(
                    &gettext("Roster validation failed: {error}"),
                    &[("error", &validation_error(&error))],
                );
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
                (true, Some(prev)) => interpolate(
                    &gettext("Teammate updated (Self moved from {name})"),
                    &[("name", &prev)],
                ),
                (false, Some(prev)) => interpolate(
                    &gettext("Teammate added and selected (Self moved from {name})"),
                    &[("name", &prev)],
                ),
                (true, None) => gettext("Teammate updated"),
                (false, None) => gettext("Teammate added and selected"),
            };
            match controller.commit(data, selected, change, &success_msg) {
                Ok(()) => {
                    status.remove_css_class("error");
                    dialog.close();
                }
                Err(error) => {
                    let message = interpolate(
                        &gettext("Could not save teammate: {error}"),
                        &[("error", &error)],
                    );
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
            .map_err(|error| {
                interpolate(
                    &gettext("the file could not be read: {error}"),
                    &[("error", &error.to_string())],
                )
            })?;
        if read == 0 {
            break;
        }
        if bytes.len().saturating_add(read) > max_bytes {
            return Err(gettext("the file exceeds the 10 MiB limit"));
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
        return Err(gettext("the file exceeds the 10 MiB limit"));
    }
    let stream = file.read(gio::Cancellable::NONE).map_err(|error| {
        interpolate(
            &gettext("the file could not be read: {error}"),
            &[("error", &error.to_string())],
        )
    })?;
    read_bounded_stream(&stream, max_bytes)
}

fn choose_import(parent: &adw::Dialog, controller: &Rc<RosterController>) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("JSON roster")));
    filter.add_pattern("*.json");
    filter.add_mime_type("application/json");
    let chooser = gtk::FileDialog::builder()
        .title(gettext("Import EasyTZ roster"))
        .accept_label(gettext("Preview import"))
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
                    Ok(bytes) => match parse_import_typed(
                        &bytes,
                        &controller.data.borrow().prefs.default_hours,
                    ) {
                        Ok(import) => show_import_preview(&parent, &controller, import),
                        Err(error) => controller.set_status(
                            &interpolate(
                                &gettext(
                                    "Import was not applied: {error}. Correct the JSON file and preview it again.",
                                ),
                                &[("error", &import_error(&error))],
                            ),
                            true,
                        ),
                    },
                    Err(error) => controller.set_status(
                        &interpolate(
                            &gettext("Import was not applied because {error}."),
                            &[("error", &error)],
                        ),
                        true,
                    ),
                },
                Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                Err(error) => controller.set_status(&interpolate(
                    &gettext("File chooser failed: {error}"),
                    &[("error", &error.to_string())],
                ), true),
            }
        }
    });
}

fn show_import_preview(
    parent: &adw::Dialog,
    controller: &Rc<RosterController>,
    import: TypedImport,
) {
    let import = Rc::new(import);
    let current = controller.data.borrow().clone();
    let merge_plan = plan_merge_typed(&current.roster, &import.roster);
    let replace_validation = validate_roster_typed(&import.roster);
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
    let mut text = interpolate(
        &ngettext(
            "Preview: {count} imported teammate.\n",
            "Preview: {count} imported teammates.\n",
            import.roster.len() as u32,
        ),
        &[("count", &import.roster.len().to_string())],
    );
    let mut self_moved_pair: Option<(String, String)> = None;
    match &merge_plan {
        Ok(merge) => {
            text.push_str(&interpolate(
                &gettext(
                    "Merge: {added} new, {updated} updated. Existing IDs and selections are preserved; new teammates are selected.\n",
                ),
                &[
                    ("added", &merge.added.len().to_string()),
                    ("updated", &merge.updated.to_string()),
                ],
            ));
            if let Some((old_name, new_name)) = &merge.self_moved {
                text.push_str(&interpolate(
                    &gettext(
                        "Self conflict: {old_name} is currently marked Self, while the import marks {new_name} as Self. Confirm moving Self below to merge.\n",
                    ),
                    &[("old_name", old_name), ("new_name", new_name)],
                ));
                self_moved_pair = Some((old_name.clone(), new_name.clone()));
            }
        }
        Err(error) => text.push_str(&interpolate(
            &gettext(
                "Merge unavailable: {error}\nCorrect conflicting or ambiguous IDs/names in the import file, or explicitly choose Replace.\n",
            ),
            &[("error", &merge_error(error))],
        )),
    }
    match &replace_validation {
        Ok(()) => {
            text.push_str(&gettext(
                "Replace: discard the current roster and select every imported teammate.\n",
            ));
            match (current_self, incoming_self) {
                (Some(old_name), None) => text.push_str(&interpolate(
                    &gettext(
                        "Note: Replace removes the Self marker from {old_name} (no Self in imported file).\n",
                    ),
                    &[("old_name", old_name)],
                )),
                (Some(old_name), Some(new_name)) if old_name != new_name => text.push_str(
                    &interpolate(
                        &gettext(
                            "Note: Replace moves the Self marker from {old_name} to {new_name}.\n",
                        ),
                        &[("old_name", old_name), ("new_name", new_name)],
                    ),
                ),
                (None, Some(new_name)) => text.push_str(&interpolate(
                    &gettext("Note: Replace marks {new_name} as Self.\n"),
                    &[("new_name", new_name)],
                )),
                _ => {}
            }
        }
        Err(error) => text.push_str(&interpolate(
            &gettext("Replace unavailable: {error}\n"),
            &[("error", &validation_error(error))],
        )),
    }
    if !import.notes.is_empty() {
        text.push('\n');
        text.push_str(&gettext("Import notes:"));
        text.push('\n');
        for note in &import.notes {
            text.push_str(&format!("• {}\n", import_note(note)));
        }
    }
    summary.set_label(&text);
    let restore = gtk::CheckButton::with_label(&gettext("Also restore imported default hours"));
    restore.set_sensitive(import.default_hours.is_some());
    if let Some(hours) = &import.default_hours {
        restore.set_tooltip_text(Some(&interpolate(
            &gettext("Working {core_start}–{core_end}; Stretch {stretch_start}–{stretch_end}"),
            &[
                ("core_start", &hours.core_start),
                ("core_end", &hours.core_end),
                ("stretch_start", &hours.stretch_start),
                ("stretch_end", &hours.stretch_end),
            ],
        )));
    } else {
        restore.set_tooltip_text(Some(&gettext("This file contains no default hours")));
    }
    let confirm_self_move = gtk::CheckButton::with_label(
        &self_moved_pair
            .as_ref()
            .map(|(old_name, new_name)| {
                interpolate(
                    &gettext("Confirm moving Self from {old_name} to {new_name}"),
                    &[("old_name", old_name), ("new_name", new_name)],
                )
            })
            .unwrap_or_default(),
    );
    confirm_self_move.set_visible(self_moved_pair.is_some());
    let apply_clears = gtk::CheckButton::with_label(&gettext(
        "Also clear existing email or Self flags where explicitly removed in this file",
    ));
    apply_clears.set_visible(has_explicit_clears && merge_plan.is_ok());
    let privacy = gtk::Label::builder()
        .label(gettext(
            "Nothing changes until you confirm Merge or Replace. Replace overwrites the current roster.",
        ))
        .xalign(0.0)
        .wrap(true)
        .build();
    privacy.add_css_class("dim-label");
    let status = gtk::Label::builder().xalign(0.0).wrap(true).build();
    let merge = gtk::Button::with_label(&gettext("Merge with current roster"));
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
    let replace = gtk::Button::with_label(&gettext("Replace entire roster"));
    replace.add_css_class("destructive-action");
    replace.set_sensitive(replace_validation.is_ok());
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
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
        .title(gettext("Import preview"))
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
            let merge = match plan_merge_with_clears_typed(
                &data.roster,
                &import.roster,
                cleared_emails,
                cleared_self,
            ) {
                Ok(merge) => merge,
                Err(error) => {
                    let message = interpolate(
                        &gettext(
                            "Merge blocked: {error}. Correct the file or choose Replace; nothing was changed.",
                        ),
                        &[("error", &merge_error(&error))],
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
            match controller.commit(
                data,
                selected,
                change,
                &gettext("Roster merged successfully"),
            ) {
                Ok(()) => {
                    dialog.close();
                }
                Err(error) => {
                    status.add_css_class("error");
                    status.set_label(&interpolate(
                        &gettext(
                            "Save failed. The import was not applied; existing data is unchanged: {error}",
                        ),
                        &[("error", &error)],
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
            if let Err(error) = validate_roster_typed(&import.roster) {
                status.add_css_class("error");
                status.set_label(&interpolate(
                    &gettext("Replace blocked: {error}. Correct the file; nothing changed."),
                    &[("error", &validation_error(&error))],
                ));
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
            let current_count = controller.data.borrow().roster.len();
            let imported_count = data.roster.len();
            confirm(
                &dialog,
                &gettext("Replace the entire roster?"),
                &replace_roster_confirmation(current_count, imported_count),
                &gettext("Replace roster"),
                true,
                move || {
                    match controller.commit(
                        data,
                        selected,
                        change,
                        &gettext("Roster replaced successfully"),
                    ) {
                        Ok(()) => {
                            preview.close();
                        }
                        Err(error) => {
                            preview_status.add_css_class("error");
                            preview_status.set_label(&interpolate(
                                &gettext(
                                    "Save failed. Replace was not applied; existing data is unchanged: {error}",
                                ),
                                &[("error", &error)],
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

fn replace_roster_confirmation(current_count: usize, imported_count: usize) -> String {
    let current = interpolate(
        &ngettext(
            "The current roster contains {count} teammate.",
            "The current roster contains {count} teammates.",
            current_count as u32,
        ),
        &[("count", &current_count.to_string())],
    );
    let imported = interpolate(
        &ngettext(
            "The imported roster contains {count} teammate.",
            "The imported roster contains {count} teammates.",
            imported_count as u32,
        ),
        &[("count", &imported_count.to_string())],
    );
    interpolate(
        &gettext(
            "{current} {imported} Confirming permanently replaces the current roster. Cancel leaves it untouched.",
        ),
        &[("current", &current), ("imported", &imported)],
    )
}

fn choose_export(controller: &Rc<RosterController>) {
    let data = controller.data.borrow().clone();
    if !data.roster.iter().any(|member| member.email.is_some()) {
        save_export(controller, data);
        return;
    }

    let include_email = gtk::CheckButton::with_label(&gettext("Include calendar email addresses"));
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Export roster"))
        .body(gettext(
            "This roster contains calendar email addresses. Include them only if you intend to share them. The exported JSON is not encrypted by EasyTZ.",
        ))
        .extra_child(&include_email)
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("continue", &gettext("Continue to export"));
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
    let bytes = match export_roster_typed(&data.roster, &data.prefs.default_hours) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = interpolate(
                &gettext("Export failed: {error}"),
                &[("error", &export_error(&error))],
            );
            controller.set_status(&message, true);
            return;
        }
    };
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("JSON roster")));
    filter.add_pattern("*.json");
    let chooser = gtk::FileDialog::builder()
        .title(gettext("Export EasyTZ roster"))
        .accept_label(gettext("Export"))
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
                        &interpolate(
                            &ngettext(
                                "Exported {count} teammate. Exported JSON contains names, zones, and working hours and is not necessarily encrypted. RC02 may reject empty rosters or unsupported zone aliases.",
                                "Exported {count} teammates. Exported JSON contains names, zones, and working hours and is not necessarily encrypted. RC02 may reject empty rosters or unsupported zone aliases.",
                                data.roster.len() as u32,
                            ),
                            &[("count", &data.roster.len().to_string())],
                        ),
                        false,
                    ),
                    Err(error) => controller.set_status(&interpolate(
                &gettext("Export failed: {error}"),
                &[("error", &error.to_string())],
            ), true),
                },
                Err(error) if error.matches(gtk::DialogError::Dismissed) => {}
                Err(error) => controller.set_status(&interpolate(
                    &gettext("File chooser failed: {error}"),
                    &[("error", &error.to_string())],
                ), true),
            }
        }
    });
}

fn apply_hours_label(count: usize) -> String {
    let label = if count == 1 {
        gettext("Apply to {count} teammate")
    } else {
        ngettext(
            "Apply to all {count} teammate",
            "Apply to all {count} teammates",
            count as u32,
        )
    };
    interpolate(&label, &[("count", &count.to_string())])
}

fn apply_hours_confirmation(count: usize) -> String {
    let message = if count == 1 {
        gettext(
            "Overwrite Working and Stretch hours for {count} teammate and save them as the new-teammate default? This cannot be undone.",
        )
    } else {
        ngettext(
            "Overwrite Working and Stretch hours for all {count} teammate and save them as the new-teammate default? This cannot be undone.",
            "Overwrite Working and Stretch hours for all {count} teammates and save them as the new-teammate default? This cannot be undone.",
            count as u32,
        )
    };
    interpolate(&message, &[("count", &count.to_string())])
}

fn applied_hours_status(count: usize) -> String {
    let message = if count == 1 {
        gettext("Default hours saved and applied to {count} teammate")
    } else {
        ngettext(
            "Default hours saved and applied to all {count} teammate",
            "Default hours saved and applied to all {count} teammates",
            count as u32,
        )
    };
    interpolate(&message, &[("count", &count.to_string())])
}

pub fn show_settings(
    parent: &adw::ApplicationWindow,
    data: Data,
    on_change: impl Fn(SettingsChange) -> Result<(), String> + 'static,
) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder()
        .title(gettext("EasyTZ preferences"))
        .content_width(680)
        .content_height(720)
        .build();
    let page = adw::PreferencesPage::builder()
        .title(gettext("General"))
        .icon_name("preferences-system-symbolic")
        .build();
    dialog.add(&page);

    let planning = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Planning")))
        .description(glib::markup_escape_text(&gettext(
            "Changes apply immediately and are saved locally with the roster.",
        )))
        .build();
    page.add(&planning);
    let zones = crate::state::zone_list_with(&data.prefs.reference);
    let zone_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let reference = adw::ComboRow::builder()
        .use_markup(false)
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
    reference.set_title(&gettext("Reference time zone"));
    planning.add(&reference);
    let duration = adw::ComboRow::builder()
        .use_markup(false)
        .model(&string_list(&[
            &gettext("30 minutes"),
            &gettext("60 minutes"),
            &gettext("90 minutes"),
        ]))
        .selected(match data.prefs.duration {
            30 => 0,
            90 => 2,
            _ => 1,
        })
        .build();
    duration.set_title(&gettext("Meeting duration"));
    planning.add(&duration);

    let appearance = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Appearance and roster")))
        .build();
    page.add(&appearance);
    let theme = adw::ComboRow::builder()
        .use_markup(false)
        .model(&string_list(&[
            &gettext("EasyTZ Slate"),
            &gettext("System"),
            &gettext("GNOME Light"),
            &gettext("GNOME Dark"),
        ]))
        .selected(match data.prefs.theme.as_str() {
            "system" => 1,
            "light" => 2,
            "dark" => 3,
            _ => 0,
        })
        .build();
    theme.set_title(&gettext("Theme"));
    appearance.add(&theme);
    let roster_view = adw::ComboRow::builder()
        .use_markup(false)
        .model(&string_list(&[
            &gettext("Group by time zone"),
            &gettext("Group by squad"),
            &gettext("Flat list"),
        ]))
        .selected(match data.prefs.roster_view.as_str() {
            "squad" => 1,
            "flat" => 2,
            _ => 0,
        })
        .build();
    roster_view.set_title(&gettext("Default roster view"));
    appearance.add(&roster_view);
    let flat_sort = adw::ComboRow::builder()
        .use_markup(false)
        .model(&string_list(&[
            &gettext("Local time"),
            &gettext("Availability tier"),
            &gettext("Name (A–Z)"),
        ]))
        .selected(match data.prefs.flat_sort.as_str() {
            "tier" => 1,
            "name" => 2,
            _ => 0,
        })
        .build();
    flat_sort.set_title(&gettext("Default flat list sort"));
    appearance.add(&flat_sort);

    let integration = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Desktop integration")))
        .description(glib::markup_escape_text(&gettext(
            "Indicator availability depends on the Ubuntu desktop and AppIndicator support.",
        )))
        .build();
    page.add(&integration);
    let indicator = adw::SwitchRow::builder()
        .use_markup(false)
        .active(data.prefs.indicator)
        .build();
    indicator.set_title(&gettext("Show status-bar indicator"));
    integration.add(&indicator);
    let background = adw::SwitchRow::builder()
        .use_markup(false)
        .active(data.prefs.background)
        .sensitive(data.prefs.indicator)
        .build();
    background.set_title(&gettext("Continue in background"));
    background.set_subtitle(&if data.prefs.indicator {
        gettext(
            "Keep the indicator running after the main window closes; launching at sign-in remains a separate system choice",
        )
    } else {
        gettext("Requires the status-bar indicator to be enabled")
    });
    integration.add(&background);

    let hours_group = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Default working hours")))
        .description(glib::markup_escape_text(&gettext(
            "Saving defaults affects new teammates only. Applying to existing teammates is separate and requires confirmation.",
        )))
        .build();
    page.add(&hours_group);
    let core_start = preference_input(
        &gettext("Working start (HH:MM)"),
        &data.prefs.default_hours.core_start,
    );
    let core_end = preference_input(
        &gettext("Working end (HH:MM)"),
        &data.prefs.default_hours.core_end,
    );
    let stretch_start = preference_input(
        &gettext("Stretch start (HH:MM)"),
        &data.prefs.default_hours.stretch_start,
    );
    let stretch_end = preference_input(
        &gettext("Stretch end (HH:MM)"),
        &data.prefs.default_hours.stretch_end,
    );
    for row in [&core_start, &core_end, &stretch_start, &stretch_end] {
        hours_group.add(row);
    }
    let save_defaults = gtk::Button::with_label(&gettext("Save as default for new teammates"));
    let defaults_row = adw::ActionRow::builder().use_markup(false).build();
    defaults_row.set_title(&gettext("New teammate template"));
    defaults_row.set_subtitle(&gettext("Does not modify existing teammates"));
    defaults_row.add_suffix(&save_defaults);
    defaults_row.set_activatable_widget(Some(&save_defaults));
    hours_group.add(&defaults_row);
    let apply_all = gtk::Button::with_label(&apply_hours_label(data.roster.len()));
    apply_all.add_css_class("destructive-action");
    apply_all.set_sensitive(!data.roster.is_empty());
    let apply_row = adw::ActionRow::builder().use_markup(false).build();
    apply_row.set_title(&gettext("Overwrite every teammate's hours"));
    apply_row.set_subtitle(&gettext(
        "Also saves these values as the new-teammate default",
    ));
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
            background.set_subtitle(&if data.prefs.indicator {
                gettext(
                    "Keep the indicator running after the main window closes; launching at sign-in remains a separate system choice",
                )
            } else {
                gettext("Requires the status-bar indicator to be enabled")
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
        move |_| apply(&gettext("Reference time zone updated"))
    });
    duration.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Meeting duration updated"))
    });
    theme.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Theme updated"))
    });
    roster_view.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Default roster view updated"))
    });
    flat_sort.connect_selected_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Default flat list sort updated"))
    });
    indicator.connect_active_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Status-bar indicator preference updated"))
    });
    background.connect_active_notify({
        let apply = apply_pref.clone();
        move |_| apply(&gettext("Background preference updated"))
    });

    save_defaults.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let entries = [&core_start, &core_end, &stretch_start, &stretch_end].map(Clone::clone);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let hours = preference_hours(&entries);
            if let Err(error) = hours.validate_typed() {
                controller.set_status(
                    &interpolate(
                        &gettext("Correct default hours before saving: {error}"),
                        &[("error", &validation_error(&error))],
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
                &gettext("Default hours saved for new teammates; existing teammates unchanged"),
            );
        }
    });
    apply_all.connect_clicked({
        let controller = Rc::downgrade(&controller);
        let dialog = dialog.downgrade();
        let entries = [&core_start, &core_end, &stretch_start, &stretch_end].map(Clone::clone);
        move |_| {
            let Some(controller) = controller.upgrade() else {
                return;
            };
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let hours = preference_hours(&entries);
            if let Err(error) = hours.validate_typed() {
                controller.set_status(
                    &interpolate(
                        &gettext("Correct hours before applying them: {error}"),
                        &[("error", &validation_error(&error))],
                    ),
                    true,
                );
                return;
            }
            let count = controller.data.borrow().roster.len();
            confirm(
                &dialog,
                &gettext("Apply hours to every teammate?"),
                &apply_hours_confirmation(count),
                &apply_hours_label(count),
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
                        &applied_hours_status(count),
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
                    &interpolate(
                        &gettext("Preferences were not saved. Existing data is unchanged: {error}"),
                        &[("error", &error)],
                    ),
                    true,
                );
                false
            }
        }
    }
}

fn preference_input(title: &str, value: &str) -> adw::EntryRow {
    let entry = adw::EntryRow::builder()
        .use_markup(false)
        .text(value)
        .build();
    entry.set_title(title);
    entry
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
    let cancel = gettext("Cancel");
    dialog.add_responses(&[("cancel", cancel.as_str()), ("confirm", confirm_label)]);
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
    use super::{
        applied_hours_status, apply_hours_confirmation, apply_hours_label, calendar_email_controls,
        edited_calendar_email, replace_roster_confirmation, roster_city_label,
    };
    use crate::i18n::validation_error;
    use adw::prelude::*;

    #[test]
    fn roster_city_label_preserves_explicit_values() {
        for missing in ["", " _ ", " NoNe "] {
            assert_eq!(roster_city_label(missing), "Not shared");
        }
        assert_eq!(roster_city_label(" Paris {zone} "), "Paris {zone}");
    }

    #[test]
    fn replacement_counts_agree_independently() {
        let one_to_many = replace_roster_confirmation(1, 2);
        assert!(one_to_many.contains("The current roster contains 1 teammate."));
        assert!(one_to_many.contains("The imported roster contains 2 teammates."));
        let many_to_one = replace_roster_confirmation(2, 1);
        assert!(many_to_one.contains("The current roster contains 2 teammates."));
        assert!(many_to_one.contains("The imported roster contains 1 teammate."));
        let empty = replace_roster_confirmation(0, 0);
        assert!(empty.contains("The current roster contains 0 teammates."));
        assert!(empty.contains("The imported roster contains 0 teammates."));
    }

    #[test]
    fn apply_hours_label_agrees_with_count() {
        assert_eq!(apply_hours_label(0), "Apply to all 0 teammates");
        assert_eq!(apply_hours_label(1), "Apply to 1 teammate");
        assert_eq!(apply_hours_label(2), "Apply to all 2 teammates");
    }

    #[test]
    fn apply_hours_quantifier_uses_localized_plural_forms() {
        const DIRECTORY_VAR: &str = "EASYTZ_TEST_APPLY_HOURS_LOCALE_DIR";
        use std::os::unix::fs::DirBuilderExt;
        use std::path::Path;
        use std::process::Command;
        use std::time::{SystemTime, UNIX_EPOCH};

        if let Some(directory) = std::env::var_os(DIRECTORY_VAR) {
            crate::i18n::init(Path::new(&directory)).unwrap();
            let cases = match std::env::var("LANGUAGE").unwrap().as_str() {
                "fr" => [(0, "all 0 (form 0)"), (2, "all 2 (form 1)")],
                "ru" => [(21, "all 21 (form 0)"), (22, "all 22 (form 1)")],
                language => panic!("unexpected test language: {language}"),
            };
            for (count, expected) in cases {
                assert_eq!(apply_hours_label(count), expected);
                assert_eq!(apply_hours_confirmation(count), expected);
                assert_eq!(applied_hours_status(count), expected);
            }
            assert_eq!(apply_hours_label(1), "exactly 1");
            return;
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "easytz-apply-hours-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let catalogs = [
            (
                "fr",
                "Content-Type: text/plain; charset=UTF-8\nPlural-Forms: nplurals=2; plural=(n > 1);\n",
                "all {count} (form 0)\0all {count} (form 1)",
            ),
            (
                "ru",
                "Content-Type: text/plain; charset=UTF-8\nPlural-Forms: nplurals=3; plural=(n%10==1 && n%100!=11 ? 0 : n%10>=2 && n%10<=4 && (n%100<12 || n%100>14) ? 1 : 2);\n",
                "all {count} (form 0)\0all {count} (form 1)\0all {count} (form 2)",
            ),
        ];
        let outputs = catalogs.map(|(language, header, translation)| {
            let messages = directory.join(language).join("LC_MESSAGES");
            std::fs::create_dir_all(&messages).unwrap();
            std::fs::write(
                messages.join("easytz.mo"),
                crate::i18n::tests::catalog_from(&[
                    ("", header),
                    ("Apply to all {count} teammate\0Apply to all {count} teammates", translation),
                    ("Apply to {count} teammate", "exactly {count}"),
                    ("Default hours saved and applied to all {count} teammate\0Default hours saved and applied to all {count} teammates", translation),
                    ("Overwrite Working and Stretch hours for all {count} teammate and save them as the new-teammate default? This cannot be undone.\0Overwrite Working and Stretch hours for all {count} teammates and save them as the new-teammate default? This cannot be undone.", translation),
                ]),
            ).unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "roster_view::tests::apply_hours_quantifier_uses_localized_plural_forms"])
                .env(DIRECTORY_VAR, &directory)
                .env("LC_ALL", "en_US.UTF-8")
                .env("LANGUAGE", language)
                .output()
                .unwrap();
            (language, output)
        });
        std::fs::remove_dir_all(directory).unwrap();
        for (language, output) in outputs {
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .contains("test result: ok. 1 passed;"),
                "{language}:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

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
    #[ignore = "requires a graphical GTK session"]
    fn translated_roster_text_and_user_names_remain_plain() {
        use super::*;
        use std::process::Command;

        const DIRECTORY_VAR: &str = "EASYTZ_TEST_MARKUP_LOCALE_DIR";
        const TEXT: &str = "<b>Translated</b> & unclosed <";
        const DESCRIPTION: &str = "<b>Description</b> &amp; <";
        const ROW: &str = "<b>Row</b> & unclosed <";
        const NAME: &str = "<i>Person</i> & unclosed <";

        fn has_label(widget: &gtk::Widget, expected: &str) -> bool {
            if let Some(label) = widget.downcast_ref::<gtk::Label>()
                && label.text() == expected
            {
                return true;
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if has_label(&widget, expected) {
                    return true;
                }
            }
            false
        }

        if let Some(directory) = std::env::var_os(DIRECTORY_VAR) {
            crate::i18n::init(std::path::Path::new(&directory)).unwrap();
            assert_eq!(gettext("Calendar email"), TEXT);
            adw::init().unwrap();
            let (group, email, remove) = calendar_email_controls(false);
            assert!(has_label(group.upcast_ref(), TEXT));
            assert!(has_label(group.upcast_ref(), DESCRIPTION));
            assert!(has_label(email.upcast_ref(), TEXT));
            assert!(has_label(remove.upcast_ref(), TEXT));
            let entry = preference_input(NAME, NAME);
            assert!(has_label(entry.upcast_ref(), NAME));
            assert_eq!(entry.text(), NAME);

            let application = adw::Application::builder()
                .application_id("io.github.samkamer.EasyTZ.RosterMarkupTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let window = adw::ApplicationWindow::new(&application);
            window.present();
            let parent = adw::Dialog::new();
            parent.present(Some(&window));
            let mut data = Data::default();
            let mut member = fictional_roster(Hours::default()).remove(0);
            member.name = NAME.to_owned();
            member.is_self = true;
            data.roster.push(member);
            let controller = Rc::new(RosterController {
                parent: window.clone(),
                dialog: parent.downgrade(),
                data: RefCell::new(data),
                selected: RefCell::new(BTreeSet::new()),
                instant: Timestamp::now(),
                on_change: Rc::new(|_| Ok(())),
                rows: gtk::Box::new(gtk::Orientation::Vertical, 0),
                search: gtk::SearchEntry::new(),
                selected_only: gtk::CheckButton::new(),
                selected_label: gtk::Label::new(None),
                status: gtk::Label::new(None),
                focus_member_id: RefCell::new(None),
            });
            let empty = empty_roster(&controller, "");
            assert!(has_label(&empty, TEXT));
            assert!(has_label(&empty, DESCRIPTION));

            show_member_editor(&parent, &controller, None);
            let editor = window.visible_dialog().unwrap();
            let content = editor.child().unwrap();
            assert!(has_label(&content, ROW));
            assert!(has_label(
                &content,
                &format!("<b>Currently Self: {NAME}</b> &amp; <"),
            ));
            editor.force_close();
            parent.force_close();
            let settings = show_settings(&window, Data::default(), |_| Ok(()));
            assert!(has_label(settings.upcast_ref(), ROW));
            settings.force_close();
            window.close();
            return;
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("easytz-markup-{}-{nonce}", std::process::id()));
        let messages = directory.join("zz/LC_MESSAGES");
        std::fs::create_dir_all(&messages).unwrap();
        let mut entries = vec![
            ("", "Content-Type: text/plain; charset=UTF-8\n"),
            ("Calendar email", TEXT),
            ("Continue in background", ROW),
            ("Email address", TEXT),
            ("IANA time zone", ROW),
            ("No teammates yet", TEXT),
            (
                "Optional. Used only when preparing a calendar draft.",
                DESCRIPTION,
            ),
            ("Remove saved email on save", TEXT),
            (
                "Add or import a roster, or explicitly load a fictional demo. No real team data is included.",
                DESCRIPTION,
            ),
            (
                "Auto-added to Quick Meeting. Currently Self: {name} (turning this on moves Self here).",
                "<b>Currently Self: {name}</b> &amp; <",
            ),
        ];
        entries.sort_by_key(|(original, _)| *original);
        std::fs::write(
            messages.join("easytz.mo"),
            crate::i18n::tests::catalog_from(&entries),
        )
        .unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "roster_view::tests::translated_roster_text_and_user_names_remain_plain",
            ])
            .env(DIRECTORY_VAR, &directory)
            .env("LC_ALL", "en_US.UTF-8")
            .env("LANGUAGE", "zz")
            .output()
            .unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("error parsing markup"), "{stderr}");
    }

    #[test]
    fn working_hour_errors_use_display_labels() {
        use easytz_engine::ValidationError;
        let label = |error: ValidationError| validation_error(&error);
        assert_eq!(
            label(ValidationError::At {
                field: easytz_engine::MemberField::CoreStart,
                error: Box::new(ValidationError::InvalidTime("invalid".into())),
            }),
            "Working start: Expected a time in HH:MM (00:00–23:59), got \"invalid\""
        );
        assert_eq!(
            label(ValidationError::At {
                field: easytz_engine::MemberField::CoreEnd,
                error: Box::new(ValidationError::InvalidTime("invalid".into())),
            }),
            "Working end: Expected a time in HH:MM (00:00–23:59), got \"invalid\""
        );
        assert_eq!(
            label(ValidationError::SameCoreHours),
            "Working start and Working end must differ"
        );
        assert_eq!(
            label(ValidationError::Blank(easytz_engine::MemberField::Name)),
            "Full name must not be blank"
        );
    }

    #[test]
    fn fictional_demo_roster_has_ten_heroes_across_at_least_six_valid_zones() {
        let roster = super::fictional_roster(super::Hours::default());
        assert_eq!(roster.len(), 10);
        assert!(super::validate_roster_typed(&roster).is_ok());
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
