use std::path::Path;
use std::sync::OnceLock;

use easytz_engine::{MemberField, ValidationError};

const DOMAIN: &str = "easytz";
static INIT_STATE: OnceLock<Result<(), (std::io::ErrorKind, String)>> = OnceLock::new();

fn is_initialized() -> bool {
    matches!(INIT_STATE.get(), Some(Ok(())))
}

pub(crate) fn init(locale_dir: &Path) -> std::io::Result<()> {
    if locale_dir.as_os_str().is_empty() || locale_dir.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid locale directory",
        ));
    }
    let result = INIT_STATE.get_or_init(|| {
        let locale = unsafe {
            gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "").or_else(|| {
                gettextrs::setlocale(gettextrs::LocaleCategory::LcCType, "");
                gettextrs::setlocale(gettextrs::LocaleCategory::LcMessages, "")
            })
        };
        if locale.is_none() {
            return Err((
                std::io::ErrorKind::InvalidInput,
                "unsupported system locale".to_owned(),
            ));
        }
        gettextrs::bindtextdomain(DOMAIN, locale_dir)
            .map_err(|error| (error.kind(), error.to_string()))?;
        let codeset = gettextrs::bind_textdomain_codeset(DOMAIN, "UTF-8")
            .map_err(|error| (error.kind(), error.to_string()))?;
        if codeset.is_none() {
            return Err((
                std::io::ErrorKind::Other,
                "unable to set UTF-8 codeset for translations".to_owned(),
            ));
        }
        Ok(())
    });
    match result {
        Ok(()) => Ok(()),
        Err((kind, message)) => Err(std::io::Error::new(*kind, message.clone())),
    }
}

pub(crate) fn gettext(message: &str) -> String {
    if is_initialized() && !message.is_empty() && !message.contains('\0') {
        gettextrs::dgettext(DOMAIN, message)
    } else {
        message.to_owned()
    }
}

pub(crate) fn ngettext(singular: &str, plural: &str, n: u32) -> String {
    if is_initialized()
        && !singular.is_empty()
        && !plural.is_empty()
        && !singular.contains('\0')
        && !plural.contains('\0')
    {
        gettextrs::dngettext(DOMAIN, singular, plural, n)
    } else if n == 1 {
        singular.to_owned()
    } else {
        plural.to_owned()
    }
}

pub(crate) fn interpolate(template: &str, values: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut remaining = template;
    while let Some(start) = remaining.find(['{', '}']) {
        output.push_str(&remaining[..start]);
        remaining = &remaining[start..];
        if remaining.starts_with("{{") || remaining.starts_with("}}") {
            output.push_str(&remaining[..1]);
            remaining = &remaining[2..];
            continue;
        }
        if remaining.starts_with('{') {
            let candidate = &remaining[1..];
            if let Some(end) = candidate.find(['{', '}']) {
                if candidate.as_bytes()[end] == b'}' {
                    let name = &candidate[..end];
                    match values.iter().find(|(key, _)| *key == name) {
                        Some((_, value)) => output.push_str(value),
                        None => output.push_str(&remaining[..end + 2]),
                    }
                    remaining = &candidate[end + 1..];
                    continue;
                }
            }
        }
        output.push_str(&remaining[..1]);
        remaining = &remaining[1..];
    }
    output.push_str(remaining);
    output
}

pub(crate) fn member_field_label(field: MemberField) -> String {
    match field {
        MemberField::Id => gettext("ID"),
        MemberField::Name => gettext("Full name"),
        MemberField::Squad => gettext("Squad"),
        MemberField::City => gettext("City or label"),
        MemberField::TimeZone => gettext("IANA time zone"),
        MemberField::Email => gettext("Calendar email"),
        MemberField::CoreStart => gettext("Working start"),
        MemberField::CoreEnd => gettext("Working end"),
        MemberField::StretchStart => gettext("Stretch start"),
        MemberField::StretchEnd => gettext("Stretch end"),
    }
}

