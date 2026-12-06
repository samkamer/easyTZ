use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use easytz_engine::{
    Analysis, Hours, Meeting, Member, PersonImpact, Tier, Totals, analyze_next_24_hours_typed,
    normalize_zone_name, zone_typed, zoned_time_range,
};
use gtk::{cairo, gdk, glib};
use jiff::{
    SignedDuration, Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, TimeZone},
};

use crate::i18n::{gettext, interpolate, ngettext, schedule_error, validation_error, zone_error};
use crate::roster_view::string_expression;
use crate::theme::{self, Rgba};
use crate::widgets::{
    compact_dropdown, control_box, horizontal_box, legend_item, vertical_box, wrapping_label,
};

const DURATIONS: [u16; 3] = [30, 60, 90];
const DEFAULT_DURATION: u16 = 60;
const REFRESH_SECONDS: u32 = 30;
const VIEWPORT_SLOTS: usize = 8;
const SLATE_CLASS: &str = "theme-slate";
const MANUAL_SQUAD: &str = "Quick meeting guests";
const ID_PREFIX: &str = "quick-";
const HORIZON: SignedDuration = SignedDuration::from_hours(24);
const NARROW_WIDTH: f64 = 520.0;
const PARTICIPANTS_NARROW_WIDTH: f64 = 640.0;

