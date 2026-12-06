mod roster;
pub use roster::*;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{SignedDuration, Timestamp, ToSpan};

#[derive(Debug, Clone)]
pub struct Analysis {
    pub slots: Vec<Slot>,
    pub ranked: Vec<usize>,
    pub historical: bool,
}

#[derive(Debug, Clone)]
pub struct Slot {
    pub label: String,
    pub is_past: bool,
    pub is_now: bool,
    pub meeting: Option<Meeting>,
}

#[derive(Debug, Clone)]
pub struct Meeting {
    pub start: Timestamp,
    pub end: Timestamp,
    pub local_range: String,
    pub totals: Totals,
    pub squads: Vec<SquadImpact>,
}

#[derive(Debug, Clone, Default)]
pub struct Totals {
    pub core: usize,
    pub stretch: usize,
    pub off: usize,
    pub weekend: usize,
    points: u128,
}

impl Totals {
    pub fn count(&self) -> usize {
        self.core + self.stretch + self.off
    }

    pub fn score(&self) -> Option<u8> {
        let count = self.count() as u128;
        if count == 0 {
            None
        } else {
            Some(((self.points * 100 + 2 * count) / (4 * count)) as u8)
        }
    }

    fn add(&mut self, tier: Tier, weekend: bool) {
        match tier {
            Tier::Core => self.core += 1,
            Tier::Stretch => self.stretch += 1,
            Tier::Off => self.off += 1,
        }
        self.weekend += usize::from(weekend);
        self.points += u128::from(contribution(tier));
    }
}

#[derive(Debug, Clone)]
pub struct SquadImpact {
    pub name: String,
    pub totals: Totals,
    pub members: Vec<PersonImpact>,
}

#[derive(Debug, Clone)]
pub struct PersonImpact {
    pub id: String,
    pub name: String,
    pub city: String,
    pub tz: String,
    pub offset_minutes: i32,
    pub offset_label: String,
    pub local_minutes: u16,
    pub local_range: String,
    pub tier: Tier,
    pub weekend: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Core,
    Stretch,
    Off,
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Tier::Core => "Working",
            Tier::Stretch => "Stretch",
            Tier::Off => "Off-Hours",
        })
    }
}

pub fn normalize_zone_name(name: &str) -> &str {
    if name == "Asia/Calcutta" {
        "Asia/Kolkata"
    } else {
        name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneError {
    Unsupported { name: String },
    InvalidData { name: String, detail: String },
}

impl fmt::Display for ZoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { name } => write!(f, "Unsupported time zone: {name}"),
            Self::InvalidData { detail, .. } => f.write_str(detail),
        }
    }
}

impl std::error::Error for ZoneError {}

pub fn zone(name: &str) -> Result<TimeZone, String> {
    zone_typed(name).map_err(|error| error.to_string())
}

pub fn zone_typed(name: &str) -> Result<TimeZone, ZoneError> {
    let (name, bytes) = jiff_tzdb::get(name).ok_or_else(|| ZoneError::Unsupported {
        name: name.to_owned(),
    })?;
    TimeZone::tzif(name, bytes).map_err(|error| ZoneError::InvalidData {
        name: name.to_owned(),
        detail: error.to_string(),
    })
}

pub fn zone_names() -> impl Iterator<Item = &'static str> {
    jiff_tzdb::available().filter(|&name| name != "Asia/Calcutta")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkingWindow {
    Core,
    Stretch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    InvalidDuration {
        minutes: u16,
    },
    MemberZone {
        member_id: String,
        error: ZoneError,
    },
    InvalidWorkingTime {
        member_id: String,
        field: MemberField,
        value: String,
    },
    EqualWorkingHours {
        member_id: String,
        window: WorkingWindow,
    },
    TransitionDidNotAdvance {
        at: Timestamp,
    },
    ResolveSlot {
        local: DateTime,
        detail: String,
    },
    MeetingEnd {
        start: Timestamp,
        minutes: u16,
        detail: String,
    },
    HorizonEnd {
        now: Timestamp,
        detail: String,
    },
    AdvanceDate {
        date: Date,
        detail: String,
    },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDuration { .. } => f.write_str("Duration must be 30, 60, or 90 minutes"),
            Self::MemberZone { error, .. } => fmt::Display::fmt(error, f),
            Self::InvalidWorkingTime { value, .. } => write!(f, "Invalid working time: {value}"),
            Self::EqualWorkingHours { .. } => f.write_str("Working-hour start and end must differ"),
            Self::TransitionDidNotAdvance { .. } => {
                f.write_str("Time zone transition did not advance")
            }
            Self::ResolveSlot { detail, .. }
            | Self::MeetingEnd { detail, .. }
            | Self::HorizonEnd { detail, .. }
            | Self::AdvanceDate { detail, .. } => f.write_str(detail),
        }
    }
}

impl std::error::Error for ScheduleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MemberZone { error, .. } => Some(error),
            _ => None,
        }
    }
}

fn member_zone(member: &Member) -> Result<TimeZone, ScheduleError> {
    zone_typed(&member.tz).map_err(|error| ScheduleError::MemberZone {
        member_id: member.id.clone(),
        error,
    })
}

#[derive(Clone, Copy)]
struct Windows {
    core: (i32, i32),
    stretch: (i32, i32),
}

impl Windows {
    fn parse(member: &Member) -> Result<Self, ScheduleError> {
        let hours = &member.hours;
        let time = |field, value: &str| {
            roster::parse_minutes(value)
                .map(|minutes| i32::from(minutes) * 60)
                .map_err(|_| ScheduleError::InvalidWorkingTime {
                    member_id: member.id.clone(),
                    field,
                    value: value.to_owned(),
                })
        };
        let core = (
            time(MemberField::CoreStart, &hours.core_start)?,
            time(MemberField::CoreEnd, &hours.core_end)?,
        );
        let stretch = (
            time(MemberField::StretchStart, &hours.stretch_start)?,
            time(MemberField::StretchEnd, &hours.stretch_end)?,
        );
        let equal = if core.0 == core.1 {
            Some(WorkingWindow::Core)
        } else if stretch.0 == stretch.1 {
            Some(WorkingWindow::Stretch)
        } else {
            None
        };
        if let Some(window) = equal {
            return Err(ScheduleError::EqualWorkingHours {
                member_id: member.id.clone(),
                window,
            });
        }
        Ok(Self { core, stretch })
    }

    fn tier(self, dt: DateTime) -> Tier {
        if matches!(dt.weekday(), Weekday::Saturday | Weekday::Sunday) {
            return Tier::Off;
        }
        fn contains((start, end): (i32, i32), second: i32) -> bool {
            if start < end {
                start <= second && second < end
            } else {
                second >= start || second < end
            }
        }
        let second =
            i32::from(dt.hour()) * 3600 + i32::from(dt.minute()) * 60 + i32::from(dt.second());
        if contains(self.core, second) {
            Tier::Core
        } else if contains(self.stretch, second) {
            Tier::Stretch
        } else {
            Tier::Off
        }
    }

    fn impact(
        self,
        tz: &TimeZone,
        start: Timestamp,
        end: Timestamp,
    ) -> Result<(Tier, bool), ScheduleError> {
        let mut cursor = start;
        let mut tier = Tier::Core;
        let mut weekend = false;
        let mut transitions = tz
            .following(start)
            .map(|transition| transition.timestamp())
            .peekable();
        while cursor < end {
            let dt = tz.to_datetime(cursor);
            tier = tier.max(self.tier(dt));
            weekend |= matches!(dt.weekday(), Weekday::Saturday | Weekday::Sunday);
            let second =
                i32::from(dt.hour()) * 3600 + i32::from(dt.minute()) * 60 + i32::from(dt.second());
            let seconds = [0, self.core.0, self.core.1, self.stretch.0, self.stretch.1]
                .into_iter()
                .map(|boundary| {
                    let distance = (boundary - second).rem_euclid(86400);
                    if distance == 0 { 86400 } else { distance }
                })
                .min()
                .unwrap();
            let next = cursor
                .checked_add(SignedDuration::new(
                    i64::from(seconds),
                    -dt.subsec_nanosecond(),
                ))
                .unwrap_or(Timestamp::MAX);
            let mut next = next.min(end);
            if let Some(transition) = transitions.peek().copied().filter(|&at| at <= next) {
                next = transition;
                transitions.next();
            }
            if next <= cursor {
                return Err(ScheduleError::TransitionDidNotAdvance { at: cursor });
            }
            cursor = next;
        }
        Ok((tier, weekend))
    }
}

fn contribution(tier: Tier) -> u8 {
    match tier {
        Tier::Core => 4,
        Tier::Stretch => 2,
        Tier::Off => 0,
    }
}

fn candidates(date: Date, tz: &TimeZone, index: i8) -> Result<Vec<Timestamp>, ScheduleError> {
    let dt = date.at(index / 2, (index % 2) * 30, 0, 0);
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    let resolve_error = |error: jiff::Error| ScheduleError::ResolveSlot {
        local: dt,
        detail: error.to_string(),
    };
    match ambiguous.offset() {
        AmbiguousOffset::Gap { .. } => Ok(Vec::new()),
        AmbiguousOffset::Unambiguous { .. } => {
            Ok(vec![ambiguous.unambiguous().map_err(resolve_error)?])
        }
        AmbiguousOffset::Fold { .. } => Ok(vec![
            ambiguous.earlier().map_err(resolve_error)?,
            ambiguous.later().map_err(resolve_error)?,
        ]),
    }
}

fn weekday_short(weekday: Weekday) -> &'static str {
    match weekday {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

fn clock_label(dt: DateTime) -> String {
    if dt.second() == 0 {
        format!("{:02}:{:02}", dt.hour(), dt.minute())
    } else {
        format!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second())
    }
}

fn date_label(dt: DateTime) -> String {
    format!("{} {}", weekday_short(dt.weekday()), dt.date())
}

fn format_offset(offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let seconds = offset.unsigned_abs();
    let hour = seconds / 3600;
    let minute = (seconds / 60) % 60;
    let second = seconds % 60;
    if second == 0 {
        format!("{sign}{hour:02}:{minute:02}")
    } else {
        format!("{sign}{hour:02}:{minute:02}:{second:02}")
    }
}

fn offset_label(tz: &TimeZone, instant: Timestamp) -> String {
    format_offset(tz.to_offset(instant).seconds())
}

fn relative_offset(tz: &TimeZone, reference: &TimeZone, instant: Timestamp) -> String {
    format_offset(tz.to_offset(instant).seconds() - reference.to_offset(instant).seconds())
}