pub(crate) fn validation_error(error: &ValidationError) -> String {
    match error {
        ValidationError::ControlChars(field) => interpolate(
            &gettext("{field} must not contain control characters"),
            &[("field", &member_field_label(*field))],
        ),
        ValidationError::Blank(field) => interpolate(
            &gettext("{field} must not be blank"),
            &[("field", &member_field_label(*field))],
        ),
        ValidationError::TooLong { field, max_chars } => interpolate(
            &gettext("{field} must be at most {max} characters"),
            &[
                ("field", &member_field_label(*field)),
                ("max", &max_chars.to_string()),
            ],
        ),
        ValidationError::InvalidEmail => gettext("Invalid email address"),
        ValidationError::UnsupportedTimeZone(value) => interpolate(
            &gettext("Unsupported time zone {value}"),
            &[("value", &format!("{value:?}"))],
        ),
        ValidationError::InvalidTime(value) => interpolate(
            &gettext("Expected a time in HH:MM (00:00–23:59), got {value}"),
            &[("value", &format!("{value:?}"))],
        ),
        ValidationError::SameCoreHours | ValidationError::SameStretchHours => {
            let (start, end) = if matches!(error, ValidationError::SameCoreHours) {
                (MemberField::CoreStart, MemberField::CoreEnd)
            } else {
                (MemberField::StretchStart, MemberField::StretchEnd)
            };
            interpolate(
                &gettext("{start} and {end} must differ"),
                &[
                    ("start", &member_field_label(start)),
                    ("end", &member_field_label(end)),
                ],
            )
        }
        ValidationError::TooMany { count, max } => interpolate(
            &gettext("Roster has {count} teammates, exceeding the maximum of {max}"),
            &[("count", &count.to_string()), ("max", &max.to_string())],
        ),
        ValidationError::DuplicateId(id) => {
            interpolate(&gettext("duplicate ID {id}"), &[("id", &format!("{id:?}"))])
        }
        ValidationError::MultipleSelf => gettext("multiple teammates marked as Self"),
        ValidationError::At { field, error } => interpolate(
            &gettext("{field}: {error}"),
            &[
                ("field", &member_field_label(*field)),
                ("error", &validation_error(error)),
            ],
        ),
        ValidationError::Record { index, error } => interpolate(
            &gettext("Roster record {index}: {error}"),
            &[
                ("index", &(*index as u128 + 1).to_string()),
                ("error", &validation_error(error)),
            ],
        ),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ffi::{CStr, c_char, c_int};
    use std::os::unix::fs::DirBuilderExt;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use adw::gio;
    use adw::prelude::*;

    use super::*;
    use crate::state::App;
    use crate::storage::{Data, Loaded};

    #[test]
    fn untranslated_before_initialization() {
        assert_eq!(gettext("Quick view"), "Quick view");
        assert_eq!(
            ngettext("One teammate", "{count} teammates", 1),
            "One teammate"
        );
        assert_eq!(
            ngettext("One teammate", "{count} teammates", 2),
            "{count} teammates"
        );
    }

    #[test]
    fn interpolation_is_single_pass_and_preserves_unknown_placeholders() {
        assert_eq!(
            interpolate(
                "{second} / {first} / {second}",
                &[("first", "{second}"), ("second", "value")]
            ),
            "value / {second} / value"
        );
        assert_eq!(
            interpolate("{{{name}}} / { {name} / {{literal}}", &[("name", "é")]),
            "{é} / { é / {literal}"
        );
        assert_eq!(
            interpolate("{unknown} {unfinished", &[]),
            "{unknown} {unfinished"
        );
        assert_eq!(
            interpolate("plain text", &[("unused", "value")]),
            "plain text"
        );
    }

    pub(crate) fn catalog_from(entries: &[(&str, &str)]) -> Vec<u8> {
        let count = entries.len() as u32;
        let original_table = 28;
        let translated_table = original_table + count * 8;
        let mut offset = translated_table + count * 8;
        let mut originals = Vec::new();
        let mut translations = Vec::new();
        let mut strings = Vec::new();
        for (original, _) in entries {
            originals.extend_from_slice(&(original.len() as u32).to_le_bytes());
            originals.extend_from_slice(&offset.to_le_bytes());
            strings.extend_from_slice(original.as_bytes());
            strings.push(0);
            offset += original.len() as u32 + 1;
        }
        for (_, translated) in entries {
            translations.extend_from_slice(&(translated.len() as u32).to_le_bytes());
            translations.extend_from_slice(&offset.to_le_bytes());
            strings.extend_from_slice(translated.as_bytes());
            strings.push(0);
            offset += translated.len() as u32 + 1;
        }
        let mut bytes = Vec::new();
        for value in [
            0x950412de_u32,
            0,
            count,
            original_table,
            translated_table,
            0,
            0,
        ] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend(originals);
        bytes.extend(translations);
        bytes.extend(strings);
        bytes
    }

    fn catalog() -> Vec<u8> {
        catalog_from(&[
            (
                "",
                "Content-Type: text/plain; charset=UTF-8\nPlural-Forms: nplurals=2; plural=(n != 1);\n",
            ),
            (
                "One teammate\0{count} teammates",
                "One tëammate\0{count} tëammates",
            ),
            ("Quick view", "Qüick view"),
        ])
    }

    #[test]
    fn init_rejects_empty_and_nul_paths_without_initializing() {
        let empty = init(Path::new("")).unwrap_err();
        assert_eq!(empty.kind(), std::io::ErrorKind::InvalidInput);
        let with_nul = init(Path::new("bad\0dir")).unwrap_err();
        assert_eq!(with_nul.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!is_initialized());
        let quick_view = "Quick view";
        assert_eq!(gettext(quick_view), "Quick view");
    }

    fn assert_locale(category: gettextrs::LocaleCategory, expected: &[u8]) {
        unsafe extern "C" {
            fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
        }
        let current = unsafe { setlocale(category as c_int, std::ptr::null()) };
        assert!(!current.is_null());
        assert_eq!(unsafe { CStr::from_ptr(current) }.to_bytes(), expected);
    }

    #[test]
    fn gettextrs_initialization_and_guards() {
        if let Some(mode) = std::env::var_os("EASYTZ_TEST_INIT_MODE") {
            let directory =
                std::path::PathBuf::from(std::env::var_os("EASYTZ_TEST_INIT_LOCALE_DIR").unwrap());
            let quick_view = "Quick view";
            let quick_meeting = "Quick meeting";
            let singular = "One teammate";
            let plural = "{count} teammates";
            assert!(!is_initialized());
            assert_eq!(gettext(quick_view), "Quick view");
            assert_eq!(ngettext(singular, plural, 1), "One teammate");
            assert_eq!(ngettext(singular, plural, 2), "{count} teammates");

            match mode.to_string_lossy().as_ref() {
                "translate" => {
                    init(&directory).unwrap();
                    assert!(is_initialized());
                    assert_eq!(
                        gettextrs::getters::domain_directory(DOMAIN).unwrap(),
                        directory
                    );
                    assert_eq!(
                        gettextrs::getters::textdomain_codeset(DOMAIN)
                            .unwrap()
                            .as_deref(),
                        Some("UTF-8")
                    );
                    assert_eq!(gettext(quick_view), "Qüick view");
                    assert_eq!(gettext(quick_meeting), "Quick meeting");
                    assert_eq!(ngettext(singular, plural, 1), "One tëammate");
                    assert_eq!(ngettext(singular, plural, 2), "{count} tëammates");
                    assert_eq!(ngettext(singular, plural, 0), "{count} tëammates");

                    let empty = "";
                    let nul_message = "Quick\0view";
                    let nul_singular = "One\0teammate";
                    let nul_plural = "{count}\0teammates";
                    assert_eq!(gettext(empty), "");
                    assert_eq!(gettext(nul_message), nul_message);
                    assert_eq!(ngettext(empty, plural, 1), "");
                    assert_eq!(ngettext(singular, empty, 2), "");
                    assert_eq!(ngettext(nul_singular, plural, 1), nul_singular);
                    assert_eq!(ngettext(singular, nul_plural, 2), nul_plural);

                    init(&directory.join("other")).unwrap();
                    assert_eq!(
                        gettextrs::getters::domain_directory(DOMAIN).unwrap(),
                        directory
                    );
                    assert_eq!(gettext(quick_view), "Qüick view");
                }
                "c_locale" | "missing_dir" => {
                    init(&directory).unwrap();
                    assert!(is_initialized());
                    assert_eq!(gettext(quick_view), "Quick view");
                    assert_eq!(ngettext(singular, plural, 1), "One teammate");
                    assert_eq!(ngettext(singular, plural, 2), "{count} teammates");
                }
                "unsupported_locale" => {
                    let error = init(&directory).unwrap_err();
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
                    assert!(!is_initialized());
                    assert_eq!(gettext(quick_view), "Quick view");
                    assert_eq!(ngettext(singular, plural, 2), "{count} teammates");
                    let second = init(&directory).unwrap_err();
                    assert_eq!(second.kind(), std::io::ErrorKind::InvalidInput);
                    assert!(!is_initialized());
                }
                "partial_locale" | "invalid_ctype" | "preserve_ctype" => {
                    use gettextrs::{LocaleCategory, setlocale};

                    let expected_ctype = match mode.to_str().unwrap() {
                        "partial_locale" => b"en_US.UTF-8".to_vec(),
                        "preserve_ctype" => {
                            unsafe { setlocale(LocaleCategory::LcCType, "C.UTF-8") }.unwrap()
                        }
                        _ => {
                            assert_locale(LocaleCategory::LcCType, b"C");
                            b"C".to_vec()
                        }
                    };
                    init(&directory).unwrap();
                    assert!(is_initialized());
                    assert_locale(LocaleCategory::LcCType, &expected_ctype);
                    assert_locale(LocaleCategory::LcMessages, b"en_US.UTF-8");
                    assert_eq!(gettext(quick_view), "Qüick view");
                    assert_eq!(ngettext(singular, plural, 1), "One tëammate");
                    assert_eq!(ngettext(singular, plural, 2), "{count} tëammates");
                }
                other => panic!("unexpected mode: {other}"),
            }
            return;
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "easytz-i18n-init-test-{}-{nonce}",
            std::process::id()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let messages = directory.join("zz/LC_MESSAGES");
        std::fs::create_dir_all(&messages).unwrap();
        std::fs::write(messages.join("easytz.mo"), catalog()).unwrap();

        let cases = [
            ("translate", "en_US.UTF-8", directory.clone()),
            ("c_locale", "C", directory.clone()),
            ("missing_dir", "en_US.UTF-8", directory.join("missing")),
            (
                "unsupported_locale",
                "easytz_invalid_locale.UTF-8",
                directory.clone(),
            ),
            ("partial_locale", "", directory.clone()),
            ("invalid_ctype", "", directory.clone()),
            ("preserve_ctype", "", directory.clone()),
        ];
        let mut outputs = Vec::new();
        for (mode, lc_all, locale_dir) in cases {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "i18n::tests::gettextrs_initialization_and_guards",
                ])
                .env("EASYTZ_TEST_INIT_MODE", mode)
                .env("EASYTZ_TEST_INIT_LOCALE_DIR", locale_dir)
                .env("LANGUAGE", "zz")
                .env("LC_ALL", lc_all)
                .env("LANG", "C")
                .env_remove("LC_CTYPE")
                .env_remove("LC_MESSAGES")
                .env_remove("LC_TIME");
            if lc_all.is_empty() {
                command
                    .env("LC_MESSAGES", "en_US.UTF-8")
                    .env("LC_TIME", "easytz_invalid_locale.UTF-8")
                    .env(
                        "LC_CTYPE",
                        if mode == "partial_locale" {
                            "en_US.UTF-8"
                        } else {
                            "easytz_invalid_locale.UTF-8"
                        },
                    );
            }
            outputs.push((mode, command.output().unwrap()));
        }
        std::fs::remove_dir_all(directory).unwrap();
        for (mode, output) in outputs {
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .contains("test result: ok. 1 passed;"),
                "{mode}:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn catalog_lookup_in_planner() {
        if let Some(directory) = std::env::var_os("EASYTZ_TEST_LOCALE_DIR") {
            init(Path::new(&directory)).unwrap();
            let expected = std::env::var("EASYTZ_TEST_EXPECTED").unwrap();
            let expected_singular = std::env::var("EASYTZ_TEST_EXPECTED_SINGULAR")
                .unwrap_or_else(|_| "One teammate".to_owned());
            let expected_plural = std::env::var("EASYTZ_TEST_EXPECTED_PLURAL")
                .unwrap_or_else(|_| "{count} teammates".to_owned());
            assert_eq!(gettext("Quick view"), expected);
            assert_eq!(gettext("Quick meeting"), "Quick meeting");
            assert_eq!(
                ngettext("One teammate", "{count} teammates", 1),
                expected_singular
            );
            assert_eq!(
                ngettext("One teammate", "{count} teammates", 2),
                expected_plural
            );
            adw::init().unwrap();

            let application = adw::Application::builder()
                .application_id(crate::APP_ID)
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            application.register(gio::Cancellable::NONE).unwrap();
            let mut data = Data::default();
            data.prefs.indicator = false;
            let app = App::with_data(
                application,
                Ok(Loaded {
                    data,
                    warning: None,
                    first_launch: false,
                }),
            )
            .unwrap();
            assert_eq!(
                app.widgets.indicator_banner.button_label().as_deref(),
                Some(expected.as_str())
            );
            fn has_button(widget: &gtk::Widget, label: &str) -> bool {
                if widget
                    .downcast_ref::<gtk::Button>()
                    .is_some_and(|button| button.label().as_deref() == Some(label))
                {
                    return true;
                }
                let mut child = widget.first_child();
                while let Some(widget) = child {
                    if has_button(&widget, label) {
                        return true;
                    }
                    child = widget.next_sibling();
                }
                false
            }
            assert!(has_button(app.widgets.window.upcast_ref(), &expected));
            app.widgets.window.close();
            return;
        }

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("easytz-i18n-test-{}-{nonce}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let messages = directory.join("zz/LC_MESSAGES");
        std::fs::create_dir_all(&messages).unwrap();
        std::fs::write(messages.join("easytz.mo"), catalog()).unwrap();
        let partial_dir = directory.join("partial");
        let partial_messages = partial_dir.join("zz/LC_MESSAGES");
        std::fs::create_dir_all(&partial_messages).unwrap();
        std::fs::write(
            partial_messages.join("easytz.mo"),
            catalog_from(&[
                (
                    "",
                    "Content-Type: text/plain; charset=UTF-8\nPlural-Forms: nplurals=2; plural=(n != 1);\n",
                ),
                ("Quick view", "Qüick view"),
            ]),
        )
        .unwrap();
        let mut outputs = Vec::new();
        for (locale, expected, singular, plural, locale_dir) in [
            (
                "C",
                "Quick view",
                Some("One teammate"),
                Some("{count} teammates"),
                directory.clone(),
            ),
            (
                "en_US.UTF-8",
                "Qüick view",
                Some("One tëammate"),
                Some("{count} tëammates"),
                directory.clone(),
            ),
            ("en_US.UTF-8", "Qüick view", None, None, partial_dir),
            (
                "en_US.UTF-8",
                "Quick view",
                Some("One teammate"),
                Some("{count} teammates"),
                directory.join("missing"),
            ),
        ] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--ignored",
                    "--exact",
                    "i18n::tests::catalog_lookup_in_planner",
                ])
                .env("EASYTZ_TEST_LOCALE_DIR", locale_dir)
                .env("EASYTZ_TEST_EXPECTED", expected)
                .env("LC_ALL", locale)
                .env("LANGUAGE", "zz")
                .env_remove("EASYTZ_TEST_EXPECTED_SINGULAR")
                .env_remove("EASYTZ_TEST_EXPECTED_PLURAL");
            if let Some(singular) = singular {
                command.env("EASYTZ_TEST_EXPECTED_SINGULAR", singular);
            }
            if let Some(plural) = plural {
                command.env("EASYTZ_TEST_EXPECTED_PLURAL", plural);
            }
            let output = command.output().unwrap();
            outputs.push((locale, output));
        }
        std::fs::remove_dir_all(directory).unwrap();
        for (locale, output) in outputs {
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .contains("test result: ok. 1 passed;"),
                "{locale}:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
