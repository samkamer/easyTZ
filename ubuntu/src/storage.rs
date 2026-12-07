use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use easytz_engine::{Hours, Member, normalize_zone_name, validate_roster_typed, zone_typed};
use serde::{Deserialize, Serialize};

use crate::i18n::{gettext, interpolate, validation_error, zone_error};

const APP_ID: &str = "io.github.samkamer.EasyTZ";
const DATA_FILE: &str = "data.json";
const MAX_DATA_BYTES: u64 = 25 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    pub roster: Vec<Member>,
    pub prefs: Prefs,
}

fn sample_superhero_roster() -> Vec<Member> {
    vec![
        // Avengers squad - 4 members across different timezones
        Member {
            id: "tony-stark".to_string(),
            name: "Tony Stark".to_string(),
            squad: "Avengers".to_string(),
            city: "New York".to_string(),
            tz: "America/New_York".to_string(),
            email: Some("tony@avengers.shield".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "10:00".to_string(),
                core_end: "18:00".to_string(),
                stretch_start: "08:00".to_string(),
                stretch_end: "20:00".to_string(),
            },
        },
        Member {
            id: "natasha-romanoff".to_string(),
            name: "Natasha Romanoff".to_string(),
            squad: "Avengers".to_string(),
            city: "Moscow".to_string(),
            tz: "Europe/Moscow".to_string(),
            email: Some("natasha@avengers.shield".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "09:00".to_string(),
                core_end: "17:00".to_string(),
                stretch_start: "07:00".to_string(),
                stretch_end: "19:00".to_string(),
            },
        },
        Member {
            id: "steve-rogers".to_string(),
            name: "Steve Rogers".to_string(),
            squad: "Avengers".to_string(),
            city: "London".to_string(),
            tz: "Europe/London".to_string(),
            email: Some("steve@avengers.shield".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "08:00".to_string(),
                core_end: "16:00".to_string(),
                stretch_start: "07:00".to_string(),
                stretch_end: "18:00".to_string(),
            },
        },
        Member {
            id: "bruce-banner".to_string(),
            name: "Bruce Banner".to_string(),
            squad: "Avengers".to_string(),
            city: "Tokyo".to_string(),
            tz: "Asia/Tokyo".to_string(),
            email: Some("bruce@avengers.shield".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "11:00".to_string(),
                core_end: "19:00".to_string(),
                stretch_start: "09:00".to_string(),
                stretch_end: "21:00".to_string(),
            },
        },
        // X-Men squad - 3 members
        Member {
            id: "charles-xavier".to_string(),
            name: "Charles Xavier".to_string(),
            squad: "X-Men".to_string(),
            city: "Boston".to_string(),
            tz: "America/New_York".to_string(),
            email: Some("charles@xavier-school.edu".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "09:00".to_string(),
                core_end: "17:00".to_string(),
                stretch_start: "08:00".to_string(),
                stretch_end: "19:00".to_string(),
            },
        },
        Member {
            id: "jean-grey".to_string(),
            name: "Jean Grey".to_string(),
            squad: "X-Men".to_string(),
            city: "Sydney".to_string(),
            tz: "Australia/Sydney".to_string(),
            email: Some("jean@xavier-school.edu".to_string()),
            is_self: true,
            hours: Hours {
                core_start: "10:00".to_string(),
                core_end: "18:00".to_string(),
                stretch_start: "08:00".to_string(),
                stretch_end: "20:00".to_string(),
            },
        },
        Member {
            id: "wolverine".to_string(),
            name: "Logan (Wolverine)".to_string(),
            squad: "X-Men".to_string(),
            city: "Vancouver".to_string(),
            tz: "America/Vancouver".to_string(),
            email: Some("logan@xavier-school.edu".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "08:00".to_string(),
                core_end: "16:00".to_string(),
                stretch_start: "07:00".to_string(),
                stretch_end: "18:00".to_string(),
            },
        },
        // Fantastic Four squad - 3 members
        Member {
            id: "reed-richards".to_string(),
            name: "Reed Richards".to_string(),
            squad: "Fantastic Four".to_string(),
            city: "Baxter Building".to_string(),
            tz: "America/New_York".to_string(),
            email: Some("reed@fantastc4.com".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "10:00".to_string(),
                core_end: "18:00".to_string(),
                stretch_start: "09:00".to_string(),
                stretch_end: "19:00".to_string(),
            },
        },
        Member {
            id: "sue-storm".to_string(),
            name: "Sue Storm".to_string(),
            squad: "Fantastic Four".to_string(),
            city: "Baxter Building".to_string(),
            tz: "America/New_York".to_string(),
            email: Some("sue@fantastc4.com".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "10:00".to_string(),
                core_end: "18:00".to_string(),
                stretch_start: "09:00".to_string(),
                stretch_end: "19:00".to_string(),
            },
        },
        Member {
            id: "johnny-storm".to_string(),
            name: "Johnny Storm".to_string(),
            squad: "Fantastic Four".to_string(),
            city: "Baxter Building".to_string(),
            tz: "America/New_York".to_string(),
            email: Some("johnny@fantastc4.com".to_string()),
            is_self: false,
            hours: Hours {
                core_start: "12:00".to_string(),
                core_end: "20:00".to_string(),
                stretch_start: "10:00".to_string(),
                stretch_end: "22:00".to_string(),
            },
        },
    ]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub reference: String,
    pub duration: u16,
    pub penalize_weekend: bool,
    pub default_hours: Hours,
    pub theme: String,
    pub indicator: bool,
    pub background: bool,
    pub roster_view: String,
    pub flat_sort: String,
    pub flat_selected_first: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        let system = jiff::tz::TimeZone::system();
        let reference = system
            .iana_name()
            .filter(|name| zone_typed(name).is_ok())
            .map(normalize_zone_name)
            .unwrap_or("UTC")
            .to_owned();
        Self {
            reference,
            duration: 60,
            penalize_weekend: true,
            default_hours: Hours::default(),
            theme: "slate".to_owned(),
            indicator: true,
            background: false,
            roster_view: "squad".to_owned(),
            flat_sort: "local_time".to_owned(),
            flat_selected_first: false,
        }
    }
}

