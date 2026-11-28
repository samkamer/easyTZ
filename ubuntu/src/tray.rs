use std::sync::mpsc::{self, Receiver, Sender};

use jiff::Timestamp;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{StandardItem, SubMenu};
use ksni::{MenuItem, Tray};

use crate::APP_ID;

const ICON: &str = "preferences-system-time-symbolic";

#[derive(Default)]
pub struct Snapshot {
    pub heading: String,
    pub historical: bool,
    pub meetings: Vec<Window>,
    pub squads: Vec<Squad>,
}

pub struct Window {
    pub start: Timestamp,
    pub title: String,
}

pub struct Squad {
    pub name: String,
    pub working: usize,
    pub stretch: usize,
    pub off_hours: usize,
    pub members: Vec<String>,
}

impl Squad {
    pub fn label(&self) -> String {
        format!(
            "{} · Working {} · Stretch {} · Off-Hours {}",
            self.name, self.working, self.stretch, self.off_hours
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Select(Timestamp),
    Quit,
}

type Event = (Action, Option<String>);

pub struct QuickView {
    handle: Handle<Indicator>,
    events: Receiver<Event>,
}

impl QuickView {
    pub fn start() -> Result<Self, String> {
        let (sender, events) = mpsc::channel();
        let handle = Indicator {
            snapshot: Snapshot::default(),
            sender,
        }
        .spawn()
        .map_err(|error| error.to_string())?;
        Ok(Self { handle, events })
    }

    pub fn publish(&self, snapshot: Snapshot) {
        self.handle.update(|tray| tray.snapshot = snapshot);
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn is_available(&self) -> bool {
        !self.handle.is_closed()
    }
}

impl Drop for QuickView {
    fn drop(&mut self) {
        let _ = self.handle.shutdown();
    }
}

struct Indicator {
    snapshot: Snapshot,
    sender: Sender<Event>,
}

impl Indicator {
    fn send(&self, action: Action) {
        let _ = self
            .sender
            .send((action, ksni::current_xdg_activation_token()));
    }
}

impl Tray for Indicator {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        APP_ID.to_owned()
    }

    fn title(&self) -> String {
        "EasyTZ Quick View".to_owned()
    }

    fn icon_name(&self) -> String {
        ICON.to_owned()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            icon_name: self.icon_name(),
            title: self.title(),
            ..Default::default()
        }
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snapshot = &self.snapshot;
        let mut current = vec![note("Current-time statuses (not meeting duration)")];
        if snapshot.squads.is_empty() {
            current.push(note("No selected teammates"));
        } else {
            current.extend(
                snapshot
                    .squads
                    .iter()
                    .map(|squad| submenu(&squad.label(), squad.members.iter().map(note).collect())),
            );
        }
        let windows = if snapshot.meetings.is_empty() {
            vec![note("No ranked windows")]
        } else {
            snapshot
                .meetings
                .iter()
                .map(|window| button(&window.title, Action::Select(window.start)))
                .collect()
        };
        vec![
            button("Open EasyTZ", Action::Open),
            MenuItem::Separator,
            note(if snapshot.heading.is_empty() {
                "EasyTZ Quick View"
            } else {
                &snapshot.heading
            }),
            submenu("Current squad times", current),
            submenu(
                if snapshot.historical {
                    "Historical meeting windows"
                } else {
                    "Ranked meeting windows"
                },
                windows,
            ),
            MenuItem::Separator,
            button("Quit EasyTZ", Action::Quit),
        ]
    }
}

fn button(label: impl AsRef<str>, action: Action) -> MenuItem<Indicator> {
    StandardItem {
        label: label.as_ref().replace('_', "__"),
        activate: Box::new(move |tray: &mut Indicator| tray.send(action)),
        ..Default::default()
    }
    .into()
}

fn note(label: impl AsRef<str>) -> MenuItem<Indicator> {
    StandardItem {
        label: label.as_ref().replace('_', "__"),
        enabled: false,
        ..Default::default()
    }
    .into()
}

fn submenu(label: &str, submenu: Vec<MenuItem<Indicator>>) -> MenuItem<Indicator> {
    SubMenu {
        label: label.replace('_', "__"),
        submenu,
        ..Default::default()
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu_item<'a>(menu: &'a [MenuItem<Indicator>], label: &str) -> &'a StandardItem<Indicator> {
        menu.iter()
            .find_map(|item| match item {
                MenuItem::Standard(item) if item.label == label => Some(item),
                _ => None,
            })
            .unwrap()
    }

    fn children<'a>(menu: &'a [MenuItem<Indicator>], label: &str) -> &'a [MenuItem<Indicator>] {
        menu.iter()
            .find_map(|item| match item {
                MenuItem::SubMenu(item) if item.label == label => Some(item.submenu.as_slice()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn menu_shows_current_and_historical_details_and_dispatches_actions() {
        let (sender, events) = mpsc::channel();
        let start = "2026-11-01T06:30:00Z".parse().unwrap();
        let direct_start = "2026-11-01T07:00:00Z".parse().unwrap();
        let mut tray = Indicator {
            sender,
            snapshot: Snapshot {
                heading: "2026-11-01 · America/New_York · 60 min".to_owned(),
                historical: true,
                squads: vec![Squad {
                    name: "Squad_A".to_owned(),
                    working: 1,
                    stretch: 2,
                    off_hours: 3,
                    members: vec!["Member_A · 09:00 · Working".to_owned()],
                }],
                meetings: vec![
                    Window {
                        start,
                        title: "01:30 −05:00 · 100%".to_owned(),
                    },
                    Window {
                        start: direct_start,
                        title: "02:00 −05:00 · 75%".to_owned(),
                    },
                ],
            },
        };
        let menu = tray.menu();
        assert!(!menu_item(&menu, "2026-11-01 · America/New__York · 60 min").enabled);
        let current_menu = children(&menu, "Current squad times");
        assert!(!menu_item(current_menu, "Current-time statuses (not meeting duration)").enabled);
        let current = children(
            current_menu,
            "Squad__A · Working 1 · Stretch 2 · Off-Hours 3",
        );
        assert!(!menu_item(current, "Member__A · 09:00 · Working").enabled);
        let meetings_menu = children(&menu, "Historical meeting windows");
        assert!(
            meetings_menu
                .iter()
                .all(|item| matches!(item, MenuItem::Standard(_)))
        );
        for (item, action) in [
            (menu_item(&menu, "Open EasyTZ"), Action::Open),
            (
                menu_item(meetings_menu, "01:30 −05:00 · 100%"),
                Action::Select(start),
            ),
            (
                menu_item(meetings_menu, "02:00 −05:00 · 75%"),
                Action::Select(direct_start),
            ),
            (menu_item(&menu, "Quit EasyTZ"), Action::Quit),
        ] {
            assert!(item.enabled);
            (item.activate)(&mut tray);
            assert_eq!(events.try_recv().unwrap().0, action);
        }
    }

    #[test]
    fn empty_menu_keeps_open_and_quit_available() {
        let (sender, _events) = mpsc::channel();
        let menu = Indicator {
            sender,
            snapshot: Snapshot::default(),
        }
        .menu();
        assert!(
            !menu_item(
                children(&menu, "Current squad times"),
                "No selected teammates"
            )
            .enabled
        );
        assert!(
            !menu_item(
                children(&menu, "Ranked meeting windows"),
                "No ranked windows"
            )
            .enabled
        );
        assert!(menu_item(&menu, "Open EasyTZ").enabled);
        assert!(menu_item(&menu, "Quit EasyTZ").enabled);
    }
}
