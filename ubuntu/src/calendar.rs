use std::collections::HashSet;

use adw::prelude::*;
use easytz_engine::{Meeting, Member, validate_email};
use gtk::{gdk, gio, glib};
use jiff::{Timestamp, tz::TimeZone};

use crate::{horizontal_box, vertical_box, wrapping_label};

const CALENDAR_DRAFT: &str = "https://calendar.google.com/calendar/render?action=TEMPLATE";
const MAX_DRAFT_URL_BYTES: usize = 2000;
type LaunchResult = Box<dyn FnOnce(bool)>;

struct Guest<'a> {
    name: &'a str,
    email: &'a str,
}

#[derive(Default)]
struct Guests<'a> {
    prefills: Vec<Guest<'a>>,
    missing: Vec<&'a str>,
    duplicates: Vec<&'a str>,
}

impl<'a> Guests<'a> {
    fn from_members(members: impl IntoIterator<Item = &'a Member>) -> Self {
        let mut guests = Self::default();
        let mut seen = HashSet::new();
        for member in members {
            match member
                .email
                .as_deref()
                .filter(|email| validate_email(email).is_ok())
            {
                Some(email) if seen.insert(email.to_ascii_lowercase()) => {
                    guests.prefills.push(Guest {
                        name: &member.name,
                        email,
                    });
                }
                Some(_) => guests.duplicates.push(&member.name),
                None => guests.missing.push(&member.name),
            }
        }
        guests
    }

    fn addresses(&self) -> Vec<String> {
        self.prefills
            .iter()
            .map(|guest| guest.email.to_owned())
            .collect()
    }

    fn preview(&self) -> String {
        let mut sections = Vec::new();
        if self.prefills.is_empty() {
            sections.push("No guest emails to prefill.".to_owned());
        } else {
            let guests = self
                .prefills
                .iter()
                .map(|guest| format!("{} · {}", guest.name, guest.email))
                .collect::<Vec<_>>();
            sections.push(format!(
                "Guest emails available ({}):\n{}",
                guests.len(),
                guests.join("\n")
            ));
        }
        if !self.missing.is_empty() {
            sections.push(format!(
                "Add manually (no valid email):\n{}",
                self.missing.join("\n")
            ));
        }
        if !self.duplicates.is_empty() {
            sections.push(format!(
                "Duplicate addresses skipped for:\n{}",
                self.duplicates.join("\n")
            ));
        }
        sections.join("\n\n")
    }
}

fn draft_url(
    title: &str,
    start: Timestamp,
    end: Timestamp,
    emails: &[String],
) -> Result<String, &'static str> {
    let title = title.trim();
    if title.is_empty() || title.chars().any(char::is_control) {
        return Err("Enter a meeting title without line breaks.");
    }
    let dates = format!(
        "{}/{}",
        start.strftime("%Y%m%dT%H%M%SZ"),
        end.strftime("%Y%m%dT%H%M%SZ")
    );
    let encode = |value| glib::Uri::escape_string(value, None, false);
    let mut url = format!(
        "{CALENDAR_DRAFT}&text={}&dates={}",
        encode(title),
        encode(&dates)
    );
    if !emails.is_empty() {
        url.push_str("&add=");
        url.push_str(&encode(&emails.join(",")));
    }
    if url.len() > MAX_DRAFT_URL_BYTES {
        return Err(if emails.is_empty() {
            "The draft link is too long. Shorten the meeting title and try again."
        } else {
            "The draft link is too long with these guests. Uncheck guest prefilling and use Copy guest emails to add them manually."
        });
    }
    Ok(url)
}

fn set_status(label: &gtk::Label, message: &str, error: bool) {
    if error {
        label.add_css_class("error");
    } else {
        label.remove_css_class("error");
    }
    label.set_text(message);
    label.announce(message, gtk::AccessibleAnnouncementPriority::Medium);
}

pub fn show<'a>(
    parent: &adw::ApplicationWindow,
    meeting: &Meeting,
    reference: &TimeZone,
    reference_name: &str,
    members: impl IntoIterator<Item = &'a Member>,
) {
    let guests = Guests::from_members(members);
    if guests.prefills.is_empty() && guests.missing.is_empty() {
        return;
    }
    let parent_weak = parent.downgrade();
    draft_dialog(
        meeting.start,
        meeting.end,
        reference,
        reference_name,
        guests,
        move |url, done| {
            let Some(parent) = parent_weak.upgrade() else {
                done(false);
                return;
            };
            gtk::UriLauncher::new(url).launch(
                Some(&parent),
                gio::Cancellable::NONE,
                move |result| {
                    done(result.is_ok());
                },
            );
        },
    )
    .present(Some(parent));
}