fn relative_offset_range(
    tz: &TimeZone,
    reference: &TimeZone,
    start: Timestamp,
    end: Timestamp,
) -> String {
    let start_off = relative_offset(tz, reference, start);
    let end_off = relative_offset(tz, reference, end);
    if start_off == end_off {
        format!("Offset {start_off}")
    } else {
        format!("Offset {start_off} → {end_off}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeammateTime {
    pub id: String,
    pub name: String,
    pub tz: String,
    pub local_time: String,
    pub weekday: String,
    pub offset_label: String,
    pub offset_minutes: i32,
}

pub fn teammate_times_at(
    start: Timestamp,
    reference: &TimeZone,
    roster: &[Member],
) -> Vec<TeammateTime> {
    let mut rows: Vec<TeammateTime> = roster
        .iter()
        .filter_map(|member| {
            let tz_obj = zone(&member.tz).ok()?;
            let dt = tz_obj.to_datetime(start);
            Some(TeammateTime {
                id: member.id.clone(),
                name: member.name.clone(),
                tz: member.tz.clone(),
                local_time: minute_label(dt),
                weekday: weekday_short(dt.weekday()).to_owned(),
                offset_label: format!("Offset {}", relative_offset(&tz_obj, reference, start)),
                offset_minutes: offset_minutes(&tz_obj, start),
            })
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.offset_minutes, row.name.to_lowercase(), row.id.clone()));
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTeammate {
    pub id: String,
    pub name: String,
    pub local_time: String,
    pub weekday: String,
    pub status: Result<Tier, String>,
    pub offset_minutes: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTeammateTyped {
    pub id: String,
    pub name: String,
    pub local_time: String,
    pub weekday: String,
    pub status: Result<Tier, ScheduleError>,
    pub offset_minutes: i32,
}

pub fn current_teammate_times(now: Timestamp, roster: &[Member]) -> Vec<CurrentTeammate> {
    current_teammate_times_typed(now, roster)
        .into_iter()
        .map(|row| CurrentTeammate {
            id: row.id,
            name: row.name,
            local_time: row.local_time,
            weekday: row.weekday,
            status: row.status.map_err(|error| error.to_string()),
            offset_minutes: row.offset_minutes,
        })
        .collect()
}

pub fn current_teammate_times_typed(
    now: Timestamp,
    roster: &[Member],
) -> Vec<CurrentTeammateTyped> {
    let mut rows: Vec<CurrentTeammateTyped> = roster
        .iter()
        .map(|member| match member_zone(member) {
            Ok(tz_obj) => {
                let dt = tz_obj.to_datetime(now);
                let status = Windows::parse(member).map(|windows| windows.tier(dt));
                CurrentTeammateTyped {
                    id: member.id.clone(),
                    name: member.name.clone(),
                    local_time: minute_label(dt),
                    weekday: weekday_short(dt.weekday()).to_owned(),
                    status,
                    offset_minutes: offset_minutes(&tz_obj, now),
                }
            }
            Err(error) => CurrentTeammateTyped {
                id: member.id.clone(),
                name: member.name.clone(),
                local_time: String::new(),
                weekday: String::new(),
                status: Err(error),
                offset_minutes: i32::MAX,
            },
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.offset_minutes, row.name.to_lowercase(), row.id.clone()));
    rows
}

pub fn offset_minutes(tz: &TimeZone, instant: Timestamp) -> i32 {
    tz.to_offset(instant).seconds() / 60
}

pub fn offset_text(tz: &TimeZone, instant: Timestamp) -> String {
    format!("UTC{}", offset_label(tz, instant))
}

pub fn utc_label(instant: Timestamp) -> String {
    let dt = TimeZone::UTC.to_datetime(instant);
    format!("{} {} UTC", date_label(dt), clock_label(dt))
}

fn minute_label(dt: DateTime) -> String {
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

fn weekday_time(dt: DateTime) -> String {
    format!("{} {}", weekday_short(dt.weekday()), minute_label(dt))
}

fn range_end(start: DateTime, end: DateTime) -> String {
    if start.date() == end.date() {
        minute_label(end)
    } else {
        weekday_time(end)
    }
}

pub fn hero_time_range(tz: &TimeZone, start: Timestamp, end: Timestamp) -> (String, String) {
    let start_dt = tz.to_datetime(start);
    let end_dt = tz.to_datetime(end);
    let separator = if start_dt.date() == end_dt.date() {
        "–"
    } else {
        " – "
    };
    (
        format!(
            "{}{separator}{}",
            weekday_time(start_dt),
            range_end(start_dt, end_dt)
        ),
        "Offset +00:00".to_owned(),
    )
}

fn local_label(tz: &TimeZone, instant: Timestamp) -> String {
    let dt = tz.to_datetime(instant);
    format!(
        "{} {} {}",
        date_label(dt),
        clock_label(dt),
        offset_text(tz, instant)
    )
}

pub fn reference_time_range(reference: &TimeZone, start: Timestamp, end: Timestamp) -> String {
    let (base, _) = hero_time_range(reference, start, end);
    let start_off = offset_text(reference, start);
    let end_off = offset_text(reference, end);
    let is_fold = matches!(
        reference
            .to_ambiguous_timestamp(reference.to_datetime(start))
            .offset(),
        AmbiguousOffset::Fold { .. }
    ) || matches!(
        reference
            .to_ambiguous_timestamp(reference.to_datetime(end))
            .offset(),
        AmbiguousOffset::Fold { .. }
    );
    if start_off != end_off {
        format!("{base} ({start_off} → {end_off})")
    } else if is_fold {
        format!("{base} ({start_off})")
    } else {
        base
    }
}

fn local_range(tz: &TimeZone, reference: &TimeZone, start: Timestamp, end: Timestamp) -> String {
    let start_dt = tz.to_datetime(start);
    let end_dt = tz.to_datetime(end);
    let start_off = relative_offset(tz, reference, start);
    let end_off = relative_offset(tz, reference, end);
    let start_text = weekday_time(start_dt);
    let end_text = range_end(start_dt, end_dt);
    if start_off != end_off {
        format!("{start_text} Offset {start_off} – {end_text} Offset {end_off}")
    } else if start_dt.date() == end_dt.date() {
        format!("{start_text}–{end_text} Offset {start_off}")
    } else {
        format!("{start_text} – {end_text} Offset {start_off}")
    }
}

fn date_range(tz: &TimeZone, start: Timestamp, end: Timestamp) -> String {
    let start = tz.to_datetime(start).date();
    let end = tz.to_datetime(end).date();
    if start == end {
        start.to_string()
    } else {
        format!("{start} → {end}")
    }
}

type SquadPeople = (Totals, Vec<PersonImpact>);

struct Prepared<'a> {
    member: &'a Member,
    tz: TimeZone,
    windows: Windows,
}

pub fn zoned_time_range(
    tz: &TimeZone,
    start: Timestamp,
    end: Timestamp,
    date_format: &str,
) -> String {
    let start_z = start.to_zoned(tz.clone());
    let end_z = end.to_zoned(tz.clone());
    let start_off = offset_label(tz, start);
    let end_off = offset_label(tz, end);
    let start_date = start_z.strftime(date_format).to_string();
    let end_date = end_z.strftime(date_format).to_string();
    let start_time = clock_label(start_z.datetime());
    let end_time = clock_label(end_z.datetime());
    if start_z.date() == end_z.date() {
        if start_off == end_off {
            format!("{start_date} {start_time}–{end_time} (UTC{start_off})")
        } else {
            format!("{start_date} {start_time} (UTC{start_off}) – {end_time} (UTC{end_off})")
        }
    } else if start_off == end_off {
        format!("{start_date} {start_time} – {end_date} {end_time} (UTC{end_off})")
    } else {
        format!("{start_date} {start_time} (UTC{start_off}) – {end_date} {end_time} (UTC{end_off})")
    }
}

fn prepare_members(members: &[Member]) -> Result<Vec<Prepared<'_>>, ScheduleError> {
    let mut zones = HashMap::new();
    let mut prepared = Vec::with_capacity(members.len());
    for member in members {
        let tz = match zones.get(member.tz.as_str()) {
            Some(tz) => tz,
            None => {
                zones.insert(member.tz.as_str(), member_zone(member)?);
                &zones[member.tz.as_str()]
            }
        };
        prepared.push(Prepared {
            member,
            tz: tz.clone(),
            windows: Windows::parse(member)?,
        });
    }
    Ok(prepared)
}

fn evaluate_meeting(
    start: Timestamp,
    end: Timestamp,
    reference: &TimeZone,
    prepared: &[Prepared<'_>],
) -> Result<Meeting, ScheduleError> {
    let mut totals = Totals::default();
    let mut squads: BTreeMap<&str, SquadPeople> = BTreeMap::new();
    for item in prepared {
        let (tier, weekend) = item.windows.impact(&item.tz, start, end)?;
        totals.add(tier, weekend);
        let (squad_totals, people) = squads.entry(&item.member.squad).or_default();
        squad_totals.add(tier, weekend);
        let start_dt = item.tz.to_datetime(start);
        people.push(PersonImpact {
            id: item.member.id.clone(),
            name: item.member.name.clone(),
            city: item.member.city_label(),
            tz: item.member.tz.clone(),
            offset_minutes: offset_minutes(&item.tz, start),
            offset_label: relative_offset_range(&item.tz, reference, start, end),
            local_minutes: start_dt.hour() as u16 * 60 + start_dt.minute() as u16,
            local_range: local_range(&item.tz, reference, start, end),
            tier,
            weekend,
        });
    }
    let mut squads: Vec<SquadImpact> = squads
        .into_iter()
        .map(|(name, (totals, mut people))| {
            people.sort_by(|a, b| {
                contribution(a.tier)
                    .cmp(&contribution(b.tier))
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.id.cmp(&b.id))
            });
            SquadImpact {
                name: name.to_owned(),
                totals,
                members: people,
            }
        })
        .collect();
    squads.sort_by(|a, b| {
        (a.totals.points * b.totals.count() as u128)
            .cmp(&(b.totals.points * a.totals.count() as u128))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(Meeting {
        start,
        end,
        local_range: reference_time_range(reference, start, end),
        totals,
        squads,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeZoneParticipant {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub city: String,
    pub squad: String,
    pub tier: Tier,
    pub weekend: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeZoneGroup {
    pub tz: String,
    pub offset_minutes: i32,
    pub local_range: String,
    pub participants: Vec<TimeZoneParticipant>,
}

pub fn meeting_timezone_groups(meeting: &Meeting) -> Vec<TimeZoneGroup> {
    struct Entry<'a> {
        squad: &'a str,
        person: &'a PersonImpact,
    }

    let mut zone_cache: HashMap<&str, Option<TimeZone>> = HashMap::new();
    let mut grouped: BTreeMap<String, (i32, i32, String, Vec<Entry<'_>>)> = BTreeMap::new();

    for squad in &meeting.squads {
        for person in &squad.members {
            let tz_opt = zone_cache
                .entry(person.tz.as_str())
                .or_insert_with(|| zone(&person.tz).ok())
                .as_ref();
            let canonical_tz = tz_opt
                .and_then(|tz| tz.iana_name())
                .map(normalize_zone_name)
                .unwrap_or_else(|| normalize_zone_name(person.tz.trim()))
                .to_owned();
            let (offset_seconds, offset_minutes, local_range) = match tz_opt {
                Some(tz) => {
                    let secs = tz.to_offset(meeting.start).seconds();
                    (
                        secs,
                        secs / 60,
                        zoned_time_range(tz, meeting.start, meeting.end, "%a %d %b"),
                    )
                }
                None => (
                    person.offset_minutes * 60,
                    person.offset_minutes,
                    person.local_range.clone(),
                ),
            };
            grouped
                .entry(canonical_tz)
                .or_insert_with(|| (offset_seconds, offset_minutes, local_range, Vec::new()))
                .3
                .push(Entry {
                    squad: &squad.name,
                    person,
                });
        }
    }

    let mut groups: Vec<(i32, TimeZoneGroup)> = grouped
        .into_iter()
        .map(
            |(tz, (offset_seconds, offset_minutes, local_range, mut entries))| {
                entries.sort_by(|a, b| {
                    a.person
                        .name
                        .to_lowercase()
                        .cmp(&b.person.name.to_lowercase())
                        .then_with(|| a.person.name.cmp(&b.person.name))
                        .then_with(|| a.person.id.cmp(&b.person.id))
                });
                let mut name_counts: HashMap<String, usize> = HashMap::new();
                for entry in &entries {
                    *name_counts
                        .entry(entry.person.name.trim().to_lowercase())
                        .or_insert(0) += 1;
                }
                let mut dup_groups: HashMap<String, Vec<usize>> = HashMap::new();
                for (idx, entry) in entries.iter().enumerate() {
                    let key = entry.person.name.trim().to_lowercase();
                    if name_counts.get(&key).copied().unwrap_or(0) > 1 {
                        dup_groups.entry(key).or_default().push(idx);
                    }
                }
                let mut suffixes = vec![String::new(); entries.len()];
                for indices in dup_groups.values() {
                    let squads: HashSet<&str> = indices.iter().map(|&i| entries[i].squad).collect();
                    if squads.len() == indices.len() {
                        for &i in indices {
                            suffixes[i] = format!(" ({})", entries[i].squad);
                        }
                        continue;
                    }
                    let cities_shared = indices
                        .iter()
                        .all(|&i| entries[i].person.city != "Not shared");
                    let cities: HashSet<&str> = indices
                        .iter()
                        .map(|&i| entries[i].person.city.as_str())
                        .collect();
                    if cities_shared && cities.len() == indices.len() {
                        for &i in indices {
                            suffixes[i] = format!(" ({})", entries[i].person.city);
                        }
                        continue;
                    }
                    let pairs: HashSet<(&str, &str)> = indices
                        .iter()
                        .map(|&i| (entries[i].squad, entries[i].person.city.as_str()))
                        .collect();
                    if pairs.len() == indices.len() {
                        for &i in indices {
                            if entries[i].person.city == "Not shared" {
                                suffixes[i] = format!(" ({})", entries[i].squad);
                            } else {
                                suffixes[i] =
                                    format!(" ({} · {})", entries[i].squad, entries[i].person.city);
                            }
                        }
                        continue;
                    }
                    for &i in indices {
                        suffixes[i] = format!(" ({})", entries[i].person.id);
                    }
                }
                let participants = entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, entry)| TimeZoneParticipant {
                        id: entry.person.id.clone(),
                        name: entry.person.name.clone(),
                        display_name: format!("{}{}", entry.person.name, suffixes[i]),
                        city: entry.person.city.clone(),
                        squad: entry.squad.to_owned(),
                        tier: entry.person.tier,
                        weekend: entry.person.weekend,
                    })
                    .collect();
                (
                    offset_seconds,
                    TimeZoneGroup {
                        tz,
                        offset_minutes,
                        local_range,
                        participants,
                    },
                )
            },
        )
        .collect();
    groups.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.tz.cmp(&b.1.tz)));
    groups.into_iter().map(|(_, group)| group).collect()
}

fn validate_duration(minutes: u16) -> Result<(), ScheduleError> {
    if matches!(minutes, 30 | 60 | 90) {
        Ok(())
    } else {
        Err(ScheduleError::InvalidDuration { minutes })
    }
}

fn meeting_end(start: Timestamp, minutes: u16) -> Result<Timestamp, ScheduleError> {
    start
        .checked_add(SignedDuration::from_secs(i64::from(minutes) * 60))
        .map_err(|error| ScheduleError::MeetingEnd {
            start,
            minutes,
            detail: error.to_string(),
        })
}

pub fn evaluate_slot(
    start: Timestamp,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
) -> Result<Meeting, String> {
    evaluate_slot_typed(start, reference, duration, members).map_err(|error| error.to_string())
}

pub fn evaluate_slot_typed(
    start: Timestamp,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
) -> Result<Meeting, ScheduleError> {
    validate_duration(duration)?;
    let prepared = prepare_members(members)?;
    let end = meeting_end(start, duration)?;
    evaluate_meeting(start, end, reference, &prepared)
}

pub fn analyze(
    date: Date,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
    penalize_weekend: bool,
    now: Timestamp,
) -> Result<Analysis, String> {
    analyze_typed(date, reference, duration, members, penalize_weekend, now)
        .map_err(|error| error.to_string())
}

pub fn analyze_typed(
    date: Date,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
    _penalize_weekend: bool,
    now: Timestamp,
) -> Result<Analysis, ScheduleError> {
    validate_duration(duration)?;
    let prepared = prepare_members(members)?;
    let now_dt = reference.to_datetime(now);
    let today = now_dt.date();
    let historical = date < today;
    let current_slot_start = if date == today {
        closest_start(now, reference, false)
    } else {
        None
    };
    let mut slots = Vec::with_capacity(50);
    for index in 0..48 {
        let starts = candidates(date, reference, index)?;
        let base_label = format!("{:02}:{:02}", index / 2, (index % 2) * 30);
        if starts.is_empty() {
            let slot_hm = (index / 2, (index % 2) * 30);
            let is_past =
                historical || (date == today && slot_hm < (now_dt.hour(), now_dt.minute()));
            slots.push(Slot {
                label: base_label,
                is_past,
                is_now: false,
                meeting: None,
            });
            continue;
        }
        let repeated = starts.len() > 1;
        for start in starts {
            let end = meeting_end(start, duration)?;
            let meeting = evaluate_meeting(start, end, reference, &prepared)?;
            let label = if repeated {
                format!("{} {}", base_label, offset_label(reference, start))
            } else {
                base_label.clone()
            };
            let is_now = current_slot_start == Some(start);
            let is_past = historical || (date == today && start < now && !is_now);
            slots.push(Slot {
                label,
                is_past,
                is_now,
                meeting: Some(meeting),
            });
        }
    }
    let mut ranked: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let meeting = slot.meeting.as_ref()?;
            if meeting.totals.count() == 0 || (date == today && meeting.start < now) {
                None
            } else {
                Some(index)
            }
        })
        .collect();
    ranked.sort_by(|&a, &b| {
        compare_meetings(
            slots[a].meeting.as_ref().unwrap(),
            slots[b].meeting.as_ref().unwrap(),
        )
    });
    ranked.truncate(5);
    Ok(Analysis {
        slots,
        ranked,
        historical,
    })
}

pub fn analyze_next_24_hours(
    now: Timestamp,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
) -> Result<Analysis, String> {
    analyze_next_24_hours_typed(now, reference, duration, members)
        .map_err(|error| error.to_string())
}

pub fn analyze_next_24_hours_typed(
    now: Timestamp,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
) -> Result<Analysis, ScheduleError> {
    validate_duration(duration)?;
    let prepared = prepare_members(members)?;
    let horizon = now
        .checked_add(SignedDuration::from_secs(24 * 60 * 60))
        .map_err(|error| ScheduleError::HorizonEnd {
            now,
            detail: error.to_string(),
        })?;
    let first_date = reference.to_datetime(now).date();
    let last_date = reference.to_datetime(horizon).date();
    let mut date = first_date.min(last_date);
    let final_date = first_date.max(last_date);
    let mut slots = BTreeMap::new();
    loop {
        for index in 0..48 {
            for start in candidates(date, reference, index)? {
                if start < now || start >= horizon || slots.contains_key(&start) {
                    continue;
                }
                let end = meeting_end(start, duration)?;
                let meeting = evaluate_meeting(start, end, reference, &prepared)?;
                slots.insert(
                    start,
                    Slot {
                        label: local_label(reference, start),
                        is_past: false,
                        is_now: start == now,
                        meeting: Some(meeting),
                    },
                );
            }
        }
        if date == final_date {
            break;
        }
        date = date
            .checked_add(1.days())
            .map_err(|error| ScheduleError::AdvanceDate {
                date,
                detail: error.to_string(),
            })?;
    }
    Ok(Analysis {
        slots: slots.into_values().collect(),
        ranked: Vec::new(),
        historical: false,
    })
}

fn compare_meetings(a: &Meeting, b: &Meeting) -> std::cmp::Ordering {
    b.totals
        .score()
        .cmp(&a.totals.score())
        .then_with(|| b.totals.core.cmp(&a.totals.core))
        .then_with(|| a.totals.off.cmp(&b.totals.off))
        .then_with(|| a.start.cmp(&b.start))
}

pub fn closest_start(now: Timestamp, reference: &TimeZone, upcoming: bool) -> Option<Timestamp> {
    let date = reference.to_datetime(now).date();
    let mut best: Option<Timestamp> = None;
    for delta in -3i64..=3 {
        let Ok(day) = date.checked_add(delta.days()) else {
            continue;
        };
        for index in 0..48 {
            let Ok(starts) = candidates(day, reference, index) else {
                continue;
            };
            for start in starts {
                if upcoming && start >= now {
                    best = Some(best.map_or(start, |old| old.min(start)));
                } else if !upcoming && start <= now {
                    best = Some(best.map_or(start, |old| old.max(start)));
                }
            }
        }
    }
    best
}

#[cfg(test)]
pub fn current_status(member: &Member, now: Timestamp) -> Result<(String, Tier), String> {
    current_status_typed(member, now).map_err(|error| error.to_string())
}

pub fn current_status_typed(
    member: &Member,
    now: Timestamp,
) -> Result<(String, Tier), ScheduleError> {
    let tz = member_zone(member)?;
    let windows = Windows::parse(member)?;
    Ok((local_label(&tz, now), windows.tier(tz.to_datetime(now))))
}

pub fn current_status_relative(
    member: &Member,
    now: Timestamp,
    reference: &TimeZone,
) -> Result<(String, Tier), String> {
    current_status_relative_typed(member, now, reference).map_err(|error| error.to_string())
}

pub fn current_status_relative_typed(
    member: &Member,
    now: Timestamp,
    reference: &TimeZone,
) -> Result<(String, Tier), ScheduleError> {
    let tz = member_zone(member)?;
    let windows = Windows::parse(member)?;
    let dt = tz.to_datetime(now);
    Ok((
        format!(
            "{} Offset {}",
            weekday_time(dt),
            relative_offset(&tz, reference, now)
        ),
        windows.tier(dt),
    ))
}

pub fn summary(meeting: &Meeting, reference_name: &str, duration: u16) -> String {
    let score = |totals: &Totals| {
        totals
            .score()
            .map_or_else(|| "Unscored".to_owned(), |score| format!("{score}%"))
    };
    let reference_date = zone(reference_name)
        .map(|tz| {
            format!(
                "\nReference date: {}",
                date_range(&tz, meeting.start, meeting.end)
            )
        })
        .unwrap_or_default();
    let mut text = format!(
        "{} ({reference_name}), {duration} minutes{reference_date}\nUTC start: {}\nUTC end: {}\nOverall: {} (Working {}, Stretch {}, Off-Hours {}, Weekend {})",
        meeting.local_range,
        utc_label(meeting.start),
        utc_label(meeting.end),
        score(&meeting.totals),
        meeting.totals.core,
        meeting.totals.stretch,
        meeting.totals.off,
        meeting.totals.weekend
    );
    for squad in &meeting.squads {
        text.push_str(&format!(
            "\n\n{}: {} ({} people; Working {}, Stretch {}, Off-Hours {}, Weekend {})",
            squad.name,
            score(&squad.totals),
            squad.totals.count(),
            squad.totals.core,
            squad.totals.stretch,
            squad.totals.off,
            squad.totals.weekend
        ));
        for person in &squad.members {
            let dates = zone(&person.tz)
                .map(|tz| format!(" ({})", date_range(&tz, meeting.start, meeting.end)))
                .unwrap_or_default();
            text.push_str(&format!(
                "\n- {}: {}{} — {}{}",
                person.name,
                person.local_range,
                dates,
                person.tier,
                if person.weekend { " (weekend)" } else { "" }
            ));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn timestamp(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    fn member(
        id: &str,
        squad: &str,
        tz: &str,
        core: (&str, &str),
        stretch: (&str, &str),
    ) -> Member {
        Member {
            id: id.into(),
            name: id.into(),
            squad: squad.into(),
            city: String::new(),
            tz: tz.into(),
            email: None,
            is_self: false,
            hours: Hours {
                core_start: core.0.into(),
                core_end: core.1.into(),
                stretch_start: stretch.0.into(),
                stretch_end: stretch.1.into(),
            },
        }
    }

    fn slot<'a>(analysis: &'a Analysis, label: &str) -> &'a Meeting {
        analysis
            .slots
            .iter()
            .find(|slot| slot.label == label)
            .unwrap()
            .meeting
            .as_ref()
            .unwrap()
    }

    #[test]
    fn bundled_zones_and_validation() {
        assert!(!zone_names().any(|name| name == "Asia/Calcutta"));
        assert!(zone_names().any(|name| name == "Asia/Kolkata"));
        assert_eq!(normalize_zone_name("Asia/Calcutta"), "Asia/Kolkata");
        assert_eq!(normalize_zone_name("Asia/Kolkata"), "Asia/Kolkata");
        assert!(zone("Asia/Calcutta").is_ok());
        assert!(zone("Asia/Kolkata").is_ok());
        assert!(zone("Not/A_Zone").is_err());
        let mut m = member("A", "S", "UTC", ("09:00", "17:00"), ("08:00", "18:00"));
        m.hours.core_end = "09:00".into();
        assert!(current_status(&m, timestamp("2026-01-01T00:00:00Z")).is_err());
        m.hours.core_end = "9:30".into();
        assert!(current_status(&m, timestamp("2026-01-01T00:00:00Z")).is_err());
        assert!(
            current_status_relative(&m, timestamp("2026-01-01T00:00:00Z"), &TimeZone::UTC).is_err()
        );
        m.tz = "Not/A_Zone".into();
        assert!(
            current_status_relative(&m, timestamp("2026-01-01T00:00:00Z"), &TimeZone::UTC).is_err()
        );
    }

    #[test]
    fn typed_zone_and_duration_errors_preserve_legacy_messages() {
        assert_eq!(
            zone_typed("Not/A_Zone").unwrap_err(),
            ZoneError::Unsupported {
                name: "Not/A_Zone".into(),
            }
        );
        assert_eq!(
            zone("Not/A_Zone").unwrap_err(),
            "Unsupported time zone: Not/A_Zone"
        );
        assert_eq!(
            zone_typed("Asia/Calcutta").unwrap(),
            zone("Asia/Calcutta").unwrap()
        );

        let utc = TimeZone::UTC;
        let now = timestamp("2026-11-27T10:00:00Z");
        let day = date(2026, 11, 27);
        let bad_member = [member("A", "S", "Not/A_Zone", ("", ""), ("", ""))];
        for error in [
            analyze_typed(day, &utc, 45, &bad_member, false, now).unwrap_err(),
            analyze_next_24_hours_typed(now, &utc, 45, &bad_member).unwrap_err(),
            evaluate_slot_typed(now, &utc, 45, &bad_member).unwrap_err(),
        ] {
            assert_eq!(error, ScheduleError::InvalidDuration { minutes: 45 });
        }
        for message in [
            analyze(day, &utc, 45, &bad_member, false, now).unwrap_err(),
            analyze_next_24_hours(now, &utc, 45, &bad_member).unwrap_err(),
            evaluate_slot(now, &utc, 45, &bad_member).unwrap_err(),
        ] {
            assert_eq!(message, "Duration must be 30, 60, or 90 minutes");
        }
    }

    #[test]
    fn typed_member_errors_preserve_legacy_messages_and_precedence() {
        let utc = TimeZone::UTC;
        let now = timestamp("2026-11-27T10:00:00Z");
        let day = date(2026, 11, 27);
        for (tz, core, stretch, expected, message) in [
            (
                "Not/A_Zone",
                ("invalid", "17:00"),
                ("08:00", "18:00"),
                ScheduleError::MemberZone {
                    member_id: "A".into(),
                    error: ZoneError::Unsupported {
                        name: "Not/A_Zone".into(),
                    },
                },
                "Unsupported time zone: Not/A_Zone",
            ),
            (
                "UTC",
                ("09:00", "09:00"),
                ("08:00", "bad time"),
                ScheduleError::InvalidWorkingTime {
                    member_id: "A".into(),
                    field: MemberField::StretchEnd,
                    value: "bad time".into(),
                },
                "Invalid working time: bad time",
            ),
            (
                "UTC",
                ("09:00", "09:00"),
                ("08:00", "08:00"),
                ScheduleError::EqualWorkingHours {
                    member_id: "A".into(),
                    window: WorkingWindow::Core,
                },
                "Working-hour start and end must differ",
            ),
            (
                "UTC",
                ("09:00", "17:00"),
                ("08:00", "08:00"),
                ScheduleError::EqualWorkingHours {
                    member_id: "A".into(),
                    window: WorkingWindow::Stretch,
                },
                "Working-hour start and end must differ",
            ),
        ] {
            let roster = [member("A", "S", tz, core, stretch)];
            let [m] = &roster;
            let typed_rows = current_teammate_times_typed(now, &roster);
            let legacy_rows = current_teammate_times(now, &roster);
            for error in [
                analyze_typed(day, &utc, 30, &roster, false, now).unwrap_err(),
                analyze_next_24_hours_typed(now, &utc, 30, &roster).unwrap_err(),
                evaluate_slot_typed(now, &utc, 30, &roster).unwrap_err(),
                current_status_typed(m, now).unwrap_err(),
                current_status_relative_typed(m, now, &utc).unwrap_err(),
                typed_rows[0].status.clone().unwrap_err(),
            ] {
                assert_eq!(error, expected);
            }
            for legacy in [
                analyze(day, &utc, 30, &roster, false, now).unwrap_err(),
                analyze_next_24_hours(now, &utc, 30, &roster).unwrap_err(),
                evaluate_slot(now, &utc, 30, &roster).unwrap_err(),
                current_status(m, now).unwrap_err(),
                current_status_relative(m, now, &utc).unwrap_err(),
                legacy_rows[0].status.clone().unwrap_err(),
            ] {
                assert_eq!(legacy, message);
            }
            let row = &typed_rows[0];
            let (time, weekday, offset) = if tz == "UTC" {
                ("10:00", "Fri", 0)
            } else {
                ("", "", i32::MAX)
            };
            assert_eq!(
                (
                    row.local_time.as_str(),
                    row.weekday.as_str(),
                    row.offset_minutes
                ),
                (time, weekday, offset)
            );
        }
    }

    #[test]
    fn typed_scheduling_errors_keep_jiff_details() {
        let utc = TimeZone::UTC;
        let now = Timestamp::MAX;
        let meeting_detail = now
            .checked_add(SignedDuration::from_secs(30 * 60))
            .unwrap_err()
            .to_string();
        assert_eq!(
            evaluate_slot_typed(now, &utc, 30, &[]).unwrap_err(),
            ScheduleError::MeetingEnd {
                start: now,
                minutes: 30,
                detail: meeting_detail.clone()
            }
        );
        assert_eq!(
            evaluate_slot(now, &utc, 30, &[]).unwrap_err(),
            meeting_detail
        );

        let horizon_detail = now
            .checked_add(SignedDuration::from_secs(24 * 60 * 60))
            .unwrap_err()
            .to_string();
        assert_eq!(
            analyze_next_24_hours_typed(now, &utc, 30, &[]).unwrap_err(),
            ScheduleError::HorizonEnd {
                now,
                detail: horizon_detail.clone()
            }
        );
        assert_eq!(
            analyze_next_24_hours(now, &utc, 30, &[]).unwrap_err(),
            horizon_detail
        );

        let local = Date::MIN.at(0, 0, 0, 0);
        let slot_detail = utc
            .to_ambiguous_timestamp(local)
            .unambiguous()
            .unwrap_err()
            .to_string();
        assert_eq!(
            analyze_typed(Date::MIN, &utc, 30, &[], false, now).unwrap_err(),
            ScheduleError::ResolveSlot {
                local,
                detail: slot_detail.clone()
            }
        );
        assert_eq!(
            analyze(Date::MIN, &utc, 30, &[], false, now).unwrap_err(),
            slot_detail
        );
    }

    #[test]
    fn off_grid_boundary_and_fractional_offsets() {
        let kathmandu = zone("Asia/Kathmandu").unwrap();
        let windows = Windows::parse(&member(
            "A",
            "S",
            "Asia/Kathmandu",
            ("09:00", "17:45"),
            ("08:00", "19:00"),
        ))
        .unwrap();
        let start = timestamp("2026-11-27T11:45:00Z");
        assert_eq!(
            windows
                .impact(&kathmandu, start, timestamp("2026-11-27T12:15:00Z"))
                .unwrap(),
            (Tier::Stretch, false)
        );
        assert_eq!(
            windows
                .impact(&kathmandu, start, timestamp("2026-11-27T12:00:00Z"))
                .unwrap(),
            (Tier::Core, false)
        );
        let m = member(
            "A",
            "S",
            "Asia/Kathmandu",
            ("09:00", "17:45"),
            ("08:00", "19:00"),
        );
        let (label, tier) = current_status(&m, timestamp("2026-11-27T12:00:01Z")).unwrap();
        assert_eq!(label, "Fri 2026-11-27 17:45:01 UTC+05:45");
        assert_eq!(tier, Tier::Stretch);
    }

    #[test]
    fn weekend_midnight_is_half_open() {
        let utc = zone("UTC").unwrap();
        let windows = Windows::parse(&member(
            "A",
            "S",
            "UTC",
            ("23:00", "01:00"),
            ("23:00", "01:00"),
        ))
        .unwrap();
        let start = timestamp("2026-11-27T23:45:00Z");
        let ending_midnight = windows
            .impact(&utc, start, timestamp("2026-11-28T00:00:00Z"))
            .unwrap();
        let crossing = windows
            .impact(&utc, start, timestamp("2026-11-28T00:15:00Z"))
            .unwrap();
        assert_eq!(ending_midnight, (Tier::Core, false));
        assert_eq!(crossing, (Tier::Off, true));
        let mut totals = Totals::default();
        totals.add(crossing.0, crossing.1);
        assert_eq!(
            (totals.core, totals.stretch, totals.off, totals.weekend),
            (0, 0, 1, 1)
        );
        assert_eq!(totals.score(), Some(0));
    }

    #[test]
    fn weekend_status_uses_each_members_local_day() {
        let utc = zone("UTC").unwrap();
        let london = member("London", "S", "UTC", ("09:00", "17:00"), ("08:00", "18:00"));
        let tokyo = member(
            "Tokyo",
            "S",
            "Asia/Tokyo",
            ("00:00", "02:00"),
            ("00:00", "02:00"),
        );
        let friday = timestamp("2026-11-27T16:00:00Z");
        let saturday = timestamp("2026-11-28T09:00:00Z");
        assert_eq!(current_status(&london, friday).unwrap().1, Tier::Core);
        assert_eq!(current_status(&tokyo, friday).unwrap().1, Tier::Off);
        assert_eq!(current_status(&london, saturday).unwrap().1, Tier::Off);
        assert_eq!(
            current_status_relative(&london, saturday, &utc).unwrap(),
            ("Sat 09:00 Offset +00:00".into(), Tier::Off)
        );
        assert_eq!(
            current_status(&london, timestamp("2026-11-29T08:30:00Z"))
                .unwrap()
                .1,
            Tier::Off
        );
        assert_eq!(
            current_status(&london, timestamp("2026-11-30T08:30:00Z"))
                .unwrap()
                .1,
            Tier::Stretch
        );
        assert_eq!(
            current_status(&london, timestamp("2026-11-30T09:00:00Z"))
                .unwrap()
                .1,
            Tier::Core
        );
    }

    #[test]
    fn weekend_scoring_is_independent_of_legacy_flag() {
        let utc = zone("UTC").unwrap();
        let members = [
            member("UTC", "A", "UTC", ("23:00", "01:00"), ("23:00", "01:00")),
            member(
                "Kathmandu",
                "A",
                "Asia/Kathmandu",
                ("00:00", "09:00"),
                ("00:00", "09:00"),
            ),
            member(
                "New York",
                "B",
                "America/New_York",
                ("18:00", "20:00"),
                ("18:00", "20:00"),
            ),
        ];
        let now = timestamp("2026-11-26T00:00:00Z");
        let disabled = analyze(date(2026, 11, 27), &utc, 60, &members, false, now).unwrap();
        let enabled = analyze(date(2026, 11, 27), &utc, 60, &members, true, now).unwrap();
        assert_eq!(disabled.ranked, enabled.ranked);
        for (a, b) in disabled.slots.iter().zip(&enabled.slots) {
            assert_eq!(a.label, b.label);
            assert_eq!(
                summary(a.meeting.as_ref().unwrap(), "UTC", 60),
                summary(b.meeting.as_ref().unwrap(), "UTC", 60)
            );
        }
        let meeting = slot(&disabled, "23:30");
        assert_eq!(
            (
                meeting.totals.core,
                meeting.totals.stretch,
                meeting.totals.off,
                meeting.totals.weekend,
                meeting.totals.score()
            ),
            (1, 0, 2, 2, Some(33))
        );
        assert_eq!(meeting.squads[0].name, "A");
        assert_eq!(
            (
                meeting.squads[0].totals.off,
                meeting.squads[0].totals.weekend,
                meeting.squads[0].totals.score()
            ),
            (2, 2, Some(0))
        );
        assert!(
            meeting.squads[0]
                .members
                .iter()
                .all(|p| p.tier == Tier::Off && p.weekend)
        );
        assert_eq!(meeting.squads[1].name, "B");
        assert_eq!(
            (
                meeting.squads[1].members[0].tier,
                meeting.squads[1].members[0].weekend
            ),
            (Tier::Core, false)
        );
        let text = summary(meeting, "UTC", 60);
        assert!(text.contains("Overall: 33% (Working 1, Stretch 0, Off-Hours 2, Weekend 2)"));
        assert!(text.contains("A: 0% (2 people; Working 0, Stretch 0, Off-Hours 2, Weekend 2)"));
        assert!(text.contains("— Off-Hours (weekend)"));
        let ending = analyze(date(2026, 11, 27), &utc, 30, &members, false, now).unwrap();
        let person = slot(&ending, "23:30").squads[0]
            .members
            .iter()
            .find(|p| p.name == "UTC")
            .unwrap();
        assert_eq!((person.tier, person.weekend), (Tier::Core, false));
    }

    #[test]
    fn weekend_boundaries_include_any_fraction_and_dst_date_jump() {
        let windows = Windows::parse(&member(
            "A",
            "S",
            "UTC",
            ("23:00", "01:00"),
            ("23:00", "01:00"),
        ))
        .unwrap();
        let utc = zone("UTC").unwrap();
        let start = timestamp("2026-11-27T23:59:59.9Z");
        let midnight = timestamp("2026-11-28T00:00:00Z");
        assert_eq!(
            windows.impact(&utc, start, midnight).unwrap(),
            (Tier::Core, false)
        );
        assert_eq!(
            windows
                .impact(&utc, start, timestamp("2026-11-28T00:00:00.000000001Z"))
                .unwrap(),
            (Tier::Off, true)
        );
        assert_eq!(
            windows.impact(&utc, midnight, midnight).unwrap(),
            (Tier::Core, false)
        );
        assert_eq!(
            windows
                .impact(
                    &utc,
                    timestamp("2026-11-29T23:59:59.999999999Z"),
                    timestamp("2026-11-30T00:00:00.000000001Z")
                )
                .unwrap(),
            (Tier::Off, true)
        );
        assert_eq!(
            windows
                .impact(
                    &utc,
                    timestamp("2026-11-30T00:00:00Z"),
                    timestamp("2026-11-30T00:00:01Z")
                )
                .unwrap(),
            (Tier::Core, false)
        );
        let apia = zone("Pacific/Apia").unwrap();
        let before = timestamp("2011-12-30T09:59:59.9Z");
        let transition = timestamp("2011-12-30T10:00:00Z");
        assert_eq!(
            windows.impact(&apia, before, transition).unwrap(),
            (Tier::Core, false)
        );
        assert_eq!(
            windows
                .impact(&apia, before, timestamp("2011-12-30T10:00:00.000000001Z"))
                .unwrap(),
            (Tier::Off, true)
        );
    }

    #[test]
    fn gaps_folds_and_transition_inside_interval() {
        let ny = zone("America/New_York").unwrap();
        let m = member(
            "A",
            "S",
            "America/New_York",
            ("01:00", "01:45"),
            ("01:00", "01:45"),
        );
        let spring = analyze(
            date(2026, 3, 8),
            &ny,
            60,
            &[m],
            false,
            timestamp("2026-01-01T00:00:00Z"),
        )
        .unwrap();
        assert!(
            spring
                .slots
                .iter()
                .find(|s| s.label == "02:00")
                .unwrap()
                .meeting
                .is_none()
        );
        let first = slot(&spring, "01:30");
        assert_eq!(first.start, timestamp("2026-03-08T06:30:00Z"));
        assert_eq!(first.end, timestamp("2026-03-08T07:30:00Z"));
        assert_eq!(first.local_range, "Sun 01:30–03:30 (UTC-05:00 → UTC-04:00)");
        assert_eq!(
            first.squads[0].members[0].local_range,
            "Sun 01:30–03:30 Offset +00:00"
        );
        assert_eq!(first.totals.score(), Some(0));
        let m = member(
            "A",
            "S",
            "America/New_York",
            ("01:00", "01:45"),
            ("01:00", "01:45"),
        );
        let fall = analyze(
            date(2026, 11, 1),
            &ny,
            60,
            &[m],
            false,
            timestamp("2026-01-01T00:00:00Z"),
        )
        .unwrap();
        let early = slot(&fall, "01:30 -04:00");
        let late = slot(&fall, "01:30 -05:00");
        assert_eq!(early.start, timestamp("2026-11-01T05:30:00Z"));
        assert_eq!(late.start, timestamp("2026-11-01T06:30:00Z"));
        assert_eq!(early.squads[0].members[0].tier, Tier::Off);
        assert_eq!(early.local_range, "Sun 01:30–01:30 (UTC-04:00 → UTC-05:00)");
        assert_eq!(fall.slots.len(), 50);
    }

    #[test]
    fn southern_dst_transitions_in_overnight_windows() {
        for (name, start, transition, end, before, after) in [
            (
                "Australia/Sydney",
                "2026-10-03T15:55:00Z",
                "2026-10-03T16:00:00Z",
                "2026-10-03T16:15:00Z",
                "+10:00",
                "+11:00",
            ),
            (
                "Australia/Sydney",
                "2026-04-04T15:55:00Z",
                "2026-04-04T16:00:00Z",
                "2026-04-04T16:15:00Z",
                "+11:00",
                "+10:00",
            ),
            (
                "America/Sao_Paulo",
                "2018-11-04T02:55:00Z",
                "2018-11-04T03:00:00Z",
                "2018-11-04T03:15:00Z",
                "-03:00",
                "-02:00",
            ),
        ] {
            let tz = zone(name).unwrap();
            let m = member("A", "S", name, ("23:00", "03:00"), ("22:00", "04:00"));
            let windows = Windows::parse(&m).unwrap();
            let start = timestamp(start);
            let transition = timestamp(transition);
            assert_eq!(offset_label(&tz, start), before, "{name}");
            assert_eq!(offset_label(&tz, transition), after, "{name}");
            assert_eq!(
                windows.impact(&tz, start, transition).unwrap(),
                (Tier::Off, true),
                "{name}"
            );
            assert_eq!(
                windows.impact(&tz, start, timestamp(end)).unwrap(),
                (Tier::Off, true),
                "{name}"
            );
        }
    }

    #[test]
    fn quarter_hour_midnight_weekend_ranking() {
        let utc = zone("UTC").unwrap();
        let m = member(
            "A",
            "S",
            "Asia/Kathmandu",
            ("00:15", "00:45"),
            ("23:15", "00:45"),
        );
        let windows = Windows::parse(&m).unwrap();
        let kathmandu = zone(&m.tz).unwrap();
        assert_eq!(
            windows
                .impact(
                    &kathmandu,
                    timestamp("2026-11-27T18:00:00Z"),
                    timestamp("2026-11-27T18:15:00Z"),
                )
                .unwrap(),
            (Tier::Stretch, false)
        );
        let day = analyze(
            date(2026, 11, 27),
            &utc,
            30,
            &[m],
            true,
            timestamp("2026-11-27T00:00:00Z"),
        )
        .unwrap();
        let weekday = slot(&day, "17:30");
        let early = slot(&day, "18:00");
        let late = slot(&day, "18:30");
        assert_eq!(weekday.squads[0].members[0].tier, Tier::Stretch);
        assert_eq!(early.squads[0].members[0].tier, Tier::Off);
        assert_eq!(late.squads[0].members[0].tier, Tier::Off);
        assert_eq!((early.totals.weekend, late.totals.weekend), (1, 1));
        assert_eq!(
            (
                weekday.totals.score(),
                early.totals.score(),
                late.totals.score()
            ),
            (Some(50), Some(0), Some(0))
        );
        assert_eq!(day.slots[day.ranked[0]].label, "17:30");
    }

    #[test]
    fn human_readable_ranges_and_now_markers() {
        let utc = zone("UTC").unwrap();
        let members = [member(
            "A",
            "S",
            "UTC",
            ("09:00", "17:00"),
            ("07:00", "20:00"),
        )];
        let now = timestamp("2026-11-27T10:15:00Z");
        let day = analyze(date(2026, 11, 27), &utc, 60, &members, true, now).unwrap();
        let s_0930 = day.slots.iter().find(|s| s.label == "09:30").unwrap();
        let s_1000 = day.slots.iter().find(|s| s.label == "10:00").unwrap();
        let s_1030 = day.slots.iter().find(|s| s.label == "10:30").unwrap();
        let s_2330 = day.slots.iter().find(|s| s.label == "23:30").unwrap();
        assert!(s_0930.is_past && !s_0930.is_now);
        assert!(s_1000.is_now && !s_1000.is_past);
        assert!(!s_1030.is_past && !s_1030.is_now);
        assert_eq!(
            s_1000.meeting.as_ref().unwrap().local_range,
            "Fri 10:00–11:00"
        );
        assert_eq!(
            s_2330.meeting.as_ref().unwrap().local_range,
            "Fri 23:30 – Sat 00:30"
        );
        assert_eq!(utc_label(now), "Fri 2026-11-27 10:15 UTC");
        assert_eq!(offset_minutes(&zone("Asia/Kathmandu").unwrap(), now), 345);
        assert_eq!(
            offset_text(&zone("Asia/Kathmandu").unwrap(), now),
            "UTC+05:45"
        );
    }

    #[test]
    fn relative_ranges_status_and_summary() {
        let ny = zone("America/New_York").unwrap();
        let kathmandu = zone("Asia/Kathmandu").unwrap();
        let members = [
            member(
                "Kathmandu",
                "S",
                "Asia/Kathmandu",
                ("09:00", "17:00"),
                ("08:00", "18:00"),
            ),
            member(
                "New York",
                "S",
                "America/New_York",
                ("09:00", "17:00"),
                ("08:00", "18:00"),
            ),
        ];
        let now = timestamp("2026-11-27T15:00:01Z");
        let day = analyze(date(2026, 11, 27), &ny, 60, &members, false, now).unwrap();
        let meeting = slot(&day, "10:00");
        assert_eq!(meeting.local_range, "Fri 10:00–11:00");
        assert_eq!(meeting.start, timestamp("2026-11-27T15:00:00Z"));
        assert_eq!(meeting.end, timestamp("2026-11-27T16:00:00Z"));
        let people = &meeting.squads[0].members;
        let ktm = people.iter().find(|p| p.name == "Kathmandu").unwrap();
        assert_eq!(ktm.local_range, "Fri 20:45–21:45 Offset +10:45");
        assert_eq!(ktm.offset_label, "Offset +10:45");
        assert_eq!(ktm.offset_minutes, 345);
        let new_york = people.iter().find(|p| p.name == "New York").unwrap();
        assert_eq!(new_york.offset_label, "Offset +00:00");
        assert_eq!(new_york.offset_minutes, -300);
        assert_eq!(
            current_status_relative(&members[0], now, &ny).unwrap(),
            ("Fri 20:45 Offset +10:45".into(), Tier::Off)
        );
        assert_eq!(
            current_status_relative(&members[1], now, &kathmandu).unwrap(),
            ("Fri 10:00 Offset -10:45".into(), Tier::Core)
        );
        assert_eq!(
            hero_time_range(&ny, meeting.start, meeting.end),
            ("Fri 10:00–11:00".into(), "Offset +00:00".into())
        );
        let text = summary(meeting, "America/New_York", 60);
        assert!(text.contains("Reference date: 2026-11-27"));
        assert!(text.contains("UTC start: Fri 2026-11-27 15:00 UTC"));
        assert!(text.contains("UTC end: Fri 2026-11-27 16:00 UTC"));
        assert!(text.contains("Fri 20:45–21:45 Offset +10:45 (2026-11-27)"));
        assert!(text.contains("Overall: 50% (Working 1, Stretch 0, Off-Hours 1, Weekend 0)"));
        assert!(text.contains("S: 50% (2 people; Working 1, Stretch 0, Off-Hours 1, Weekend 0)"));
        assert!(text.contains("New York: Fri 10:00–11:00 Offset +00:00 (2026-11-27) — Working"));

        let participant_midnight = slot(&day, "13:00");
        let ktm = participant_midnight.squads[0]
            .members
            .iter()
            .find(|p| p.name == "Kathmandu")
            .unwrap();
        assert_eq!(ktm.local_range, "Fri 23:45 – Sat 00:45 Offset +10:45");
        assert!(
            summary(participant_midnight, "America/New_York", 60)
                .contains("Fri 23:45 – Sat 00:45 Offset +10:45 (2026-11-27 → 2026-11-28)")
        );
        let reverse = analyze(date(2026, 11, 27), &kathmandu, 60, &members, false, now).unwrap();
        let new_york = slot(&reverse, "20:30").squads[0]
            .members
            .iter()
            .find(|p| p.name == "New York")
            .unwrap();
        assert_eq!(new_york.local_range, "Fri 09:45–10:45 Offset -10:45");
        assert_eq!(new_york.offset_label, "Offset -10:45");

        let midnight = slot(&day, "23:30");
        assert_eq!(midnight.local_range, "Fri 23:30 – Sat 00:30");
        assert_eq!(
            hero_time_range(&ny, midnight.start, midnight.end),
            ("Fri 23:30 – Sat 00:30".into(), "Offset +00:00".into())
        );
        let text = summary(midnight, "America/New_York", 60);
        assert!(text.contains("Reference date: 2026-11-27 → 2026-11-28"));
        assert!(text.contains("UTC start: Sat 2026-11-28 04:30 UTC"));
        assert!(text.contains("UTC end: Sat 2026-11-28 05:30 UTC"));
    }

    #[test]
    fn relative_offsets_follow_both_zones_across_dst() {
        let ny = zone("America/New_York").unwrap();
        let kathmandu = zone("Asia/Kathmandu").unwrap();
        let utc = zone("UTC").unwrap();
        let ktm_member = member(
            "K",
            "S",
            "Asia/Kathmandu",
            ("09:00", "17:00"),
            ("08:00", "18:00"),
        );
        let ny_member = member(
            "N",
            "S",
            "America/New_York",
            ("01:00", "04:00"),
            ("01:00", "04:00"),
        );
        let now = timestamp("2026-01-01T00:00:00Z");
        let spring = analyze(
            date(2026, 3, 8),
            &ny,
            60,
            &[ktm_member.clone(), ny_member.clone()],
            false,
            now,
        )
        .unwrap();
        let meeting = slot(&spring, "01:30");
        let ktm = meeting.squads[0]
            .members
            .iter()
            .find(|p| p.name == "K")
            .unwrap();
        assert_eq!(
            ktm.local_range,
            "Sun 12:15 Offset +10:45 – 13:15 Offset +09:45"
        );
        assert_eq!(ktm.offset_label, "Offset +10:45 → +09:45");
        assert!(
            summary(meeting, "America/New_York", 60)
                .contains("Sun 12:15 Offset +10:45 – 13:15 Offset +09:45")
        );
        assert_eq!(ktm.offset_minutes, 345);
        assert_eq!(
            current_status_relative(&ktm_member, meeting.start, &ny)
                .unwrap()
                .0,
            "Sun 12:15 Offset +10:45"
        );
        assert_eq!(
            current_status_relative(&ktm_member, meeting.end, &ny)
                .unwrap()
                .0,
            "Sun 13:15 Offset +09:45"
        );
        let own = meeting.squads[0]
            .members
            .iter()
            .find(|p| p.name == "N")
            .unwrap();
        assert_eq!(own.offset_label, "Offset +00:00");
        assert_eq!(own.local_range, "Sun 01:30–03:30 Offset +00:00");

        let spring_utc = analyze(
            date(2026, 3, 8),
            &utc,
            60,
            std::slice::from_ref(&ny_member),
            false,
            now,
        )
        .unwrap();
        let person = &slot(&spring_utc, "06:30").squads[0].members[0];
        assert_eq!(
            person.local_range,
            "Sun 01:30 Offset -05:00 – 03:30 Offset -04:00"
        );
        assert_eq!(person.offset_label, "Offset -05:00 → -04:00");
        let end_transition = analyze(
            date(2026, 3, 8),
            &utc,
            30,
            std::slice::from_ref(&ny_member),
            false,
            now,
        )
        .unwrap();
        let person = &slot(&end_transition, "06:30").squads[0].members[0];
        assert_eq!(
            person.local_range,
            "Sun 01:30 Offset -05:00 – 03:00 Offset -04:00"
        );
        assert_eq!(person.offset_label, "Offset -05:00 → -04:00");
        let detroit = member(
            "D",
            "S",
            "America/Detroit",
            ("01:00", "04:00"),
            ("01:00", "04:00"),
        );
        let simultaneous = analyze(date(2026, 3, 8), &ny, 60, &[detroit], false, now).unwrap();
        assert_eq!(
            slot(&simultaneous, "01:30").squads[0].members[0].offset_label,
            "Offset +00:00"
        );
        let fall = analyze(date(2026, 11, 1), &ny, 60, &[ktm_member], false, now).unwrap();
        let early = slot(&fall, "01:30 -04:00");
        let person = &early.squads[0].members[0];
        assert_eq!(
            person.local_range,
            "Sun 11:15 Offset +09:45 – 12:15 Offset +10:45"
        );
        assert_eq!(person.offset_label, "Offset +09:45 → +10:45");
        let text = summary(early, "America/New_York", 60);
        assert!(text.contains("UTC start: Sun 2026-11-01 05:30 UTC"));
        assert!(text.contains("UTC end: Sun 2026-11-01 06:30 UTC"));

        let same = analyze(date(2026, 3, 8), &ny, 60, &[ny_member], false, now).unwrap();
        assert_eq!(
            slot(&same, "01:30").squads[0].members[0].offset_label,
            "Offset +00:00"
        );
        assert_eq!(
            relative_offset(&ny, &kathmandu, timestamp("2026-03-08T07:00:00Z")),
            "-09:45"
        );
    }

    #[test]
    fn historical_second_offset_and_mid_interval_transition() {
        let monrovia = zone("Africa/Monrovia").unwrap();
        let m = member(
            "A",
            "S",
            "Africa/Monrovia",
            ("23:00", "00:30"),
            ("23:00", "00:30"),
        );
        let windows = Windows::parse(&m).unwrap();
        let start = timestamp("1972-01-07T00:44:00Z");
        let transition = timestamp("1972-01-07T00:44:30Z");
        let end = timestamp("1972-01-07T00:45:00Z");
        assert_eq!(offset_label(&monrovia, start), "-00:44:30");
        assert_eq!(
            relative_offset(&monrovia, &zone("Asia/Kathmandu").unwrap(), start),
            "-06:14:30"
        );
        assert_eq!(
            relative_offset_range(&monrovia, &TimeZone::UTC, start, end),
            "Offset -00:44:30 → +00:00"
        );
        assert_eq!(
            windows.impact(&monrovia, start, transition).unwrap().0,
            Tier::Core
        );
        assert_eq!(windows.impact(&monrovia, start, end).unwrap().0, Tier::Off);
    }

    #[test]
    fn boundary_evaluation_matches_second_oracle() {
        let cases = [
            ("America/New_York", "2026-11-01T05:30:00Z"),
            ("America/New_York", "2026-03-08T06:30:00Z"),
            ("Africa/Monrovia", "1972-01-07T00:15:30Z"),
            ("Asia/Kathmandu", "2026-11-27T17:45:00Z"),
        ];
        let windows = Windows::parse(&member(
            "A",
            "S",
            "UTC",
            ("01:00", "01:45"),
            ("23:00", "02:15"),
        ))
        .unwrap();
        for (name, value) in cases {
            let tz = zone(name).unwrap();
            let start = timestamp(value);
            let end = start.checked_add(SignedDuration::from_secs(5400)).unwrap();
            let mut expected = (Tier::Core, false);
            for second in 0..5400 {
                let dt = tz.to_datetime(
                    start
                        .checked_add(SignedDuration::from_secs(second))
                        .unwrap(),
                );
                expected.0 = expected.0.max(windows.tier(dt));
                expected.1 |= matches!(dt.weekday(), Weekday::Saturday | Weekday::Sunday);
            }
            assert_eq!(
                windows.impact(&tz, start, end).unwrap(),
                expected,
                "{name} {value}"
            );
        }
    }

    #[test]
    fn skipped_date_and_fold_recommendations() {
        let apia = zone("Pacific/Apia").unwrap();
        let day = analyze(
            date(2011, 12, 30),
            &apia,
            30,
            &[],
            false,
            timestamp("2011-12-01T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(day.slots.len(), 48);
        assert!(day.slots.iter().all(|slot| slot.meeting.is_none()));
        assert!(day.ranked.is_empty());
        assert_eq!(
            closest_start(timestamp("2011-12-30T09:45:00Z"), &apia, true),
            Some(timestamp("2011-12-30T10:00:00Z"))
        );
        let ny = zone("America/New_York").unwrap();
        let m = member(
            "A",
            "S",
            "America/New_York",
            ("01:00", "02:00"),
            ("01:00", "02:00"),
        );
        let now = timestamp("2026-11-01T05:45:00Z");
        let day = analyze(date(2026, 11, 1), &ny, 30, &[m], false, now).unwrap();
        assert_eq!(day.slots[day.ranked[0]].label, "01:00 -05:00");
        assert!(
            day.ranked
                .iter()
                .all(|&index| day.slots[index].meeting.as_ref().unwrap().start >= now)
        );
    }

    #[test]
    fn nearest_instants_and_upcoming_ranking() {
        let ny = zone("America/New_York").unwrap();
        let first_145 = timestamp("2026-11-01T05:45:00Z");
        assert_eq!(
            closest_start(first_145, &ny, true),
            Some(timestamp("2026-11-01T06:00:00Z"))
        );
        assert_eq!(
            closest_start(first_145, &ny, false),
            Some(timestamp("2026-11-01T05:30:00Z"))
        );
        let exact = timestamp("2026-11-01T06:00:00Z");
        assert_eq!(closest_start(exact, &ny, true), Some(exact));
        assert_eq!(closest_start(exact, &ny, false), Some(exact));
        let jump = timestamp("2026-03-08T07:00:00Z");
        assert_eq!(closest_start(jump, &ny, false), Some(jump));
        assert_eq!(
            closest_start(timestamp("2026-03-08T06:59:59Z"), &ny, true),
            Some(jump)
        );
        assert_eq!(
            closest_start(timestamp("2026-03-08T07:00:01Z"), &ny, false),
            Some(jump)
        );
        let utc = zone("UTC").unwrap();
        let m = member("A", "S", "UTC", ("10:00", "11:00"), ("10:00", "11:00"));
        let result = analyze(
            date(2026, 11, 27),
            &utc,
            30,
            &[m],
            false,
            timestamp("2026-11-27T10:00:01Z"),
        )
        .unwrap();
        assert!(
            result
                .ranked
                .iter()
                .all(|&i| result.slots[i].meeting.as_ref().unwrap().start
                    >= timestamp("2026-11-27T10:00:01Z"))
        );
        let old = analyze(
            date(2026, 11, 26),
            &utc,
            30,
            &[],
            false,
            timestamp("2026-11-27T10:00:01Z"),
        )
        .unwrap();
        assert!(old.historical);
        assert!(old.ranked.is_empty());
        assert_eq!(slot(&old, "10:00").totals.score(), None);
        assert_eq!(
            closest_start(timestamp("2026-11-27T23:59:59Z"), &utc, true),
            Some(timestamp("2026-11-28T00:00:00Z"))
        );
        assert_eq!(
            closest_start(timestamp("2026-11-28T00:00:00Z"), &utc, false),
            Some(timestamp("2026-11-28T00:00:00Z"))
        );
    }

    #[test]
    fn next_24_hours_standard_boundaries_seconds_and_durations() {
        let utc = zone("UTC").unwrap();
        let now = timestamp("2026-11-27T10:00:00Z");
        for duration in [30, 60, 90] {
            let result = analyze_next_24_hours(now, &utc, duration, &[]).unwrap();
            assert_eq!(result.slots.len(), 48);
            assert!(result.ranked.is_empty());
            assert!(!result.historical);
            assert!(result.slots.iter().all(|slot| !slot.is_past));
            assert!(result.slots[0].is_now);
            assert_eq!(result.slots[0].label, "Fri 2026-11-27 10:00 UTC+00:00");
            assert_eq!(
                result.slots.last().unwrap().label,
                "Sat 2026-11-28 09:30 UTC+00:00"
            );
            let first = result.slots[0].meeting.as_ref().unwrap();
            assert_eq!(first.start, now);
            assert_eq!(
                first.end,
                now.checked_add(SignedDuration::from_secs(i64::from(duration) * 60))
                    .unwrap()
            );
            let last = result.slots.last().unwrap().meeting.as_ref().unwrap();
            assert_eq!(last.start, timestamp("2026-11-28T09:30:00Z"));
            if duration == 30 {
                assert_eq!(last.end, timestamp("2026-11-28T10:00:00Z"));
            } else {
                assert!(last.end > timestamp("2026-11-28T10:00:00Z"));
            }
            assert!(result.slots.windows(2).all(|pair| {
                pair[0].meeting.as_ref().unwrap().start < pair[1].meeting.as_ref().unwrap().start
            }));
            assert!(result.slots.iter().all(|slot| {
                let meeting = slot.meeting.as_ref().unwrap();
                meeting.start >= now && meeting.start < timestamp("2026-11-28T10:00:00Z")
            }));
        }
        let seconds =
            analyze_next_24_hours(timestamp("2026-11-27T10:00:01Z"), &utc, 60, &[]).unwrap();
        assert_eq!(seconds.slots.len(), 48);
        assert!(!seconds.slots[0].is_now);
        assert_eq!(
            seconds.slots[0].meeting.as_ref().unwrap().start,
            timestamp("2026-11-27T10:30:00Z")
        );
        assert_eq!(
            seconds
                .slots
                .last()
                .unwrap()
                .meeting
                .as_ref()
                .unwrap()
                .start,
            timestamp("2026-11-28T10:00:00Z")
        );
        assert!(analyze_next_24_hours(now, &utc, 45, &[]).is_err());
    }

    #[test]
    fn next_24_hours_spring_gap_and_fall_fold() {
        let ny = zone("America/New_York").unwrap();
        let spring =
            analyze_next_24_hours(timestamp("2026-03-08T05:45:00Z"), &ny, 60, &[]).unwrap();
        assert_eq!(spring.slots.len(), 48);
        assert_eq!(spring.slots[0].label, "Sun 2026-03-08 01:00 UTC-05:00");
        assert_eq!(
            spring.slots.last().unwrap().label,
            "Mon 2026-03-09 01:30 UTC-04:00"
        );
        assert!(
            spring
                .slots
                .iter()
                .all(|slot| !slot.label.contains("Sun 2026-03-08 02:"))
        );
        let fall = analyze_next_24_hours(timestamp("2026-11-01T04:45:00Z"), &ny, 30, &[]).unwrap();
        assert_eq!(fall.slots.len(), 48);
        let labels: Vec<&str> = fall.slots.iter().map(|slot| slot.label.as_str()).collect();
        assert_eq!(
            &labels[..4],
            [
                "Sun 2026-11-01 01:00 UTC-04:00",
                "Sun 2026-11-01 01:30 UTC-04:00",
                "Sun 2026-11-01 01:00 UTC-05:00",
                "Sun 2026-11-01 01:30 UTC-05:00",
            ]
        );
        assert_eq!(
            fall.slots.last().unwrap().meeting.as_ref().unwrap().start,
            timestamp("2026-11-02T04:30:00Z")
        );
        assert!(fall.slots.windows(2).all(|pair| {
            pair[0].meeting.as_ref().unwrap().start < pair[1].meeting.as_ref().unwrap().start
        }));
    }

    #[test]
    fn next_24_hours_half_and_quarter_hour_reference_zones() {
        for (name, now, first, last, offset) in [
            (
                "Asia/Kolkata",
                "2026-11-27T04:59:30Z",
                "2026-11-27T05:00:00Z",
                "2026-11-28T04:30:00Z",
                "+05:30",
            ),
            (
                "Asia/Kathmandu",
                "2026-11-27T04:44:30Z",
                "2026-11-27T04:45:00Z",
                "2026-11-28T04:15:00Z",
                "+05:45",
            ),
        ] {
            let tz = zone(name).unwrap();
            let result = analyze_next_24_hours(timestamp(now), &tz, 90, &[]).unwrap();
            assert_eq!(result.slots.len(), 48);
            assert_eq!(
                result.slots[0].label,
                format!("Fri 2026-11-27 10:30 UTC{offset}")
            );
            assert_eq!(
                result.slots[0].meeting.as_ref().unwrap().start,
                timestamp(first)
            );
            assert_eq!(
                result.slots.last().unwrap().meeting.as_ref().unwrap().start,
                timestamp(last)
            );
        }
    }

    #[test]
    fn next_24_hours_skipped_reference_date() {
        let apia = zone("Pacific/Apia").unwrap();
        let result =
            analyze_next_24_hours(timestamp("2011-12-29T22:00:00Z"), &apia, 30, &[]).unwrap();
        assert_eq!(result.slots.len(), 48);
        assert_eq!(result.slots[0].label, "Thu 2011-12-29 12:00 UTC-10:00");
        assert_eq!(
            result.slots.last().unwrap().label,
            "Sat 2011-12-31 11:30 UTC+14:00"
        );
        assert!(
            result
                .slots
                .iter()
                .all(|slot| { !slot.label.contains("2011-12-30") && slot.meeting.is_some() })
        );
    }

    #[test]
    fn next_24_hours_weekend_and_group_score_parity() {
        let utc = zone("UTC").unwrap();
        let members = [
            member("UTC", "A", "UTC", ("23:00", "01:00"), ("23:00", "01:00")),
            member(
                "Kathmandu",
                "A",
                "Asia/Kathmandu",
                ("00:00", "09:00"),
                ("00:00", "09:00"),
            ),
            member(
                "New York",
                "B",
                "America/New_York",
                ("18:00", "20:00"),
                ("18:00", "20:00"),
            ),
        ];
        let now = timestamp("2026-11-27T22:45:00Z");
        let result = analyze_next_24_hours(now, &utc, 60, &members).unwrap();
        for slot in &result.slots {
            let meeting = slot.meeting.as_ref().unwrap();
            let date = utc.to_datetime(meeting.start).date();
            let day = analyze(date, &utc, 60, &members, true, now).unwrap();
            let expected = day
                .slots
                .iter()
                .filter_map(|slot| slot.meeting.as_ref())
                .find(|expected| expected.start == meeting.start)
                .unwrap();
            assert_eq!(summary(meeting, "UTC", 60), summary(expected, "UTC", 60));
        }
        let weekend = slot(&result, "Fri 2026-11-27 23:30 UTC+00:00");
        assert_eq!(
            (
                weekend.totals.core,
                weekend.totals.stretch,
                weekend.totals.off,
                weekend.totals.weekend,
                weekend.totals.score()
            ),
            (1, 0, 2, 2, Some(33))
        );
        assert_eq!(weekend.squads[0].totals.score(), Some(0));
        assert_eq!(weekend.squads[1].totals.score(), Some(100));
        assert!(
            weekend.squads[0]
                .members
                .iter()
                .all(|person| person.tier == Tier::Off && person.weekend)
        );
    }

    #[test]
    fn attendee_weight_squad_order_and_summary() {
        let utc = zone("UTC").unwrap();
        let members = [
            member("Core A", "A", "UTC", ("10:00", "11:00"), ("10:00", "11:00")),
            member("Off A", "A", "UTC", ("12:00", "13:00"), ("12:00", "13:00")),
            member("Core B", "B", "UTC", ("10:00", "11:00"), ("10:00", "11:00")),
        ];
        let result = analyze(
            date(2026, 11, 27),
            &utc,
            30,
            &members,
            false,
            timestamp("2026-11-26T00:00:00Z"),
        )
        .unwrap();
        let meeting = slot(&result, "10:00");
        assert_eq!(meeting.totals.score(), Some(67));
        assert_eq!(meeting.squads[0].name, "A");
        assert_eq!(meeting.squads[0].totals.score(), Some(50));
        assert_eq!(meeting.squads[1].totals.score(), Some(100));
        assert_eq!(meeting.squads[0].members[0].name, "Off A");
        let text = summary(meeting, "UTC", 30);
        assert_eq!(Tier::Core.to_string(), "Working");
        for part in [
            "2026-11-27",
            "10:00",
            "10:30",
            "UTC",
            "30 minutes",
            "67%",
            "50%",
            "Off A",
            "Working 2",
            "Off-Hours",
        ] {
            assert!(text.contains(part), "missing {part}: {text}");
        }
    }

    #[test]
    fn rounded_scores_and_ranking_tiebreaks() {
        let mut one_eighth = Totals::default();
        one_eighth.add(Tier::Core, false);
        for _ in 0..7 {
            one_eighth.add(Tier::Off, false);
        }
        assert_eq!(one_eighth.score(), Some(13));
        let mut a = Totals::default();
        for _ in 0..2 {
            a.add(Tier::Core, false);
        }
        for _ in 0..98 {
            a.add(Tier::Off, false);
        }
        let mut b = Totals::default();
        b.add(Tier::Core, false);
        for _ in 0..2 {
            b.add(Tier::Stretch, false);
        }
        for _ in 0..97 {
            b.add(Tier::Off, false);
        }
        assert_eq!((a.score(), b.score()), (Some(2), Some(2)));
        let meeting = |totals, start| Meeting {
            start,
            end: start,
            local_range: String::new(),
            totals,
            squads: vec![],
        };
        let early = timestamp("2026-11-27T10:00:00Z");
        let late = timestamp("2026-11-27T10:30:00Z");
        assert!(compare_meetings(&meeting(a.clone(), late), &meeting(b, early)).is_lt());
        assert!(compare_meetings(&meeting(a.clone(), early), &meeting(a, late)).is_lt());
        let mut fewer_off = Totals::default();
        fewer_off.add(Tier::Stretch, false);
        fewer_off.add(Tier::Off, false);
        let mut more_off = Totals::default();
        for _ in 0..2 {
            more_off.add(Tier::Stretch, false);
            more_off.add(Tier::Off, false);
        }
        assert_eq!((fewer_off.score(), more_off.score()), (Some(25), Some(25)));
        assert!(compare_meetings(&meeting(fewer_off, late), &meeting(more_off, early)).is_lt());
    }

    #[test]
    fn teammate_times_lists_all_teammates_sorted_by_offset_then_name() {
        let reference = zone("America/New_York").unwrap();
        let start = timestamp("2026-11-29T22:00:00Z");
        let roster = [
            member(
                "Zoe",
                "S",
                "Asia/Kolkata",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
            member(
                "Ada",
                "S",
                "America/New_York",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
            member(
                "Bob",
                "S",
                "Asia/Kolkata",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
            member(
                "Kai",
                "S",
                "Pacific/Honolulu",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
        ];
        let rows = teammate_times_at(start, &reference, &roster);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (
                rows[0].name.as_str(),
                rows[0].local_time.as_str(),
                rows[0].weekday.as_str(),
                rows[0].offset_label.as_str()
            ),
            ("Kai", "12:00", "Sun", "Offset -05:00")
        );
        assert_eq!(
            (
                rows[1].name.as_str(),
                rows[1].local_time.as_str(),
                rows[1].weekday.as_str(),
                rows[1].offset_label.as_str()
            ),
            ("Ada", "17:00", "Sun", "Offset +00:00")
        );
        assert_eq!(
            (
                rows[2].name.as_str(),
                rows[2].local_time.as_str(),
                rows[2].weekday.as_str(),
                rows[2].offset_label.as_str()
            ),
            ("Bob", "03:30", "Mon", "Offset +10:30")
        );
        assert_eq!(rows[3].name, "Zoe");
    }

    #[test]
    fn current_teammate_times_sorts_by_offset_and_reports_status() {
        let now = timestamp("2026-11-27T10:00:00Z");
        let mut stretch = member(
            "Stretch",
            "S",
            "Europe/Athens",
            ("13:00", "17:00"),
            ("11:00", "18:00"),
        );
        stretch.id = "s".into();
        let roster = [
            member("Work", "S", "UTC", ("09:00", "17:00"), ("07:00", "19:00")),
            stretch,
            member(
                "Broken",
                "S",
                "Not/A_Zone",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
            member(
                "Off",
                "S",
                "America/New_York",
                ("09:00", "17:00"),
                ("07:00", "19:00"),
            ),
        ];
        let rows = current_teammate_times(now, &roster);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            (
                rows[0].name.as_str(),
                rows[0].local_time.as_str(),
                rows[0].weekday.as_str(),
                rows[0].status.clone()
            ),
            ("Off", "05:00", "Fri", Ok(Tier::Off))
        );
        assert_eq!(
            (
                rows[1].name.as_str(),
                rows[1].local_time.as_str(),
                rows[1].weekday.as_str(),
                rows[1].status.clone()
            ),
            ("Work", "10:00", "Fri", Ok(Tier::Core))
        );
        assert_eq!(
            (
                rows[2].name.as_str(),
                rows[2].local_time.as_str(),
                rows[2].weekday.as_str(),
                rows[2].status.clone()
            ),
            ("Stretch", "12:00", "Fri", Ok(Tier::Stretch))
        );
        assert_eq!(rows[3].name, "Broken");
        assert!(rows[3].status.is_err());
    }

    #[test]
    fn meeting_timezone_groups_canonizes_sorts_and_disambiguates() {
        let mut p1 = member("id-1", "Ada", "UTC", ("09:00", "18:00"), ("07:30", "21:00"));
        p1.name = "Ada".into();
        p1.squad = "Core".into();
        p1.city = "London".into();
        let mut p2 = member("id-2", "Ada", "UTC", ("09:00", "18:00"), ("07:30", "21:00"));
        p2.name = "Ada".into();
        p2.squad = "Ops".into();
        p2.city = "_".into();
        let mut p3 = member(
            "id-3",
            "Bob",
            "Europe/London",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        p3.name = "Bob".into();
        p3.squad = "Core".into();
        let mut p4 = member(
            "id-4",
            "Zoe",
            "Asia/Calcutta",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        p4.name = "Zoe".into();
        p4.squad = "Core".into();
        let mut p5 = member(
            "id-5",
            "Amy",
            "Asia/Kolkata",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        p5.name = "Amy".into();
        p5.squad = "Core".into();
        let mut p6 = member(
            "id-6",
            "Max",
            "America/Denver",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        p6.name = "Max".into();
        p6.squad = "Core".into();
        let mut p7 = member(
            "id-7",
            "Leo",
            "America/Phoenix",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        p7.name = "Leo".into();
        p7.squad = "Core".into();

        let members = [p1, p2, p3, p4, p5, p6, p7];
        let utc = zone("UTC").unwrap();
        let start = timestamp("2026-01-15T15:00:00Z");
        let meeting = evaluate_slot(start, &utc, 60, &members).unwrap();
        let groups = meeting_timezone_groups(&meeting);

        let tz_order: Vec<&str> = groups.iter().map(|g| g.tz.as_str()).collect();
        assert_eq!(
            tz_order,
            [
                "America/Denver",
                "America/Phoenix",
                "Europe/London",
                "UTC",
                "Asia/Kolkata"
            ]
        );
        assert_eq!(groups[2].local_range, "Thu 15 Jan 15:00–16:00 (UTC+00:00)");
        assert_eq!(groups[3].local_range, "Thu 15 Jan 15:00–16:00 (UTC+00:00)");
        assert_eq!(
            groups[3]
                .participants
                .iter()
                .map(|p| p.display_name.as_str())
                .collect::<Vec<_>>(),
            ["Ada (Core)", "Ada (Ops)"]
        );
        assert_eq!(
            groups[4]
                .participants
                .iter()
                .map(|p| p.display_name.as_str())
                .collect::<Vec<_>>(),
            ["Amy", "Zoe"]
        );
    }

    #[test]
    fn meeting_timezone_groups_handles_dst_transitions_folds_and_midnight() {
        let ny = zone("America/New_York").unwrap();
        let utc = zone("UTC").unwrap();
        let m_ny = member(
            "ny",
            "Ada",
            "America/New_York",
            ("09:00", "18:00"),
            ("07:30", "21:00"),
        );
        let m_utc = member("utc", "Bob", "UTC", ("09:00", "18:00"), ("07:30", "21:00"));

        let spring_start = timestamp("2026-03-08T06:30:00Z");
        let spring_meeting =
            evaluate_slot(spring_start, &utc, 60, &[m_ny.clone(), m_utc.clone()]).unwrap();
        let spring_groups = meeting_timezone_groups(&spring_meeting);
        assert_eq!(
            spring_groups[0].local_range,
            "Sun 08 Mar 01:30 (UTC-05:00) – 03:30 (UTC-04:00)"
        );
        assert_eq!(
            spring_groups[1].local_range,
            "Sun 08 Mar 06:30–07:30 (UTC+00:00)"
        );

        let fold_early = evaluate_slot(
            timestamp("2026-11-01T05:00:00Z"),
            &ny,
            30,
            std::slice::from_ref(&m_ny),
        )
        .unwrap();
        let fold_late = evaluate_slot(timestamp("2026-11-01T06:00:00Z"), &ny, 30, &[m_ny]).unwrap();
        assert_eq!(
            meeting_timezone_groups(&fold_early)[0].local_range,
            "Sun 01 Nov 01:00–01:30 (UTC-04:00)"
        );
        assert_eq!(
            meeting_timezone_groups(&fold_late)[0].local_range,
            "Sun 01 Nov 01:00–01:30 (UTC-05:00)"
        );

        let midnight =
            evaluate_slot(timestamp("2026-11-27T23:30:00Z"), &utc, 60, &[m_utc]).unwrap();
        assert_eq!(
            meeting_timezone_groups(&midnight)[0].local_range,
            "Fri 27 Nov 23:30 – Sat 28 Nov 00:30 (UTC+00:00)"
        );
    }

    #[test]
    fn reference_time_range_omits_redundant_offset_and_disambiguates_dst() {
        let ny = zone("America/New_York").unwrap();
        let ktm = zone("Asia/Kathmandu").unwrap();
        assert_eq!(
            reference_time_range(
                &ktm,
                timestamp("2026-11-27T04:15:00Z"),
                timestamp("2026-11-27T05:15:00Z"),
            ),
            "Fri 10:00–11:00"
        );
        assert_eq!(
            reference_time_range(
                &ny,
                timestamp("2026-11-01T05:00:00Z"),
                timestamp("2026-11-01T05:30:00Z"),
            ),
            "Sun 01:00–01:30 (UTC-04:00)"
        );
        assert_eq!(
            reference_time_range(
                &ny,
                timestamp("2026-11-01T06:00:00Z"),
                timestamp("2026-11-01T06:30:00Z"),
            ),
            "Sun 01:00–01:30 (UTC-05:00)"
        );
        assert_eq!(
            reference_time_range(
                &ny,
                timestamp("2026-11-01T04:30:00Z"),
                timestamp("2026-11-01T05:30:00Z"),
            ),
            "Sun 00:30–01:30 (UTC-04:00)"
        );
    }
}
