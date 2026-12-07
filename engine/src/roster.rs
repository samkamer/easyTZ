use std::collections::{HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};

const ROSTER_VERSION: u32 = 1;
pub const MAX_ROSTER_MEMBERS: usize = 500;
pub const MAX_ID_LEN: usize = 64;
pub const MAX_NAME_LEN: usize = 120;
pub const MAX_SQUAD_LEN: usize = 80;
pub const MAX_CITY_LEN: usize = 120;
pub const MAX_EXPORT_BYTES: usize = 10 * 1024 * 1024;
static LEGACY_ID_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn default_squad() -> String {
    "General".into()
}

fn default_city() -> String {
    "_".into()
}

fn legacy_id(ids: &mut HashSet<String>) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    loop {
        let sequence = LEGACY_ID_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("legacy-{stamp:x}-{sequence:x}");
        if ids.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub name: String,
    #[serde(default = "default_squad")]
    pub squad: String,
    #[serde(default = "default_city")]
    pub city: String,
    pub tz: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(rename = "self", default, skip_serializing_if = "is_false")]
    pub is_self: bool,
    #[serde(flatten)]
    pub hours: Hours,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Hours {
    pub core_start: String,
    pub core_end: String,
    pub stretch_start: String,
    pub stretch_end: String,
}

impl Default for Hours {
    fn default() -> Self {
        Self {
            core_start: "09:00".into(),
            core_end: "18:00".into(),
            stretch_start: "07:30".into(),
            stretch_end: "21:00".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemberField {
    Id,
    Name,
    Squad,
    City,
    TimeZone,
    Email,
    CoreStart,
    CoreEnd,
    StretchStart,
    StretchEnd,
}

impl MemberField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Name => "name",
            Self::Squad => "squad",
            Self::City => "city",
            Self::TimeZone => "tz",
            Self::Email => "email",
            Self::CoreStart => "coreStart",
            Self::CoreEnd => "coreEnd",
            Self::StretchStart => "stretchStart",
            Self::StretchEnd => "stretchEnd",
        }
    }
}

impl fmt::Display for MemberField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationError {
    ControlChars(MemberField),
    Blank(MemberField),
    TooLong {
        field: MemberField,
        max_chars: usize,
    },
    InvalidEmail,
    UnsupportedTimeZone(String),
    InvalidTime(String),
    SameCoreHours,
    SameStretchHours,
    TooMany {
        count: usize,
        max: usize,
    },
    DuplicateId(String),
    MultipleSelf,
    At {
        field: MemberField,
        error: Box<ValidationError>,
    },
    Record {
        index: usize,
        error: Box<ValidationError>,
    },
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ControlChars(field) => write!(f, "{field} must not contain control characters"),
            Self::Blank(field) => write!(f, "{field} must not be blank"),
            Self::TooLong { field, max_chars } => {
                write!(f, "{field} must be at most {max_chars} characters")
            }
            Self::InvalidEmail => f.write_str("Invalid email address"),
            Self::UnsupportedTimeZone(value) => write!(f, "Unsupported time zone {value:?}"),
            Self::InvalidTime(value) => {
                write!(f, "Expected a time in HH:MM (00:00–23:59), got {value:?}")
            }
            Self::SameCoreHours => f.write_str("coreStart and coreEnd must differ"),
            Self::SameStretchHours => f.write_str("stretchStart and stretchEnd must differ"),
            Self::TooMany { count, max } => write!(
                f,
                "Roster has {count} teammates, exceeding the maximum of {max}"
            ),
            Self::DuplicateId(id) => write!(f, "duplicate ID {id:?}"),
            Self::MultipleSelf => f.write_str("multiple teammates marked as Self"),
            Self::At { field, error } => write!(f, "{field}: {error}"),
            Self::Record { index, error } => {
                write!(f, "Roster record {}: {error}", *index as u128 + 1)
            }
        }
    }
}

impl std::error::Error for ValidationError {}

impl Member {
    pub fn validate_typed(&self) -> Result<(), ValidationError> {
        validate_text(MemberField::Id, &self.id, true, MAX_ID_LEN)?;
        validate_text(MemberField::Name, &self.name, true, MAX_NAME_LEN)?;
        validate_text(MemberField::Squad, &self.squad, true, MAX_SQUAD_LEN)?;
        validate_text(MemberField::City, &self.city, false, MAX_CITY_LEN)?;
        validate_text(MemberField::TimeZone, &self.tz, true, 64)?;
        if let Some(email) = &self.email {
            validate_email_typed(email).map_err(|error| ValidationError::At {
                field: MemberField::Email,
                error: Box::new(error),
            })?;
        }
        crate::zone(&self.tz).map_err(|_| ValidationError::UnsupportedTimeZone(self.tz.clone()))?;
        self.hours.validate_typed()
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_typed().map_err(|error| error.to_string())
    }

    pub fn city_label(&self) -> String {
        let city = self.city.trim();
        if city.is_empty() || city == "_" || city.eq_ignore_ascii_case("none") {
            "Not shared".into()
        } else {
            city.into()
        }
    }
}

impl Hours {
    pub fn validate_typed(&self) -> Result<(), ValidationError> {
        let time = |field, value: &str| {
            parse_minutes(value).map_err(|error| ValidationError::At {
                field,
                error: Box::new(error),
            })
        };
        if time(MemberField::CoreStart, &self.core_start)?
            == time(MemberField::CoreEnd, &self.core_end)?
        {
            return Err(ValidationError::SameCoreHours);
        }
        if time(MemberField::StretchStart, &self.stretch_start)?
            == time(MemberField::StretchEnd, &self.stretch_end)?
        {
            return Err(ValidationError::SameStretchHours);
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_typed().map_err(|error| error.to_string())
    }
}

pub fn validate_email(email: &str) -> Result<(), String> {
    validate_email_typed(email).map_err(|error| error.to_string())
}

fn validate_email_typed(email: &str) -> Result<(), ValidationError> {
    let valid = || {
        if email.len() > 254 || !email.is_ascii() {
            return false;
        }
        let Some((local, domain)) = email.split_once('@') else {
            return false;
        };
        if local.is_empty() || local.len() > 64 {
            return false;
        }
        if !local.split('.').all(|atom| {
            !atom.is_empty()
                && atom.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&byte)
                })
        }) {
            return false;
        }
        let mut labels = domain.split('.');
        let valid_label = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        };
        labels.next().is_some_and(valid_label)
            && labels.clone().next().is_some()
            && labels.all(valid_label)
    };
    if valid() {
        Ok(())
    } else {
        Err(ValidationError::InvalidEmail)
    }
}

pub(crate) fn parse_minutes(input: &str) -> Result<u16, ValidationError> {
    if let &[
        a @ b'0'..=b'9',
        b @ b'0'..=b'9',
        b':',
        c @ b'0'..=b'9',
        d @ b'0'..=b'9',
    ] = input.as_bytes()
    {
        let hours = (a - b'0') * 10 + (b - b'0');
        let minutes = (c - b'0') * 10 + (d - b'0');
        if hours < 24 && minutes < 60 {
            return Ok(u16::from(hours) * 60 + u16::from(minutes));
        }
    }
    Err(ValidationError::InvalidTime(input.to_owned()))
}

fn validate_text(
    field: MemberField,
    value: &str,
    required: bool,
    max_chars: usize,
) -> Result<(), ValidationError> {
    if value.chars().any(char::is_control) {
        return Err(ValidationError::ControlChars(field));
    }
    if required && value.trim().is_empty() {
        return Err(ValidationError::Blank(field));
    }
    if value.chars().take(max_chars + 1).count() > max_chars {
        return Err(ValidationError::TooLong { field, max_chars });
    }
    Ok(())
}