pub fn quick_hours() -> Hours {
    Hours {
        core_start: "09:00".into(),
        core_end: "17:00".into(),
        stretch_start: "07:00".into(),
        stretch_end: "19:00".into(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Manual,
    Roster(String),
}

#[derive(Clone, Debug)]
pub struct Participant {
    pub member: Member,
    pub origin: Origin,
}

#[derive(Debug)]
pub enum Choice<'a> {
    NoParticipants,
    Unselected,
    Ready(&'a Meeting),
    Expired(Timestamp),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RosterAdd {
    pub added: usize,
    pub duplicates: Vec<String>,
    pub invalid: Vec<String>,
}

pub struct Session {
    participants: Vec<Participant>,
    reserved: BTreeSet<String>,
    next_id: u64,
    reference_name: String,
    reference: TimeZone,
    duration: u16,
    starts: Vec<Meeting>,
    error: Option<String>,
    selected: Option<Timestamp>,
    expired: Option<Timestamp>,
    selected_date: Option<Date>,
    viewport_anchor: Option<Timestamp>,
    focused: Option<Timestamp>,
    date_rollover: Option<Date>,
    self_name: Option<String>,
    include_self: bool,
    dirty: bool,
}

impl Session {
    pub fn new(reference_name: &str, roster: &[Member]) -> Result<Self, String> {
        let reference = zone_typed(reference_name).map_err(|error| zone_error(&error))?;
        let mut session = Self {
            participants: Vec::new(),
            reserved: roster.iter().map(|member| member.id.clone()).collect(),
            next_id: 0,
            reference_name: reference_name.to_owned(),
            reference,
            duration: DEFAULT_DURATION,
            starts: Vec::new(),
            error: None,
            selected: None,
            expired: None,
            selected_date: None,
            viewport_anchor: None,
            focused: None,
            date_rollover: None,
            self_name: None,
            include_self: true,
            dirty: false,
        };
        if let Some(self_member) = roster
            .iter()
            .find(|member| member.is_self && member.validate().is_ok())
        {
            let mut copy = self_member.clone();
            copy.id = session.fresh_id();
            session.self_name = Some(self_member.name.clone());
            session.participants.push(Participant {
                member: copy,
                origin: Origin::Roster(self_member.id.clone()),
            });
        }
        Ok(session)
    }

    pub fn participants(&self) -> &[Participant] {
        &self.participants
    }

    pub fn members(&self) -> impl Iterator<Item = &Member> {
        self.participants
            .iter()
            .map(|participant| &participant.member)
            .filter(|member| !member.is_self || self.include_self)
    }

    fn validate_guest_snapshot(&self, snapshot: &[Member]) -> Result<(), String> {
        if self.members().eq(snapshot.iter()) {
            Ok(())
        } else {
            Err(gettext(
                "Participants changed. Reopen the draft from Quick Meeting.",
            ))
        }
    }

    fn set_include_self(&mut self, include: bool) {
        if self.include_self != include {
            self.include_self = include;
            self.dirty = true;
        }
    }

    #[cfg(test)]
    pub fn self_name(&self) -> Option<&str> {
        self.self_name.as_deref()
    }

    pub fn reference_name(&self) -> &str {
        &self.reference_name
    }

    pub fn reference(&self) -> &TimeZone {
        &self.reference
    }

    #[cfg(test)]
    pub fn duration(&self) -> u16 {
        self.duration
    }

    pub fn starts(&self) -> &[Meeting] {
        &self.starts
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn has_unsaved(&self) -> bool {
        self.dirty
    }

    pub fn contains_roster(&self, roster_id: &str) -> bool {
        self.participants
            .iter()
            .any(|participant| matches!(&participant.origin, Origin::Roster(id) if id == roster_id))
    }

    fn fresh_id(&mut self) -> String {
        loop {
            self.next_id += 1;
            let candidate = format!("{ID_PREFIX}{}", self.next_id);
            if !self.reserved.contains(&candidate)
                && !self
                    .participants
                    .iter()
                    .any(|participant| participant.member.id == candidate)
            {
                return candidate;
            }
        }
    }

    pub fn add_manual(&mut self, name: &str, email: &str, tz: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(gettext("Enter a name so this person can be identified."));
        }
        let email = email.trim();
        let mut member = Member {
            id: format!("{ID_PREFIX}pending"),
            name: name.to_owned(),
            squad: MANUAL_SQUAD.into(),
            city: "_".into(),
            tz: tz.to_owned(),
            email: (!email.is_empty()).then(|| email.to_owned()),
            hours: quick_hours(),
            is_self: false,
        };
        member.validate_typed().map_err(|error| {
            if matches!(
                error,
                easytz_engine::ValidationError::At {
                    field: easytz_engine::MemberField::Email,
                    ..
                }
            ) {
                gettext("Enter a valid email address, or leave email empty.")
            } else {
                validation_error(&error)
            }
        })?;
        member.id = self.fresh_id();
        let id = member.id.clone();
        self.participants.push(Participant {
            member,
            origin: Origin::Manual,
        });
        self.dirty = true;
        Ok(id)
    }

    pub fn add_from_roster(&mut self, roster: &[Member], ids: &BTreeSet<String>) -> RosterAdd {
        let mut result = RosterAdd::default();
        for source in roster.iter().filter(|member| ids.contains(&member.id)) {
            if self.contains_roster(&source.id) {
                result.duplicates.push(source.name.clone());
                continue;
            }
            if source.validate().is_err() {
                result.invalid.push(source.name.clone());
                continue;
            }
            let mut member = source.clone();
            member.id = self.fresh_id();
            self.participants.push(Participant {
                member,
                origin: Origin::Roster(source.id.clone()),
            });
            result.added += 1;
        }
        if result.added > 0 {
            self.dirty = true;
        }
        result
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.participants.len();
        self.participants
            .retain(|participant| participant.member.id != id);
        let removed = before != self.participants.len();
        if removed {
            if !self.participants.iter().any(|entry| entry.member.is_self) {
                self.include_self = true;
            }
            self.dirty = true;
        }
        removed
    }

    pub fn set_duration(&mut self, duration: u16) -> Result<(), String> {
        if !DURATIONS.contains(&duration) {
            return Err(gettext("Duration must be 30, 60, or 90 minutes"));
        }
        if self.duration != duration {
            self.duration = duration;
            self.dirty = true;
        }
        Ok(())
    }

    pub fn set_reference(&mut self, name: &str) -> Result<(), String> {
        let parsed = zone_typed(name).map_err(|error| zone_error(&error))?;
        if self.reference_name != name {
            self.reference = parsed;
            self.reference_name = name.to_owned();
            self.date_rollover = None;
            self.dirty = true;
        }
        Ok(())
    }

    pub fn eligible_dates(&self) -> Vec<Date> {
        let mut dates = Vec::new();
        for meeting in &self.starts {
            let date = self.reference.to_datetime(meeting.start).date();
            if dates.last() != Some(&date) {
                dates.push(date);
            }
        }
        dates
    }

    pub fn selected_date(&self) -> Option<Date> {
        self.selected_date
    }

    pub fn take_date_rollover(&mut self) -> Option<Date> {
        self.date_rollover.take()
    }

    pub fn starts_for_selected_date(&self) -> Vec<&Meeting> {
        let Some(date) = self.selected_date else {
            return Vec::new();
        };
        self.starts
            .iter()
            .filter(|meeting| self.reference.to_datetime(meeting.start).date() == date)
            .collect()
    }

    pub fn selected_date_start_index(&self) -> Option<usize> {
        let selected = self.selected?;
        self.starts_for_selected_date()
            .iter()
            .position(|meeting| meeting.start == selected)
    }

    pub fn set_date(&mut self, date: Date) -> bool {
        let Some(first_idx) = self
            .starts
            .iter()
            .position(|meeting| self.reference.to_datetime(meeting.start).date() == date)
        else {
            return false;
        };
        if self.selected_date != Some(date) {
            self.selected_date = Some(date);
            self.dirty = true;
        }
        self.date_rollover = None;
        if let Some(selected) = self.selected
            && self.reference.to_datetime(selected).date() != date
        {
            self.selected = None;
            self.expired = None;
        }
        let max_start = self.starts.len().saturating_sub(VIEWPORT_SLOTS);
        self.viewport_anchor = Some(self.starts[first_idx.min(max_start)].start);
        self.focused = Some(self.starts[first_idx].start);
        true
    }

    pub fn viewport_start_index(&self) -> usize {
        if self.starts.is_empty() {
            return 0;
        }
        let max_start = self.starts.len().saturating_sub(VIEWPORT_SLOTS);
        match self.viewport_anchor {
            Some(anchor) => self
                .starts
                .partition_point(|meeting| meeting.start < anchor)
                .min(max_start),
            None => 0,
        }
    }

    pub fn viewport_slice(&self) -> &[Meeting] {
        if self.starts.is_empty() {
            return &[];
        }
        let start = self.viewport_start_index();
        let end = (start + VIEWPORT_SLOTS).min(self.starts.len());
        &self.starts[start..end]
    }

    pub fn can_pan_prev(&self) -> bool {
        !self.starts.is_empty() && self.viewport_start_index() > 0
    }

    pub fn can_pan_next(&self) -> bool {
        !self.starts.is_empty()
            && self.viewport_start_index() < self.starts.len().saturating_sub(VIEWPORT_SLOTS)
    }

    pub fn pan_prev(&mut self) -> bool {
        if self.starts.is_empty() {
            return false;
        }
        let current = self.viewport_start_index();
        let next = current.saturating_sub(VIEWPORT_SLOTS);
        if next == current {
            return false;
        }
        self.viewport_anchor = Some(self.starts[next].start);
        self.clamp_focus_to_viewport();
        true
    }

    pub fn pan_next(&mut self) -> bool {
        if self.starts.is_empty() {
            return false;
        }
        let current = self.viewport_start_index();
        let max_start = self.starts.len().saturating_sub(VIEWPORT_SLOTS);
        let next = (current + VIEWPORT_SLOTS).min(max_start);
        if next == current {
            return false;
        }
        self.viewport_anchor = Some(self.starts[next].start);
        self.clamp_focus_to_viewport();
        true
    }

    pub fn focused_index(&self) -> Option<usize> {
        let focused = self.focused?;
        self.starts
            .iter()
            .position(|meeting| meeting.start == focused)
    }

    pub fn set_focused(&mut self, start: Timestamp) -> bool {
        if let Some(index) = self
            .starts
            .iter()
            .position(|meeting| meeting.start == start)
        {
            self.focused = Some(start);
            self.ensure_visible(index);
            true
        } else {
            false
        }
    }

    pub fn step_focus(&mut self, delta: isize) -> Option<usize> {
        if self.starts.is_empty() {
            return None;
        }
        let base = self
            .focused_index()
            .or_else(|| self.selected_index())
            .unwrap_or_else(|| self.viewport_start_index());
        let next = if delta < 0 {
            base.saturating_sub(delta.unsigned_abs())
        } else {
            (base + delta as usize).min(self.starts.len() - 1)
        };
        self.focused = Some(self.starts[next].start);
        self.ensure_visible(next);
        Some(next)
    }

    pub fn focus_home(&mut self) -> Option<usize> {
        let first = self.starts.first()?;
        self.focused = Some(first.start);
        self.viewport_anchor = Some(first.start);
        Some(0)
    }

    pub fn focus_end(&mut self) -> Option<usize> {
        let last_idx = self.starts.len().checked_sub(1)?;
        self.focused = Some(self.starts[last_idx].start);
        let max_start = self.starts.len().saturating_sub(VIEWPORT_SLOTS);
        self.viewport_anchor = Some(self.starts[max_start].start);
        Some(last_idx)
    }

    fn ensure_visible(&mut self, index: usize) {
        if self.starts.is_empty() {
            return;
        }
        let start = self.viewport_start_index();
        let end = (start + VIEWPORT_SLOTS).min(self.starts.len());
        if index < start {
            self.viewport_anchor = Some(self.starts[index].start);
        } else if index >= end {
            let new_start = index.saturating_add(1).saturating_sub(VIEWPORT_SLOTS);
            self.viewport_anchor = Some(self.starts[new_start].start);
        }
    }

    fn clamp_focus_to_viewport(&mut self) {
        let Some(focused) = self.focused_index() else {
            return;
        };
        let start = self.viewport_start_index();
        let end = (start + VIEWPORT_SLOTS).min(self.starts.len());
        if focused < start {
            self.focused = Some(self.starts[start].start);
        } else if focused >= end && end > 0 {
            self.focused = Some(self.starts[end - 1].start);
        }
    }

    fn normalize_viewport(&mut self) {
        if self.starts.is_empty() {
            self.viewport_anchor = None;
            self.focused = None;
            return;
        }
        let max_start = self.starts.len().saturating_sub(VIEWPORT_SLOTS);
        let idx = match self.viewport_anchor {
            Some(anchor) => self
                .starts
                .partition_point(|meeting| meeting.start < anchor)
                .min(max_start),
            None => self
                .selected_date
                .and_then(|date| {
                    self.starts.iter().position(|meeting| {
                        self.reference.to_datetime(meeting.start).date() == date
                    })
                })
                .unwrap_or(0)
                .min(max_start),
        };
        self.viewport_anchor = Some(self.starts[idx].start);
        if let Some(focused) = self.focused
            && !self.starts.iter().any(|meeting| meeting.start == focused)
        {
            self.focused = Some(self.starts[idx].start);
        }
    }

    pub fn recompute(&mut self, now: Timestamp) {
        self.error = None;
        if self.participants.is_empty() {
            self.starts.clear();
            self.selected = None;
            self.expired = None;
            self.selected_date = None;
            self.viewport_anchor = None;
            self.focused = None;
            self.date_rollover = None;
            return;
        }
        let members: Vec<Member> = self.members().cloned().collect();
        if members.is_empty() {
            self.starts.clear();
            self.date_rollover = None;
            return;
        }
        let previous_date = self.selected_date;
        match analyze_next_24_hours_typed(now, &self.reference, self.duration, &members) {
            Ok(analysis) => {
                self.starts = eligible_starts(analysis, now);
                if let Some(selected) = self.selected {
                    if self.starts.iter().any(|meeting| meeting.start == selected) {
                        self.selected_date = Some(self.reference.to_datetime(selected).date());
                    } else {
                        self.selected = None;
                        self.expired = Some(selected);
                    }
                }
                let dates = self.eligible_dates();
                if dates.is_empty() {
                    self.selected_date = None;
                    self.date_rollover = None;
                } else if let Some(current) = self.selected_date
                    && dates.contains(&current)
                {
                    self.selected_date = Some(current);
                } else {
                    let next_date = dates[0];
                    self.selected_date = Some(next_date);
                    if let Some(old) = previous_date
                        && old != next_date
                    {
                        self.date_rollover = Some(next_date);
                    }
                }
                self.normalize_viewport();
            }
            Err(error) => {
                self.starts.clear();
                self.selected_date = None;
                self.viewport_anchor = None;
                self.focused = None;
                self.error = Some(schedule_error(&error));
            }
        }
    }

    pub fn select(&mut self, start: Option<Timestamp>) -> bool {
        match start {
            Some(start) => {
                let Some(index) = self
                    .starts
                    .iter()
                    .position(|meeting| meeting.start == start)
                else {
                    return false;
                };
                self.selected = Some(start);
                self.expired = None;
                self.selected_date = Some(self.reference.to_datetime(start).date());
                self.focused = Some(start);
                self.ensure_visible(index);
                self.dirty = true;
                true
            }
            None => {
                let had_selection = self.selected.is_some();
                self.selected = None;
                self.expired = None;
                if had_selection {
                    self.dirty = true;
                }
                true
            }
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected?;
        self.starts
            .iter()
            .position(|meeting| meeting.start == selected)
    }

    pub fn choice(&self) -> Choice<'_> {
        if self.members().next().is_none() {
            return Choice::NoParticipants;
        }
        if let Some(index) = self.selected_index() {
            return Choice::Ready(&self.starts[index]);
        }
        match self.expired {
            Some(expired) => Choice::Expired(expired),
            None => Choice::Unselected,
        }
    }

    pub fn can_schedule(&self) -> bool {
        matches!(self.choice(), Choice::Ready(_))
    }

    pub fn schedule_target(&mut self, now: Timestamp) -> Result<Meeting, String> {
        self.recompute(now);
        match self.choice() {
            Choice::Ready(meeting) => Ok(meeting.clone()),
            Choice::NoParticipants if self.participants.is_empty() => {
                Err(gettext("Add at least one participant before scheduling."))
            }
            Choice::NoParticipants => Err(gettext(
                "Include at least one participant before scheduling.",
            )),
            Choice::Unselected => Err(gettext("Choose a start time before scheduling.")),
            Choice::Expired(start) => Err(expired_text(start, &self.reference)),
        }
    }

    pub fn clear(&mut self) {
        self.participants.clear();
        self.starts.clear();
        self.selected = None;
        self.expired = None;
        self.error = None;
        self.selected_date = None;
        self.viewport_anchor = None;
        self.focused = None;
        self.date_rollover = None;
        self.include_self = true;
        self.dirty = false;
    }
}

fn eligible_starts(analysis: Analysis, now: Timestamp) -> Vec<Meeting> {
    let limit = now.checked_add(HORIZON).unwrap_or(Timestamp::MAX);
    let mut starts: Vec<Meeting> = analysis
        .slots
        .into_iter()
        .filter(|slot| !slot.is_past)
        .filter_map(|slot| slot.meeting)
        .filter(|meeting| {
            meeting.totals.count() > 0 && meeting.start >= now && meeting.start < limit
        })
        .collect();
    starts.sort_by_key(|meeting| meeting.start);
    starts.dedup_by_key(|meeting| meeting.start);
    starts
}

pub fn is_dst_fold(start: Timestamp, reference: &TimeZone) -> bool {
    let dt = reference.to_datetime(start);
    matches!(
        reference.to_ambiguous_timestamp(dt).offset(),
        AmbiguousOffset::Fold { .. }
    )
}

pub fn format_date_option(date: Date) -> String {
    date.strftime("%a %d %b %Y").to_string()
}

pub fn score_text(totals: &Totals) -> String {
    totals.score().map_or_else(
        || gettext("Unscored"),
        |score| interpolate(&gettext("{score} fair"), &[("score", &format!("{score}%"))]),
    )
}

pub fn time_range(start: Timestamp, end: Timestamp, tz: &TimeZone) -> String {
    zoned_time_range(tz, start, end, "%a %d %b")
}

pub fn start_label(meeting: &Meeting, reference: &TimeZone) -> String {
    interpolate(
        &gettext("{time} · {score}"),
        &[
            ("time", &time_range(meeting.start, meeting.end, reference)),
            ("score", &score_text(&meeting.totals)),
        ],
    )
}

pub fn slot_accessible_label(meeting: &Meeting, reference: &TimeZone, selected: bool) -> String {
    let template = if selected {
        gettext("{time}, {fairness}, selected")
    } else {
        gettext("{time}, {fairness}")
    };
    interpolate(
        &template,
        &[
            ("time", &time_range(meeting.start, meeting.end, reference)),
            ("fairness", &fairness_text(&meeting.totals)),
        ],
    )
}

pub fn viewport_range_label(slice: &[Meeting], reference: &TimeZone) -> String {
    let (Some(first), Some(last)) = (slice.first(), slice.last()) else {
        return gettext("No start times in the next 24 hours");
    };
    let first_z = first.start.to_zoned(reference.clone());
    let last_z = last.start.to_zoned(reference.clone());
    if first_z.date() == last_z.date() {
        format!(
            "{} – {}",
            first_z.strftime("%a %d %b %H:%M"),
            last_z.strftime("%H:%M")
        )
    } else {
        format!(
            "{} – {}",
            first_z.strftime("%a %d %b %H:%M"),
            last_z.strftime("%a %d %b %H:%M")
        )
    }
}

pub fn fairness_text(totals: &Totals) -> String {
    interpolate(
        &gettext(
            "Fairness {fairness} · Working {working} · Stretch {stretch} · Off-Hours {off} · Local weekend {weekend}",
        ),
        &[
            (
                "fairness",
                &totals
                    .score()
                    .map_or_else(|| gettext("unscored"), |score| format!("{score}%")),
            ),
            ("working", &totals.core.to_string()),
            ("stretch", &totals.stretch.to_string()),
            ("off", &totals.off.to_string()),
            ("weekend", &totals.weekend.to_string()),
        ],
    )
}

pub fn person_text(person: &PersonImpact) -> String {
    person_text_with_city(person, &person.city)
}

fn person_text_with_city(person: &PersonImpact, city: &str) -> String {
    let template = if person.weekend {
        gettext("{city} · {time} local · {tier} · Local weekend")
    } else {
        gettext("{city} · {time} local · {tier}")
    };
    let tier = match person.tier {
        Tier::Core => gettext("Working"),
        Tier::Stretch => gettext("Stretch"),
        Tier::Off => gettext("Off-Hours"),
    };
    interpolate(
        &template,
        &[
            ("city", city),
            ("time", &person.local_range),
            ("tier", &tier),
        ],
    )
}

pub fn expired_text(start: Timestamp, reference: &TimeZone) -> String {
    let z = start.to_zoned(reference.clone());
    let label = format!(
        "{} (UTC{})",
        z.strftime("%a %d %b %H:%M"),
        z.strftime("%:z")
    );
    interpolate(
        &gettext(
            "The start you chose ({label}) is no longer available within the next 24 hours. Choose a start again before scheduling.",
        ),
        &[("label", &label)],
    )
}

fn city_is_missing(member: &Member) -> bool {
    let city = member.city.trim();
    city.is_empty() || city == "_" || city.eq_ignore_ascii_case("none")
}

fn city_label(member: &Member) -> String {
    if city_is_missing(member) {
        gettext("Not shared")
    } else {
        member.city_label()
    }
}

pub fn participant_subtitle(participant: &Participant) -> String {
    let member = &participant.member;
    let origin = match participant.origin {
        Origin::Manual => gettext("Added here"),
        Origin::Roster(_) if member.is_self => interpolate(
            &gettext("Self · Roster copy · {squad}"),
            &[("squad", &member.squad)],
        ),
        Origin::Roster(_) => interpolate(
            &gettext("Roster copy · {squad}"),
            &[("squad", &member.squad)],
        ),
    };
    interpolate(
        &gettext(
            "{origin} · {city} · {zone} · Working {core_start}–{core_end} · Stretch {stretch_start}–{stretch_end}",
        ),
        &[
            ("origin", &origin),
            ("city", &city_label(member)),
            ("zone", &member.tz.replace('_', " ")),
            ("core_start", &member.hours.core_start),
            ("core_end", &member.hours.core_end),
            ("stretch_start", &member.hours.stretch_start),
            ("stretch_end", &member.hours.stretch_end),
        ],
    )
}

fn roster_subtitle(member: &Member) -> String {
    let template = if member.is_self {
        gettext(
            "Self · {squad} · {city} · {zone} · Working {core_start}–{core_end} · Stretch {stretch_start}–{stretch_end}",
        )
    } else {
        gettext(
            "{squad} · {city} · {zone} · Working {core_start}–{core_end} · Stretch {stretch_start}–{stretch_end}",
        )
    };
    interpolate(
        &template,
        &[
            ("squad", &member.squad),
            ("city", &city_label(member)),
            ("zone", &member.tz.replace('_', " ")),
            ("core_start", &member.hours.core_start),
            ("core_end", &member.hours.core_end),
            ("stretch_start", &member.hours.stretch_start),
            ("stretch_end", &member.hours.stretch_end),
        ],
    )
}

fn roster_matches(member: &Member, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty()
        || [
            member.name.as_str(),
            member.squad.as_str(),
            member.city.as_str(),
            member.tz.as_str(),
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&query))
        || member.tz.replace('_', " ").to_lowercase().contains(&query)
}

fn set_status(label: &gtk::Label, message: &str, error: bool) {
    if error {
        label.add_css_class("error");
    } else {
        label.remove_css_class("error");
    }
    label.set_text(message);
    label.set_visible(!message.is_empty());
    if !message.is_empty() {
        label.announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

fn apply_slate(widget: &impl IsA<gtk::Widget>, slate: bool) {
    if slate {
        widget.add_css_class(SLATE_CLASS);
    } else {
        widget.remove_css_class(SLATE_CLASS);
    }
}

fn margins(widget: &impl IsA<gtk::Widget>, margin: i32) {
    widget.set_margin_top(margin);
    widget.set_margin_bottom(margin);
    widget.set_margin_start(margin);
    widget.set_margin_end(margin);
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct BarData {
    active: bool,
    core: usize,
    stretch: usize,
    off: usize,
    selected: bool,
    slate: bool,
}

struct SlotWidget {
    button: gtk::Button,
    day_label: gtk::Label,
    area: gtk::DrawingArea,
    time_label: gtk::Label,
    fold_label: gtk::Label,
    bar: Rc<Cell<BarData>>,
    start: Cell<Option<Timestamp>>,
}

impl SlotWidget {
    fn new(slate: bool) -> Self {
        let bar = Rc::new(Cell::new(BarData {
            slate,
            ..BarData::default()
        }));

        let day_label = gtk::Label::new(Some(" "));
        day_label.add_css_class("qm-axis-label");
        day_label.set_halign(gtk::Align::Center);
        day_label.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_content_height(64);
        area.set_content_width(24);
        area.set_draw_func({
            let bar = bar.clone();
            move |widget, cr, width, height| {
                draw_slot_bar(widget, cr, f64::from(width), f64::from(height), bar.get());
            }
        });

        let style = adw::StyleManager::default();
        let dark_id = style.connect_dark_notify({
            let area_weak = area.downgrade();
            move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            }
        });
        let hc_id = style.connect_high_contrast_notify({
            let area_weak = area.downgrade();
            move |_| {
                if let Some(area) = area_weak.upgrade() {
                    area.queue_draw();
                }
            }
        });
        let style_handlers = RefCell::new(Some((dark_id, hc_id)));
        area.connect_destroy(move |_| {
            if let Some((dark_id, hc_id)) = style_handlers.borrow_mut().take() {
                let style = adw::StyleManager::default();
                style.disconnect(dark_id);
                style.disconnect(hc_id);
            }
        });

        let time_label = gtk::Label::new(Some("--:--"));
        time_label.add_css_class("qm-axis-label");
        time_label.set_halign(gtk::Align::Center);

        let fold_label = gtk::Label::new(None);
        fold_label.add_css_class("qm-axis-label");
        fold_label.add_css_class("dim-label");
        fold_label.set_halign(gtk::Align::Center);
        fold_label.set_wrap(true);
        fold_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        fold_label.set_justify(gtk::Justification::Center);
        fold_label.set_visible(false);

        let content = vertical_box(2);
        content.append(&day_label);
        content.append(&area);
        content.append(&time_label);
        content.append(&fold_label);

        let button = gtk::Button::builder().child(&content).hexpand(true).build();
        button.add_css_class("flat");
        button.add_css_class("qm-slot-btn");

        Self {
            button,
            day_label,
            area,
            time_label,
            fold_label,
            bar,
            start: Cell::new(None),
        }
    }

    fn set_empty(&self, slate: bool) {
        self.start.set(None);
        self.bar.set(BarData {
            active: false,
            slate,
            ..BarData::default()
        });
        self.day_label.set_text(" ");
        self.day_label.remove_css_class("qm-axis-day");
        self.time_label.set_text(" ");
        self.fold_label.set_text("");
        self.fold_label.set_visible(false);
        self.button.set_sensitive(false);
        self.button.set_tooltip_text(None);
        self.button
            .update_property(&[gtk::accessible::Property::Label(&gettext(
                "Unavailable slot",
            ))]);
        self.area.queue_draw();
    }

    fn set_slot(&self, slot: &SlotView, slate: bool) {
        self.start.set(Some(slot.start));
        self.bar.set(BarData {
            active: true,
            core: slot.core,
            stretch: slot.stretch,
            off: slot.off,
            selected: slot.selected,
            slate,
        });
        self.day_label
            .set_text(slot.day_tag.as_deref().unwrap_or(" "));
        if slot.is_day_transition {
            self.day_label.add_css_class("qm-axis-day");
        } else {
            self.day_label.remove_css_class("qm-axis-day");
        }
        self.time_label.set_text(&slot.time_label);
        if let Some(fold) = &slot.fold_offset {
            self.fold_label.set_text(fold);
            self.fold_label.set_visible(true);
        } else {
            self.fold_label.set_text("");
            self.fold_label.set_visible(false);
        }
        self.button.set_sensitive(true);
        self.button.set_tooltip_text(Some(&slot.accessible_label));
        self.button
            .update_property(&[gtk::accessible::Property::Label(&slot.accessible_label)]);
        self.area.queue_draw();
    }
}

fn draw_slot_bar(
    _widget: &gtk::DrawingArea,
    cr: &cairo::Context,
    width: f64,
    height: f64,
    bar: BarData,
) {
    let style = adw::StyleManager::default();
    let dark = style.is_dark();
    let high_contrast = style.is_high_contrast();
    let slate = bar.slate && !high_contrast;
    let palette = theme::palette(dark || slate, high_contrast);

    let pad = 2.0;
    let x = pad;
    let y = pad;
    let w = (width - 2.0 * pad).max(4.0);
    let h = (height - 2.0 * pad).max(8.0);

    let slot_bg = if slate {
        Rgba(0.141, 0.188, 0.275, 1.0)
    } else if dark {
        Rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Rgba(0.0, 0.0, 0.0, 0.07)
    };
    let accent = if slate {
        Rgba(0.220, 0.741, 0.973, 1.0)
    } else if dark {
        Rgba(0.914, 0.329, 0.125, 1.0)
    } else {
        Rgba(0.847, 0.282, 0.094, 1.0)
    };

    theme::rounded_rect(cr, x, y, w, h, 4.0);
    cr.set_source_rgba(slot_bg.0, slot_bg.1, slot_bg.2, slot_bg.3);
    let _ = cr.fill();

    if bar.active {
        theme::draw_stacked_bar(
            cr,
            x,
            y,
            w,
            h,
            4.0,
            (bar.core, bar.stretch, bar.off),
            &palette,
            1.0,
        );
    }

    if bar.selected {
        theme::rounded_rect(cr, x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0);
        cr.set_source_rgba(accent.0, accent.1, accent.2, accent.3);
        cr.set_line_width(if high_contrast { 3.0 } else { 2.4 });
        let _ = cr.stroke();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceKind {
    NoParticipants,
    Unselected,
    Ready,
    Expired,
}

#[derive(Clone, PartialEq, Eq)]
struct SlotView {
    start: Timestamp,
    time_label: String,
    day_tag: Option<String>,
    is_day_transition: bool,
    fold_offset: Option<String>,
    accessible_label: String,
    core: usize,
    stretch: usize,
    off: usize,
    selected: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct ParticipantRow {
    id: String,
    name: String,
    subtitle: String,
    is_self: bool,
}

struct View {
    participants: Vec<ParticipantRow>,
    included_count: usize,
    include_self: bool,
    dates: Vec<Date>,
    date_labels: Vec<String>,
    selected_date_index: u32,
    start_labels: Vec<String>,
    selected_start_index: u32,
    viewport_slots: Vec<SlotView>,
    viewport_range: String,
    can_pan_prev: bool,
    can_pan_next: bool,
    choice: ChoiceKind,
    choice_text: String,
    fairness: Option<String>,
    people: Vec<(String, String)>,
    error: Option<String>,
    can_schedule: bool,
    has_unsaved: bool,
}

impl View {
    fn from_session(session: &Session) -> Self {
        let reference = session.reference();
        let dates = session.eligible_dates();
        let date_labels: Vec<String> = dates.iter().copied().map(format_date_option).collect();
        let selected_date_index = session
            .selected_date()
            .and_then(|date| dates.iter().position(|d| *d == date))
            .unwrap_or(0) as u32;

        let filtered_starts = session.starts_for_selected_date();
        let start_labels: Vec<String> = filtered_starts
            .iter()
            .map(|meeting| start_label(meeting, reference))
            .collect();
        let selected_start_index = session
            .selected_date_start_index()
            .map_or(0, |index| index as u32 + 1);

        let selected_ts = session.selected;
        let slice = session.viewport_slice();
        let included_count = session.members().count();
        let viewport_range = if session.participants().is_empty() {
            gettext("Add a participant to score start times")
        } else if included_count == 0 {
            gettext("No participants selected")
        } else {
            viewport_range_label(slice, reference)
        };
        let mut prev_date: Option<Date> = None;
        let viewport_slots: Vec<SlotView> = slice
            .iter()
            .enumerate()
            .map(|(i, meeting)| {
                let z = meeting.start.to_zoned(reference.clone());
                let cur_date = z.date();
                let is_day_transition = prev_date.is_some_and(|prev| prev != cur_date);
                let day_tag = if i == 0 || is_day_transition {
                    Some(z.strftime("%a %d").to_string())
                } else {
                    None
                };
                prev_date = Some(cur_date);
                let fold_offset = is_dst_fold(meeting.start, reference)
                    .then(|| format!("UTC{}", z.strftime("%:z")));
                let selected = selected_ts == Some(meeting.start);
                SlotView {
                    start: meeting.start,
                    time_label: z.strftime("%H:%M").to_string(),
                    day_tag,
                    is_day_transition,
                    fold_offset,
                    accessible_label: slot_accessible_label(meeting, reference, selected),
                    core: meeting.totals.core,
                    stretch: meeting.totals.stretch,
                    off: meeting.totals.off,
                    selected,
                }
            })
            .collect();

        let (choice, choice_text, fairness, people) = match session.choice() {
            Choice::NoParticipants => (
                ChoiceKind::NoParticipants,
                if session.participants().is_empty() {
                    gettext(
                        "Add at least one participant to score start times. Scheduling is off until then.",
                    )
                } else {
                    gettext(
                        "No participants selected. Include yourself or add someone to score start times.",
                    )
                },
                None,
                Vec::new(),
            ),
            Choice::Unselected => (
                ChoiceKind::Unselected,
                if session.starts().is_empty() {
                    gettext("No start times are available within the next 24 hours.")
                } else {
                    gettext(
                        "Choose a start time in the heatmap or dropdown to see local times and schedule.",
                    )
                },
                None,
                Vec::new(),
            ),
            Choice::Ready(meeting) => {
                let missing_cities: BTreeSet<&str> = session
                    .members()
                    .filter(|member| city_is_missing(member))
                    .map(|member| member.id.as_str())
                    .collect();
                (
                    ChoiceKind::Ready,
                    interpolate(
                        &gettext("Selected start: {time} ({zone})"),
                        &[
                            ("time", &time_range(meeting.start, meeting.end, reference)),
                            ("zone", &session.reference_name().replace('_', " ")),
                        ],
                    ),
                    Some(fairness_text(&meeting.totals)),
                    meeting
                        .squads
                        .iter()
                        .flat_map(|squad| squad.members.iter())
                        .map(|person| {
                            let text = if missing_cities.contains(person.id.as_str()) {
                                person_text_with_city(person, &gettext("Not shared"))
                            } else {
                                person_text(person)
                            };
                            (person.name.clone(), text)
                        })
                        .collect(),
                )
            }
            Choice::Expired(start) => (
                ChoiceKind::Expired,
                expired_text(start, reference),
                None,
                Vec::new(),
            ),
        };
        Self {
            participants: session
                .participants()
                .iter()
                .map(|participant| ParticipantRow {
                    id: participant.member.id.clone(),
                    name: participant.member.name.clone(),
                    subtitle: participant_subtitle(participant),
                    is_self: participant.member.is_self,
                })
                .collect(),
            included_count,
            include_self: session.include_self,
            dates,
            date_labels,
            selected_date_index,
            start_labels,
            selected_start_index,
            viewport_slots,
            viewport_range,
            can_pan_prev: session.can_pan_prev(),
            can_pan_next: session.can_pan_next(),
            choice,
            choice_text,
            fairness,
            people,
            error: session.error().map(str::to_owned),
            can_schedule: session.can_schedule(),
            has_unsaved: session.has_unsaved(),
        }
    }
}

type Clock = Rc<dyn Fn() -> Timestamp>;

struct Controller {
    this: Weak<Controller>,
    parent: glib::WeakRef<adw::ApplicationWindow>,
    dialog: glib::WeakRef<adw::Dialog>,
    roster: RefCell<Vec<Member>>,
    session: RefCell<Session>,
    clock: Clock,
    slate: bool,
    updating: Cell<bool>,
    restore_slot_focus: Cell<Option<Timestamp>>,
    last_choice: Cell<Option<ChoiceKind>>,
    last_dates: RefCell<Vec<Date>>,
    last_date_labels: RefCell<Vec<String>>,
    last_labels: RefCell<Vec<String>>,
    last_participants: RefCell<Vec<ParticipantRow>>,
    last_people: RefCell<Vec<(String, String)>>,
    timer: RefCell<Option<glib::SourceId>>,
    zones: Vec<String>,
    viewport_range_label: gtk::Label,
    pan_prev: gtk::Button,
    pan_next: gtk::Button,
    slots: Vec<SlotWidget>,
    empty_prompt: gtk::Button,
    date_dropdown: gtk::DropDown,
    date_model: gtk::StringList,
    start_dropdown: gtk::DropDown,
    start_model: gtk::StringList,
    name: adw::EntryRow,
    email: adw::EntryRow,
    person_zone: adw::ComboRow,
    add_error: gtk::Label,
    participants_heading: gtk::Label,
    include_self: gtk::CheckButton,
    participant_list: gtk::ListBox,
    choice_label: gtk::Label,
    fairness_label: gtk::Label,
    people_list: gtk::ListBox,
    status: gtk::Label,
    schedule: gtk::Button,
}

impl Controller {
    fn recompute(&self) {
        let now = (self.clock)();
        let rollover = {
            let mut session = self.session.borrow_mut();
            session.recompute(now);
            session.take_date_rollover()
        };
        self.render();
        if let Some(date) = rollover {
            let msg = interpolate(
                &gettext(
                    "Meeting date switched to {date} because no start times remain on the earlier date.",
                ),
                &[("date", &format_date_option(date))],
            );
            set_status(&self.status, &msg, false);
        }
    }

    fn render(&self) {
        let view = View::from_session(&self.session.borrow());
        self.updating.set(true);

        self.viewport_range_label.set_text(&view.viewport_range);
        self.pan_prev.set_sensitive(view.can_pan_prev);
        self.pan_next.set_sensitive(view.can_pan_next);
        self.include_self
            .set_visible(view.participants.iter().any(|p| p.is_self));
        self.include_self.set_active(view.include_self);
        self.empty_prompt.set_visible(view.participants.is_empty());
        for (i, widget) in self.slots.iter().enumerate() {
            if let Some(slot) = view.viewport_slots.get(i) {
                widget.set_slot(slot, self.slate);
            } else {
                widget.set_empty(self.slate);
            }
        }

        if *self.last_date_labels.borrow() != view.date_labels {
            let no_dates = gettext("No eligible dates");
            let labels: Vec<&str> = if view.date_labels.is_empty() {
                vec![&no_dates]
            } else {
                view.date_labels.iter().map(String::as_str).collect()
            };
            self.date_model
                .splice(0, self.date_model.n_items(), &labels);
            *self.last_date_labels.borrow_mut() = view.date_labels.clone();
            *self.last_dates.borrow_mut() = view.dates.clone();
        }
        self.date_dropdown.set_selected(view.selected_date_index);
        self.date_dropdown.set_sensitive(!view.dates.is_empty());

        if *self.last_labels.borrow() != view.start_labels {
            let choose_start = gettext("Choose a start time");
            let mut labels: Vec<&str> = vec![&choose_start];
            labels.extend(view.start_labels.iter().map(String::as_str));
            self.start_model
                .splice(0, self.start_model.n_items(), &labels);
            *self.last_labels.borrow_mut() = view.start_labels.clone();
        }
        self.start_dropdown.set_selected(view.selected_start_index);
        self.start_dropdown.set_sensitive(
            view.choice != ChoiceKind::NoParticipants && !view.start_labels.is_empty(),
        );

        let count = view.participants.len();
        self.participants_heading
            .set_text(&if view.included_count == count {
                interpolate(
                    &ngettext(
                        "Participants ({count})",
                        "Participants ({count})",
                        u32::try_from(count).unwrap_or(u32::MAX),
                    ),
                    &[("count", &count.to_string())],
                )
            } else {
                interpolate(
                    &ngettext(
                        "Participants ({included} of {count} included)",
                        "Participants ({included} of {count} included)",
                        u32::try_from(count).unwrap_or(u32::MAX),
                    ),
                    &[
                        ("included", &view.included_count.to_string()),
                        ("count", &count.to_string()),
                    ],
                )
            });
        let participants_initial =
            self.last_participants.borrow().is_empty() && view.participants.is_empty();
        if *self.last_participants.borrow() != view.participants
            || (participants_initial && self.participant_list.first_child().is_none())
        {
            self.participant_list.remove_all();
            if view.participants.is_empty() {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(&gettext("No participants yet"));
                row.set_subtitle(&gettext("Add people by name or copy them from the roster."));
                row.set_activatable(false);
                self.participant_list.append(&row);
            }
            for ParticipantRow {
                id, name, subtitle, ..
            } in &view.participants
            {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(name);
                row.set_subtitle(subtitle);
                row.set_subtitle_lines(3);
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(interpolate(&gettext("Remove {name}"), &[("name", name)]))
                    .valign(gtk::Align::Center)
                    .build();
                remove.add_css_class("flat");
                remove.update_property(&[gtk::accessible::Property::Label(&interpolate(
                    &gettext("Remove {name} from this quick meeting"),
                    &[("name", name)],
                ))]);
                row.add_suffix(&remove);
                self.participant_list.append(&row);
                let id = id.clone();
                let weak = self.weak();
                remove.connect_clicked(move |_| {
                    let Some(controller) = weak.upgrade() else {
                        return;
                    };
                    let removed = controller.session.borrow_mut().remove(&id);
                    if removed {
                        controller.recompute();
                        set_status(&controller.status, &gettext("Participant removed."), false);
                        controller.name.grab_focus();
                    }
                });
            }
            *self.last_participants.borrow_mut() = view.participants.clone();
        }

        if view.choice == ChoiceKind::Expired {
            self.choice_label.add_css_class("error");
        } else {
            self.choice_label.remove_css_class("error");
        }
        self.choice_label.set_text(&view.choice_text);
        if self.last_choice.get() != Some(view.choice) {
            if view.choice == ChoiceKind::Expired {
                self.choice_label
                    .announce(&view.choice_text, gtk::AccessibleAnnouncementPriority::High);
            }
            self.last_choice.set(Some(view.choice));
        }
        self.fairness_label
            .set_text(view.fairness.as_deref().unwrap_or_default());
        self.fairness_label.set_visible(view.fairness.is_some());
        if *self.last_people.borrow() != view.people {
            self.people_list.remove_all();
            for (name, text) in &view.people {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(name);
                row.set_subtitle(text);
                row.set_tooltip_text(Some(&gettext(
                    "Offset is the time difference from the selected reference time zone.",
                )));
                row.set_activatable(false);
                self.people_list.append(&row);
            }
            *self.last_people.borrow_mut() = view.people.clone();
        }
        self.people_list.set_visible(!view.people.is_empty());
        if let Some(error) = &view.error {
            set_status(&self.status, error, true);
        }
        self.schedule.set_sensitive(view.can_schedule);
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.set_can_close(!view.has_unsaved);
        }
        self.updating.set(false);
    }

    fn weak(&self) -> Weak<Self> {
        self.this.clone()
    }

    fn announce_viewport(&self) {
        let range = {
            let session = self.session.borrow();
            viewport_range_label(session.viewport_slice(), session.reference())
        };
        self.viewport_range_label.announce(
            &interpolate(&gettext("Showing {range}"), &[("range", &range)]),
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    fn focus_visible_slot(&self, target: Timestamp) {
        for slot in &self.slots {
            if slot.start.get() == Some(target) {
                slot.button.grab_focus();
                break;
            }
        }
    }

    fn pan(&self, forward: bool) {
        let moved = {
            let mut session = self.session.borrow_mut();
            if forward {
                session.pan_next()
            } else {
                session.pan_prev()
            }
        };
        if moved {
            self.render();
            self.announce_viewport();
        }
    }

    fn handle_slot_key(&self, key: gdk::Key) -> glib::Propagation {
        let prev_anchor = self.session.borrow().viewport_anchor;
        let next_start = {
            let mut session = self.session.borrow_mut();
            let rtl = self
                .slots
                .first()
                .is_some_and(|slot| slot.button.direction() == gtk::TextDirection::Rtl);
            let idx = match key {
                gdk::Key::Left | gdk::Key::KP_Left => session.step_focus(if rtl { 1 } else { -1 }),
                gdk::Key::Right | gdk::Key::KP_Right => {
                    session.step_focus(if rtl { -1 } else { 1 })
                }
                gdk::Key::Home | gdk::Key::KP_Home => session.focus_home(),
                gdk::Key::End | gdk::Key::KP_End => session.focus_end(),
                _ => return glib::Propagation::Proceed,
            };
            idx.and_then(|i| session.starts().get(i)).map(|m| m.start)
        };
        if let Some(target) = next_start {
            let panned = self.session.borrow().viewport_anchor != prev_anchor;
            self.render();
            self.focus_visible_slot(target);
            if panned {
                self.announce_viewport();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }

    fn select_slot(&self, start: Timestamp) {
        let label = {
            let mut session = self.session.borrow_mut();
            if !session.select(Some(start)) {
                return;
            }
            session
                .selected_index()
                .and_then(|idx| session.starts().get(idx))
                .map(|m| slot_accessible_label(m, session.reference(), true))
        };
        self.render();
        if let Some(label) = label {
            self.choice_label
                .announce(&label, gtk::AccessibleAnnouncementPriority::Medium);
        }
    }

    fn add_manual(&self) {
        let name = self.name.text();
        let email = self.email.text();
        let tz = self
            .zones
            .get(self.person_zone.selected() as usize)
            .cloned()
            .unwrap_or_else(|| self.session.borrow().reference_name().to_owned());
        let result = self.session.borrow_mut().add_manual(&name, &email, &tz);
        match result {
            Ok(_) => {
                set_status(&self.add_error, "", false);
                self.name.set_text("");
                self.email.set_text("");
                self.recompute();
                set_status(
                    &self.status,
                    &interpolate(&gettext("{name} added."), &[("name", name.trim())]),
                    false,
                );
                self.name.grab_focus();
            }
            Err(error) => {
                set_status(&self.add_error, &error, true);
                if name.trim().is_empty() {
                    self.name.grab_focus();
                } else {
                    self.email.grab_focus();
                }
            }
        }
    }

    fn add_roster(&self, ids: &BTreeSet<String>) {
        let result = {
            let roster = self.roster.borrow();
            self.session.borrow_mut().add_from_roster(&roster, ids)
        };
        self.recompute();
        let mut parts = vec![
            ngettext(
                "{count} copied from the roster with their configured hours.",
                "{count} copied from the roster with their configured hours.",
                u32::try_from(result.added).unwrap_or(u32::MAX),
            )
            .replace("{count}", &result.added.to_string()),
        ];
        if !result.duplicates.is_empty() {
            parts.push(
                gettext("Already in this meeting: {names}.")
                    .replace("{names}", &result.duplicates.join(", ")),
            );
        }
        if !result.invalid.is_empty() {
            parts.push(
                gettext("Skipped invalid roster records: {names}.")
                    .replace("{names}", &result.invalid.join(", ")),
            );
        }
        set_status(&self.status, &parts.join(" "), !result.invalid.is_empty());
    }

    fn schedule(&self) {
        let now = (self.clock)();
        let target = self.session.borrow_mut().schedule_target(now);
        self.render();
        let meeting = match target {
            Ok(meeting) => meeting,
            Err(error) => {
                set_status(&self.status, &error, true);
                return;
            }
        };
        let (Some(parent), Some(dialog)) = (self.parent.upgrade(), self.dialog.upgrade()) else {
            return;
        };
        let (reference, reference_name, members) = {
            let session = self.session.borrow();
            (
                session.reference().clone(),
                session.reference_name().to_owned(),
                session.members().cloned().collect::<Vec<_>>(),
            )
        };
        let selected_start = meeting.start;
        let clock = self.clock.clone();
        let weak = self.weak();
        let guard = move || {
            let now = clock();
            if let Some(controller) = weak.upgrade() {
                let target = controller.session.borrow_mut().schedule_target(now);
                controller.render();
                match target {
                    Ok(fresh) if fresh.start == selected_start => Ok(()),
                    Ok(_) => Err(gettext(
                        "The selected start changed. Reopen the draft from Quick Meeting.",
                    )),
                    Err(error) => Err(error),
                }
            } else if selected_start < now {
                Err(gettext(
                    "This start time has passed. Choose a new start in Quick Meeting.",
                ))
            } else {
                Ok(())
            }
        };
        let guest_snapshot = members.clone();
        let weak_guests = self.weak();
        let guest_guard = move || {
            let controller = weak_guests.upgrade().ok_or_else(|| {
                gettext("Participants could not be verified. Reopen the draft from Quick Meeting.")
            })?;
            controller
                .session
                .borrow()
                .validate_guest_snapshot(&guest_snapshot)
        };
        match crate::calendar::show_guarded_on(
            &parent,
            &dialog,
            &meeting,
            &reference,
            &reference_name,
            members.iter(),
            guard,
            guest_guard,
        ) {
            Some(calendar) => apply_slate(&calendar, self.slate),
            None => set_status(
                &self.status,
                &gettext("There is nobody to invite yet."),
                true,
            ),
        }
    }

    fn confirm_discard(&self) {
        let Some(dialog) = self.dialog.upgrade() else {
            return;
        };
        let count = self.session.borrow().participants().len();
        let body = if count == 0 {
            gettext("Nothing here is saved. Closing discards your changes to this quick meeting.")
        } else {
            ngettext(
                "This quick meeting has {count} participant. Nothing here is saved, so closing discards your changes and any chosen time.",
                "This quick meeting has {count} participants. Nothing here is saved, so closing discards your changes and any chosen time.",
                u32::try_from(count).unwrap_or(u32::MAX),
            ).replace("{count}", &count.to_string())
        };
        let alert = adw::AlertDialog::new(Some(&gettext("Discard quick meeting?")), Some(&body));
        alert.add_response("keep", &gettext("Keep editing"));
        alert.add_response("discard", &gettext("Discard"));
        alert.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        alert.set_default_response(Some("keep"));
        alert.set_close_response("keep");
        apply_slate(&alert, self.slate);
        let weak = self.weak();
        alert.connect_response(Some("discard"), move |_, _| {
            let Some(controller) = weak.upgrade() else {
                return;
            };
            controller.session.borrow_mut().clear();
            if let Some(dialog) = controller.dialog.upgrade() {
                dialog.set_can_close(true);
                dialog.force_close();
            }
        });
        alert.present(Some(&dialog));
    }

    fn teardown(&self) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.remove();
        }
        self.session.borrow_mut().clear();
        self.roster.borrow_mut().clear();
        self.updating.set(true);
        self.name.set_text("");
        self.email.set_text("");
        self.participant_list.remove_all();
        self.people_list.remove_all();
        self.updating.set(false);
    }

    fn open_roster_chooser(&self) {
        let Some(quick) = self.dialog.upgrade() else {
            return;
        };
        let roster = self.roster.borrow().clone();
        let already: BTreeSet<String> = {
            let session = self.session.borrow();
            roster
                .iter()
                .filter(|member| session.contains_roster(&member.id))
                .map(|member| member.id.clone())
                .collect()
        };
        let chosen: Rc<RefCell<BTreeSet<String>>> = Rc::default();

        let search = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search names, squads, cities, or zones"))
            .hexpand(true)
            .build();
        search.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Filter roster by name, squad, city, or time zone",
        ))]);
        let explanation = wrapping_label(&gettext(
            "Copies keep each teammate's configured working and stretch hours. They are added only to this quick meeting; your saved roster and its planner selection are not changed.",
        ));
        explanation.add_css_class("dim-label");
        let count = wrapping_label(&gettext("No teammates chosen."));
        count.add_css_class("dim-label");
        let empty = wrapping_label("");
        empty.add_css_class("dim-label");
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);

        let add = gtk::Button::with_label(&gettext("Add selected"));
        add.add_css_class("suggested-action");
        add.set_sensitive(false);
        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let header = adw::HeaderBar::new();
        header.set_show_end_title_buttons(false);
        header.set_show_start_title_buttons(false);
        header.pack_start(&cancel);
        header.pack_end(&add);

        let mut rows = Vec::with_capacity(roster.len());
        for member in &roster {
            let row = adw::ActionRow::new();
            row.set_use_markup(false);
            row.set_title(&member.name);
            let check = gtk::CheckButton::new();
            check.set_valign(gtk::Align::Center);
            if already.contains(&member.id) {
                row.set_subtitle(
                    &gettext("Already in this quick meeting · {subtitle}")
                        .replace("{subtitle}", &roster_subtitle(member)),
                );
                check.set_active(true);
                check.set_sensitive(false);
                row.set_sensitive(false);
            } else {
                row.set_subtitle(&roster_subtitle(member));
                row.set_activatable_widget(Some(&check));
            }
            check.update_property(&[gtk::accessible::Property::Label(
                &gettext("Add {name} to this quick meeting").replace("{name}", &member.name),
            )]);
            row.add_prefix(&check);
            list.append(&row);
            let id = member.id.clone();
            check.connect_toggled(glib::clone!(
                #[strong]
                chosen,
                #[weak]
                count,
                #[weak]
                add,
                move |check| {
                    if !check.is_sensitive() {
                        return;
                    }
                    let total = {
                        let mut chosen = chosen.borrow_mut();
                        if check.is_active() {
                            chosen.insert(id.clone());
                        } else {
                            chosen.remove(&id);
                        }
                        chosen.len()
                    };
                    count.set_text(&if total == 0 {
                        gettext("No teammates chosen.")
                    } else {
                        ngettext(
                            "{count} teammate chosen.",
                            "{count} teammates chosen.",
                            u32::try_from(total).unwrap_or(u32::MAX),
                        )
                        .replace("{count}", &total.to_string())
                    });
                    add.set_sensitive(total > 0);
                }
            ));
            rows.push((row, member.clone()));
        }
        if roster.is_empty() {
            empty.set_text(&gettext(
                "Your roster is empty. Add people by name in Quick Meeting instead.",
            ));
            search.set_sensitive(false);
        }
        list.set_visible(!roster.is_empty());
        empty.set_visible(roster.is_empty());

        let rows = Rc::new(rows);
        search.connect_search_changed(glib::clone!(
            #[strong]
            rows,
            #[weak]
            empty,
            #[weak]
            list,
            move |search| {
                let query = search.text();
                let mut visible = 0;
                for (row, member) in rows.iter() {
                    let shown = roster_matches(member, &query);
                    row.set_visible(shown);
                    visible += usize::from(shown);
                }
                list.set_visible(visible > 0);
                empty.set_visible(visible == 0);
                if visible == 0 {
                    empty.set_text(&gettext(
                        "No teammates match this search. Chosen teammates stay chosen.",
                    ));
                }
            }
        ));

        let body = vertical_box(12);
        margins(&body, 16);
        body.append(&search);
        body.append(&explanation);
        body.append(&count);
        body.append(&empty);
        body.append(&list);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&body)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scroll));
        let chooser = adw::Dialog::builder()
            .title(gettext("Add from roster"))
            .content_width(560)
            .content_height(600)
            .width_request(320)
            .height_request(360)
            .child(&toolbar)
            .build();
        apply_slate(&chooser, self.slate);

        cancel.connect_clicked(glib::clone!(
            #[weak]
            chooser,
            move |_| {
                chooser.close();
            }
        ));
        let weak = self.weak();
        add.connect_clicked(glib::clone!(
            #[weak]
            chooser,
            #[strong]
            chosen,
            move |_| {
                let ids = std::mem::take(&mut *chosen.borrow_mut());
                chooser.close();
                if let Some(controller) = weak.upgrade() {
                    controller.add_roster(&ids);
                }
            }
        ));
        chooser.connect_closed(glib::clone!(
            #[strong]
            chosen,
            #[strong]
            rows,
            move |_| {
                chosen.borrow_mut().clear();
                let _ = &rows;
            }
        ));
        chooser.set_focus(Some(&search));
        chooser.present(Some(&quick));
    }
}

