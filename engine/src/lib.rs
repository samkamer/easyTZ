mod roster;
pub use roster::*;

use std::collections::{BTreeMap, HashMap};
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

    fn add(&mut self, tier: Tier, weekend: bool, penalize_weekend: bool) {
        match tier {
            Tier::Core => self.core += 1,
            Tier::Stretch => self.stretch += 1,
            Tier::Off => self.off += 1,
        }
        self.weekend += usize::from(weekend);
        self.points += u128::from(contribution(tier, weekend, penalize_weekend));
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
    pub squad: String,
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
            Tier::Core => "Core",
            Tier::Stretch => "Stretch",
            Tier::Off => "Off-Hours",
        })
    }
}

pub fn zone(name: &str) -> Result<TimeZone, String> {
    let (name, bytes) =
        jiff_tzdb::get(name).ok_or_else(|| format!("Unsupported time zone: {name}"))?;
    TimeZone::tzif(name, bytes).map_err(|err| err.to_string())
}

pub fn zone_names() -> impl Iterator<Item = &'static str> {
    jiff_tzdb::available()
}

#[derive(Clone, Copy)]
struct Windows {
    core: (i32, i32),
    stretch: (i32, i32),
}

impl Windows {
    fn parse(hours: &Hours) -> Result<Self, String> {
        fn time(value: &str) -> Result<i32, String> {
            let bytes = value.as_bytes();
            if bytes.len() != 5
                || bytes[2] != b':'
                || !bytes
                    .iter()
                    .enumerate()
                    .all(|(i, b)| i == 2 || b.is_ascii_digit())
            {
                return Err(format!("Invalid working time: {value}"));
            }
            let hour = i32::from(bytes[0] - b'0') * 10 + i32::from(bytes[1] - b'0');
            let minute = i32::from(bytes[3] - b'0') * 10 + i32::from(bytes[4] - b'0');
            if hour > 23 || minute > 59 {
                return Err(format!("Invalid working time: {value}"));
            }
            Ok(hour * 3600 + minute * 60)
        }
        let core = (time(&hours.core_start)?, time(&hours.core_end)?);
        let stretch = (time(&hours.stretch_start)?, time(&hours.stretch_end)?);
        if core.0 == core.1 || stretch.0 == stretch.1 {
            return Err("Working-hour start and end must differ".into());
        }
        Ok(Self { core, stretch })
    }

    fn tier(self, dt: DateTime) -> Tier {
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
    ) -> Result<(Tier, bool), String> {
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
                .checked_add(SignedDuration::from_secs(i64::from(seconds)))
                .unwrap_or(Timestamp::MAX);
            let mut next = next.min(end);
            if let Some(transition) = transitions.peek().copied().filter(|&at| at <= next) {
                next = transition;
                transitions.next();
            }
            if next <= cursor {
                return Err("Time zone transition did not advance".into());
            }
            cursor = next;
        }
        Ok((tier, weekend))
    }
}

fn contribution(tier: Tier, weekend: bool, penalize_weekend: bool) -> u8 {
    let points = match tier {
        Tier::Core => 4,
        Tier::Stretch => 2,
        Tier::Off => 0,
    };
    if weekend && penalize_weekend {
        points.min(1)
    } else {
        points
    }
}