pub struct Loaded {
    pub data: Data,
    pub warning: Option<String>,
    pub first_launch: bool,
}

pub fn load() -> Result<Loaded, String> {
    load_from(&data_file()?)
}

pub fn save(data: &Data) -> Result<(), String> {
    save_to(data, &data_file()?)
}

fn data_file() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local").join("share"))
        })
        .ok_or_else(|| {
            interpolate(
                &gettext("Neither {xdg_data_home} nor {home} is set to an absolute path"),
                &[("xdg_data_home", "XDG_DATA_HOME"), ("home", "HOME")],
            )
        })?;
    Ok(base.join(APP_ID).join(DATA_FILE))
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(interpolate(
                &gettext("Cannot read saved EasyTZ data: {error}"),
                &[("error", &error.to_string())],
            ));
        }
    };
    if let Ok(meta) = file.metadata()
        && meta.is_file()
        && meta.len() > max_bytes
    {
        return Err(gettext("Saved EasyTZ data exceeds the 25 MiB size limit"));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| {
            interpolate(
                &gettext("Cannot read saved EasyTZ data: {error}"),
                &[("error", &error.to_string())],
            )
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(gettext("Saved EasyTZ data exceeds the 25 MiB size limit"));
    }
    Ok(Some(bytes))
}

fn load_from(path: &Path) -> Result<Loaded, String> {
    load_from_with_limit(path, MAX_DATA_BYTES)
}

fn load_from_with_limit(path: &Path, max_bytes: u64) -> Result<Loaded, String> {
    let Some(bytes) = read_bounded(path, max_bytes)? else {
        // Add sample superhero roster on first launch only
        let data = Data {
            roster: sample_superhero_roster(),
            prefs: Prefs::default(),
        };
        return Ok(Loaded {
            data,
            warning: None,
            first_launch: true,
        });
    };
    let mut data: Data = serde_json::from_slice(&bytes).map_err(|error| {
        interpolate(
            &gettext("Saved EasyTZ data is unreadable: {error}"),
            &[("error", &error.to_string())],
        )
    })?;
    data.prefs.reference = normalize_zone_name(&data.prefs.reference).to_owned();
    for member in &mut data.roster {
        member.tz = normalize_zone_name(&member.tz).to_owned();
    }
    let mut warning = None;
    if let Err(error) = zone_typed(&data.prefs.reference) {
        warning = Some(interpolate(
            &gettext(
                "Saved reference zone {zone} is unsupported ({error}). Using UTC temporarily; choose a valid reference zone.",
            ),
            &[
                ("zone", &format!("{:?}", data.prefs.reference)),
                ("error", &zone_error(&error)),
            ],
        ));
        data.prefs.reference = "UTC".to_owned();
    }
    validate(&data).map_err(|error| {
        interpolate(
            &gettext("Saved EasyTZ data is invalid: {error}"),
            &[("error", &error)],
        )
    })?;
    Ok(Loaded {
        data,
        warning,
        first_launch: false,
    })
}

fn save_to(data: &Data, path: &Path) -> Result<(), String> {
    save_to_with_limit(data, path, MAX_DATA_BYTES)
}