pub fn validate_roster_typed(members: &[Member]) -> Result<(), ValidationError> {
    if members.len() > MAX_ROSTER_MEMBERS {
        return Err(ValidationError::TooMany {
            count: members.len(),
            max: MAX_ROSTER_MEMBERS,
        });
    }
    let mut ids = HashSet::with_capacity(members.len());
    let mut saw_self = false;
    for (index, member) in members.iter().enumerate() {
        let record = |error| ValidationError::Record {
            index,
            error: Box::new(error),
        };
        member.validate_typed().map_err(record)?;
        if !ids.insert(member.id.as_str()) {
            return Err(record(ValidationError::DuplicateId(member.id.clone())));
        }
        if member.is_self {
            if saw_self {
                return Err(record(ValidationError::MultipleSelf));
            }
            saw_self = true;
        }
    }
    Ok(())
}

pub fn validate_roster(members: &[Member]) -> Result<(), String> {
    validate_roster_typed(members).map_err(|error| error.to_string())
}

#[derive(Debug)]
pub struct Import {
    pub roster: Vec<Member>,
    pub default_hours: Option<Hours>,
    pub notes: Vec<String>,
    pub cleared_emails: Vec<String>,
    pub cleared_self: Vec<String>,
}

#[derive(Debug)]
pub struct TypedImport {
    pub roster: Vec<Member>,
    pub default_hours: Option<Hours>,
    pub notes: Vec<ImportNote>,
    pub cleared_emails: Vec<String>,
    pub cleared_self: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportNote {
    MissingFields {
        index: usize,
        fields: Vec<(MemberField, String)>,
    },
    DefaultHours,
}

impl fmt::Display for ImportNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingFields { index, fields } => {
                let fields = fields.iter().map(|(field, value)| format!("{field} → {value:?}")).collect::<Vec<_>>().join(", ");
                write!(f, "Roster record {}: proposed defaults for missing fields: {fields}", *index as u128 + 1)
            }
            Self::DefaultHours => f.write_str("This file contains default hours. Restore them only if you choose to import that setting."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    LocalDefaultHours(ValidationError),
    InvalidJson(String),
    UnsupportedVersion(u32),
    DefaultHours(ValidationError),
    ExpectedRoster,
    TooMany { count: usize, max: usize },
    MissingTimeZone { index: usize },
    InvalidSelf { index: usize },
    Validation(ValidationError),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalDefaultHours(error) => write!(f, "Local default hours: {error}"),
            Self::InvalidJson(error) => write!(f, "Invalid roster JSON: {error}"),
            Self::UnsupportedVersion(version) => write!(f, "Unsupported roster version {version}"),
            Self::DefaultHours(error) => write!(f, "defaultHours: {error}"),
            Self::ExpectedRoster => {
                f.write_str("Expected a JSON roster array or an object containing a roster array")
            }
            Self::TooMany { count, max } => write!(
                f,
                "Import has {count} teammates, exceeding the maximum of {max}"
            ),
            Self::MissingTimeZone { index } => write!(
                f,
                "Roster record {}: missing required time zone (tz). Provide a valid IANA time zone; EasyTZ does not substitute UTC.",
                *index as u128 + 1
            ),
            Self::InvalidSelf { index } => write!(
                f,
                "Roster record {}: self: Expected true or false",
                *index as u128 + 1
            ),
            Self::Validation(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ImportError {}

#[derive(Default)]
enum Field<T> {
    #[default]
    Missing,
    Present(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::Present)
    }
}

impl Field<String> {
    fn or_note(
        self,
        field: MemberField,
        fallback: impl FnOnce() -> String,
        notes: &mut Vec<(MemberField, String)>,
    ) -> String {
        match self {
            Self::Present(value) => value,
            Self::Missing => {
                let value = fallback();
                notes.push((field, value.clone()));
                value
            }
        }
    }
}

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ImportMember {
    id: Field<String>,
    name: Field<String>,
    squad: Field<String>,
    city: Field<String>,
    tz: Field<String>,
    email: Field<serde_json::Value>,
    #[serde(rename = "self")]
    is_self: Field<serde_json::Value>,
    core_start: Field<String>,
    core_end: Field<String>,
    stretch_start: Field<String>,
    stretch_end: Field<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportFile {
    #[serde(default)]
    version: Field<u32>,
    roster: Vec<Object<ImportMember>>,
    #[serde(default)]
    default_hours: Field<Object<Hours>>,
}

pub fn parse_import(bytes: &[u8], defaults: &Hours) -> Result<Import, String> {
    let imported = parse_import_typed(bytes, defaults).map_err(|error| error.to_string())?;
    Ok(Import {
        roster: imported.roster,
        default_hours: imported.default_hours,
        notes: imported.notes.iter().map(ToString::to_string).collect(),
        cleared_emails: imported.cleared_emails,
        cleared_self: imported.cleared_self,
    })
}

/// Parse JSON structure to extract rows and default_hours from either raw array or wrapped file format.
fn parse_json_structure(
    bytes: &[u8],
) -> Result<(Vec<Object<ImportMember>>, Option<Hours>), ImportError> {
    let json_error = |err: serde_json::Error| ImportError::InvalidJson(err.to_string());
    match bytes.iter().find(|byte| !byte.is_ascii_whitespace()) {
        Some(b'[') => Ok((
            serde_json::from_slice::<Vec<Object<ImportMember>>>(bytes).map_err(json_error)?,
            None,
        )),
        Some(b'{') => {
            let Object(file): Object<ImportFile> =
                serde_json::from_slice(bytes).map_err(json_error)?;
            if let Field::Present(version) = file.version {
                if version != ROSTER_VERSION {
                    return Err(ImportError::UnsupportedVersion(version));
                }
            }
            let default_hours = match file.default_hours {
                Field::Present(Object(hours)) => {
                    hours.validate_typed().map_err(ImportError::DefaultHours)?;
                    Some(hours)
                }
                Field::Missing => None,
            };
            Ok((file.roster, default_hours))
        }
        _ => Err(ImportError::ExpectedRoster),
    }
}

/// Build a set of existing IDs from the import rows for use in legacy ID generation.
fn collect_existing_ids(rows: &[Object<ImportMember>]) -> HashSet<String> {
    let mut ids = HashSet::with_capacity(rows.len());
    for Object(row) in rows {
        if let Field::Present(id) = &row.id {
            ids.insert(id.trim().to_owned());
        }
    }
    ids
}

/// Parse a single ImportMember row into a Member record, tracking missing fields and cleared flags.
fn parse_import_row(
    index: usize,
    row: ImportMember,
    defaults: &Hours,
    ids: &mut HashSet<String>,
    cleared_emails: &mut Vec<String>,
    cleared_self: &mut Vec<String>,
) -> Result<(Member, Vec<(MemberField, String)>), ImportError> {
    let mut missing = Vec::new();

    let tz = match row.tz {
        Field::Present(value) => crate::normalize_zone_name(value.trim()).to_owned(),
        Field::Missing => {
            return Err(ImportError::MissingTimeZone { index });
        }
    };

    let name = row
        .name
        .or_note(
            MemberField::Name,
            || "Unnamed Teammate".into(),
            &mut missing,
        )
        .trim()
        .to_owned();

    let id = row
        .id
        .or_note(MemberField::Id, || legacy_id(ids), &mut missing)
        .trim()
        .to_owned();

    let squad = row
        .squad
        .or_note(MemberField::Squad, default_squad, &mut missing)
        .trim()
        .to_owned();

    let city = row
        .city
        .or_note(MemberField::City, default_city, &mut missing)
        .trim()
        .to_owned();

    let email = match row.email {
        Field::Missing => None,
        Field::Present(serde_json::Value::Null) => {
            cleared_emails.push(id.clone());
            None
        }
        Field::Present(serde_json::Value::String(value))
            if !value.chars().any(char::is_control) =>
        {
            let value = value.trim();
            if value.is_empty() {
                cleared_emails.push(id.clone());
                None
            } else {
                validate_email_typed(value).map_err(|error| {
                    ImportError::Validation(ValidationError::Record {
                        index,
                        error: Box::new(ValidationError::At {
                            field: MemberField::Email,
                            error: Box::new(error),
                        }),
                    })
                })?;
                Some(value.to_owned())
            }
        }
        Field::Present(_) => {
            return Err(ImportError::Validation(ValidationError::Record {
                index,
                error: Box::new(ValidationError::At {
                    field: MemberField::Email,
                    error: Box::new(ValidationError::InvalidEmail),
                }),
            }));
        }
    };

    let is_self = match row.is_self {
        Field::Missing => false,
        Field::Present(serde_json::Value::Bool(value)) => {
            if !value {
                cleared_self.push(id.clone());
            }
            value
        }
        Field::Present(_) => {
            return Err(ImportError::InvalidSelf { index });
        }
    };

    let member = Member {
        id,
        name,
        squad,
        city,
        tz,
        email,
        is_self,
        hours: Hours {
            core_start: row.core_start.or_note(
                MemberField::CoreStart,
                || defaults.core_start.clone(),
                &mut missing,
            ),
            core_end: row.core_end.or_note(
                MemberField::CoreEnd,
                || defaults.core_end.clone(),
                &mut missing,
            ),
            stretch_start: row.stretch_start.or_note(
                MemberField::StretchStart,
                || defaults.stretch_start.clone(),
                &mut missing,
            ),
            stretch_end: row.stretch_end.or_note(
                MemberField::StretchEnd,
                || defaults.stretch_end.clone(),
                &mut missing,
            ),
        },
    };

    Ok((member, missing))
}

pub fn parse_import_typed(bytes: &[u8], defaults: &Hours) -> Result<TypedImport, ImportError> {
    defaults
        .validate_typed()
        .map_err(ImportError::LocalDefaultHours)?;

    // Strip BOM if present
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);

    // Parse JSON structure to extract rows and default_hours
    let (rows, default_hours) = parse_json_structure(bytes)?;

    // Check roster size limit
    if rows.len() > MAX_ROSTER_MEMBERS {
        return Err(ImportError::TooMany {
            count: rows.len(),
            max: MAX_ROSTER_MEMBERS,
        });
    }

    // Build ID lookup for legacy ID generation
    let mut ids = collect_existing_ids(&rows);

    // Parse each row and collect notes
    let mut roster = Vec::with_capacity(rows.len());
    let mut notes = Vec::new();
    let mut cleared_emails = Vec::new();
    let mut cleared_self = Vec::new();

    for (index, Object(row)) in rows.into_iter().enumerate() {
        let (member, missing) = parse_import_row(
            index,
            row,
            defaults,
            &mut ids,
            &mut cleared_emails,
            &mut cleared_self,
        )?;
        if !missing.is_empty() {
            notes.push(ImportNote::MissingFields {
                index,
                fields: missing,
            });
        }
        roster.push(member);
    }

    // Validate entire roster and return result
    validate_roster_typed(&roster).map_err(ImportError::Validation)?;
    if default_hours.is_some() {
        notes.push(ImportNote::DefaultHours);
    }

    Ok(TypedImport {
        roster,
        default_hours,
        notes,
        cleared_emails,
        cleared_self,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    Validation(ValidationError),
    DefaultHours(ValidationError),
    Serialize(String),
    TooLarge { bytes: usize },
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(error) => error.fmt(f),
            Self::DefaultHours(error) => write!(f, "defaultHours: {error}"),
            Self::Serialize(error) => write!(f, "Could not serialize roster: {error}"),
            Self::TooLarge { bytes } => write!(
                f,
                "Exported roster exceeds the 10 MiB import/export limit ({bytes} bytes); export a smaller subset of teammates"
            ),
        }
    }
}

impl std::error::Error for ExportError {}

pub fn export_roster(members: &[Member], defaults: &Hours) -> Result<Vec<u8>, String> {
    export_roster_with_limit(members, defaults, MAX_EXPORT_BYTES)
}

pub fn export_roster_with_limit(
    members: &[Member],
    defaults: &Hours,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    export_roster_with_limit_typed(members, defaults, max_bytes).map_err(|error| error.to_string())
}

pub fn export_roster_typed(members: &[Member], defaults: &Hours) -> Result<Vec<u8>, ExportError> {
    export_roster_with_limit_typed(members, defaults, MAX_EXPORT_BYTES)
}

pub fn export_roster_with_limit_typed(
    members: &[Member],
    defaults: &Hours,
    max_bytes: usize,
) -> Result<Vec<u8>, ExportError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Export<'a> {
        version: u32,
        roster: &'a [Member],
        default_hours: &'a Hours,
    }

