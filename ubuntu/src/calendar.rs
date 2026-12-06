use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;
use easytz_engine::{Meeting, Member, validate_email};
use gtk::{gdk, gio, glib};
use jiff::{Timestamp, tz::TimeZone};

use crate::i18n::{gettext, interpolate, ngettext};
use crate::widgets::{horizontal_box, vertical_box, wrapping_label};

const CALENDAR_DRAFT: &str = "https://calendar.google.com/calendar/render?action=TEMPLATE";
const MAX_DRAFT_URL_BYTES: usize = 2000;
const CLIPBOARD_CLEAR_DELAY: Duration = Duration::from_secs(60);
#[cfg(test)]
const GUEST_EMAILS_COPIED: &str = "Guest emails copied. Clipboard will clear in 60 seconds.";
#[cfg(test)]
const GUEST_EMAILS_CLEARED: &str = "Guest emails cleared from clipboard.";
type LaunchResult = Box<dyn FnOnce(bool)>;
type GuestGuard = Rc<dyn Fn() -> Result<(), String>>;

struct PendingClear<C, T> {
    generation: u64,
    token: C,
    timer: Option<T>,
}

struct ClipboardAutoClear<C, T> {
    generation: u64,
    pending: Option<PendingClear<C, T>>,
}

impl<C, T> ClipboardAutoClear<C, T> {
    const fn new() -> Self {
        Self {
            generation: 0,
            pending: None,
        }
    }

    fn schedule(
        &mut self,
        token: C,
        mut cancel: impl FnMut(T),
        start_timer: impl FnOnce(u64) -> T,
    ) -> u64 {
        if let Some(pending) = self.pending.take()
            && let Some(timer) = pending.timer
        {
            cancel(timer);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.pending = Some(PendingClear {
            generation,
            token,
            timer: None,
        });
        let timer = start_timer(generation);
        if let Some(pending) = self.pending.as_mut() {
            if pending.generation == generation {
                pending.timer = Some(timer);
            } else {
                cancel(timer);
            }
        } else {
            cancel(timer);
        }
        generation
    }

    fn take_due(&mut self, generation: u64) -> Option<C> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.generation == generation)
        {
            self.pending.take().map(|pending| pending.token)
        } else {
            None
        }
    }
}

struct ClipboardToken {
    clipboard: glib::WeakRef<gdk::Clipboard>,
    provider: glib::WeakRef<gdk::ContentProvider>,
    status: Weak<DraftStatus>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Info,
    Error,
    GuestEmailsCopied,
}

struct DraftStatus {
    label: gtk::Label,
    kind: Cell<StatusKind>,
}