fn save_to_with_limit(data: &Data, path: &Path, max_bytes: u64) -> Result<(), String> {
    validate(data)?;
    let bytes = serde_json::to_vec_pretty(data).map_err(|error| {
        interpolate(
            &gettext("Cannot serialize EasyTZ data: {error}"),
            &[("error", &error.to_string())],
        )
    })?;
    if bytes.len() as u64 > max_bytes {
        return Err(gettext(
            "The combined roster and preferences exceed the 25 MiB size limit; try a smaller import or remove teammates",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| gettext("EasyTZ storage path has no parent directory"))?;
    create_private_dir(parent)?;
    let (temp_path, temp_file) = create_temp_file(parent)?;
    let result = write_and_replace(temp_file, &bytes, &temp_path, path, parent);
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn validate(data: &Data) -> Result<(), String> {
    validate_roster_typed(&data.roster).map_err(|error| validation_error(&error))?;
    zone_typed(&data.prefs.reference)
        .map(|_| ())
        .map_err(|error| {
            interpolate(
                &gettext("Invalid reference time zone: {error}"),
                &[("error", &zone_error(&error))],
            )
        })?;
    if !matches!(data.prefs.duration, 30 | 60 | 90) {
        return Err(gettext("Meeting duration must be 30, 60, or 90 minutes"));
    }
    data.prefs.default_hours.validate_typed().map_err(|error| {
        interpolate(
            &gettext("Invalid default hours: {error}"),
            &[("error", &validation_error(&error))],
        )
    })?;
    if !matches!(
        data.prefs.theme.as_str(),
        "slate" | "system" | "light" | "dark"
    ) {
        return Err(interpolate(
            &gettext("Theme must be {slate}, {system}, {light}, or {dark}"),
            &[
                ("slate", "slate"),
                ("system", "system"),
                ("light", "light"),
                ("dark", "dark"),
            ],
        ));
    }
    if !matches!(data.prefs.roster_view.as_str(), "zone" | "squad" | "flat") {
        return Err(interpolate(
            &gettext("Roster view must be {zone}, {squad}, or {flat}"),
            &[("zone", "zone"), ("squad", "squad"), ("flat", "flat")],
        ));
    }
    if !matches!(
        data.prefs.flat_sort.as_str(),
        "local_time" | "tier" | "name"
    ) {
        return Err(interpolate(
            &gettext("Flat sort must be {local_time}, {tier}, or {name}"),
            &[
                ("local_time", "local_time"),
                ("tier", "tier"),
                ("name", "name"),
            ],
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| {
            interpolate(
                &gettext("Cannot create EasyTZ storage directory: {error}"),
                &[("error", &error.to_string())],
            )
        })?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|error| {
        interpolate(
            &gettext("Cannot secure EasyTZ storage directory: {error}"),
            &[("error", &error.to_string())],
        )
    })
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| {
        interpolate(
            &gettext("Cannot create EasyTZ storage directory: {error}"),
            &[("error", &error.to_string())],
        )
    })
}

fn create_temp_file(parent: &Path) -> Result<(PathBuf, File), String> {
    for _ in 0..100 {
        let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".{DATA_FILE}.{}.{}.tmp", std::process::id(), id));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(interpolate(
                    &gettext("Cannot create temporary EasyTZ data: {error}"),
                    &[("error", &error.to_string())],
                ));
            }
        }
    }
    Err(gettext("Cannot allocate a temporary EasyTZ storage file"))
}