    validate_roster_typed(members).map_err(ExportError::Validation)?;
    defaults
        .validate_typed()
        .map_err(ExportError::DefaultHours)?;
    let bytes = serde_json::to_vec_pretty(&Export {
        version: ROSTER_VERSION,
        roster: members,
        default_hours: defaults,
    })
    .map_err(|err| ExportError::Serialize(err.to_string()))?;
    if bytes.len() > max_bytes {
        return Err(ExportError::TooLarge { bytes: bytes.len() });
    }
    Ok(bytes)
}

#[derive(Debug)]
pub struct Merge {
    pub roster: Vec<Member>,
    pub added: Vec<String>,
    pub updated: usize,
    pub self_moved: Option<(String, String)>,
}

pub fn normalized_name(name: &str) -> String {
    name.trim().to_lowercase()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    CurrentRoster(ValidationError),
    ImportedRoster(ValidationError),
    IdBelongsTo {
        id: String,
        current_name: String,
        incoming_name: String,
    },
    DifferentMatches {
        id: String,
        name: String,
    },
    AmbiguousName {
        name: String,
    },
    MultipleTargets {
        name: String,
        id: String,
    },
    MultipleNewNames {
        name: String,
    },
    MergedRoster(ValidationError),
}

impl fmt::Display for MergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CurrentRoster(error) => return write!(f, "Current roster: {error}"),
            Self::ImportedRoster(error) => return write!(f, "Imported roster: {error}"),
            Self::IdBelongsTo {
                id,
                current_name,
                incoming_name,
            } => write!(
                f,
                "ID {id:?} belongs to {current_name:?}, not {incoming_name:?}"
            )?,
            Self::DifferentMatches { id, name } => {
                write!(f, "ID {id:?} and name {name:?} match different teammates")?
            }
            Self::AmbiguousName { name } => {
                write!(f, "Name {name:?} is ambiguous in the current roster")?
            }
            Self::MultipleTargets { name, id } => {
                write!(f, "Multiple import records target {name:?} (ID {id:?})")?
            }
            Self::MultipleNewNames { name } => {
                write!(f, "Multiple new import records share the name {name:?}")?
            }
            Self::MergedRoster(error) => write!(f, "Merged roster invalid: {error}")?,
        }
        f.write_str(". Correct the import file or use Replace to replace the entire roster.")
    }
}