fn weak_handler<W: 'static>(
    weak: &Weak<Controller>,
    handler: impl Fn(&Controller, &W) + 'static,
) -> impl Fn(&W) + 'static {
    let weak = weak.clone();
    move |widget| {
        if let Some(controller) = weak.upgrade() {
            handler(&controller, widget);
        }
    }
}

fn horizontal_above(dialog: &adw::Dialog, width: f64, containers: &[&gtk::Box]) {
    let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MinWidth,
        width,
        adw::LengthUnit::Sp,
    ));
    for container in containers {
        breakpoint.add_setter(
            *container,
            "orientation",
            Some(&gtk::Orientation::Horizontal.to_value()),
        );
    }
    dialog.add_breakpoint(breakpoint);
}

pub fn show(
    parent: &adw::ApplicationWindow,
    roster: &[Member],
    reference_name: &str,
    slate: bool,
) -> adw::Dialog {
    let dialog = build(
        parent,
        roster,
        reference_name,
        slate,
        Rc::new(Timestamp::now),
    )
    .0;
    dialog.present(Some(parent));
    dialog
}

#[cfg(test)]
pub(crate) fn show_at(
    parent: &adw::ApplicationWindow,
    roster: &[Member],
    reference_name: &str,
    slate: bool,
    now: Timestamp,
) -> adw::Dialog {
    let dialog = build(parent, roster, reference_name, slate, Rc::new(move || now)).0;
    dialog.present(Some(parent));
    dialog
}