impl DraftStatus {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            label: wrapping_label(""),
            kind: Cell::new(StatusKind::Info),
        })
    }

    fn set(&self, message: &str, kind: StatusKind) {
        self.kind.set(kind);
        if kind == StatusKind::Error {
            self.label.add_css_class("error");
        } else {
            self.label.remove_css_class("error");
        }
        self.label.set_text(message);
        self.label
            .announce(message, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

thread_local! {
    static GUEST_CLIPBOARD: RefCell<ClipboardAutoClear<ClipboardToken, glib::SourceId>> =
        const { RefCell::new(ClipboardAutoClear::new()) };
}

fn clear_if_unchanged(
    clipboard: &gdk::Clipboard,
    expected: &glib::WeakRef<gdk::ContentProvider>,
) -> bool {
    let Some(expected) = expected.upgrade() else {
        return false;
    };
    if !clipboard.is_local() || clipboard.content().as_ref() != Some(&expected) {
        return false;
    }
    clipboard.set_content(gdk::ContentProvider::NONE).is_ok()
}

fn finish_guest_clipboard_clear(generation: u64) {
    let token = GUEST_CLIPBOARD.with(|slot| slot.borrow_mut().take_due(generation));
    let Some(token) = token else {
        return;
    };
    let Some(clipboard) = token.clipboard.upgrade() else {
        return;
    };
    if clear_if_unchanged(&clipboard, &token.provider)
        && let Some(status) = token.status.upgrade()
        && status.kind.get() == StatusKind::GuestEmailsCopied
    {
        status.set(
            &gettext("Guest emails cleared from clipboard."),
            StatusKind::Info,
        );
    }
}

fn copy_guest_emails_with_delay(emails: &str, status: &Rc<DraftStatus>, delay: Duration) {
    let Some(display) = gdk::Display::default() else {
        status.set(
            &gettext("Could not access the clipboard."),
            StatusKind::Error,
        );
        return;
    };
    let clipboard = display.clipboard();
    let provider = gdk::ContentProvider::for_value(&emails.to_value());
    if clipboard.set_content(Some(&provider)).is_err() {
        status.set(
            &gettext("Could not access the clipboard."),
            StatusKind::Error,
        );
        return;
    }
    let token = ClipboardToken {
        clipboard: clipboard.downgrade(),
        provider: provider.downgrade(),
        status: Rc::downgrade(status),
    };
    GUEST_CLIPBOARD.with(|slot| {
        slot.borrow_mut()
            .schedule(token, glib::SourceId::remove, |generation| {
                glib::timeout_add_local_once(delay, move || {
                    finish_guest_clipboard_clear(generation);
                })
            });
    });
    status.set(
        &gettext("Guest emails copied. Clipboard will clear in 60 seconds."),
        StatusKind::GuestEmailsCopied,
    );
}

fn copy_guest_emails(emails: &str, status: &Rc<DraftStatus>) {
    copy_guest_emails_with_delay(emails, status, CLIPBOARD_CLEAR_DELAY);
}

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
            sections.push(gettext("No guest emails to prefill."));
        } else {
            let guests = self
                .prefills
                .iter()
                .map(|guest| format!("{} · {}", guest.name, guest.email))
                .collect::<Vec<_>>();
            sections.push(interpolate(
                &ngettext(
                    "Guest email available ({count}):\n{guests}",
                    "Guest emails available ({count}):\n{guests}",
                    guests.len() as u32,
                ),
                &[
                    ("count", &guests.len().to_string()),
                    ("guests", &guests.join("\n")),
                ],
            ));
        }
        if !self.missing.is_empty() {
            sections.push(interpolate(
                &ngettext(
                    "Add {count} guest manually: {names}",
                    "Add {count} guests manually: {names}",
                    self.missing.len() as u32,
                ),
                &[
                    ("count", &self.missing.len().to_string()),
                    ("names", &self.missing.join(", ")),
                ],
            ));
        }
        if !self.duplicates.is_empty() {
            sections.push(interpolate(
                &ngettext(
                    "Duplicate address skipped ({count}): {names}",
                    "Duplicate addresses skipped ({count}): {names}",
                    self.duplicates.len() as u32,
                ),
                &[
                    ("count", &self.duplicates.len().to_string()),
                    ("names", &self.duplicates.join(", ")),
                ],
            ));
        }
        sections.join("\n\n")
    }
}

fn format_draft_time_range(start: Timestamp, end: Timestamp, reference: &TimeZone) -> String {
    easytz_engine::zoned_time_range(reference, start, end, "%a %Y-%m-%d")
}

fn draft_url(
    title: &str,
    start: Timestamp,
    end: Timestamp,
    emails: &[String],
) -> Result<String, String> {
    let title = title.trim();
    if title.is_empty() || title.chars().any(char::is_control) {
        return Err(gettext("Enter a meeting title without line breaks."));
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
            gettext("The draft link is too long. Shorten the meeting title and try again.")
        } else {
            gettext(
                "The draft link is too long with these guests. Uncheck guest prefilling and use Copy guest emails to add them manually.",
            )
        });
    }
    Ok(url)
}

pub fn show<'a>(
    parent: &adw::ApplicationWindow,
    meeting: &Meeting,
    reference: &TimeZone,
    reference_name: &str,
    members: impl IntoIterator<Item = &'a Member>,
) -> Option<adw::Dialog> {
    show_on(
        parent,
        parent,
        meeting,
        reference,
        reference_name,
        members,
        || Ok(()),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn show_guarded_on<'a>(
    window: &adw::ApplicationWindow,
    present_on: &impl IsA<gtk::Widget>,
    meeting: &Meeting,
    reference: &TimeZone,
    reference_name: &str,
    members: impl IntoIterator<Item = &'a Member>,
    launch_guard: impl Fn() -> Result<(), String> + 'static,
    guest_guard: impl Fn() -> Result<(), String> + 'static,
) -> Option<adw::Dialog> {
    show_on(
        window,
        present_on,
        meeting,
        reference,
        reference_name,
        members,
        launch_guard,
        Some(Rc::new(guest_guard)),
    )
}

#[allow(clippy::too_many_arguments)]
fn show_on<'a>(
    window: &adw::ApplicationWindow,
    present_on: &impl IsA<gtk::Widget>,
    meeting: &Meeting,
    reference: &TimeZone,
    reference_name: &str,
    members: impl IntoIterator<Item = &'a Member>,
    launch_guard: impl Fn() -> Result<(), String> + 'static,
    guest_guard: Option<GuestGuard>,
) -> Option<adw::Dialog> {
    let guests = Guests::from_members(members);
    if guests.prefills.is_empty() && guests.missing.is_empty() {
        return None;
    }
    let parent_weak = window.downgrade();
    let dialog = draft_dialog(
        meeting.start,
        meeting.end,
        reference,
        reference_name,
        guests,
        launch_guard,
        guest_guard,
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
    );
    dialog.present(Some(present_on));
    Some(dialog)
}