impl std::error::Error for MergeError {}

pub fn plan_merge(current: &[Member], incoming: &[Member]) -> Result<Merge, String> {
    plan_merge_with_clears(current, incoming, &[], &[])
}

pub fn plan_merge_with_clears(
    current: &[Member],
    incoming: &[Member],
    cleared_emails: &[String],
    cleared_self: &[String],
) -> Result<Merge, String> {
    plan_merge_with_clears_typed(current, incoming, cleared_emails, cleared_self)
        .map_err(|error| error.to_string())
}

pub fn plan_merge_typed(current: &[Member], incoming: &[Member]) -> Result<Merge, MergeError> {
    plan_merge_with_clears_typed(current, incoming, &[], &[])
}

/// Build lookup maps for matching incoming members against current roster.
/// Returns: (id_map, exact_names_map, normalized_names_map)
#[allow(clippy::type_complexity)]
fn build_current_lookup_maps(
    current: &[Member],
) -> (
    HashMap<&str, usize>,
    HashMap<&str, Vec<usize>>,
    HashMap<String, Vec<usize>>,
) {
    let mut ids = HashMap::with_capacity(current.len());
    let mut exact_names = HashMap::<_, Vec<_>>::new();
    let mut normalized_names = HashMap::<_, Vec<_>>::new();
    for (index, member) in current.iter().enumerate() {
        ids.insert(member.id.trim(), index);
        exact_names
            .entry(member.name.trim())
            .or_default()
            .push(index);
        normalized_names
            .entry(normalized_name(&member.name))
            .or_default()
            .push(index);
    }
    (ids, exact_names, normalized_names)
}

/// Find the target index for an incoming member against the current roster.
/// Validates that ID and name match if both ID and name-based matches exist.
/// Returns target index if found, or error if conflicting matches exist.
fn find_match_target(
    incoming_id: &str,
    incoming_name: &str,
    id_match: Option<usize>,
    current: &[Member],
    exact_names: &HashMap<&str, Vec<usize>>,
    normalized_names: &HashMap<String, Vec<usize>>,
) -> Result<Option<usize>, MergeError> {
    let trimmed_name = incoming_name.trim();
    let normalized = normalized_name(trimmed_name);

    // First, try exact ID and name match
    if let Some(index) = id_match.filter(|&index| current[index].name.trim() == trimmed_name) {
        return Ok(Some(index));
    }

    // Fall back to name-based matching
    let candidates = exact_names
        .get(trimmed_name)
        .or_else(|| normalized_names.get(&normalized))
        .map(Vec::as_slice)
        .unwrap_or_default();

    match candidates {
        [] => Ok(None),
        [index] if id_match.is_none() || id_match == Some(*index) => Ok(Some(*index)),
        [_] => Err(MergeError::DifferentMatches {
            id: incoming_id.to_owned(),
            name: incoming_name.to_owned(),
        }),
        _ => Err(MergeError::AmbiguousName {
            name: incoming_name.to_owned(),
        }),
    }
}

/// Update or add an incoming member to the roster.
/// If target exists in current roster, merge fields appropriately.
/// Otherwise, add as new member.
#[allow(clippy::too_many_arguments)]
fn process_incoming_member(
    member: &Member,
    target: Option<usize>,
    current: &[Member],
    roster: &mut Vec<Member>,
    matched: &mut std::collections::HashSet<usize>,
    added: &mut Vec<String>,
    added_names: &mut std::collections::HashSet<String>,
    new_self_index: &mut Option<usize>,
    cleared_emails: &std::collections::HashSet<&str>,
    cleared_self: &std::collections::HashSet<&str>,
) -> Result<(), MergeError> {
    let trimmed = Member {
        id: member.id.trim().to_owned(),
        name: member.name.trim().to_owned(),
        squad: member.squad.trim().to_owned(),
        city: member.city.trim().to_owned(),
        tz: crate::normalize_zone_name(member.tz.trim()).to_owned(),
        email: member.email.clone(),
        is_self: member.is_self,
        hours: member.hours.clone(),
    };

    if let Some(index) = target {
        // Update existing member
        if !matched.insert(index) {
            return Err(MergeError::MultipleTargets {
                name: current[index].name.clone(),
                id: current[index].id.clone(),
            });
        }
        if trimmed.is_self {
            *new_self_index = Some(index);
        }
        let clear_email = cleared_emails.contains(trimmed.id.as_str());
        let clear_self = cleared_self.contains(trimmed.id.as_str());
        let email = if clear_email {
            None
        } else {
            trimmed
                .email
                .clone()
                .or_else(|| current[index].email.clone())
        };
        let is_self = if clear_self {
            false
        } else {
            trimmed.is_self || current[index].is_self
        };
        roster[index] = Member {
            id: current[index].id.clone(),
            email,
            is_self,
            ..trimmed
        };
    } else {
        // Add new member
        let normalized = normalized_name(&trimmed.name);
        if !added_names.insert(normalized) {
            return Err(MergeError::MultipleNewNames {
                name: trimmed.name.clone(),
            });
        }
        let next_idx = roster.len();
        if trimmed.is_self {
            *new_self_index = Some(next_idx);
        }
        added.push(trimmed.id.clone());
        roster.push(trimmed);
    }
    Ok(())
}