fn write_and_replace(
    mut file: File,
    bytes: &[u8],
    temp_path: &Path,
    destination: &Path,
    parent: &Path,
) -> Result<(), String> {
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            interpolate(
                &gettext("Cannot write EasyTZ data: {error}"),
                &[("error", &error.to_string())],
            )
        })?;
    drop(file);
    fs::rename(temp_path, destination).map_err(|error| {
        interpolate(
            &gettext("Cannot replace EasyTZ data atomically: {error}"),
            &[("error", &error.to_string())],
        )
    })?;
    if let Ok(directory) = File::open(parent) {
        let _ = directory.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "easytz-storage-test-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn missing_file_returns_defaults() {
        let directory = test_dir("missing");
        let loaded = load_from(&directory.join("data.json")).unwrap();
        assert!(loaded.first_launch);
        let data = loaded.data;
        assert!(loaded.warning.is_none());
        // On first launch, sample superhero roster is provided
        assert_eq!(data.roster.len(), 10);
        assert_eq!(data.prefs.duration, 60);
        assert_eq!(data.prefs.roster_view, "squad");
        assert!(data.prefs.penalize_weekend);
        assert_eq!(data.prefs.theme, "slate");
        assert!(data.prefs.indicator);
        assert!(!data.prefs.background);
        assert!(!data.prefs.flat_selected_first);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn intentionally_empty_roster_round_trips() {
        let directory = test_dir("empty");
        let path = directory.join("nested").join("data.json");
        let data = Data::default();
        save_to(&data, &path).unwrap();
        let loaded = load_from(&path).unwrap();
        assert!(!loaded.first_launch);
        assert!(loaded.warning.is_none());
        assert!(loaded.data.roster.is_empty());
        assert_eq!(loaded.data, data);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unsupported_reference_zone_warns_and_preserves_roster() {
        let directory = test_dir("bad-ref");
        let path = directory.join("data.json");
        let mut data = Data::default();
        data.prefs.reference = "Not/A_Zone".to_owned();
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.data.prefs.reference, "UTC");
        assert!(loaded.warning.is_some());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejected_save_preserves_existing_bytes() {
        let directory = test_dir("preserve");
        let path = directory.join("data.json");
        save_to(&Data::default(), &path).unwrap();
        let original = fs::read(&path).unwrap();
        let mut invalid = Data::default();
        invalid.prefs.reference = "Not/A_Zone".to_owned();
        assert!(save_to(&invalid, &path).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn malformed_data_is_an_error_and_does_not_replace_existing_data() {
        let directory = test_dir("malformed");
        let path = directory.join("data.json");
        let data = Data::default();
        save_to(&data, &path).unwrap();
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"{not json").unwrap();
        assert!(load_from(&path).is_err());
        fs::write(&path, &original).unwrap();
        assert!(load_from(&path).is_ok());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invalid_data_is_rejected_before_creating_storage() {
        let directory = test_dir("invalid");
        let path = directory.join("new").join("data.json");
        let mut data = Data::default();
        data.prefs.duration = 45;
        assert!(save_to(&data, &path).is_err());
        assert!(!path.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn saved_file_and_directory_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let directory = test_dir("permissions");
        let path = directory.join("private").join("data.json");
        save_to(&Data::default(), &path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn legacy_calcutta_zone_normalizes_to_kolkata_on_load() {
        let directory = test_dir("normalize-kolkata");
        let path = directory.join("data.json");
        let mut data = Data::default();
        data.prefs.reference = "Asia/Calcutta".to_owned();
        data.roster.push(Member {
            id: "m1".into(),
            name: "Asha".into(),
            squad: "Core".into(),
            city: "_".into(),
            tz: "Asia/Calcutta".into(),
            email: None,
            is_self: false,
            hours: Hours::default(),
        });
        fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.data.prefs.reference, "Asia/Kolkata");
        assert_eq!(loaded.data.roster[0].tz, "Asia/Kolkata");
        assert_eq!(loaded.data.roster[0].city_label(), "Not shared");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn storage_limit_allows_boundary_and_rejects_larger_save_without_replacing() {
        let directory = test_dir("size-boundary");
        let path = directory.join("data.json");
        let mut data = Data::default();
        data.roster.push(Member {
            id: "m1".into(),
            name: "Ada".into(),
            squad: "Core".into(),
            city: String::new(),
            tz: "UTC".into(),
            email: None,
            is_self: false,
            hours: Hours::default(),
        });
        let baseline = serde_json::to_vec_pretty(&data).unwrap().len();
        let city_len = 20;
        data.roster[0].city = "a".repeat(city_len);
        let boundary = (baseline + city_len) as u64;
        save_to_with_limit(&data, &path, boundary).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), boundary);
        assert_eq!(load_from_with_limit(&path, boundary).unwrap().data, data);

        data.roster[0].city.push('b');
        assert_eq!(
            save_to_with_limit(&data, &path, boundary).unwrap_err(),
            "The combined roster and preferences exceed the 25 MiB size limit; try a smaller import or remove teammates"
        );
        let loaded = load_from_with_limit(&path, boundary).unwrap();
        assert_eq!(loaded.data.roster[0].city.len(), city_len);
        assert_eq!(fs::metadata(&path).unwrap().len(), boundary);
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b" ")
            .unwrap();
        assert!(
            load_from_with_limit(&path, boundary)
                .err()
                .unwrap()
                .contains("25 MiB")
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn oversized_data_file_is_rejected_without_reading_unbounded() {
        let directory = test_dir("oversized");
        let path = directory.join("data.json");
        fs::write(&path, vec![b' '; 64]).unwrap();
        assert!(read_bounded(&path, 64).unwrap().is_some());
        let err = read_bounded(&path, 63).unwrap_err();
        assert!(err.contains("size limit"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn flat_selected_first_defaults_false_for_legacy_json_and_round_trips() {
        let directory = test_dir("flat-selected-first");
        let path = directory.join("data.json");
        fs::write(&path, br#"{"roster":[],"prefs":{"flat_sort":"tier"}}"#).unwrap();
        let loaded = load_from(&path).unwrap();
        assert!(!loaded.data.prefs.flat_selected_first);

        let mut updated = loaded.data;
        updated.prefs.flat_selected_first = true;
        save_to(&updated, &path).unwrap();
        assert!(load_from(&path).unwrap().data.prefs.flat_selected_first);
        fs::remove_dir_all(directory).unwrap();
    }
}