#[allow(clippy::too_many_arguments)]
fn draft_dialog(
    start: Timestamp,
    end: Timestamp,
    reference: &TimeZone,
    reference_name: &str,
    guests: Guests<'_>,
    launch_guard: impl Fn() -> Result<(), String> + 'static,
    guest_guard: Option<GuestGuard>,
    launch: impl Fn(&str, LaunchResult) + 'static,
) -> adw::Dialog {
    let title = adw::EntryRow::builder()
        .use_markup(false)
        .title(gettext("Meeting title"))
        .text(gettext("Team sync"))
        .build();
    let time_row = adw::ActionRow::new();
    time_row.set_use_markup(false);
    time_row.set_title(&format_draft_time_range(start, end, reference));
    time_row.set_subtitle(&interpolate(
        &gettext("Reference: {zone}"),
        &[("zone", &reference_name.replace('_', " "))],
    ));
    let event = adw::PreferencesGroup::builder()
        .title(glib::markup_escape_text(&gettext("Event details")))
        .build();
    event.add(&title);
    event.add(&time_row);

    let attendees = wrapping_label(&guests.preview());
    attendees.set_selectable(guest_guard.is_none());
    let include = gtk::CheckButton::with_label(&gettext("Prefill guest emails in link"));
    let copy = gtk::Button::with_label(&gettext("Copy guest emails"));
    copy.set_halign(gtk::Align::End);
    let have_guests = !guests.prefills.is_empty();
    let guest_controls = horizontal_box(12);
    guest_controls.set_valign(gtk::Align::Center);
    include.set_hexpand(true);
    guest_controls.append(&include);
    guest_controls.append(&copy);
    guest_controls.set_visible(have_guests);

    let instructions = wrapping_label(&gettext(
        "Google handles sign-in. Review and save the event in Google Calendar, or keep this dialog open to reopen the draft or copy guest emails.",
    ));
    instructions.add_css_class("dim-label");

    let body = vertical_box(12);
    body.set_margin_top(14);
    body.set_margin_bottom(14);
    body.set_margin_start(16);
    body.set_margin_end(16);
    body.append(&event);
    body.append(&attendees);
    body.append(&guest_controls);
    body.append(&instructions);

    let privacy = wrapping_label(&gettext(
        "Opening the draft shares the title and exact times with Google. If guest prefilling is checked, email addresses are also in the link and may be stored in browser history. EasyTZ does not send invitations.",
    ));
    privacy.add_css_class("caption");
    let privacy_box = vertical_box(4);
    privacy_box.add_css_class("privacy-footer");
    privacy_box.append(&privacy);
    let status = DraftStatus::new();

    let header = adw::HeaderBar::new();
    let close = gtk::Button::with_label(&gettext("Close"));
    header.pack_start(&close);
    let open = gtk::Button::with_label(&gettext("Open Google Calendar"));
    open.add_css_class("suggested-action");
    open.set_halign(gtk::Align::End);
    let action_row = horizontal_box(8);
    action_row.set_valign(gtk::Align::Center);
    status.label.set_hexpand(true);
    action_row.append(&status.label);
    action_row.append(&open);
    let footer = vertical_box(8);
    footer.set_margin_top(8);
    footer.set_margin_bottom(12);
    footer.set_margin_start(16);
    footer.set_margin_end(16);
    footer.append(&privacy_box);
    footer.append(&action_row);

    let scroll = gtk::ScrolledWindow::builder()
        .child(&body)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scroll));
    toolbar.add_bottom_bar(&footer);
    let dialog = adw::Dialog::builder()
        .title(gettext("Schedule meeting"))
        .content_width(560)
        .content_height(560)
        .width_request(320)
        .height_request(360)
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
        let guest_guard = guest_guard.clone();
        move |_| {
            if let Err(error) = guest_guard.as_deref().map_or(Ok(()), |guard| guard()) {
                status.set(&error, StatusKind::Error);
                return;
            }
            copy_guest_emails(&emails, &status);
        }
    });
    open.connect_clicked(move |button| {
        if !button.is_sensitive() {
            return;
        }
        if let Err(error) = guest_guard.as_deref().map_or(Ok(()), |guard| guard()) {
            status.set(&error, StatusKind::Error);
            return;
        }
        if let Err(error) = launch_guard() {
            status.set(&error, StatusKind::Error);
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
                status.set(&error, StatusKind::Error);
                return;
            }
        };
        status.set(&gettext("Opening the browser…"), StatusKind::Info);
        button.set_sensitive(false);
        let status = status.clone();
        let button = button.downgrade();
        launch(
            &url,
            Box::new(move |opened| {
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                    if opened {
                        status.set(
                            &gettext(
                                "Draft link sent to the browser. No event has been saved by EasyTZ.",
                            ),
                            StatusKind::Info,
                        );
                    } else {
                        status.set(
                            &gettext(
                                "Could not open the browser. Check your default browser and try again.",
                            ),
                            StatusKind::Error,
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
    use easytz_engine::{Hours, Totals};

    const REOPEN: &str = "Participants changed. Reopen the draft from Quick Meeting.";

    fn member(name: &str, email: Option<&str>) -> Member {
        Member {
            id: name.to_owned(),
            name: name.to_owned(),
            squad: "Demo".to_owned(),
            city: String::new(),
            tz: "UTC".to_owned(),
            email: email.map(str::to_owned),
            is_self: false,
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
    fn manual_guest_preview_agrees_with_count() {
        for (missing, expected) in [
            (&["Cam"][..], "Add 1 guest manually: Cam"),
            (&["Cam", "Dev"][..], "Add 2 guests manually: Cam, Dev"),
        ] {
            let guests = Guests {
                missing: missing.to_vec(),
                ..Guests::default()
            };
            assert!(guests.preview().contains(expected));
        }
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
                "<b>Zone</b> & unclosed <",
                Guests::from_members(&[
                    member("Ada", Some("ada@example.org")),
                    member("Cam", None),
                ]),
                || Ok(()),
                None,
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
        assert!(!title.uses_markup());
        let time_row = find(&root, &|row: &adw::ActionRow| {
            row.subtitle()
                .is_some_and(|text| text.contains("<b>Zone</b>"))
        })
        .unwrap();
        assert!(!time_row.uses_markup());
        assert_eq!(
            time_row.subtitle().as_deref(),
            Some("Reference: <b>Zone</b> & unclosed <")
        );
        assert!(
            find(&root, &|label: &gtk::Label| {
                label.text() == "Reference: <b>Zone</b> & unclosed <"
            })
            .is_some()
        );
        assert!(
            find(&root, &|label: &gtk::Label| label
                .text()
                .contains("Add 1 guest manually: Cam"))
            .unwrap()
            .is_selectable()
        );
        assert!(
            find(&root, &|row: &adw::ActionRow| row.title().contains(
                "Sun 2026-11-01 01:30 (UTC-04:00) – 01:30 (UTC-05:00)"
            ))
            .is_some()
        );
        assert!(
            find(&root, &|label: &gtk::Label| label
                .text()
                .contains("browser history"))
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

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn draft_actions_check_participants_but_only_launch_checks_expiry() {
        use std::cell::{Cell, RefCell};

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

        const EXPIRED: &str = "This time has passed. Choose a new time before opening the draft.";
        const COPIED: &str = GUEST_EMAILS_COPIED;

        adw::init().unwrap();
        let start = stamp("2026-11-01T05:30:00Z");
        let end = stamp("2026-11-01T06:30:00Z");
        let clock = Rc::new(Cell::new(stamp("2026-11-01T05:00:00Z")));
        let expiry_checks = Rc::new(Cell::new(0_u32));
        let urls = Rc::new(RefCell::new(Vec::new()));
        let self_member = Member {
            is_self: true,
            ..member("Self", Some("self@example.org"))
        };
        let members = vec![self_member, member("Ada", Some("ada@example.org"))];
        let current = Rc::new(RefCell::new(members.clone()));
        let guest_guard: GuestGuard = {
            let current = Rc::downgrade(&current);
            let snapshot = members.clone();
            Rc::new(move || {
                current
                    .upgrade()
                    .filter(|current| current.borrow().iter().eq(snapshot.iter()))
                    .map(|_| ())
                    .ok_or_else(|| REOPEN.to_owned())
            })
        };
        let launch_guard = {
            let clock = clock.clone();
            let expiry_checks = expiry_checks.clone();
            move || {
                expiry_checks.set(expiry_checks.get() + 1);
                if clock.get() < start {
                    Ok(())
                } else {
                    Err(EXPIRED.to_owned())
                }
            }
        };
        let launch = {
            let urls = urls.clone();
            move |url: &str, done: LaunchResult| {
                urls.borrow_mut().push(url.to_owned());
                done(true);
            }
        };
        let dialog = draft_dialog(
            start,
            end,
            &easytz_engine::zone("America/New_York").unwrap(),
            "America/New_York",
            Guests::from_members(&members),
            launch_guard,
            Some(guest_guard),
            launch,
        );
        let window = adw::Window::new();
        window.set_default_size(360, 600);
        window.present();
        dialog.present(Some(&window));
        let root = dialog.child().unwrap();
        let open = find(&root, &|button: &gtk::Button| {
            button.label().as_deref() == Some("Open Google Calendar")
        })
        .unwrap();
        let copy = find(&root, &|button: &gtk::Button| {
            button.label().as_deref() == Some("Copy guest emails")
        })
        .unwrap();
        let include = find(&root, &|_: &gtk::CheckButton| true).unwrap();
        let attendees = find(&root, &|label: &gtk::Label| {
            label.text().contains("self@example.org")
        })
        .unwrap();
        assert!(!attendees.is_selectable());
        let clipboard = gdk::Display::default().unwrap().clipboard();
        let clipboard_text = || {
            glib::MainContext::default()
                .block_on(clipboard.read_text_future())
                .unwrap()
                .unwrap()
        };

        include.set_active(true);
        open.emit_clicked();
        assert_eq!(expiry_checks.get(), 1);
        assert_eq!(urls.borrow().len(), 1);
        assert!(urls.borrow()[0].ends_with("&add=self%40example.org%2Cada%40example.org"));
        assert!(open.is_sensitive());
        copy.emit_clicked();
        let status = find(&root, &|label: &gtk::Label| label.text() == COPIED).unwrap();
        let assert_status = |message: &str, error: bool| {
            assert_eq!(status.text(), message);
            assert_eq!(status.has_css_class("error"), error);
        };
        assert_status(COPIED, false);
        assert_eq!(clipboard_text(), "self@example.org, ada@example.org");
        assert_eq!(expiry_checks.get(), 1);

        let assert_stale = || {
            clipboard.set_text("keep existing text");
            copy.emit_clicked();
            assert_status(REOPEN, true);
            assert_eq!(clipboard_text(), "keep existing text");
            for prefill in [false, true] {
                include.set_active(prefill);
                open.emit_clicked();
                assert_status(REOPEN, true);
                assert!(open.is_sensitive());
            }
            assert_eq!(urls.borrow().len(), 1);
        };
        current.borrow_mut().remove(0);
        assert_stale();
        *current.borrow_mut() = members.clone();
        current.borrow_mut().remove(1);
        assert_stale();
        *current.borrow_mut() = members.clone();
        current.borrow_mut().push(member("Cam", None));
        assert_stale();
        assert_eq!(expiry_checks.get(), 1);

        *current.borrow_mut() = members;
        clock.set(stamp("2026-11-01T05:31:00Z"));
        open.emit_clicked();
        assert_status(EXPIRED, true);
        assert!(open.is_sensitive());
        assert_eq!(expiry_checks.get(), 2);
        assert_eq!(urls.borrow().len(), 1);
        copy.emit_clicked();
        assert_status(COPIED, false);
        assert_eq!(clipboard_text(), "self@example.org, ada@example.org");
        assert_eq!(expiry_checks.get(), 2);

        drop(current);
        assert_stale();
        assert_eq!(expiry_checks.get(), 2);
        dialog.close();
        window.close();
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn guarded_entry_point_checks_guests_before_expiry() {
        use std::{cell::Cell, rc::Rc};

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
        let application = adw::Application::new(
            Some("io.github.samkamer.EasyTZ.CalendarTest"),
            gio::ApplicationFlags::NON_UNIQUE,
        );
        application.register(gio::Cancellable::NONE).unwrap();
        let parent = adw::ApplicationWindow::new(&application);
        parent.present();
        let guests_changed = Rc::new(Cell::new(false));
        let guest_guard = {
            let guests_changed = guests_changed.clone();
            move || {
                if guests_changed.get() {
                    Err(REOPEN.to_owned())
                } else {
                    Ok(())
                }
            }
        };
        let guard_calls = Rc::new(Cell::new(0_u32));
        let guard = {
            let guard_calls = guard_calls.clone();
            move || {
                guard_calls.set(guard_calls.get() + 1);
                Err("This time has passed.".to_owned())
            }
        };
        let dialog = show_guarded_on(
            &parent,
            &parent,
            &Meeting {
                start: stamp("2026-11-01T05:30:00Z"),
                end: stamp("2026-11-01T06:30:00Z"),
                local_range: String::new(),
                totals: Totals::default(),
                squads: Vec::new(),
            },
            &easytz_engine::zone("America/New_York").unwrap(),
            "America/New_York",
            &[member("Ada", Some("ada@example.org"))],
            guard,
            guest_guard,
        )
        .unwrap();
        let root = dialog.child().unwrap();
        let open = find(&root, &|button: &gtk::Button| {
            button.label().as_deref() == Some("Open Google Calendar")
        })
        .unwrap();
        open.emit_clicked();
        assert_eq!(guard_calls.get(), 1);
        assert!(
            find(&root, &|label: &gtk::Label| label.text()
                == "This time has passed.")
            .is_some()
        );
        assert!(open.is_sensitive());
        guests_changed.set(true);
        open.emit_clicked();
        assert_eq!(guard_calls.get(), 1);
        assert!(find(&root, &|label: &gtk::Label| label.text() == REOPEN).is_some());
        dialog.close();
        parent.close();
    }

    #[test]
    fn clipboard_auto_clear_cancels_previous_timer_and_ignores_stale_generation() {
        let mut tracker = ClipboardAutoClear::new();
        let mut cancelled = Vec::new();
        let first = tracker.schedule("ada@example.org", |id| cancelled.push(id), |_| 10_u32);
        let second = tracker.schedule("eli@example.org", |id| cancelled.push(id), |_| 20_u32);
        assert_ne!(first, second);
        assert_eq!(cancelled, [10]);
        assert_eq!(tracker.take_due(first), None);
        assert_eq!(tracker.take_due(second), Some("eli@example.org"));
        assert_eq!(tracker.take_due(second), None);
    }

    #[test]
    #[ignore = "requires a graphical GTK session"]
    fn guest_clipboard_auto_clears_and_preserves_changed_clipboard() {
        use std::time::Instant;

        fn pump_until(timeout: Duration, predicate: impl Fn() -> bool) -> bool {
            let context = glib::MainContext::default();
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                while context.iteration(false) {}
                if predicate() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            while context.iteration(false) {}
            predicate()
        }

        adw::init().unwrap();
        let display = gdk::Display::default().unwrap();
        let clipboard = display.clipboard();
        let status = DraftStatus::new();

        copy_guest_emails_with_delay(
            "ada@example.org, eli@example.org",
            &status,
            Duration::from_millis(60),
        );
        assert_eq!(status.label.text(), GUEST_EMAILS_COPIED);
        assert!(clipboard.is_local());
        assert!(clipboard.content().is_some());
        assert!(pump_until(Duration::from_secs(1), || {
            clipboard.content().is_none()
        }));
        assert_eq!(status.label.text(), GUEST_EMAILS_CLEARED);
        display.sync();
        let _ = pump_until(Duration::from_millis(20), || false);

        copy_guest_emails_with_delay("ada@example.org", &status, Duration::from_millis(60));
        status.set(GUEST_EMAILS_COPIED, StatusKind::Error);
        assert!(pump_until(Duration::from_secs(1), || {
            clipboard.content().is_none()
        }));
        assert_eq!(status.label.text(), GUEST_EMAILS_COPIED);
        assert!(status.label.has_css_class("error"));
        display.sync();
        let _ = pump_until(Duration::from_millis(20), || false);

        copy_guest_emails_with_delay("ada@example.org", &status, Duration::from_millis(80));
        display.sync();
        let _ = pump_until(Duration::from_millis(20), || false);
        clipboard.set_text("user notes");
        let _ = pump_until(Duration::from_millis(140), || false);
        assert!(clipboard.is_local());
        let content = clipboard.content().expect("changed clipboard preserved");
        assert_eq!(
            content
                .value(String::static_type())
                .ok()
                .and_then(|value| value.get::<String>().ok())
                .as_deref(),
            Some("user notes")
        );
        assert_eq!(status.label.text(), GUEST_EMAILS_COPIED);
        let _ = clipboard.set_content(gdk::ContentProvider::NONE);
    }
}