pub fn plan_merge_with_clears_typed(
    current: &[Member],
    incoming: &[Member],
    cleared_emails: &[String],
    cleared_self: &[String],
) -> Result<Merge, MergeError> {
    validate_roster_typed(current).map_err(MergeError::CurrentRoster)?;
    validate_roster_typed(incoming).map_err(MergeError::ImportedRoster)?;

    // Build lookup maps for matching incoming members
    let (ids, exact_names, normalized_names) = build_current_lookup_maps(current);

    // Normalize cleared_emails and cleared_self to HashSets for efficient lookup
    let cleared_emails_set: HashSet<&str> = cleared_emails.iter().map(|id| id.trim()).collect();
    let cleared_self_set: HashSet<&str> = cleared_self.iter().map(|id| id.trim()).collect();

    let mut roster = current.to_vec();
    let mut added = Vec::new();
    let mut added_names = HashSet::new();
    let mut matched = HashSet::new();
    let current_self_index = current.iter().position(|member| member.is_self);
    let mut new_self_index: Option<usize> = None;

    // Process each incoming member: match against current, update if found, or add new
    for member in incoming {
        let trimmed_id = member.id.trim();
        let trimmed_name = member.name.trim();
        let normalized = normalized_name(trimmed_name);
        let id_match = ids.get(trimmed_id).copied();

        // Validate that ID and normalized name match if ID exists in current roster
        if let Some(index) = id_match {
            if normalized != normalized_name(&current[index].name) {
                return Err(MergeError::IdBelongsTo {
                    id: member.id.clone(),
                    current_name: current[index].name.clone(),
                    incoming_name: member.name.clone(),
                });
            }
        }

        // Find target index in current roster
        let target = find_match_target(
            trimmed_id,
            trimmed_name,
            id_match,
            current,
            &exact_names,
            &normalized_names,
        )?;

        // Process the incoming member (update existing or add new)
        process_incoming_member(
            member,
            target,
            current,
            &mut roster,
            &mut matched,
            &mut added,
            &mut added_names,
            &mut new_self_index,
            &cleared_emails_set,
            &cleared_self_set,
        )?;
    }

    // Handle Self marker movement
    let mut self_moved = None;
    if let (Some(old_idx), Some(new_idx)) = (current_self_index, new_self_index)
        && old_idx != new_idx
    {
        roster[old_idx].is_self = false;
        self_moved = Some((current[old_idx].name.clone(), roster[new_idx].name.clone()));
    }

    // Validate final roster
    validate_roster_typed(&roster).map_err(MergeError::MergedRoster)?;

    Ok(Merge {
        roster,
        added,
        updated: matched.len(),
        self_moved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn member(id: &str, name: &str) -> Member {
        Member {
            id: id.into(),
            name: name.into(),
            squad: "Design".into(),
            city: "_".into(),
            tz: "America/New_York".into(),
            email: None,
            is_self: false,
            hours: Hours::default(),
        }
    }

    #[test]
    fn email_validation_accepts_single_ascii_dot_atom_addresses() {
        for email in [
            "ada@example.com",
            "O'Neil+calendar.team@sub-domain.example.org",
            "a!#$%&'*+-/=?^_`{|}~@example.com",
            "123@a-b.example",
        ] {
            assert!(validate_email(email).is_ok(), "{email:?}");
        }
        for email in [
            "",
            "ada",
            "@example.com",
            "ada@",
            ".ada@example.com",
            "ada.@example.com",
            "ada..lovelace@example.com",
            "ada@localhost",
            "ada@.example.com",
            "ada@example..com",
            "ada@example.com.",
            "ada@-example.com",
            "ada@example-.com",
            "ada@exam_ple.com",
            "ada@example.com,other@example.com",
            "Ada <ada@example.com>",
            "ada(comment)@example.com",
            "\"ada\"@example.com",
            "ada @example.com",
            "ada@example.com\n",
            "ada\0@example.com",
            "é@example.com",
            "ada@éxample.com",
            "ada@@example.com",
        ] {
            assert!(validate_email(email).is_err(), "{email:?}");
        }
        assert!(validate_email(&format!("{}@example.com", "a".repeat(64))).is_ok());
        assert!(validate_email(&format!("{}@example.com", "a".repeat(65))).is_err());
        assert!(validate_email(&format!("a@{}.com", "a".repeat(63))).is_ok());
        assert!(validate_email(&format!("a@{}.com", "a".repeat(64))).is_err());
        let longest = format!(
            "{}@{}.{}.{}.{}",
            "a".repeat(64),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(59),
            "e"
        );
        assert_eq!(longest.len(), 254);
        assert!(validate_email(&longest).is_ok());
        assert!(validate_email(&format!("{longest}e")).is_err());
    }

    #[test]
    fn email_import_and_serialization_are_backward_compatible() {
        let hours = Hours::default();
        let raw = br#"[{"id":"a","name":"Ada","tz":"UTC"},{"id":"b","name":"Bea","tz":"UTC","email":null},{"id":"c","name":"Cat","tz":"UTC","email":"   "},{"id":"d","name":"Dee","tz":"UTC","email":"  O'Neil+calendar@example.com  "}]"#;
        let imported = parse_import(raw, &hours).unwrap();
        assert!(
            imported.roster[..3]
                .iter()
                .all(|member| member.email.is_none())
        );
        assert_eq!(
            imported.roster[3].email.as_deref(),
            Some("O'Neil+calendar@example.com")
        );
        assert!(imported.notes.iter().all(|note| !note.contains("email")));

        let payload = export_roster(&imported.roster, &hours).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert!(json["roster"][0].get("email").is_none());
        assert_eq!(json["roster"][3]["email"], "O'Neil+calendar@example.com");
        assert_eq!(
            parse_import(&payload, &hours).unwrap().roster,
            imported.roster
        );
        let legacy = serde_json::to_vec(
            &json!({"exportedAt": "2026-01-01T00:00:00Z", "roster": imported.roster}),
        )
        .unwrap();
        assert_eq!(
            parse_import(&legacy, &hours).unwrap().roster,
            imported.roster
        );
        let legacy_row = json!({"id":"legacy", "name":"Ada", "tz":"UTC", "coreStart":"09:00", "coreEnd":"18:00", "stretchStart":"07:30", "stretchEnd":"21:00"});
        let member: Member = serde_json::from_value(legacy_row.clone()).unwrap();
        assert!(member.email.is_none());
        assert!(
            serde_json::to_value(&member)
                .unwrap()
                .get("email")
                .is_none()
        );
        let mut null_row = legacy_row;
        null_row["email"] = serde_json::Value::Null;
        assert!(
            serde_json::from_value::<Member>(null_row)
                .unwrap()
                .email
                .is_none()
        );
    }

    #[test]
    fn malformed_imported_emails_are_rejected_without_disclosure() {
        let hours = Hours::default();
        for value in [
            json!("private@example.com,other@example.com"),
            json!("private@example.com\n"),
            json!(123),
            json!({"address":"private@example.com"}),
            json!(["private@example.com"]),
        ] {
            let input = serde_json::to_vec(&json!([{"id":"a", "name":"Ada", "tz":"UTC"}, {"id":"b", "name":"Bea", "tz":"UTC", "email": value}])).unwrap();
            let err = parse_import(&input, &hours).unwrap_err();
            assert_eq!(err, "Roster record 2: email: Invalid email address");
            assert!(!err.contains("private@example.com"));
        }
        let mut bad = member("a", "Ada");
        bad.email = Some("private@example.com,other@example.com".into());
        assert_eq!(bad.validate().unwrap_err(), "email: Invalid email address");
        assert!(export_roster(&[bad], &hours).is_err());
    }

    #[test]
    fn merge_preserves_missing_email_and_updates_supplied_email() {
        let mut current = member("original", "Ada");
        current.email = Some("old@example.com".into());
        let legacy = parse_import(
            br#"[{"id":"legacy","name":"Ada","tz":"UTC"}]"#,
            &Hours::default(),
        )
        .unwrap()
        .roster;
        let merged = plan_merge(std::slice::from_ref(&current), &legacy).unwrap();
        assert_eq!(merged.roster[0].id, "original");
        assert_eq!(merged.roster[0].email.as_deref(), Some("old@example.com"));
        assert!(legacy[0].email.is_none());
        let mut incoming = legacy[0].clone();
        incoming.email = Some("new@example.com".into());
        let merged = plan_merge(std::slice::from_ref(&current), &[incoming.clone()]).unwrap();
        assert_eq!(merged.roster[0].email.as_deref(), Some("new@example.com"));
        incoming.id = "new".into();
        incoming.name = "Grace".into();
        let merged = plan_merge(&[current], &[incoming]).unwrap();
        assert_eq!(merged.roster[1].email.as_deref(), Some("new@example.com"));
    }

    #[test]
    fn times_are_strict_and_overnight_is_valid() {
        assert_eq!(parse_minutes("00:00"), Ok(0));
        assert_eq!(parse_minutes("23:59"), Ok(1439));
        for time in [
            "9:00",
            "09:0",
            "24:00",
            "12:60",
            "09:00 ",
            " 09:00",
            "０９:００",
            "09:00\0",
        ] {
            assert!(parse_minutes(time).is_err(), "{time:?}");
        }
        let mut hours = Hours {
            core_start: "23:00".into(),
            core_end: "01:00".into(),
            ..Hours::default()
        };
        assert!(hours.validate().is_ok());
        hours.core_end = hours.core_start.clone();
        assert!(hours.validate().is_err());
        hours = Hours::default();
        hours.stretch_end = hours.stretch_start.clone();
        assert!(hours.validate().is_err());
    }

    #[test]
    fn city_labels_fall_back_without_changing_the_record() {
        for city in ["", "_", " NoNe ", "  "] {
            let mut row = member("id", "Ada");
            row.city = city.into();
            assert_eq!(row.city_label(), "Not shared");
            assert_eq!(row.city, city);
        }
        let mut row = member("id", "Ada");
        row.city = "  Brooklyn ".into();
        assert_eq!(row.city_label(), "Brooklyn");
    }

    #[test]
    fn rc02_and_native_shapes_round_trip() {
        let hours = Hours::default();
        let mut ada = member("id", "Ada");
        ada.tz = "Asia/Calcutta".into();
        let input_roster = vec![ada.clone()];
        ada.tz = "Asia/Kolkata".into();
        let expected_roster = vec![ada];
        let raw = serde_json::to_vec(&input_roster).unwrap();
        let decoded = parse_import(&raw, &hours).unwrap();
        assert_eq!(decoded.roster, expected_roster);
        assert!(decoded.default_hours.is_none());
        assert!(decoded.notes.is_empty());
        let rc02 = serde_json::to_vec(
            &json!({"exportedAt": "2026-01-01T00:00:00Z", "roster": input_roster}),
        )
        .unwrap();
        assert_eq!(parse_import(&rc02, &hours).unwrap().roster, expected_roster);

        for members in [&expected_roster[..], &[]] {
            let payload = export_roster(members, &hours).unwrap();
            let json: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(json["version"], 1);
            assert_eq!(json["defaultHours"]["stretchStart"], "07:30");
            if !members.is_empty() {
                assert_eq!(json["roster"][0]["coreEnd"], "18:00");
                assert!(json["roster"][0].get("hours").is_none());
            }
            let decoded = parse_import(&payload, &hours).unwrap();
            assert_eq!(decoded.roster, members);
            assert_eq!(decoded.default_hours.as_ref(), Some(&hours));
            assert!(!decoded.notes.is_empty());
        }
        assert!(parse_import(b"[]", &hours).unwrap().roster.is_empty());
    }

    #[test]
    fn missing_fields_are_explicit_and_do_not_override_supplied_values() {
        let hours = Hours {
            core_start: "08:30".into(),
            ..Hours::default()
        };
        let imported = parse_import(
            br#"[{"name":"Ada","tz":"Europe/London","coreEnd":"17:00"},{"id":"legacy-ada","name":"Kim","tz":"UTC","city":""}]"#,
            &hours,
        )
        .unwrap();
        let ada = &imported.roster[0];
        assert_ne!(ada.id, imported.roster[1].id);
        assert_eq!(ada.tz, "Europe/London");
        assert_eq!(ada.squad, "General");
        assert_eq!(ada.hours.core_start, "08:30");
        assert_eq!(ada.hours.core_end, "17:00");
        assert_eq!(imported.roster[1].city, "");
        assert!(imported.notes[0].contains("coreStart"));
        assert!(!imported.notes[0].contains("coreEnd"));
        assert!(!imported.notes[1].contains("city"));
        let missing_tz = parse_import(br#"[{"name":"Ada"}]"#, &hours).unwrap_err();
        assert!(missing_tz.contains("time zone"));
    }

    #[test]
    fn utf8_bom_import_succeeds() {
        let hours = Hours::default();
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend_from_slice(br#"[{"id":"m1","name":"Ada","tz":"UTC"}]"#);
        let imported = parse_import(&bytes, &hours).unwrap();
        assert_eq!(imported.roster.len(), 1);
        assert_eq!(imported.roster[0].name, "Ada");
    }

    #[test]
    fn generated_ids_do_not_disambiguate_names_across_imports() {
        let raw = br#"[{"name":"Ada","tz":"UTC"},{"name":"Ada","tz":"UTC"}]"#;
        let hours = Hours::default();
        let current = parse_import(raw, &hours).unwrap().roster;
        let incoming = parse_import(raw, &hours).unwrap().roster;
        assert!(
            plan_merge(&current, &incoming)
                .unwrap_err()
                .contains("ambiguous")
        );
    }

    #[test]
    fn invalid_imports_and_exports_are_rejected() {
        let hours = Hours::default();
        for input in [
            r#"[null]"#,
            r#"[[]]"#,
            r#"[{"name":null,"tz":"UTC"}]"#,
            r#"[{"name":123,"tz":"UTC"}]"#,
            r#"[{"name":"","tz":"UTC"}]"#,
            r#"[{"id":" ","tz":"UTC"}]"#,
            r#"[{"id":"dup","tz":"UTC"},{"id":"dup","tz":"UTC"}]"#,
            r#"[{"id":"one","id":"two","tz":"UTC"}]"#,
            r#"[{"name":"Ada"}]"#,
            r#"[{"tz":"Invalid/Zone"}]"#,
            r#"[{"tz":""}]"#,
            r#"[{"city":"Here\u0000","tz":"UTC"}]"#,
            r#"[{"squad":"Design\nOps","tz":"UTC"}]"#,
            r#"[{"coreStart":"9:00","tz":"UTC"}]"#,
            r#"[{"coreStart":"18:00","tz":"UTC"}]"#,
            r#"{"roster":null}"#,
            r#"{"roster":[],"defaultHours":null}"#,
            r#"{"roster":[],"defaultHours":["09:00","18:00","07:30","21:00"]}"#,
            r#"{"roster":[],"defaultHours":{"coreStart":"09:00"}}"#,
            r#"{"roster":[],"version":200}"#,
        ] {
            assert!(parse_import(input.as_bytes(), &hours).is_err(), "{input}");
        }
        let mut bad = member("id", "Ada");
        bad.name.push('\0');
        assert!(export_roster(&[bad], &hours).is_err());
    }

    #[test]
    fn merge_prefers_exact_names_and_preserves_matching_ids() {
        let current = [member("1", "Ada"), member("2", "ADA"), member("3", "Grace")];
        let incoming = [
            member("fresh", "Ada"),
            member("different", " grace "),
            member("new", "Lin"),
        ];
        let merged = plan_merge(&current, &incoming).unwrap();
        assert_eq!(merged.added, ["new"]);
        assert_eq!(merged.updated, 2);
        assert_eq!(
            merged
                .roster
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["1", "2", "3", "new"]
        );
        assert_eq!(merged.roster[2].name, "grace");
        assert_eq!(current[2].name, "Grace");
    }

    #[test]
    fn merge_rejects_conflicting_ids_ambiguous_names_and_repeated_targets() {
        let current = [member("1", "Ada"), member("2", "ADA"), member("3", "Grace")];
        for incoming in [
            vec![member("1", "Grace")],
            vec![member("1", "ADA")],
            vec![member("x", "ada")],
            vec![member("1", "ada")],
            vec![member("3", "Grace"), member("x", "grace")],
            vec![member("n1", "Lin"), member("n2", "lin")],
        ] {
            let err = plan_merge(&current, &incoming).unwrap_err();
            assert!(err.contains("Correct the import file"));
            assert!(err.contains("Replace"));
        }
        let duplicates = [member("1", "Ada"), member("2", "Ada")];
        assert!(plan_merge(&duplicates, &[member("x", "Ada")]).is_err());
        assert!(plan_merge(&duplicates, &[member("2", "Ada")]).is_ok());
    }

    #[test]
    fn self_marker_is_unique_and_merge_reports_conflicts() {
        let hours = Hours::default();
        let mut ada = member("1", "Ada");
        ada.is_self = true;
        let mut bob = member("2", "Bob");
        assert!(validate_roster(&[ada.clone(), bob.clone()]).is_ok());

        bob.is_self = true;
        assert!(validate_roster(&[ada.clone(), bob.clone()]).is_err());

        let exported = export_roster(&[ada.clone()], &hours).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&exported).unwrap();
        assert_eq!(json["roster"][0]["self"], true);
        let parsed = parse_import(&exported, &hours).unwrap();
        assert!(parsed.roster[0].is_self);

        let multi = br#"[{"id":"1","name":"Ada","tz":"UTC","self":true},{"id":"2","name":"Bob","tz":"UTC","self":true}]"#;
        assert!(parse_import(multi, &hours).is_err());
        let bad_type = br#"[{"id":"1","name":"Ada","tz":"UTC","self":"yes"}]"#;
        assert!(parse_import(bad_type, &hours).is_err());

        let explicit_clear = br#"[{"id":"1","name":"Ada","tz":"UTC","email":"","self":false}]"#;
        let parsed_clear = parse_import(explicit_clear, &hours).unwrap();
        assert_eq!(parsed_clear.cleared_emails, vec!["1"]);
        assert_eq!(parsed_clear.cleared_self, vec!["1"]);

        let legacy_no_self = br#"[{"id":"1","name":"Ada","tz":"UTC"}]"#;
        let parsed_legacy = parse_import(legacy_no_self, &hours).unwrap();
        assert!(parsed_legacy.cleared_self.is_empty());
        let merged_legacy = plan_merge(&[ada.clone()], &parsed_legacy.roster).unwrap();
        assert!(merged_legacy.roster[0].is_self);
        assert!(merged_legacy.self_moved.is_none());

        let merged_move = plan_merge(&[ada, member("2", "Bob")], &[bob]).unwrap();
        assert_eq!(
            merged_move.self_moved,
            Some(("Ada".to_owned(), "Bob".to_owned()))
        );
        assert!(!merged_move.roster[0].is_self);
        assert!(merged_move.roster[1].is_self);
    }

    #[test]
    fn null_email_clears_null_self_fails_and_merge_trims_and_targets_exact_clears() {
        let hours = Hours::default();
        let null_email = br#"[{"id":"1","name":"Ada","tz":"UTC","email":null}]"#;
        let parsed = parse_import(null_email, &hours).unwrap();
        assert_eq!(parsed.cleared_emails, vec!["1"]);
        assert!(parsed.roster[0].email.is_none());

        let null_self = br#"[{"id":"1","name":"Ada","tz":"UTC","self":null}]"#;
        assert!(parse_import(null_self, &hours).is_err());

        let mut ada = member("1", "Ada");
        ada.email = Some("ada@example.com".into());
        ada.is_self = true;
        let mut upper_ada = member("2", "ADA");
        upper_ada.email = Some("upper@example.com".into());

        let incoming_upper = member("2", "ADA");
        let merged = plan_merge_with_clears(
            &[ada.clone(), upper_ada],
            &[incoming_upper],
            &["2".to_owned()],
            &[],
        )
        .unwrap();
        assert_eq!(merged.roster[0].email.as_deref(), Some("ada@example.com"));
        assert!(merged.roster[0].is_self);
        assert_eq!(merged.roster[1].email, None);

        let untrimmed_dup = member(" 1 ", "Bob");
        assert!(plan_merge(&[ada], &[untrimmed_dup]).is_err());
    }

    #[test]
    fn typed_validation_errors_render_the_legacy_english_text() {
        let mut blank = member("1", "   ");
        assert_eq!(
            blank.validate_typed().unwrap_err(),
            ValidationError::Blank(MemberField::Name)
        );
        blank.name = "Ada".into();
        blank.email = Some("not-an-email".into());
        assert_eq!(
            blank.validate().unwrap_err(),
            "email: Invalid email address"
        );
        blank.email = None;
        blank.tz = "Mars/Olympus".into();
        assert_eq!(
            blank.validate_typed().unwrap_err(),
            ValidationError::UnsupportedTimeZone("Mars/Olympus".into())
        );
        blank.tz = "UTC".into();
        blank.hours.core_start = "9am".into();
        assert_eq!(
            blank.validate().unwrap_err(),
            "coreStart: Expected a time in HH:MM (00:00–23:59), got \"9am\""
        );
        blank.hours.core_start = "09:00".into();
        blank.hours.core_end = "09:00".into();
        assert_eq!(
            blank.validate().unwrap_err(),
            "coreStart and coreEnd must differ"
        );
        blank.hours = Hours::default();

        let duplicate = validate_roster_typed(&[blank.clone(), blank.clone()]).unwrap_err();
        assert_eq!(
            duplicate,
            ValidationError::Record {
                index: 1,
                error: Box::new(ValidationError::DuplicateId("1".into())),
            }
        );
        assert_eq!(
            validate_roster(&[blank.clone(), blank.clone()]).unwrap_err(),
            "Roster record 2: duplicate ID \"1\""
        );
        let mut first = blank.clone();
        first.is_self = true;
        let mut second = blank.clone();
        second.id = "2".into();
        second.is_self = true;
        assert_eq!(
            validate_roster(&[first, second]).unwrap_err(),
            "Roster record 2: multiple teammates marked as Self"
        );
        let too_many: Vec<Member> = (0..=MAX_ROSTER_MEMBERS)
            .map(|index| member(&index.to_string(), "Ada"))
            .collect();
        assert_eq!(
            validate_roster_typed(&too_many).unwrap_err(),
            ValidationError::TooMany {
                count: MAX_ROSTER_MEMBERS + 1,
                max: MAX_ROSTER_MEMBERS,
            }
        );
        assert_eq!(
            validate_roster(&too_many).unwrap_err(),
            format!(
                "Roster has {} teammates, exceeding the maximum of {MAX_ROSTER_MEMBERS}",
                MAX_ROSTER_MEMBERS + 1
            )
        );
    }

    #[test]
    fn roster_count_and_field_length_limits_are_enforced() {
        let mut at_limit = member(&"i".repeat(MAX_ID_LEN), &"é".repeat(MAX_NAME_LEN));
        at_limit.squad = "s".repeat(MAX_SQUAD_LEN);
        at_limit.city = "c".repeat(MAX_CITY_LEN);
        assert!(at_limit.validate().is_ok());

        for (mut invalid, expected) in [
            (
                member(&"i".repeat(MAX_ID_LEN + 1), "Ada"),
                format!("id must be at most {MAX_ID_LEN} characters"),
            ),
            (
                member("1", &"é".repeat(MAX_NAME_LEN + 1)),
                format!("name must be at most {MAX_NAME_LEN} characters"),
            ),
            (
                {
                    let mut m = member("1", "Ada");
                    m.squad = "s".repeat(MAX_SQUAD_LEN + 1);
                    m
                },
                format!("squad must be at most {MAX_SQUAD_LEN} characters"),
            ),
            (
                {
                    let mut m = member("1", "Ada");
                    m.city = "c".repeat(MAX_CITY_LEN + 1);
                    m
                },
                format!("city must be at most {MAX_CITY_LEN} characters"),
            ),
        ] {
            assert_eq!(invalid.validate().unwrap_err(), expected);
            invalid.tz = "UTC".into();
            let json = serde_json::to_vec(&[invalid]).unwrap();
            assert!(
                parse_import(&json, &Hours::default())
                    .unwrap_err()
                    .contains(&expected)
            );
        }

        let max_roster: Vec<Member> = (0..MAX_ROSTER_MEMBERS)
            .map(|i| member(&format!("id-{i}"), &format!("Person {i}")))
            .collect();
        assert!(validate_roster(&max_roster).is_ok());
        let exported = export_roster(&max_roster, &Hours::default()).unwrap();
        assert!(exported.len() <= MAX_EXPORT_BYTES);
        assert_eq!(
            parse_import(&exported, &Hours::default())
                .unwrap()
                .roster
                .len(),
            MAX_ROSTER_MEMBERS
        );

        let mut too_many = max_roster.clone();
        too_many.push(member("extra", "Extra Person"));
        let count_err = validate_roster(&too_many).unwrap_err();
        assert!(count_err.contains(&MAX_ROSTER_MEMBERS.to_string()));
        let too_many_json = serde_json::to_vec(&too_many).unwrap();
        assert!(
            parse_import(&too_many_json, &Hours::default())
                .unwrap_err()
                .contains(&MAX_ROSTER_MEMBERS.to_string())
        );

        let current_half = &max_roster[..MAX_ROSTER_MEMBERS / 2];
        let new_half: Vec<Member> = (MAX_ROSTER_MEMBERS
            ..MAX_ROSTER_MEMBERS + (MAX_ROSTER_MEMBERS / 2) + 1)
            .map(|i| member(&format!("id-{i}"), &format!("Person {i}")))
            .collect();
        assert!(
            plan_merge(current_half, &new_half)
                .unwrap_err()
                .contains(&MAX_ROSTER_MEMBERS.to_string())
        );
    }

    #[test]
    fn typed_import_diagnostics_preserve_legacy_output() {
        let hours = Hours::default();
        let inputs: &[&[u8]] = &[
            b"[", b"null", br#"{"version":2,"roster":[]}"#,
            br#"[{"name":"Ada"}]"#, br#"[{"tz":"UTC","self":1}]"#,
            br#"[{"tz":"UTC","email":"private@example.com,other@example.com"}]"#,
            br#"[{"id":"a","name":"","tz":"UTC"}]"#,
            br#"{"roster":[],"defaultHours":{"coreStart":"09:00","coreEnd":"09:00","stretchStart":"07:30","stretchEnd":"21:00"}}"#,
        ];
        for input in inputs {
            let legacy = parse_import(input, &hours).unwrap_err();
            let typed = parse_import_typed(input, &hours).unwrap_err();
            assert_eq!(legacy, typed.to_string());
            assert!(!format!("{typed:?} {typed}").contains("private@example.com"));
        }
        let mut invalid_hours = hours.clone();
        invalid_hours.core_start = "9am".into();
        assert_eq!(
            parse_import(b"[]", &invalid_hours).unwrap_err(),
            parse_import_typed(b"[]", &invalid_hours)
                .unwrap_err()
                .to_string()
        );
        let input = br#"{"roster":[{"id":"a","tz":"UTC"},{"id":"b","name":"Bea","tz":"UTC","city":"Here"}],"defaultHours":{"coreStart":"09:00","coreEnd":"18:00","stretchStart":"07:30","stretchEnd":"21:00"}}"#;
        let legacy = parse_import(input, &hours).unwrap();
        let typed = parse_import_typed(input, &hours).unwrap();
        assert_eq!(legacy.roster, typed.roster);
        assert_eq!(
            legacy.notes,
            typed
                .notes
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            legacy.notes[0],
            "Roster record 1: proposed defaults for missing fields: name → \"Unnamed Teammate\", squad → \"General\", city → \"_\", coreStart → \"09:00\", coreEnd → \"18:00\", stretchStart → \"07:30\", stretchEnd → \"21:00\""
        );
        assert_eq!(typed.notes.last(), Some(&ImportNote::DefaultHours));
        let generated = parse_import_typed(br#"[{"tz":"UTC"}]"#, &hours).unwrap();
        assert!(
            generated.notes[0]
                .to_string()
                .contains(&format!("id → {:?}", generated.roster[0].id))
        );
        let too_many =
            serde_json::to_vec(&vec![json!({"tz":"UTC"}); MAX_ROSTER_MEMBERS + 1]).unwrap();
        assert_eq!(
            parse_import(&too_many, &hours).unwrap_err(),
            parse_import_typed(&too_many, &hours)
                .unwrap_err()
                .to_string()
        );
    }

    #[test]
    fn typed_merge_and_export_errors_preserve_legacy_output() {
        let current = [member("1", "Ada"), member("2", "ADA"), member("3", "Grace")];
        for incoming in [
            vec![member("1", "Grace")],
            vec![member("1", "ADA")],
            vec![member("x", "ada")],
            vec![member("3", "Grace"), member("x", "grace")],
            vec![member("n1", "Lin"), member("n2", "lin")],
            vec![member("", "Ada")],
        ] {
            assert_eq!(
                plan_merge(&current, &incoming).unwrap_err(),
                plan_merge_typed(&current, &incoming)
                    .unwrap_err()
                    .to_string()
            );
        }
        let invalid = [member("", "Ada")];
        assert_eq!(
            plan_merge(&invalid, &[]).unwrap_err(),
            plan_merge_typed(&invalid, &[]).unwrap_err().to_string()
        );
        let large: Vec<Member> = (0..MAX_ROSTER_MEMBERS)
            .map(|i| member(&format!("id-{i}"), &format!("Person {i}")))
            .collect();
        let extra = [member("extra", "Extra")];
        assert_eq!(
            plan_merge(&large, &extra).unwrap_err(),
            plan_merge_typed(&large, &extra).unwrap_err().to_string()
        );
        let hours = Hours::default();
        for (members, defaults, limit) in [
            (&invalid[..], hours.clone(), usize::MAX),
            (
                &current[..],
                Hours {
                    core_end: "09:00".into(),
                    ..hours.clone()
                },
                usize::MAX,
            ),
            (&current[..], hours.clone(), 1),
        ] {
            assert_eq!(
                export_roster_with_limit(members, &defaults, limit).unwrap_err(),
                export_roster_with_limit_typed(members, &defaults, limit)
                    .unwrap_err()
                    .to_string()
            );
        }
        assert_eq!(
            export_roster(&current, &hours).unwrap(),
            export_roster_typed(&current, &hours).unwrap()
        );
    }

    #[test]
    fn export_limit_and_hashset_merge_clears_work_at_scale() {
        let hours = Hours::default();
        let mut current: Vec<Member> = (0..MAX_ROSTER_MEMBERS)
            .map(|i| {
                let mut m = member(&format!("id-{i}"), &format!("Person {i}"));
                m.email = Some(format!("p{i}@example.com"));
                m
            })
            .collect();
        current[0].is_self = true;

        let exact = export_roster_with_limit(&current[..1], &hours, usize::MAX).unwrap();
        assert!(export_roster_with_limit(&current[..1], &hours, exact.len()).is_ok());
        let over_err =
            export_roster_with_limit(&current[..1], &hours, exact.len() - 1).unwrap_err();
        assert!(over_err.contains("10 MiB"));

        let incoming: Vec<Member> = (0..MAX_ROSTER_MEMBERS)
            .map(|i| member(&format!("id-{i}"), &format!("Person {i}")))
            .collect();
        let cleared_emails: Vec<String> = (0..MAX_ROSTER_MEMBERS)
            .filter(|i| i % 2 == 0)
            .map(|i| format!(" id-{i} "))
            .collect();
        let cleared_self = vec![" id-0 ".to_owned()];

        let merged =
            plan_merge_with_clears(&current, &incoming, &cleared_emails, &cleared_self).unwrap();
        assert_eq!(merged.updated, MAX_ROSTER_MEMBERS);
        assert!(!merged.roster[0].is_self);
        assert_eq!(merged.roster[0].email, None);
        assert_eq!(merged.roster[1].email.as_deref(), Some("p1@example.com"));
    }
}
