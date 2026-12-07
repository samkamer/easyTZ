use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use adw::gdk;
use adw::glib;
use adw::prelude::*;
use easytz_engine::{
    Member, PersonImpact, Tier, TimeZoneParticipant, evaluate_slot, hero_time_range,
    meeting_timezone_groups, offset_text, teammate_times_at, utc_label,
};
use gtk::pango;
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::actions::{
    analysis_recovery, can_step_date, choose_date, copy_summary, empty_analysis_text, open_roster,
    recovery_button, schedule_meeting, select_slot, set_organizer,
};
use crate::i18n::{gettext, interpolate, ngettext};
use crate::state::{
    APP_LOGO_SVG, App, Planner, fold_start_label, format_meeting_date, persist, refresh,
    score_text, selected_action_meeting, selected_impact_meeting, squad_selection, upgrade,
};
use crate::widgets::{
    clear_box, clear_flow, compact_dropdown, horizontal_box, metric_tile, plain_action_row,
    plain_expander_row, update_squad_label, vertical_box, wrapping_label,
};

const RANKED_TZ_PREVIEW_LIMIT: usize = 3;

fn offset_tooltip() -> String {
    gettext("Offset is the time difference from the selected reference time zone.")
}

pub(crate) fn render(app: &Rc<App>) {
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
    let total = state.data.roster.len();
    let teammates = interpolate(
        &ngettext("{count} teammate", "{count} teammates", total as u32),
        &[("count", &total.to_string())],
    );
    let zones = interpolate(
        &ngettext(
            "{count} time zone",
            "{count} time zones",
            zones.len() as u32,
        ),
        &[("count", &zones.len().to_string())],
    );
    let squads = interpolate(
        &ngettext("{count} squad", "{count} squads", squads.len() as u32),
        &[("count", &squads.len().to_string())],
    );
    let subtitle = interpolate(
        &gettext("Easy Timezone Sync for Global Teams · {teammates} across {zones} & {squads}"),
        &[
            ("teammates", &teammates),
            ("zones", &zones),
            ("squads", &squads),
        ],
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
    app.widgets.selection_label.set_text(&interpolate(
        &ngettext(
            "{selected} of {total} teammate selected · selected-only scoring",
            "{selected} of {total} teammates selected · selected-only scoring",
            total as u32,
        ),
        &[
            ("selected", &state.selected.len().to_string()),
            ("total", &total.to_string()),
        ],
    ));
    app.widgets.banner.set_use_markup(false);
    if state.storage_error.is_some() {
        app.widgets.banner.set_title(&gettext(
            "Saved data is unavailable. Changes are session-only.",
        ));
        app.widgets
            .banner
            .set_button_label(Some(&gettext("Details")));
        app.widgets.banner.set_revealed(true);
    } else if state.save_error.is_some() {
        app.widgets.banner.set_title(&gettext(
            "Could not confirm saving. Changes are available in this session.",
        ));
        app.widgets
            .banner
            .set_button_label(Some(&gettext("Details")));
        app.widgets.banner.set_revealed(true);
    } else if state.startup_warning.is_some() {
        app.widgets
            .banner
            .set_title(&gettext("Saved reference zone is unsupported. Using UTC."));
        app.widgets
            .banner
            .set_button_label(Some(&gettext("Choose zone")));
        app.widgets.banner.set_revealed(true);
    } else {
        app.widgets.banner.set_revealed(false);
    }

    if state.data.roster.is_empty() {
        let empty = adw::StatusPage::new();
        empty.add_css_class("compact");
        empty.set_title(&gettext("Start with your squad"));
        let description = gettext(
            "Easy Timezone Sync for Global Teams\n\nAdd or import teammates. A fictional demo roster is available only by explicit opt-in in the Roster dialog.",
        );
        empty.set_description(Some(&glib::markup_escape_text(&description)));
        let welcome = vertical_box(12);
        if let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from_static(APP_LOGO_SVG)) {
            let logo = gtk::Image::from_paintable(Some(&texture));
            logo.set_pixel_size(64);
            welcome.append(&logo);
        }
        let button = gtk::Button::with_label(&gettext("Open Roster"));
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
            check.set_tooltip_text(Some(&interpolate(
                &gettext("Select or deselect the {squad} squad. Selecting a squad includes Self; when everyone is selected, choose a squad to focus on it and Self."),
                &[("squad", &squad)],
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
                        let template = if slot.is_now {
                            gettext("NOW · {label} · {score}")
                        } else {
                            gettext("{label} · {score}")
                        };
                        interpolate(
                            &template,
                            &[
                                ("label", &slot.label),
                                ("score", &score_text(meeting.totals.score())),
                            ],
                        )
                    } else {
                        interpolate(
                            &gettext("{label} · unavailable (DST gap)"),
                            &[("label", &slot.label)],
                        )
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
            .append(&recovery_button(app, &label, action));
    } else {
        app.widgets.timeline_note.set_text(&interpolate(
            &ngettext(
                "Click or drag across the heatmap, or step through {count} slot. DST gaps are unavailable; repeated fold starts are separate and include offsets.",
                "Click or drag across the heatmap, or step through {count} slots. DST gaps are unavailable; repeated fold starts are separate and include offsets.",
                count as u32,
            ),
            &[("count", &count.to_string())],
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
    let (range, _) = hero_time_range(reference, meeting.start, meeting.end);
    let start_offset = easytz_engine::offset_text(reference, meeting.start);
    let end_offset = easytz_engine::offset_text(reference, meeting.end);
    let template = if start_offset != end_offset {
        gettext("{range} ({start_offset} → {end_offset})")
    } else if slot.label.contains(' ') {
        gettext("{range} ({start_offset})")
    } else {
        return range;
    };
    interpolate(
        &template,
        &[
            ("range", &range),
            ("start_offset", &start_offset),
            ("end_offset", &end_offset),
        ],
    )
}

pub(crate) fn current_selection_title(
    range: &str,
    score: &str,
    rank: Option<usize>,
    historical: bool,
    is_now: bool,
    is_past: bool,
) -> String {
    let tag = if historical {
        Some(gettext("Historical"))
    } else if is_now {
        Some(gettext("Now"))
    } else if is_past {
        Some(gettext("Elapsed"))
    } else {
        rank.map(|position| interpolate(&gettext("#{rank}"), &[("rank", &position.to_string())]))
    };
    if let Some(tag) = tag {
        interpolate(
            &gettext("Selected ({tag}) · {range} · {score}"),
            &[("tag", &tag), ("range", range), ("score", score)],
        )
    } else {
        interpolate(
            &gettext("Selected · {range} · {score}"),
            &[("range", range), ("score", score)],
        )
    }
}

fn render_ranked(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title(&glib::markup_escape_text(&gettext(
        "Current vs Top 5 Windows",
    )));
    if let Some(analysis) = &state.analysis {
        let description = if analysis.historical {
            gettext("Current selection and historical results · not upcoming recommendations")
        } else {
            gettext("Compare your current selection against the top recommendations.")
        };
        group.set_description(Some(&glib::markup_escape_text(&description)));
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
                    row.set_title(&interpolate(
                        &gettext("Selected · {label} · Unavailable"),
                        &[("label", &slot.label)],
                    ));
                    row.set_subtitle(&gettext(
                        "Unavailable (DST gap) · cannot be scheduled. Choose another start time.",
                    ));
                    group.add(&row);
                }
            }
            None => {
                let row = plain_action_row();
                row.add_css_class("current-selection-row");
                row.set_title(&gettext("No window selected"));
                row.set_subtitle(&if state.date_step_wall_clock.is_some() {
                    gettext("The previous start time is unavailable in a DST gap. Choose another start time.")
                } else {
                    gettext("Choose a start time on the heatmap, timeline, or below.")
                });
                group.add(&row);
            }
        }
        if ranked_top5.is_empty() {
            let row = plain_action_row();
            row.set_title(&gettext("No eligible windows"));
            row.set_subtitle(&if analysis.historical {
                gettext("This historical date has no rankable starts.")
            } else {
                gettext("No upcoming valid starts remain on this date. Try another date or inspect the timeline.")
            });
            row.add_suffix(&recovery_button(app, &gettext("Choose date"), choose_date));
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
            let title = interpolate(
                &gettext("#{rank} · {range} · {score}"),
                &[
                    ("rank", &(position + 1).to_string()),
                    ("range", &range),
                    ("score", &score_text(meeting.totals.score())),
                ],
            );
            let selected = state.selected_slot == Some(slot_index);
            row.set_title(&title);
            let totals = totals_text(&meeting.totals);
            row.set_subtitle(&if selected {
                interpolate(
                    &gettext("Current selection · {totals}"),
                    &[("totals", &totals)],
                )
            } else {
                totals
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
            select.set_tooltip_text(Some(&if selected {
                gettext("Current selection")
            } else {
                gettext("Select meeting window")
            }));
            let a11y_template = if selected {
                gettext("Current selection: {title}")
            } else {
                gettext("Select meeting window {title}")
            };
            let a11y_label = interpolate(&a11y_template, &[("title", &title)]);
            select.update_property(&[gtk::accessible::Property::Label(&a11y_label)]);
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
        row.set_title(&gettext("No window selected"));
        row.set_subtitle(&empty_analysis_text(state));
        group.add(&row);
    }
    app.widgets.ranked_host.append(&group);
}

pub(crate) fn previewed_participants(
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

pub(crate) fn compact_name(display_name: &str) -> String {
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

fn tier_label(tier: Tier) -> String {
    match tier {
        Tier::Core => gettext("Working"),
        Tier::Stretch => gettext("Stretch"),
        Tier::Off => gettext("Off-Hours"),
    }
}

pub(crate) fn participant_badge_label(participant: &TimeZoneParticipant) -> String {
    let template = if participant.weekend {
        gettext("{name} · {tier} · Weekend")
    } else {
        gettext("{name} · {tier}")
    };
    interpolate(
        &template,
        &[
            ("name", &compact_name(&participant.display_name)),
            ("tier", &tier_label(participant.tier)),
        ],
    )
}

fn participant_a11y_label(participant: &TimeZoneParticipant) -> String {
    let tier = match participant.tier {
        Tier::Core => gettext("working"),
        Tier::Stretch => gettext("stretch"),
        Tier::Off => gettext("off-hours"),
    };
    let template = if participant.weekend {
        gettext("{name}, {tier}, weekend")
    } else {
        gettext("{name}, {tier}")
    };
    interpolate(
        &template,
        &[("name", &participant.display_name), ("tier", &tier)],
    )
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
        let accessible_label = participant_a11y_label(participant);
        pill.update_property(&[gtk::accessible::Property::Label(&accessible_label)]);
        pill.set_tooltip_text(Some(&accessible_label));
        flow.insert(&pill, -1);
    }
}

fn participant_toggle_label(total: usize, revealed: bool) -> String {
    if revealed {
        gettext("Show fewer")
    } else {
        interpolate(
            &ngettext("Show all {total}", "Show all {total}", total as u32),
            &[("total", &total.to_string())],
        )
    }
}

fn participant_toggle_a11y_label(zone: &str, total: usize, revealed: bool) -> String {
    if revealed {
        interpolate(
            &gettext("Show fewer participants in {zone}"),
            &[("zone", zone)],
        )
    } else {
        interpolate(
            &ngettext(
                "Show {total} participant in {zone}",
                "Show all {total} participants in {zone}",
                total as u32,
            ),
            &[("total", &total.to_string()), ("zone", zone)],
        )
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
        let count_text = interpolate(
            &ngettext("{total} person", "{total} people", total as u32),
            &[("total", &total.to_string())],
        );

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
            let toggle = gtk::Button::with_label(&participant_toggle_label(total, revealed));
            toggle.add_css_class("flat");
            toggle.add_css_class("ranked-tz-toggle");
            toggle.set_halign(gtk::Align::Start);
            toggle.set_can_shrink(true);
            let a11y_label = participant_toggle_a11y_label(&zone_display, total, revealed);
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
                button.set_label(&participant_toggle_label(total, next_revealed));
                let next_a11y =
                    participant_toggle_a11y_label(&zone_display_cb, total, next_revealed);
                button.update_property(&[gtk::accessible::Property::Label(&next_a11y)]);
                button.update_state(&[gtk::accessible::State::Expanded(Some(next_revealed))]);
                let announcement = if next_revealed {
                    ngettext(
                        "Showing {total} participant in {zone}",
                        "Showing all {total} participants in {zone}",
                        total as u32,
                    )
                } else {
                    ngettext(
                        "Showing {limit} of {total} participant in {zone}",
                        "Showing {limit} of {total} participants in {zone}",
                        total as u32,
                    )
                };
                participants_flow_cb.announce(
                    &interpolate(
                        &announcement,
                        &[
                            ("limit", &RANKED_TZ_PREVIEW_LIMIT.to_string()),
                            ("total", &total.to_string()),
                            ("zone", &zone_display_cb),
                        ],
                    ),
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
    group.set_title(&glib::markup_escape_text(&gettext("Teammates’ time")));
    if state.data.roster.is_empty() {
        group.set_description(Some(&glib::markup_escape_text(&gettext(
            "Local start time for each teammate in your roster.",
        ))));
        let row = plain_action_row();
        row.set_activatable(false);
        row.set_title(&gettext("No teammates in roster"));
        row.set_subtitle(&empty_analysis_text(state));
        group.add(&row);
    } else if let Some(meeting) = selected_impact_meeting(state) {
        let ref_dt = state.reference.to_datetime(meeting.start);
        let ref_clock = format!("{:02}:{:02}", ref_dt.hour(), ref_dt.minute());
        let ref_off = offset_text(&state.reference, meeting.start);
        group.set_description(Some(&glib::markup_escape_text(&interpolate(
            &gettext("Local time at {time} ({offset}) across your roster."),
            &[("time", &ref_clock), ("offset", &ref_off)],
        ))));
        let entries = teammate_times_at(meeting.start, &state.reference, &state.data.roster);
        if entries.is_empty() {
            let row = plain_action_row();
            row.set_activatable(false);
            row.set_title(&gettext("No valid time zones in roster"));
            row.set_subtitle(&gettext(
                "Check your teammates’ time zones in Manage Roster.",
            ));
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
                row.set_tooltip_text(Some(&interpolate(
                    &gettext("{name} — {zone} ({offset})\n{offset_help}"),
                    &[
                        ("name", &entry.name),
                        ("zone", &entry.tz.replace('_', " ")),
                        ("offset", &entry.offset_label),
                        ("offset_help", &offset_tooltip()),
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
        group.set_description(Some(&glib::markup_escape_text(&gettext(
            "Local start time for each teammate in your roster.",
        ))));
        let row = plain_action_row();
        row.set_activatable(false);
        row.set_title(&gettext("No start time selected"));
        if state.analysis.is_some() && state.selected_slot.is_some() {
            row.set_subtitle(&gettext(
                "This start falls in a DST gap. Choose an available start on the timeline.",
            ));
        } else {
            row.set_subtitle(&empty_analysis_text(state));
        }
        group.add(&row);
    }
    app.widgets.tz_overview_host.append(&group);
}

fn metric_ratio(count: usize, total: usize) -> String {
    interpolate(
        &gettext("{count}/{total}"),
        &[("count", &count.to_string()), ("total", &total.to_string())],
    )
}

fn render_summary(app: &Rc<App>, state: &Planner) {
    let group = adw::PreferencesGroup::new();
    group.set_title(&glib::markup_escape_text(&gettext("Selected meeting")));
    group.set_description(Some(&glib::markup_escape_text(&gettext(
        "Offsets are relative to the reference time zone.",
    ))));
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
    let copy = gtk::Button::with_label(&gettext("Copy summary"));
    copy.set_can_shrink(true);
    copy.set_sensitive(enabled);
    let weak = Rc::downgrade(app);
    copy.connect_clicked(move |_| upgrade(&weak, copy_summary));
    actions.append(&copy);
    let schedule = gtk::Button::with_label(&gettext("Schedule meeting"));
    schedule.set_can_shrink(true);
    schedule.add_css_class("suggested-action");
    schedule.set_sensitive(enabled);
    schedule.set_tooltip_text(Some(&gettext("Review a draft to open in Google Calendar")));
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
                    interpolate(
                        &gettext("{start_offset} → {end_offset}"),
                        &[("start_offset", &start_off), ("end_offset", &end_off)],
                    )
                };
                let reference_sub = wrapping_label(&interpolate(
                    &gettext("{date} · {zone} ({offset})\n{utc}"),
                    &[
                        ("date", &ref_date),
                        ("zone", &state.data.prefs.reference.replace('_', " ")),
                        ("offset", &ref_offset_text),
                        ("utc", &utc_text),
                    ],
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
                    metric_tile(
                        &score_text(meeting.totals.score()),
                        &gettext("Fairness"),
                        None,
                    ),
                    metric_tile(
                        &metric_ratio(meeting.totals.core, total),
                        &gettext("Working"),
                        Some("metric-core"),
                    ),
                    metric_tile(
                        &metric_ratio(meeting.totals.stretch, total),
                        &gettext("Stretch"),
                        Some("metric-stretch"),
                    ),
                    metric_tile(
                        &metric_ratio(meeting.totals.off, total),
                        &gettext("Off-Hours"),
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
                    let weekend = meeting.totals.weekend;
                    wknd.set_title(&interpolate(
                        &ngettext(
                            "{weekend} attendee impacted by local weekend",
                            "{weekend} attendees impacted by local weekend",
                            weekend as u32,
                        ),
                        &[("weekend", &weekend.to_string())],
                    ));
                    group.add(&wknd);
                }
                if state
                    .analysis
                    .as_ref()
                    .is_some_and(|analysis| analysis.historical)
                {
                    let historical = plain_action_row();
                    historical.set_title(&gettext("Historical meeting"));
                    historical.set_subtitle(&gettext(
                        "This start is shown for inspection, not as an upcoming recommendation.",
                    ));
                    group.add(&historical);
                }
            } else {
                let row = plain_action_row();
                row.set_title(&gettext("Unavailable start"));
                row.set_subtitle(&gettext("This reference wall time does not exist because of a DST gap. Choose another half-hour start on the timeline."));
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
            row.set_title(&gettext("No meeting selected"));
            if state.date_step_wall_clock.is_some() && state.analysis.is_some() {
                row.set_subtitle(&gettext("The previous start time does not exist on this date because of a DST gap. Choose another start time."));
            } else {
                row.set_subtitle(&empty_analysis_text(state));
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
        parts.push(gettext("Self"));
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
    let label = interpolate(
        &gettext("Include {name} in scoring"),
        &[("name", &member.name)],
    );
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
        let action_label = interpolate(
            &gettext("Mark {name} as Self and use their reference time zone"),
            &[("name", &member.name)],
        );
        let organizer = gtk::Button::with_label(&gettext("Me"));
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
        let tier_pill = gtk::Label::new(Some(&tier_label(person.tier)));
        tier_pill.add_css_class("tier-pill");
        tier_pill.add_css_class(match person.tier {
            Tier::Core => "tier-core",
            Tier::Stretch => "tier-stretch",
            Tier::Off => "tier-off",
        });
        badges.append(&tier_pill);
        if person.weekend {
            let wknd_pill = gtk::Label::new(Some(&gettext("Weekend")));
            wknd_pill.add_css_class("tier-pill");
            wknd_pill.add_css_class("tier-wknd");
            badges.append(&wknd_pill);
        }
        outer.append(&badges);
    }

    let mut tooltip_parts = vec![if meta_text.is_empty() {
        member.name.clone()
    } else {
        interpolate(
            &gettext("{name} · {metadata}"),
            &[("name", &member.name), ("metadata", &meta_text)],
        )
    }];
    if !line2_text.is_empty() {
        tooltip_parts.push(line2_text.clone());
    }
    if impact.is_some() {
        tooltip_parts.push(offset_tooltip());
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

pub(crate) fn sort_flat_members<'a>(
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
    let title = wrapping_label(&gettext("Teammate impact"));
    title.add_css_class("heading");
    let description = wrapping_label(&gettext("Only checked teammates count toward scoring."));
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
        ("zone", gettext("By Time Zone")),
        ("squad", gettext("By Squad")),
        ("flat", gettext("Flat List")),
    ] {
        let btn = gtk::ToggleButton::with_label(&label);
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
            &gettext("Sort: Local time"),
            &gettext("Sort: Availability tier"),
            &gettext("Sort: Name (A–Z)"),
        ]);
        compact_dropdown(&sort_dropdown);
        sort_dropdown.set_selected(match state.data.prefs.flat_sort.as_str() {
            "tier" => 1,
            "name" => 2,
            _ => 0,
        });
        sort_dropdown.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Flat list sort order",
        ))]);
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
        let selected_first = gtk::CheckButton::with_label(&gettext("Selected first"));
        selected_first.set_active(state.data.prefs.flat_selected_first);
        selected_first.set_tooltip_text(Some(&gettext(
            "Show selected teammates at the top of the flat list",
        )));
        selected_first.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Show selected teammates first in flat list",
        ))]);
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
        header.set_title(&gettext("You (Organizer)"));
        let action_label = interpolate(
            &gettext("Clear Self marker for {name}"),
            &[("name", &member.name)],
        );
        let unset = gtk::Button::with_label(&gettext("Unset Me"));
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
        row.set_title(&gettext("Meeting impact unavailable"));
        if state.analysis.is_some() && state.selected_slot.is_some() {
            row.set_subtitle(&gettext(
                "This start falls in a DST gap. Choose an available start on the timeline.",
            ));
        } else {
            row.set_subtitle(&empty_analysis_text(state));
        }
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
                let selection = selected_count_text(selected_count, people.len());
                let row = impact_group_row(app, state, format!("zone:{tz}"));
                let name = tz.replace('_', " ");
                if let Some(first) = people.iter().find_map(|member| impact(member)) {
                    row.set_title(&interpolate(
                        &gettext("{zone} ({offset})"),
                        &[("zone", &name), ("offset", &first.offset_label)],
                    ));
                    row.set_tooltip_text(Some(&offset_tooltip()));
                } else {
                    row.set_title(&name);
                }
                if let Some(totals) = selected_totals.get(tz) {
                    row.set_subtitle(&selection_with_totals(&selection, totals));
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
                    let selection = selected_count_text(selected_count, people.len());
                    let row = impact_group_row(app, state, format!("squad:{name}"));
                    if let Some(totals) = totals {
                        row.set_title(&interpolate(
                            &gettext("{name} · {score}"),
                            &[("name", name), ("score", &score_text(totals.score()))],
                        ));
                        row.set_subtitle(&selection_with_totals(&selection, totals));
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

fn selected_count_text(selected: usize, total: usize) -> String {
    interpolate(
        &ngettext(
            "{selected}/{total} selected",
            "{selected}/{total} selected",
            selected as u32,
        ),
        &[
            ("selected", &selected.to_string()),
            ("total", &total.to_string()),
        ],
    )
}

fn selection_with_totals(selection: &str, totals: &easytz_engine::Totals) -> String {
    interpolate(
        &gettext("{selection} · {totals}"),
        &[("selection", selection), ("totals", &totals_text(totals))],
    )
}

fn totals_text(totals: &easytz_engine::Totals) -> String {
    interpolate(
        &gettext("Working {core} · Stretch {stretch} · Off-Hours {off} · Weekend {weekend}"),
        &[
            ("core", &totals.core.to_string()),
            ("stretch", &totals.stretch.to_string()),
            ("off", &totals.off.to_string()),
            ("weekend", &totals.weekend.to_string()),
        ],
    )
}