fn candidates(date: Date, tz: &TimeZone, index: i8) -> Result<Vec<Timestamp>, String> {
    let dt = date.at(index / 2, (index % 2) * 30, 0, 0);
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    match ambiguous.offset() {
        AmbiguousOffset::Gap { .. } => Ok(Vec::new()),
        AmbiguousOffset::Unambiguous { .. } => {
            Ok(vec![ambiguous.unambiguous().map_err(|e| e.to_string())?])
        }
        AmbiguousOffset::Fold { .. } => Ok(vec![
            ambiguous.earlier().map_err(|e| e.to_string())?,
            ambiguous.later().map_err(|e| e.to_string())?,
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

fn offset_label(tz: &TimeZone, instant: Timestamp) -> String {
    let offset = tz.to_offset(instant).seconds();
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

pub fn offset_minutes(tz: &TimeZone, instant: Timestamp) -> i32 {
    tz.to_offset(instant).seconds() / 60
}

pub fn offset_text(tz: &TimeZone, instant: Timestamp) -> String {
    format!("UTC{}", offset_label(tz, instant))
}

pub fn local_time_text(tz: &TimeZone, instant: Timestamp) -> String {
    let dt = tz.to_datetime(instant);
    format!("{} {}", date_label(dt), clock_label(dt))
}

pub fn utc_label(instant: Timestamp) -> String {
    let dt = TimeZone::UTC.to_datetime(instant);
    format!("{} {} UTC", date_label(dt), clock_label(dt))
}

pub fn hero_time_range(tz: &TimeZone, start: Timestamp, end: Timestamp) -> (String, String) {
    let start_dt = tz.to_datetime(start);
    let end_dt = tz.to_datetime(end);
    let start_off = offset_text(tz, start);
    let end_off = offset_text(tz, end);
    let time_str = if start_off == end_off {
        format!(
            "{} – {} ({start_off})",
            clock_label(start_dt),
            clock_label(end_dt)
        )
    } else {
        format!(
            "{} ({start_off}) – {} ({end_off})",
            clock_label(start_dt),
            clock_label(end_dt)
        )
    };
    let date_str = if start_dt.date() == end_dt.date() {
        date_label(start_dt)
    } else {
        format!("{} → {}", date_label(start_dt), date_label(end_dt))
    };
    (time_str, date_str)
}

fn local_label(tz: &TimeZone, instant: Timestamp) -> String {
    let dt = tz.to_datetime(instant);
    format!(
        "{} {} {}",
        date_label(dt),
        clock_label(dt),
        offset_label(tz, instant)
    )
}

fn local_range(tz: &TimeZone, start: Timestamp, end: Timestamp) -> String {
    let start_dt = tz.to_datetime(start);
    let end_dt = tz.to_datetime(end);
    let start_off = offset_label(tz, start);
    let end_off = offset_label(tz, end);
    if start_dt.date() == end_dt.date() {
        if start_off == end_off {
            format!(
                "{} {}–{} {}",
                date_label(start_dt),
                clock_label(start_dt),
                clock_label(end_dt),
                start_off
            )
        } else {
            format!(
                "{} {} {} – {} {}",
                date_label(start_dt),
                clock_label(start_dt),
                start_off,
                clock_label(end_dt),
                end_off
            )
        }
    } else if start_off == end_off {
        format!(
            "{} {} – {} {} {}",
            date_label(start_dt),
            clock_label(start_dt),
            date_label(end_dt),
            clock_label(end_dt),
            end_off
        )
    } else {
        format!(
            "{} {} {} – {} {} {}",
            date_label(start_dt),
            clock_label(start_dt),
            start_off,
            date_label(end_dt),
            clock_label(end_dt),
            end_off
        )
    }
}

type SquadPeople = (Totals, Vec<(String, PersonImpact)>);

struct Prepared<'a> {
    member: &'a Member,
    tz: TimeZone,
    windows: Windows,
}

pub fn analyze(
    date: Date,
    reference: &TimeZone,
    duration: u16,
    members: &[Member],
    penalize_weekend: bool,
    now: Timestamp,
) -> Result<Analysis, String> {
    if !matches!(duration, 30 | 60 | 90) {
        return Err("Duration must be 30, 60, or 90 minutes".into());
    }
    let mut zones = HashMap::new();
    let mut prepared = Vec::with_capacity(members.len());
    for member in members {
        let tz = match zones.get(&member.tz) {
            Some(tz) => tz,
            None => {
                zones.insert(member.tz.clone(), zone(&member.tz)?);
                &zones[&member.tz]
            }
        };
        prepared.push(Prepared {
            member,
            tz: tz.clone(),
            windows: Windows::parse(&member.hours)?,
        });
    }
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
            let end = start
                .checked_add(SignedDuration::from_secs(i64::from(duration) * 60))
                .map_err(|e| e.to_string())?;
            let mut totals = Totals::default();
            let mut squads: BTreeMap<&str, SquadPeople> = BTreeMap::new();
            for item in &prepared {
                let (tier, weekend) = item.windows.impact(&item.tz, start, end)?;
                totals.add(tier, weekend, penalize_weekend);
                let (squad_totals, people) = squads.entry(&item.member.squad).or_default();
                squad_totals.add(tier, weekend, penalize_weekend);
                let start_dt = item.tz.to_datetime(start);
                people.push((
                    item.member.id.clone(),
                    PersonImpact {
                        id: item.member.id.clone(),
                        name: item.member.name.clone(),
                        squad: item.member.squad.clone(),
                        city: item.member.city_label(),
                        tz: item.member.tz.clone(),
                        offset_minutes: offset_minutes(&item.tz, start),
                        offset_label: offset_text(&item.tz, start),
                        local_minutes: start_dt.hour() as u16 * 60 + start_dt.minute() as u16,
                        local_range: local_range(&item.tz, start, end),
                        tier,
                        weekend,
                    },
                ));
            }
            let mut squads: Vec<SquadImpact> = squads
                .into_iter()
                .map(|(name, (totals, mut people))| {
                    people.sort_by(|(id_a, a), (id_b, b)| {
                        contribution(a.tier, a.weekend, penalize_weekend)
                            .cmp(&contribution(b.tier, b.weekend, penalize_weekend))
                            .then_with(|| b.tier.cmp(&a.tier))
                            .then_with(|| a.name.cmp(&b.name))
                            .then_with(|| id_a.cmp(id_b))
                    });
                    SquadImpact {
                        name: name.to_owned(),
                        totals,
                        members: people.into_iter().map(|(_, person)| person).collect(),
                    }
                })
                .collect();
            squads.sort_by(|a, b| {
                (a.totals.points * b.totals.count() as u128)
                    .cmp(&(b.totals.points * a.totals.count() as u128))
                    .then_with(|| a.name.cmp(&b.name))
            });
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
                meeting: Some(Meeting {
                    start,
                    end,
                    local_range: local_range(reference, start, end),
                    totals,
                    squads,
                }),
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

pub fn current_status(member: &Member, now: Timestamp) -> Result<(String, Tier), String> {
    let tz = zone(&member.tz)?;
    let windows = Windows::parse(&member.hours)?;
    Ok((local_label(&tz, now), windows.tier(tz.to_datetime(now))))
}

pub fn summary(meeting: &Meeting, reference_name: &str, duration: u16) -> String {
    let score = |totals: &Totals| {
        totals
            .score()
            .map_or_else(|| "Unscored".to_owned(), |score| format!("{score}%"))
    };
    let mut text = format!(
        "{} ({reference_name}), {duration} minutes\nUTC start: {}\nOverall: {} (Core {}, Stretch {}, Off-Hours {}, Weekend {})",
        meeting.local_range,
        utc_label(meeting.start),
        score(&meeting.totals),
        meeting.totals.core,
        meeting.totals.stretch,
        meeting.totals.off,
        meeting.totals.weekend
    );
    for squad in &meeting.squads {
        text.push_str(&format!(
            "\n\n{}: {} ({} people; Core {}, Stretch {}, Off-Hours {}, Weekend {})",
            squad.name,
            score(&squad.totals),
            squad.totals.count(),
            squad.totals.core,
            squad.totals.stretch,
            squad.totals.off,
            squad.totals.weekend
        ));
        for person in &squad.members {
            text.push_str(&format!(
                "\n- {}: {} — {}{}",
                person.name,
                person.local_range,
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
        assert!(zone_names().any(|name| name == "Asia/Calcutta"));
        assert!(zone("Asia/Calcutta").is_ok());
        assert!(zone("Not/A_Zone").is_err());
        let mut m = member("A", "S", "UTC", ("09:00", "17:00"), ("08:00", "18:00"));
        m.hours.core_end = "09:00".into();
        assert!(current_status(&m, timestamp("2026-01-01T00:00:00Z")).is_err());
        m.hours.core_end = "9:30".into();
        assert!(current_status(&m, timestamp("2026-01-01T00:00:00Z")).is_err());
    }

    #[test]
    fn off_grid_boundary_and_fractional_offsets() {
        let kathmandu = zone("Asia/Kathmandu").unwrap();
        let windows = Windows::parse(
            &member(
                "A",
                "S",
                "Asia/Kathmandu",
                ("09:00", "17:45"),
                ("08:00", "19:00"),
            )
            .hours,
        )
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
        assert!(label.contains("17:45:01"));
        assert!(label.contains("+05:45"));
        assert_eq!(tier, Tier::Stretch);
    }

    #[test]
    fn weekend_midnight_is_half_open_and_capped() {
        let utc = zone("UTC").unwrap();
        let windows =
            Windows::parse(&member("A", "S", "UTC", ("23:00", "01:00"), ("23:00", "01:00")).hours)
                .unwrap();
        let start = timestamp("2026-11-27T23:45:00Z");
        let ending_midnight = windows
            .impact(&utc, start, timestamp("2026-11-28T00:00:00Z"))
            .unwrap();
        let crossing = windows
            .impact(&utc, start, timestamp("2026-11-28T00:15:00Z"))
            .unwrap();
        assert_eq!(ending_midnight, (Tier::Core, false));
        assert_eq!(crossing, (Tier::Core, true));
        let mut capped = Totals::default();
        capped.add(crossing.0, crossing.1, true);
        assert_eq!(capped.score(), Some(25));
        let mut uncapped = Totals::default();
        uncapped.add(crossing.0, crossing.1, false);
        assert_eq!(uncapped.score(), Some(100));
        assert_eq!(uncapped.weekend, 1);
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
        assert!(first.local_range.contains("03:30 -04:00"));
        assert!(first.local_range.contains("01:30 -05:00"));
        assert!(first.local_range.contains("Sun 2026-03-08"));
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
        assert!(early.local_range.contains("01:30 -05:00"));
        assert_eq!(fall.slots.len(), 50);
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
            "Fri 2026-11-27 10:00–11:00 +00:00"
        );
        assert_eq!(
            s_2330.meeting.as_ref().unwrap().local_range,
            "Fri 2026-11-27 23:30 – Sat 2026-11-28 00:30 +00:00"
        );
        assert_eq!(utc_label(now), "Fri 2026-11-27 10:15 UTC");
        assert_eq!(offset_minutes(&zone("Asia/Kathmandu").unwrap(), now), 345);
        assert_eq!(
            offset_text(&zone("Asia/Kathmandu").unwrap(), now),
            "UTC+05:45"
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
        let windows = Windows::parse(&m.hours).unwrap();
        let start = timestamp("1972-01-07T00:44:00Z");
        let transition = timestamp("1972-01-07T00:44:30Z");
        let end = timestamp("1972-01-07T00:45:00Z");
        assert_eq!(offset_label(&monrovia, start), "-00:44:30");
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
        let windows =
            Windows::parse(&member("A", "S", "UTC", ("01:00", "01:45"), ("23:00", "02:15")).hours)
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
        for part in [
            "2026-11-27",
            "10:00",
            "10:30",
            "UTC",
            "30 minutes",
            "67%",
            "50%",
            "Off A",
            "Off-Hours",
        ] {
            assert!(text.contains(part), "missing {part}: {text}");
        }
    }

    #[test]
    fn rounded_scores_and_ranking_tiebreaks() {
        let mut one_eighth = Totals::default();
        one_eighth.add(Tier::Core, false, false);
        for _ in 0..7 {
            one_eighth.add(Tier::Off, false, false);
        }
        assert_eq!(one_eighth.score(), Some(13));
        let mut a = Totals::default();
        for _ in 0..2 {
            a.add(Tier::Core, false, true);
        }
        for _ in 0..98 {
            a.add(Tier::Off, false, true);
        }
        let mut b = Totals::default();
        b.add(Tier::Core, false, true);
        for _ in 0..2 {
            b.add(Tier::Stretch, false, true);
        }
        b.add(Tier::Stretch, true, true);
        for _ in 0..96 {
            b.add(Tier::Off, false, true);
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
        fewer_off.add(Tier::Core, true, true);
        fewer_off.add(Tier::Stretch, true, true);
        let mut more_off = Totals::default();
        more_off.add(Tier::Core, false, true);
        more_off.add(Tier::Off, false, true);
        more_off.add(Tier::Off, false, true);
        more_off.add(Tier::Off, false, true);
        assert_eq!((fewer_off.score(), more_off.score()), (Some(25), Some(25)));
        assert!(compare_meetings(&meeting(fewer_off, late), &meeting(more_off, early)).is_lt());
    }
}