fn build(
    parent: &adw::ApplicationWindow,
    roster: &[Member],
    reference_name: &str,
    slate: bool,
    clock: Clock,
) -> (adw::Dialog, Weak<Controller>) {
    let reference_name = normalize_zone_name(reference_name);
    let (session, reference_name) = match Session::new(reference_name, roster) {
        Ok(session) => (session, reference_name.to_owned()),
        Err(_) => (
            Session::new("UTC", roster).expect("UTC is always available"),
            "UTC".to_owned(),
        ),
    };
    let zones = crate::state::zone_list_with(&reference_name);
    let zone_refs: Vec<&str> = zones.iter().map(String::as_str).collect();
    let reference_index = zones
        .iter()
        .position(|zone| zone == &reference_name)
        .unwrap_or(0) as u32;

    let heatmap_title = gtk::Label::new(Some(&gettext("4-hour availability")));
    heatmap_title.set_xalign(0.0);
    heatmap_title.add_css_class("heading");
    let viewport_range_label = gtk::Label::new(Some(""));
    viewport_range_label.set_xalign(0.0);
    viewport_range_label.add_css_class("caption");
    viewport_range_label.add_css_class("dim-label");
    viewport_range_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let heatmap_titles = vertical_box(2);
    heatmap_titles.set_hexpand(true);
    heatmap_titles.append(&heatmap_title);
    heatmap_titles.append(&viewport_range_label);

    let pan_prev = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text(gettext("Previous 4 hours"))
        .valign(gtk::Align::Center)
        .build();
    pan_prev.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Show earlier 4 hours",
    ))]);
    let pan_next = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text(gettext("Next 4 hours"))
        .valign(gtk::Align::Center)
        .build();
    pan_next.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Show later 4 hours",
    ))]);
    let pan_group = horizontal_box(0);
    pan_group.add_css_class("linked");
    pan_group.append(&pan_prev);
    pan_group.append(&pan_next);

    let heatmap_header = horizontal_box(8);
    heatmap_header.append(&heatmap_titles);
    heatmap_header.append(&pan_group);

    let slots_box = horizontal_box(0);
    slots_box.set_homogeneous(true);
    slots_box.set_hexpand(true);
    let mut slots = Vec::with_capacity(VIEWPORT_SLOTS);
    for _ in 0..VIEWPORT_SLOTS {
        let slot = SlotWidget::new(slate);
        slots_box.append(&slot.button);
        slots.push(slot);
    }

    let empty_prompt = gtk::Button::with_label(&gettext("Add a participant to see availability"));
    empty_prompt.add_css_class("pill");
    empty_prompt.add_css_class("qm-empty-prompt");
    empty_prompt.set_halign(gtk::Align::Center);
    empty_prompt.set_valign(gtk::Align::Center);
    empty_prompt.set_tooltip_text(Some(&gettext("Focus the Name entry to add a participant")));

    let heatmap_overlay = gtk::Overlay::new();
    heatmap_overlay.set_hexpand(true);
    heatmap_overlay.set_child(Some(&slots_box));
    heatmap_overlay.add_overlay(&empty_prompt);

    let legend = horizontal_box(12);
    for (swatch, text) in [
        ("swatch-core", gettext("Working")),
        ("swatch-stretch", gettext("Stretch")),
        ("swatch-off", gettext("Off-Hours")),
    ] {
        let item = legend_item(swatch, &text);
        let label = item.last_child().and_downcast::<gtk::Label>().unwrap();
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        legend.append(&item);
    }
    let horizon_note = wrapping_label(&gettext("Next 24h · Session only"));
    horizon_note.add_css_class("caption");
    horizon_note.add_css_class("dim-label");
    horizon_note.set_hexpand(true);
    horizon_note.set_halign(gtk::Align::End);
    horizon_note.set_xalign(1.0);
    legend.append(&horizon_note);

    let heatmap_card = vertical_box(8);
    heatmap_card.add_css_class("card");
    heatmap_card.add_css_class("planner-card");
    heatmap_card.append(&heatmap_header);
    heatmap_card.append(&heatmap_overlay);
    heatmap_card.append(&legend);

    let date_model = gtk::StringList::new(&[&gettext("No eligible dates")]);
    let date_dropdown = gtk::DropDown::builder()
        .model(&date_model)
        .hexpand(true)
        .build();
    compact_dropdown(&date_dropdown);

    let reference_dropdown = gtk::DropDown::builder()
        .model(&gtk::StringList::new(&zone_refs))
        .expression(string_expression())
        .enable_search(true)
        .selected(reference_index)
        .hexpand(true)
        .build();
    compact_dropdown(&reference_dropdown);

    let duration_labels: Vec<String> = DURATIONS
        .iter()
        .map(|minutes| {
            ngettext("{minutes} minute", "{minutes} minutes", u32::from(*minutes))
                .replace("{minutes}", &minutes.to_string())
        })
        .collect();
    let duration_refs: Vec<&str> = duration_labels.iter().map(String::as_str).collect();
    let duration_dropdown = gtk::DropDown::builder()
        .model(&gtk::StringList::new(&duration_refs))
        .selected(
            DURATIONS
                .iter()
                .position(|minutes| *minutes == DEFAULT_DURATION)
                .unwrap_or(0) as u32,
        )
        .hexpand(true)
        .build();
    compact_dropdown(&duration_dropdown);

    let start_model = gtk::StringList::new(&[&gettext("Choose a start time")]);
    let start_dropdown = gtk::DropDown::builder()
        .model(&start_model)
        .expression(string_expression())
        .hexpand(true)
        .build();
    compact_dropdown(&start_dropdown);

    let controls_row1 = vertical_box(12);
    controls_row1.set_homogeneous(true);
    controls_row1.append(&control_box(&gettext("Meeting date"), &date_dropdown));
    controls_row1.append(&control_box(
        &gettext("Reference time zone"),
        &reference_dropdown,
    ));

    let controls_row2 = vertical_box(12);
    controls_row2.set_homogeneous(true);
    controls_row2.append(&control_box(&gettext("Duration"), &duration_dropdown));
    controls_row2.append(&control_box(&gettext("Start time"), &start_dropdown));

    let controls_card = vertical_box(10);
    controls_card.add_css_class("card");
    controls_card.add_css_class("planner-card");
    controls_card.append(&controls_row1);
    controls_card.append(&controls_row2);

    let add_heading = gtk::Label::new(Some(&gettext("Add a person")));
    add_heading.set_xalign(0.0);
    add_heading.add_css_class("heading");
    let add_hint = wrapping_label(&gettext(
        "Temporary: Working 09:00–17:00 · Stretch 07:00–19:00",
    ));
    add_hint.add_css_class("caption");
    add_hint.add_css_class("dim-label");

    let name = adw::EntryRow::builder()
        .use_markup(false)
        .title(gettext("Name (required)"))
        .build();
    let email = adw::EntryRow::builder()
        .use_markup(false)
        .title(gettext("Email (optional)"))
        .input_purpose(gtk::InputPurpose::Email)
        .build();
    let person_zone = adw::ComboRow::builder()
        .use_markup(false)
        .title(gettext("Time zone"))
        .model(&gtk::StringList::new(&zone_refs))
        .expression(string_expression())
        .enable_search(true)
        .selected(reference_index)
        .build();
    let add_list = gtk::ListBox::new();
    add_list.add_css_class("boxed-list");
    add_list.set_selection_mode(gtk::SelectionMode::None);
    add_list.append(&name);
    add_list.append(&email);
    add_list.append(&person_zone);

    let from_roster = gtk::Button::with_label(&gettext("Add from roster…"));
    from_roster.set_tooltip_text(Some(&gettext(
        "Copy teammates into this quick meeting with their configured hours",
    )));
    let add_person = gtk::Button::with_label(&gettext("Add person"));
    add_person.add_css_class("pill");
    for button in [&from_roster, &add_person] {
        let label = button.child().and_downcast::<gtk::Label>().unwrap();
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_justify(gtk::Justification::Center);
    }
    let add_actions = vertical_box(8);
    add_actions.set_halign(gtk::Align::End);
    add_actions.append(&from_roster);
    add_actions.append(&add_person);

    let add_error = wrapping_label("");
    add_error.add_css_class("error");
    add_error.set_visible(false);

    let add_col = vertical_box(8);
    add_col.append(&add_heading);
    add_col.append(&add_hint);
    add_col.append(&add_list);
    add_col.append(&add_actions);
    add_col.append(&add_error);

    let participants_heading = gtk::Label::new(Some(
        &ngettext("Participants ({count})", "Participants ({count})", 0).replace("{count}", "0"),
    ));
    participants_heading.set_xalign(0.0);
    participants_heading.add_css_class("heading");
    let participant_list = gtk::ListBox::new();
    participant_list.add_css_class("boxed-list");
    participant_list.set_selection_mode(gtk::SelectionMode::None);
    participant_list.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
        participants_heading.upcast_ref(),
    ])]);
    let participant_scroll = gtk::ScrolledWindow::builder()
        .child(&participant_list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .min_content_height(150)
        .max_content_height(240)
        .propagate_natural_height(true)
        .vexpand(true)
        .build();

    let include_self = gtk::CheckButton::with_label(&gettext("Include me in this meeting"));
    include_self.set_halign(gtk::Align::Start);
    include_self.set_tooltip_text(Some(&gettext(
        "When unchecked, your availability and email are excluded from this meeting.",
    )));
    include_self.set_visible(false);

    let list_col = vertical_box(8);
    list_col.append(&participants_heading);
    list_col.append(&include_self);
    list_col.append(&participant_scroll);

    let participants_row = vertical_box(14);
    participants_row.set_homogeneous(true);
    participants_row.append(&add_col);
    participants_row.append(&list_col);

    let choice_label = wrapping_label("");
    choice_label.add_css_class("heading");
    let fairness_label = wrapping_label("");
    fairness_label.add_css_class("dim-label");
    let people_list = gtk::ListBox::new();
    people_list.add_css_class("boxed-list");
    people_list.set_selection_mode(gtk::SelectionMode::None);
    people_list.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Local time, tier, and weekend status for each participant",
    ))]);

    let status = wrapping_label("");
    status.set_visible(false);

    let body = vertical_box(14);
    margins(&body, 16);
    body.append(&heatmap_card);
    body.append(&controls_card);
    body.append(&participants_row);
    body.append(&choice_label);
    body.append(&fairness_label);
    body.append(&people_list);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&body)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();

    let schedule = gtk::Button::with_label(&gettext("Open in Calendar…"));
    schedule.add_css_class("suggested-action");
    schedule.set_tooltip_text(Some(&gettext(
        "Rechecks the chosen start, then opens a calendar draft",
    )));
    schedule.set_sensitive(false);
    let footer = horizontal_box(12);
    margins(&footer, 12);
    status.set_hexpand(true);
    footer.append(&status);
    footer.append(&schedule);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&scroll));
    toolbar.add_bottom_bar(&footer);
    let dialog = adw::Dialog::builder()
        .title(gettext("Quick Meeting"))
        .content_width(640)
        .content_height(780)
        .width_request(320)
        .height_request(400)
        .child(&toolbar)
        .build();
    apply_slate(&dialog, slate);

    horizontal_above(
        &dialog,
        NARROW_WIDTH,
        &[&controls_row1, &controls_row2, &add_actions],
    );
    horizontal_above(
        &dialog,
        PARTICIPANTS_NARROW_WIDTH,
        &[
            &controls_row1,
            &controls_row2,
            &add_actions,
            &participants_row,
        ],
    );

    let controller = Rc::new_cyclic(|this| Controller {
        this: this.clone(),
        parent: parent.downgrade(),
        dialog: dialog.downgrade(),
        roster: RefCell::new(roster.to_vec()),
        session: RefCell::new(session),
        clock,
        slate,
        updating: Cell::new(false),
        restore_slot_focus: Cell::new(None),
        last_choice: Cell::new(None),
        last_dates: RefCell::new(Vec::new()),
        last_date_labels: RefCell::new(Vec::new()),
        last_labels: RefCell::new(Vec::new()),
        last_participants: RefCell::new(Vec::new()),
        last_people: RefCell::new(Vec::new()),
        timer: RefCell::new(None),
        zones,
        viewport_range_label,
        pan_prev: pan_prev.clone(),
        pan_next: pan_next.clone(),
        slots,
        empty_prompt: empty_prompt.clone(),
        date_dropdown: date_dropdown.clone(),
        date_model,
        start_dropdown: start_dropdown.clone(),
        start_model,
        name: name.clone(),
        email: email.clone(),
        person_zone,
        add_error,
        participants_heading,
        include_self: include_self.clone(),
        participant_list,
        choice_label,
        fairness_label,
        people_list,
        status,
        schedule: schedule.clone(),
    });
    let weak = Rc::downgrade(&controller);
    include_self.connect_toggled(weak_handler(
        &weak,
        |controller, check: &gtk::CheckButton| {
            if controller.updating.get() {
                return;
            }
            controller
                .session
                .borrow_mut()
                .set_include_self(check.is_active());
            controller.recompute();
            let message = if check.is_active() {
                gettext("You are included in this meeting.")
            } else {
                gettext("You are excluded from this meeting.")
            };
            set_status(&controller.status, &message, false);
        },
    ));

    pan_prev.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.pan(false)
    }));
    pan_next.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.pan(true)
    }));
    empty_prompt.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.name.grab_focus();
    }));

    let key_controller = gtk::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    key_controller.connect_key_pressed({
        let weak = weak.clone();
        move |_, key, _, modifiers| {
            let blocked = gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK
                | gdk::ModifierType::META_MASK;
            if modifiers.intersects(blocked) {
                return glib::Propagation::Proceed;
            }
            match weak.upgrade() {
                Some(controller) => controller.handle_slot_key(key),
                None => glib::Propagation::Proceed,
            }
        }
    });
    slots_box.add_controller(key_controller);

    for (index, slot) in controller.slots.iter().enumerate() {
        slot.button.connect_clicked({
            let weak = weak.clone();
            move |_| {
                if let Some(controller) = weak.upgrade()
                    && let Some(start) = controller.slots[index].start.get()
                {
                    controller.select_slot(start);
                }
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter({
            let weak = weak.clone();
            move |_| {
                if let Some(controller) = weak.upgrade()
                    && let Some(start) = controller.slots[index].start.get()
                {
                    controller.session.borrow_mut().set_focused(start);
                }
            }
        });
        slot.button.add_controller(focus);
    }

    dialog.connect_focus_widget_notify(weak_handler(&weak, |controller, dialog: &adw::Dialog| {
        if let Some(focused) = dialog.focus() {
            let start = controller
                .slots
                .iter()
                .find(|slot| slot.button.upcast_ref::<gtk::Widget>() == &focused)
                .and_then(|slot| slot.start.get());
            controller.restore_slot_focus.set(start);
            return;
        }
        let Some(start) = controller.restore_slot_focus.get() else {
            return;
        };
        let weak = controller.this.clone();
        glib::idle_add_local_once(move || {
            if let Some(controller) = weak.upgrade()
                && controller
                    .dialog
                    .upgrade()
                    .is_some_and(|dialog| dialog.focus().is_none())
            {
                controller.focus_visible_slot(start);
            }
        });
    }));

    name.connect_entry_activated(weak_handler(&weak, |controller, _: &adw::EntryRow| {
        controller.add_manual()
    }));
    email.connect_entry_activated(weak_handler(&weak, |controller, _: &adw::EntryRow| {
        controller.add_manual()
    }));
    add_person.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.add_manual()
    }));
    from_roster.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.open_roster_chooser()
    }));
    schedule.connect_clicked(weak_handler(&weak, |controller, _: &gtk::Button| {
        controller.schedule()
    }));

    date_dropdown.connect_selected_notify(weak_handler(
        &weak,
        |controller, dropdown: &gtk::DropDown| {
            if controller.updating.get() {
                return;
            }
            let date = controller
                .last_dates
                .borrow()
                .get(dropdown.selected() as usize)
                .copied();
            if let Some(date) = date
                && controller.session.borrow_mut().set_date(date)
            {
                controller.render();
                controller.announce_viewport();
            }
        },
    ));
    reference_dropdown.connect_selected_notify(weak_handler(
        &weak,
        |controller, dropdown: &gtk::DropDown| {
            if controller.updating.get() {
                return;
            }
            let Some(name) = controller.zones.get(dropdown.selected() as usize).cloned() else {
                return;
            };
            let result = controller.session.borrow_mut().set_reference(&name);
            match result {
                Ok(()) => controller.recompute(),
                Err(error) => set_status(&controller.status, &error, true),
            }
        },
    ));
    duration_dropdown.connect_selected_notify(weak_handler(
        &weak,
        |controller, dropdown: &gtk::DropDown| {
            if controller.updating.get() {
                return;
            }
            let Some(&minutes) = DURATIONS.get(dropdown.selected() as usize) else {
                return;
            };
            let result = controller.session.borrow_mut().set_duration(minutes);
            match result {
                Ok(()) => controller.recompute(),
                Err(error) => set_status(&controller.status, &error, true),
            }
        },
    ));
    start_dropdown.connect_selected_notify(weak_handler(
        &weak,
        |controller, dropdown: &gtk::DropDown| {
            if controller.updating.get() {
                return;
            }
            let index = dropdown.selected();
            let start = {
                let session = controller.session.borrow();
                let filtered = session.starts_for_selected_date();
                index
                    .checked_sub(1)
                    .and_then(|idx| filtered.get(idx as usize))
                    .map(|meeting| meeting.start)
            };
            let label = {
                let mut session = controller.session.borrow_mut();
                session.select(start);
                session
                    .selected_index()
                    .and_then(|idx| session.starts().get(idx))
                    .map(|m| slot_accessible_label(m, session.reference(), true))
            };
            controller.render();
            if let Some(label) = label {
                controller
                    .choice_label
                    .announce(&label, gtk::AccessibleAnnouncementPriority::Medium);
            }
        },
    ));

    dialog.connect_close_attempt(weak_handler(&weak, |controller, _: &adw::Dialog| {
        controller.confirm_discard()
    }));
    let keeper = RefCell::new(Some(controller.clone()));
    dialog.connect_closed(move |_| {
        let controller = keeper.borrow_mut().take();
        if let Some(controller) = controller {
            controller.teardown();
        }
    });

    let timer = glib::timeout_add_seconds_local(REFRESH_SECONDS, {
        let weak = weak.clone();
        move || match weak.upgrade() {
            Some(controller) => {
                controller.recompute();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        }
    });
    *controller.timer.borrow_mut() = Some(timer);
    controller.recompute();
    dialog.set_focus(Some(&name));
    (dialog, weak)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation_preserves_values_and_supports_reordering() {
        assert_eq!(
            interpolate(
                "{second} / {first} / {second}",
                &[("first", "{second}"), ("second", "value")]
            ),
            "value / {second} / value"
        );
        assert_eq!(
            interpolate("{unknown} {unfinished", &[]),
            "{unknown} {unfinished"
        );
    }

    fn member(id: &str, name: &str, tz: &str) -> Member {
        Member {
            id: id.into(),
            name: name.into(),
            squad: "Design".into(),
            city: "_".into(),
            tz: tz.into(),
            email: Some(format!("{id}@example.com")),
            hours: Hours {
                core_start: "10:00".into(),
                core_end: "16:00".into(),
                stretch_start: "08:00".into(),
                stretch_end: "20:00".into(),
            },
            is_self: false,
        }
    }

    #[test]
    fn missing_city_detection_does_not_treat_a_real_label_as_missing() {
        let mut teammate = member("id", "Name", "UTC");
        for missing in ["", "_", " None "] {
            teammate.city = missing.into();
            assert!(city_is_missing(&teammate));
        }
        teammate.city = "Not shared".into();
        assert!(!city_is_missing(&teammate));
        assert_eq!(city_label(&teammate), "Not shared");
    }

    fn self_member(id: &str, name: &str, tz: &str) -> Member {
        let mut m = member(id, name, tz);
        m.is_self = true;
        m
    }

    fn roster() -> Vec<Member> {
        vec![
            member("quick-1", "Alice", "America/New_York"),
            member("bob", "Bob", "Europe/Berlin"),
        ]
    }

    fn ids(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn now() -> Timestamp {
        "2026-03-04T12:07:00Z".parse().unwrap()
    }

    #[test]
    fn manual_people_need_a_name_and_a_valid_optional_email() {
        let roster = roster();
        let mut session = Session::new("Europe/London", &roster).unwrap();
        assert!(session.add_manual("   ", "", "Europe/London").is_err());
        for email in ["not-an-email", "da\u{0}na@example.com"] {
            assert_eq!(
                session
                    .add_manual("Dana", email, "Europe/London")
                    .unwrap_err(),
                "Enter a valid email address, or leave email empty."
            );
        }
        assert!(session.add_manual("Dana", "", "Mars/Base").is_err());
        assert!(session.participants().is_empty());
        assert!(!session.has_unsaved());
        let first = session.add_manual(" Dana ", "", "Asia/Tokyo").unwrap();
        assert!(session.has_unsaved());
        let second = session
            .add_manual("Eve", "eve@example.com", "Asia/Tokyo")
            .unwrap();
        assert_ne!(first, second);
        assert!(
            roster
                .iter()
                .all(|member| member.id != first && member.id != second)
        );
        let dana = &session.participants()[0];
        assert_eq!(dana.member.name, "Dana");
        assert_eq!(dana.member.email, None);
        assert_eq!(dana.member.hours, quick_hours());
        assert_eq!(dana.origin, Origin::Manual);
        assert_eq!(
            session.participants()[1].member.email.as_deref(),
            Some("eve@example.com")
        );
        assert!(!participant_subtitle(&session.participants()[1]).contains('@'));
    }

    #[test]
    fn self_member_is_auto_added_cleanly_and_never_displays_email() {
        let mut roster = roster();
        roster.push(self_member("me", "Samir", "Europe/London"));
        let original = roster.clone();

        let mut session = Session::new("Europe/London", &roster).unwrap();
        assert_eq!(session.self_name(), Some("Samir"));
        assert_eq!(session.participants().len(), 1);
        assert_eq!(session.participants()[0].member.name, "Samir");
        assert_eq!(
            session.participants()[0].member.email.as_deref(),
            Some("me@example.com")
        );
        assert_eq!(session.participants()[0].member.hours, roster[2].hours);
        assert!(session.contains_roster("me"));
        assert!(!participant_subtitle(&session.participants()[0]).contains('@'));
        assert!(participant_subtitle(&session.participants()[0]).contains("Self"));
        assert!(!session.has_unsaved());

        let dup = session.add_from_roster(&roster, &ids(&["me"]));
        assert_eq!(dup.added, 0);
        assert_eq!(dup.duplicates, vec!["Samir".to_owned()]);
        assert!(!session.has_unsaved());

        session.recompute(now());
        assert!(!session.starts().is_empty());
        assert!(!session.has_unsaved());

        let self_session_id = session.participants()[0].member.id.clone();
        assert!(session.remove(&self_session_id));
        assert!(session.participants().is_empty());
        assert!(session.has_unsaved());
        assert_eq!(roster, original);
    }

    #[test]
    fn excluding_self_preserves_eligible_start_and_only_scores_included_guests() {
        let roster = [self_member("me", "Samir", "Europe/London")];
        let mut session = Session::new("Europe/London", &roster).unwrap();
        session.recompute(now());
        let start = session.starts()[0].start;
        assert!(session.select(Some(start)));
        let snapshot: Vec<_> = session.members().cloned().collect();
        assert!(session.validate_guest_snapshot(&snapshot).is_ok());

        session.set_include_self(false);
        assert!(session.validate_guest_snapshot(&snapshot).is_err());
        assert!(session.has_unsaved());
        assert!(matches!(session.choice(), Choice::NoParticipants));
        assert!(session.schedule_target(now()).is_err());
        assert!(session.starts().is_empty());
        assert!(session.contains_roster("me"));
        assert_eq!(session.participants().len(), 1);

        let guest = session
            .add_manual("Dana", "dana@example.com", "UTC")
            .unwrap();
        let meeting = session.schedule_target(now()).unwrap();
        assert_eq!(meeting.start, start);
        assert_eq!(meeting.squads[0].members.len(), 1);
        assert_eq!(meeting.squads[0].members[0].name, "Dana");
        assert_eq!(
            session.members().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [&guest]
        );

        session.set_include_self(true);
        assert_eq!(session.schedule_target(now()).unwrap().start, start);
        assert_eq!(session.members().count(), 2);
        assert!(roster[0].is_self);
    }

    #[test]
    fn excluded_self_selection_expires_and_readding_self_includes_them() {
        let roster = [self_member("me", "Samir", "UTC")];
        let mut session = Session::new("UTC", &roster).unwrap();
        session.recompute(now());
        let start = session.starts()[0].start;
        assert!(session.select(Some(start)));
        let id = session.participants()[0].member.id.clone();
        session.set_include_self(false);
        session.recompute(now());
        session.set_include_self(true);
        session.recompute(start.checked_add(SignedDuration::from_secs(1)).unwrap());
        assert!(matches!(session.choice(), Choice::Expired(expired) if expired == start));
        session.set_include_self(false);
        assert!(session.remove(&id));
        assert_eq!(session.add_from_roster(&roster, &ids(&["me"])).added, 1);
        assert_eq!(session.members().count(), 1);
    }

    #[test]
    fn invalid_self_member_is_not_auto_added() {
        let mut bad = self_member("bad", "Broken", "Not/AZone");
        bad.email = Some("bad@example.com".into());
        let session = Session::new("Europe/London", &[bad]).unwrap();
        assert!(session.participants().is_empty());
        assert!(session.self_name().is_none());
        assert!(!session.has_unsaved());
    }

    #[test]
    fn roster_copies_keep_hours_guard_duplicates_and_leave_roster_untouched() {
        let roster = roster();
        let original = roster.clone();
        let mut session = Session::new("Europe/London", &roster).unwrap();
        assert!(session.participants().is_empty());
        let result = session.add_from_roster(&roster, &ids(&["quick-1", "missing"]));
        assert_eq!(result.added, 1);
        let result = session.add_from_roster(&roster, &ids(&["quick-1", "bob"]));
        assert_eq!(result.added, 1);
        assert_eq!(result.duplicates, vec!["Alice".to_owned()]);
        assert_eq!(roster, original);
        let copies = session.participants();
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[0].member.hours, roster[0].hours);
        assert_eq!(copies[0].origin, Origin::Roster("quick-1".into()));
        let unique: BTreeSet<&str> = copies.iter().map(|copy| copy.member.id.as_str()).collect();
        assert_eq!(unique.len(), 2);
        assert!(!unique.contains("quick-1"));
        let id = copies[0].member.id.clone();
        assert!(session.remove(&id));
        assert!(!session.contains_roster("quick-1"));
        assert_eq!(
            session.add_from_roster(&roster, &ids(&["quick-1"])).added,
            1
        );
    }

    #[test]
    fn durations_are_limited_and_reference_must_exist() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        assert_eq!(session.duration(), DEFAULT_DURATION);
        assert!(!session.has_unsaved());
        assert!(session.set_duration(DEFAULT_DURATION).is_ok());
        assert!(!session.has_unsaved());
        for minutes in DURATIONS {
            assert!(session.set_duration(minutes).is_ok());
        }
        assert!(session.has_unsaved());
        assert!(session.set_duration(45).is_err());
        assert_eq!(session.duration(), 90);
        assert!(session.set_reference("Nowhere/City").is_err());
        assert_eq!(session.reference_name(), "Europe/London");
        assert!(Session::new("Nowhere/City", &[]).is_err());
    }

    #[test]
    fn expiry_resets_when_deselected_or_participants_cleared_and_folds_include_offsets() {
        let fall: Timestamp = "2026-11-01T04:15:00Z".parse().unwrap();
        let mut session = Session::new("America/New_York", &[]).unwrap();
        let id = session.add_manual("Dana", "", "America/New_York").unwrap();
        session.recompute(fall);
        let first_fold: Timestamp = "2026-11-01T05:30:00Z".parse().unwrap();
        let second_fold: Timestamp = "2026-11-01T06:30:00Z".parse().unwrap();
        assert!(is_dst_fold(first_fold, session.reference()));
        assert!(is_dst_fold(second_fold, session.reference()));
        let first_meeting = session
            .starts()
            .iter()
            .find(|m| m.start == first_fold)
            .unwrap();
        let second_meeting = session
            .starts()
            .iter()
            .find(|m| m.start == second_fold)
            .unwrap();
        let first_label = start_label(first_meeting, session.reference());
        let second_label = start_label(second_meeting, session.reference());
        assert!(first_label.contains("UTC-04:00"));
        assert!(second_label.contains("UTC-05:00"));
        assert_ne!(first_label, second_label);
        assert!(
            slot_accessible_label(first_meeting, session.reference(), false).contains("UTC-04:00")
        );
        assert!(
            slot_accessible_label(second_meeting, session.reference(), true).contains("UTC-05:00")
        );

        assert!(session.select(Some(first_fold)));
        let later = first_fold
            .checked_add(SignedDuration::from_secs(60))
            .unwrap();
        session.recompute(later);
        assert!(matches!(session.choice(), Choice::Expired(ts) if ts == first_fold));
        assert!(expired_text(first_fold, session.reference()).contains("UTC-04:00"));
        assert!(session.select(None));
        assert!(matches!(session.choice(), Choice::Unselected));

        assert!(session.select(Some(second_fold)));
        assert!(session.remove(&id));
        session.recompute(later);
        assert!(matches!(session.choice(), Choice::NoParticipants));
        session.add_manual("Dana", "", "America/New_York").unwrap();
        session.recompute(later);
        assert!(matches!(session.choice(), Choice::Unselected));
    }

    #[test]
    fn empty_sessions_are_unscored_and_cannot_schedule() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session.recompute(now());
        assert!(session.starts().is_empty());
        assert!(session.eligible_dates().is_empty());
        assert!(session.viewport_slice().is_empty());
        assert!(!session.can_pan_prev());
        assert!(!session.can_pan_next());
        assert!(matches!(session.choice(), Choice::NoParticipants));
        assert!(!session.can_schedule());
        assert!(session.schedule_target(now()).is_err());
        assert!(!session.has_unsaved());
    }

    #[test]
    fn starts_are_upcoming_chronological_and_within_the_horizon() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session.add_manual("Dana", "", "Europe/London").unwrap();
        session.recompute(now());
        let starts = session.starts();
        assert!(!starts.is_empty());
        let limit = now().checked_add(HORIZON).unwrap();
        assert!(
            starts
                .iter()
                .all(|meeting| meeting.start >= now() && meeting.start < limit)
        );
        assert!(starts.windows(2).all(|pair| pair[0].start < pair[1].start));
        assert!(matches!(session.choice(), Choice::Unselected));
    }

    #[test]
    fn viewport_pans_clamps_focuses_and_stays_anchored_on_tick() {
        let roster = vec![self_member("me", "Samir", "Europe/London")];
        let mut session = Session::new("Europe/London", &roster).unwrap();
        session.recompute(now());

        assert_eq!(session.viewport_slice().len(), VIEWPORT_SLOTS);
        assert!(!session.can_pan_prev());
        assert!(session.can_pan_next());
        assert!(!session.has_unsaved());

        let first_start = session.starts()[0].start;
        let ninth_start = session.starts()[VIEWPORT_SLOTS].start;
        assert!(session.pan_next());
        assert_eq!(session.viewport_slice()[0].start, ninth_start);
        assert!(session.can_pan_prev());
        assert!(matches!(session.choice(), Choice::Unselected));
        assert!(!session.has_unsaved());

        let tick_past_first = first_start
            .checked_add(SignedDuration::from_secs(60))
            .unwrap();
        session.recompute(tick_past_first);
        assert_eq!(session.viewport_slice()[0].start, ninth_start);
        assert!(!session.has_unsaved());

        assert!(session.pan_prev());
        assert_eq!(session.viewport_start_index(), 0);
        assert!(!session.can_pan_prev());

        let end_idx = session.focus_end().unwrap();
        assert_eq!(end_idx, session.starts().len() - 1);
        assert!(!session.can_pan_next());
        assert_eq!(session.focused_index(), Some(end_idx));

        let home_idx = session.focus_home().unwrap();
        assert_eq!(home_idx, 0);
        assert_eq!(session.viewport_start_index(), 0);

        for _ in 0..VIEWPORT_SLOTS {
            session.step_focus(1);
        }
        assert_eq!(session.focused_index(), Some(VIEWPORT_SLOTS));
        assert_eq!(session.viewport_start_index(), 1);
    }

    #[test]
    fn date_filter_and_midnight_rollover_stay_coherent_without_arming_dirty() {
        let roster = vec![self_member("me", "Samir", "Europe/London")];
        let late: Timestamp = "2026-03-04T23:20:00Z".parse().unwrap();
        let mut session = Session::new("Europe/London", &roster).unwrap();
        session.recompute(late);

        let dates = session.eligible_dates();
        assert_eq!(dates.len(), 2);
        let today = dates[0];
        let tomorrow = dates[1];
        assert_eq!(session.selected_date(), Some(today));
        assert_eq!(session.starts_for_selected_date().len(), 1);
        assert!(!session.has_unsaved());

        let after_midnight: Timestamp = "2026-03-05T00:05:00Z".parse().unwrap();
        session.recompute(after_midnight);
        assert_eq!(session.selected_date(), Some(tomorrow));
        assert_eq!(session.take_date_rollover(), Some(tomorrow));
        assert!(!session.has_unsaved());

        let mut session = Session::new("Europe/London", &roster).unwrap();
        session.recompute(late);
        let today_start = session.starts_for_selected_date()[0].start;
        assert!(session.select(Some(today_start)));
        assert!(session.can_schedule());
        assert!(session.set_date(tomorrow));
        assert_eq!(session.selected_date(), Some(tomorrow));
        assert!(matches!(session.choice(), Choice::Unselected));
        assert!(!session.can_schedule());
        assert_eq!(
            session
                .reference()
                .to_datetime(session.viewport_slice()[0].start)
                .date(),
            tomorrow
        );
        assert!(session.has_unsaved());

        let tomorrow_last = session.starts_for_selected_date().last().unwrap().start;
        assert!(session.select(Some(tomorrow_last)));
        assert!(
            session
                .viewport_slice()
                .iter()
                .any(|meeting| meeting.start == tomorrow_last)
        );
    }

    #[test]
    fn reference_change_preserves_eligible_selected_instant_and_syncs_date() {
        let roster = vec![self_member("me", "Samir", "UTC")];
        let late_utc: Timestamp = "2026-03-04T23:10:00Z".parse().unwrap();
        let mut session = Session::new("UTC", &roster).unwrap();
        session.recompute(late_utc);
        let chosen: Timestamp = "2026-03-04T23:30:00Z".parse().unwrap();
        assert!(session.select(Some(chosen)));
        assert_eq!(session.selected_date(), Some(Date::constant(2026, 3, 4)));

        session.set_reference("Asia/Tokyo").unwrap();
        session.recompute(late_utc);
        assert!(matches!(session.choice(), Choice::Ready(m) if m.start == chosen));
        assert_eq!(session.selected_date(), Some(Date::constant(2026, 3, 5)));
    }

    #[test]
    fn selection_is_kept_while_eligible_and_never_silently_replaced() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session.add_manual("Dana", "", "Europe/London").unwrap();
        session.recompute(now());
        let chosen = session.starts()[2].start;
        assert!(session.select(Some(chosen)));
        assert!(!session.select(Some(now())));
        session.recompute(now().checked_add(SignedDuration::from_secs(60)).unwrap());
        assert!(matches!(session.choice(), Choice::Ready(meeting) if meeting.start == chosen));
        assert_eq!(session.schedule_target(now()).unwrap().start, chosen);
        let later = chosen.checked_add(SignedDuration::from_secs(60)).unwrap();
        assert!(session.schedule_target(later).is_err());
        assert!(matches!(session.choice(), Choice::Expired(start) if start == chosen));
        assert!(!session.can_schedule());
        session.recompute(now());
        assert!(matches!(session.choice(), Choice::Expired(_)));
        let again = session.starts()[0].start;
        assert!(session.select(Some(again)));
        assert!(session.can_schedule());
    }

    #[test]
    fn duration_changes_rescore_and_keep_the_same_start() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session.add_manual("Dana", "", "Europe/London").unwrap();
        session.recompute(now());
        let chosen = session.starts()[0].start;
        session.select(Some(chosen));
        session.set_duration(90).unwrap();
        session.recompute(now());
        let Choice::Ready(meeting) = session.choice() else {
            panic!("selection should remain");
        };
        assert_eq!(meeting.start, chosen);
        assert_eq!(
            meeting.end,
            chosen.checked_add(SignedDuration::from_mins(90)).unwrap()
        );
    }

    #[test]
    fn local_weekends_are_reported_per_person() {
        let friday: Timestamp = "2026-03-06T20:00:00Z".parse().unwrap();
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session.add_manual("Kei", "", "Asia/Tokyo").unwrap();
        session.recompute(friday);
        let meeting = &session.starts()[0];
        let person = &meeting.squads[0].members[0];
        assert!(person.weekend);
        assert!(person_text(person).contains("Local weekend"));
        assert!(meeting.totals.weekend >= 1);
    }

    #[test]
    fn clearing_discards_people_and_choice() {
        let mut session = Session::new("Europe/London", &[]).unwrap();
        session
            .add_manual("Dana", "dana@example.com", "Europe/London")
            .unwrap();
        session.recompute(now());
        let start = session.starts()[0].start;
        session.select(Some(start));
        session.clear();
        assert!(!session.has_unsaved());
        assert!(session.members().next().is_none());
        assert!(matches!(session.choice(), Choice::NoParticipants));
    }

    #[test]
    fn roster_search_matches_visible_fields_only() {
        let alice = member("alice", "Alice", "America/New_York");
        assert!(roster_matches(&alice, "new york"));
        assert!(roster_matches(&alice, "DESIGN"));
        assert!(roster_matches(&alice, ""));
        assert!(!roster_matches(&alice, "example.com"));
    }

    fn wait_until(message: &str, ready: impl Fn() -> bool) {
        let context = glib::MainContext::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready() {
            assert!(std::time::Instant::now() < deadline, "{message}");
            if !context.iteration(false) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    fn present_and_wait(dialog: &adw::Dialog, window: &adw::ApplicationWindow) {
        dialog.present(Some(window));
        wait_until("dialog did not map", || dialog.is_mapped());
        let frames = Rc::new(Cell::new(0));
        dialog.add_tick_callback({
            let frames = frames.clone();
            move |_, _| {
                frames.set(frames.get() + 1);
                if frames.get() == 2 {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            }
        });
        wait_until("dialog did not advance through a frame", || {
            frames.get() == 2
        });
    }

    fn close_and_wait(dialog: &adw::Dialog, controller: Rc<Controller>, weak: &Weak<Controller>) {
        let closed = Rc::new(Cell::new(false));
        dialog.connect_closed({
            let closed = closed.clone();
            move |_| closed.set(true)
        });
        drop(controller);
        dialog.force_close();
        wait_until("dialog did not emit closed", || closed.get());
        wait_until("controller retained after dialog closed", || {
            weak.upgrade().is_none()
        });
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn dialog_is_session_only_and_guards_expired_starts() {
        adw::init().unwrap();
        let application = adw::Application::builder()
            .application_id("io.github.samkamer.EasyTZ.QuickMeetingTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gtk::gio::Cancellable::NONE).unwrap();
        let window = adw::ApplicationWindow::new(&application);
        window.present();
        let roster = roster();
        let original = roster.clone();
        let time = Rc::new(Cell::new(now()));
        let clock: Clock = {
            let time = time.clone();
            Rc::new(move || time.get())
        };
        let (dialog, weak) = build(&window, &roster, "Europe/London", true, clock);
        present_and_wait(&dialog, &window);
        let controller = weak.upgrade().unwrap();
        assert!(dialog.has_css_class(SLATE_CLASS));
        assert!(!controller.name.uses_markup());
        assert!(!controller.email.uses_markup());
        assert!(!controller.person_zone.uses_markup());
        assert!(dialog.can_close());
        assert!(!controller.schedule.is_sensitive());
        assert!(controller.empty_prompt.is_visible());

        controller.add_manual();
        assert!(controller.add_error.is_visible());
        controller.name.set_text("<b>Dana</b> & <");
        controller.add_manual();
        let row = controller
            .participant_list
            .first_child()
            .and_downcast::<adw::ActionRow>()
            .unwrap();
        assert!(!row.uses_markup());
        assert_eq!(row.title(), "<b>Dana</b> & <");
        let mut widgets = vec![row.upcast::<gtk::Widget>()];
        let mut remove = None;
        while let Some(widget) = widgets.pop() {
            if let Some(button) = widget.downcast_ref::<gtk::Button>()
                && button.tooltip_text().as_deref() == Some("Remove <b>Dana</b> & <")
            {
                remove = Some(button.clone());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                widgets.push(widget);
            }
        }
        let markup = remove.unwrap().tooltip_markup().unwrap();
        let (_, text, _) = gtk::pango::parse_markup(&markup, '\0').unwrap();
        assert_eq!(text, "Remove <b>Dana</b> & <");
        assert!(!dialog.can_close());
        assert!(!controller.empty_prompt.is_visible());
        assert_eq!(controller.name.text(), "");
        controller.add_roster(&ids(&["bob", "bob"]));
        controller.add_roster(&ids(&["bob"]));
        assert_eq!(controller.session.borrow().participants().len(), 2);
        assert_eq!(roster, original);

        controller.start_dropdown.set_selected(1);
        assert!(controller.schedule.is_sensitive());
        assert!(!controller.fairness_label.text().is_empty());
        time.set(now().checked_add(SignedDuration::from_hours(25)).unwrap());
        controller.recompute();
        assert!(!controller.schedule.is_sensitive());
        assert!(controller.choice_label.has_css_class("error"));
        assert_eq!(controller.start_dropdown.selected(), 0);
        assert!(controller.people_list.first_child().is_none());

        controller.start_dropdown.set_selected(1);
        assert!(controller.schedule.is_sensitive());
        let expected_url_date_check =
            controller.session.borrow().starts_for_selected_date()[0].start;
        controller.schedule();
        let calendar_dialog = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<adw::ApplicationWindow>().ok())
            .filter_map(|w| w.visible_dialog())
            .find(|d| d.title().as_str() == "Schedule meeting");
        if let Some(cal) = calendar_dialog {
            assert!(cal.has_css_class(SLATE_CLASS));
            time.set(
                expected_url_date_check
                    .checked_add(SignedDuration::from_secs(60))
                    .unwrap(),
            );
            let mut open_btn = None;
            let mut stack = vec![cal.child().unwrap()];
            while let Some(widget) = stack.pop() {
                if let Some(btn) = widget.downcast_ref::<gtk::Button>()
                    && btn.label().as_deref() == Some("Open Google Calendar")
                {
                    open_btn = Some(btn.clone());
                    break;
                }
                let mut child = widget.first_child();
                while let Some(c) = child {
                    stack.push(c.clone());
                    child = c.next_sibling();
                }
            }
            if let Some(btn) = open_btn {
                btn.emit_clicked();
                assert!(!controller.schedule.is_sensitive());
                assert!(controller.choice_label.has_css_class("error"));
            }
            cal.close();
        }

        close_and_wait(&dialog, controller, &weak);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn dialog_auto_adds_self_pans_viewport_and_tracks_dirty_guard() {
        adw::init().unwrap();
        let application = adw::Application::builder()
            .application_id("io.github.samkamer.EasyTZ.QuickMeetingSelfTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gtk::gio::Cancellable::NONE).unwrap();
        let window = adw::ApplicationWindow::new(&application);
        window.present();

        let mut roster = roster();
        roster.push(self_member("me", "Samir", "Europe/London"));
        let late: Timestamp = "2026-03-04T23:20:00Z".parse().unwrap();
        let time = Rc::new(Cell::new(late));
        let clock: Clock = {
            let time = time.clone();
            Rc::new(move || time.get())
        };
        let (dialog, weak) = build(&window, &roster, "Europe/London", false, clock);
        present_and_wait(&dialog, &window);
        let controller = weak.upgrade().unwrap();

        assert_eq!(controller.session.borrow().participants().len(), 1);
        assert!(!controller.empty_prompt.is_visible());
        assert!(dialog.can_close());
        assert!(!controller.pan_prev.is_sensitive());
        assert!(controller.pan_next.is_sensitive());
        assert_eq!(controller.date_model.n_items(), 2);

        controller.pan_next.emit_clicked();
        assert!(controller.pan_prev.is_sensitive());
        assert!(dialog.can_close());

        let _ = controller.handle_slot_key(gdk::Key::End);
        assert!(!controller.pan_next.is_sensitive());
        let _ = controller.handle_slot_key(gdk::Key::Home);
        assert!(!controller.pan_prev.is_sensitive());

        controller.slots[0].button.emit_clicked();
        assert!(!dialog.can_close());
        assert!(controller.schedule.is_sensitive());

        let include = controller.include_self.clone();
        assert!(include.is_visible());
        assert_eq!(
            include.label().as_deref(),
            Some("Include me in this meeting")
        );
        assert!(include.is_active());
        let start_index = controller.start_dropdown.selected();
        include.set_active(false);
        assert!(!controller.schedule.is_sensitive());
        assert!(
            controller
                .choice_label
                .text()
                .starts_with("No participants selected")
        );
        assert_eq!(controller.session.borrow().participants().len(), 1);
        assert!(include.parent().is_some());
        include.set_active(true);
        assert!(controller.schedule.is_sensitive());
        assert_eq!(controller.start_dropdown.selected(), start_index);

        controller.date_dropdown.set_selected(1);
        assert!(!controller.schedule.is_sensitive());
        assert_eq!(controller.start_dropdown.selected(), 0);

        close_and_wait(&dialog, controller, &weak);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn rtl_dialog_arrow_keys_follow_visual_slot_order() {
        adw::init().unwrap();
        gtk::Widget::set_default_direction(gtk::TextDirection::Rtl);
        let application = adw::Application::builder()
            .application_id("io.github.samkamer.EasyTZ.QuickMeetingRtlKeyTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        application.register(gtk::gio::Cancellable::NONE).unwrap();
        let style = adw::StyleManager::default();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&crate::theme::stylesheet(
            "slate",
            style.is_dark(),
            style.is_high_contrast(),
        ));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().unwrap(),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = adw::ApplicationWindow::new(&application);
        window.set_default_size(640, 650);
        window.present();
        let mut roster = roster();
        roster.push(self_member("me", "Samir", "Europe/London"));
        let time = Rc::new(Cell::new(now()));
        let clock: Clock = {
            let time = time.clone();
            Rc::new(move || time.get())
        };
        let (dialog, weak) = build(&window, &roster, "Europe/London", false, clock);
        present_and_wait(&dialog, &window);
        let controller = weak.upgrade().unwrap();
        let content = dialog.child().unwrap();
        wait_until("Quick Meeting sheet did not fit the dialog", || {
            content.width() > 0 && content.width() <= dialog.width()
        });
        let (minimum, ..) = content.measure(gtk::Orientation::Horizontal, -1);
        assert!(
            minimum <= content.width(),
            "Quick Meeting needs {minimum}px but dialog has {}px",
            content.width()
        );
        let bounds = content.compute_bounds(&dialog).unwrap();
        assert!(bounds.x() >= -1.0);
        assert!(bounds.x() + bounds.width() <= dialog.width() as f32 + 1.0);
        let middle = 2;
        assert!(controller.slots[middle].button.grab_focus());
        wait_until("slot focus did not update the session", || {
            controller.session.borrow().focused_index().is_some()
        });
        let before = controller.session.borrow().focused_index().unwrap();
        let left_x = controller.slots[middle - 1]
            .button
            .compute_bounds(&dialog)
            .unwrap()
            .x();
        let middle_x = controller.slots[middle]
            .button
            .compute_bounds(&dialog)
            .unwrap()
            .x();
        let right_x = controller.slots[middle + 1]
            .button
            .compute_bounds(&dialog)
            .unwrap()
            .x();
        assert!(left_x > middle_x && right_x < middle_x);
        assert_eq!(
            controller.handle_slot_key(gdk::Key::Left),
            glib::Propagation::Stop
        );
        assert_eq!(
            controller.session.borrow().focused_index(),
            Some(before + 1)
        );
        assert_eq!(
            dialog.focus(),
            Some(controller.slots[middle + 1].button.clone().upcast())
        );
        assert_eq!(
            controller.handle_slot_key(gdk::Key::Right),
            glib::Propagation::Stop
        );
        assert_eq!(controller.session.borrow().focused_index(), Some(before));
        assert_eq!(
            dialog.focus(),
            Some(controller.slots[middle].button.clone().upcast())
        );
        close_and_wait(&dialog, controller, &weak);
    }
}