fn draft_dialog(
    start: Timestamp,
    end: Timestamp,
    reference: &TimeZone,
    reference_name: &str,
    guests: Guests<'_>,
    launch: impl Fn(&str, LaunchResult) + 'static,
) -> adw::Dialog {
    let title = adw::EntryRow::builder()
        .title("Meeting title")
        .text("Team sync")
        .build();
    let event = adw::PreferencesGroup::builder()
        .title("Event details")
        .build();
    event.add(&title);

    let time = |instant: Timestamp| {
        instant
            .to_zoned(reference.clone())
            .strftime("%a %Y-%m-%d %H:%M:%S %:z")
            .to_string()
    };
    let times = wrapping_label(&format!(
        "Reference: {reference_name}\nStart: {}\nEnd: {}",
        time(start),
        time(end)
    ));
    times.set_selectable(true);

    let attendees = wrapping_label(&guests.preview());
    attendees.set_selectable(true);
    let include = gtk::CheckButton::with_label("Prefill guest emails in Google Calendar");
    let copy = gtk::Button::with_label("Copy guest emails");
    copy.set_halign(gtk::Align::Start);
    let have_guests = !guests.prefills.is_empty();
    include.set_visible(have_guests);
    copy.set_visible(have_guests);

    let instructions = wrapping_label(
        "Google handles sign-in. Review the time and guests and save the event in Google Calendar. If sign-in clears the draft or guests are missing, sign in and use this dialog to reopen the draft or copy guest emails.",
    );
    let privacy = wrapping_label(
        "Opening the draft shares the title and exact times with Google. If guest prefilling is checked, email addresses are also in the link and may be stored in browser history. EasyTZ doesn’t send invitations.",
    );
    let status = wrapping_label("");

    let body = vertical_box(12);
    body.set_margin_top(16);
    body.set_margin_bottom(16);
    body.set_margin_start(16);
    body.set_margin_end(16);
    body.append(&event);
    body.append(&times);
    body.append(&attendees);
    body.append(&include);
    body.append(&copy);
    body.append(&privacy);
    body.append(&instructions);
    body.append(&status);

    let header = adw::HeaderBar::new();
    let close = gtk::Button::with_label("Close");
    header.pack_start(&close);
    let open = gtk::Button::with_label("Open Google Calendar");
    open.add_css_class("suggested-action");
    open.set_halign(gtk::Align::End);
    let actions = horizontal_box(8);
    actions.set_halign(gtk::Align::End);
    actions.set_margin_top(8);
    actions.set_margin_bottom(8);
    actions.set_margin_end(16);
    actions.append(&open);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&body)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scroll));
    toolbar.add_bottom_bar(&actions);
    let dialog = adw::Dialog::builder()
        .title("Schedule meeting")
        .content_width(560)
        .content_height(530)
        .child(&toolbar)
        .build();

    let dialog_weak = dialog.downgrade();
    close.connect_clicked(move |_| {
        if let Some(dialog) = dialog_weak.upgrade() {
            dialog.close();
        }
    });

    let emails = guests.addresses();
    copy.connect_clicked({
        let emails = emails.join(", ");
        let status = status.clone();
        move |_| {
            if let Some(display) = gdk::Display::default() {
                display.clipboard().set_text(&emails);
                set_status(&status, "Guest emails copied.", false);
            } else {
                set_status(&status, "Could not access the clipboard.", true);
            }
        }
    });
    open.connect_clicked(move |button| {
        if !button.is_sensitive() {
            return;
        }
        let emails = if include.is_active() {
            emails.as_slice()
        } else {
            &[]
        };
        let url = match draft_url(&title.text(), start, end, emails) {
            Ok(url) => url,
            Err(error) => {
                set_status(&status, error, true);
                return;
            }
        };
        set_status(&status, "Opening the browser…", false);
        button.set_sensitive(false);
        let status = status.clone();
        let button = button.downgrade();
        launch(
            &url,
            Box::new(move |opened| {
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                    if opened {
                        set_status(
                            &status,
                            "Draft link sent to the browser. No event has been saved by EasyTZ.",
                            false,
                        );
                    } else {
                        set_status(
                            &status,
                            "Could not open the browser. Check your default browser and try again.",
                            true,
                        );
                    }
                }
            }),
        );
    });
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;
    use easytz_engine::Hours;

    fn member(name: &str, email: Option<&str>) -> Member {
        Member {
            id: name.to_owned(),
            name: name.to_owned(),
            squad: "Demo".to_owned(),
            city: String::new(),
            tz: "UTC".to_owned(),
            email: email.map(str::to_owned),
            hours: Hours::default(),
        }
    }

    fn stamp(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    #[test]
    fn guests_are_validated_and_deduplicated() {
        let members = [
            member("Ada", Some("Ada+Team@example.org")),
            member("Ben", Some("ada+team@EXAMPLE.ORG")),
            member("Cam", None),
            member("Dev", Some("not an email")),
            member("Eli", Some("eli@example.org")),
        ];
        let guests = Guests::from_members(&members);
        assert_eq!(
            guests.addresses(),
            ["Ada+Team@example.org", "eli@example.org"]
        );
        assert_eq!(guests.missing, ["Cam", "Dev"]);
        assert_eq!(guests.duplicates, ["Ben"]);
    }

    #[test]
    fn url_encodes_title_and_guests_and_preserves_exact_instants() {
        let new_york = easytz_engine::zone("America/New_York").unwrap();
        let first = stamp("2026-11-01T05:30:00Z");
        let second = stamp("2026-11-01T06:30:00Z");
        assert_eq!(new_york.to_datetime(first), new_york.to_datetime(second));
        let url = draft_url(
            "R&D + 日本語? &add=not-a-guest",
            first,
            second,
            &["ada+team@example.org".into(), "eli@example.org".into()],
        )
        .unwrap();
        assert_eq!(
            url,
            concat!(
                "https://calendar.google.com/calendar/render?action=TEMPLATE",
                "&text=R%26D%20%2B%20%E6%97%A5%E6%9C%AC%E8%AA%9E%3F%20%26add%3Dnot-a-guest",
                "&dates=20261101T053000Z%2F20261101T063000Z",
                "&add=ada%2Bteam%40example.org%2Celi%40example.org",
            )
        );
        let midnight = draft_url(
            "Team sync",
            stamp("2026-12-31T23:45:00Z"),
            stamp("2027-01-01T00:15:00Z"),
            &[],
        )
        .unwrap();
        assert!(midnight.ends_with("&dates=20261231T234500Z%2F20270101T001500Z"));
        assert!(!midnight.contains("&add="));
    }

    #[test]
    fn invalid_or_overlong_drafts_do_not_produce_links() {
        let start = stamp("2026-12-31T23:45:00Z");
        let end = stamp("2027-01-01T00:15:00Z");
        assert!(draft_url("   ", start, end, &[]).is_err());
        assert!(draft_url("Sync\nOther", start, end, &[]).is_err());
        assert!(draft_url(&"日".repeat(300), start, end, &[]).is_err());
        let emails = vec!["guest@example.org".to_owned(); 100];
        assert!(
            draft_url("Team sync", start, end, &emails)
                .unwrap_err()
                .contains("Copy guest emails")
        );
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn calendar_dialog_requires_confirmation_and_opt_in() {
        use std::{cell::RefCell, rc::Rc};

        fn find<T: IsA<gtk::Widget>>(
            root: &gtk::Widget,
            matches: &impl Fn(&T) -> bool,
        ) -> Option<T> {
            if let Some(widget) = root.downcast_ref::<T>().filter(|widget| matches(*widget)) {
                return Some(widget.clone());
            }
            let mut child = root.first_child();
            while let Some(widget) = child {
                if let Some(found) = find(&widget, matches) {
                    return Some(found);
                }
                child = widget.next_sibling();
            }
            None
        }

        adw::init().unwrap();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let make_dialog = || {
            let requests = requests.clone();
            draft_dialog(
                stamp("2026-11-01T05:30:00Z"),
                stamp("2026-11-01T06:30:00Z"),
                &easytz_engine::zone("America/New_York").unwrap(),
                "America/New_York",
                Guests::from_members(&[
                    member("Ada", Some("ada@example.org")),
                    member("Cam", None),
                ]),
                move |url, done| {
                    requests.borrow_mut().push(url.to_owned());
                    done(true);
                },
            )
        };
        let window = adw::Window::new();
        window.set_default_size(360, 600);
        window.present();
        let canceled = make_dialog();
        canceled.present(Some(&window));
        let close = find(
            canceled.child().unwrap().as_ref(),
            &|button: &gtk::Button| button.label().as_deref() == Some("Close"),
        )
        .unwrap();
        close.emit_clicked();
        assert!(requests.borrow().is_empty());

        let dialog = make_dialog();
        dialog.present(Some(&window));
        let root = dialog.child().unwrap();
        let open = find(&root, &|button: &gtk::Button| {
            button.label().as_deref() == Some("Open Google Calendar")
        })
        .unwrap();
        let include = find(&root, &|_: &gtk::CheckButton| true).unwrap();
        assert!(!include.is_active());
        let title = find(&root, &|_: &adw::EntryRow| true).unwrap();
        assert!(
            find(&root, &|label: &gtk::Label| label
                .text()
                .contains("Add manually (no valid email):\nCam"))
            .is_some()
        );
        assert!(
            find(&root, &|label: &gtk::Label| label.text().contains(
                "Start: Sun 2026-11-01 01:30:00 -04:00\nEnd: Sun 2026-11-01 01:30:00 -05:00"
            ))
            .is_some()
        );
        title.set_text("");
        open.emit_clicked();
        assert!(requests.borrow().is_empty());
        title.set_text("Team sync");
        open.emit_clicked();
        assert!(!requests.borrow()[0].contains("&add="));
        include.set_active(true);
        open.emit_clicked();
        assert!(requests.borrow()[1].ends_with("&add=ada%40example.org"));
        assert!(open.is_sensitive());
        dialog.close();
        window.close();
    }
}
