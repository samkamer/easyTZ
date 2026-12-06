use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use jiff::Timestamp;
use ksni::blocking::TrayMethods;
use ksni::menu::{StandardItem, SubMenu};
use ksni::{MenuItem, Tray};

use crate::APP_ID;
use crate::i18n::gettext;

const ICON: &str = "preferences-system-time-symbolic";

#[derive(Default)]
pub struct Snapshot {
    pub heading: String,
    pub historical: bool,
    pub meetings: Vec<Window>,
    pub teammates: Vec<String>,
}

pub struct Window {
    pub start: Timestamp,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Select(Timestamp),
    Quit,
}

type Event = (Action, Option<String>);

pub struct QuickView {
    updates: Sender<Option<Snapshot>>,
    events: Receiver<Event>,
    online: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl QuickView {
    pub fn start() -> Result<Self, String> {
        let (sender, events) = mpsc::channel();
        let online = Arc::new(AtomicBool::new(true));
        let closed = Arc::new(AtomicBool::new(false));
        let handle = Indicator {
            snapshot: Snapshot::default(),
            sender,
            online: online.clone(),
        }
        .spawn()
        .map_err(|error| error.to_string())?;
        let (updates, rx) = mpsc::channel::<Option<Snapshot>>();
        let closed_worker = closed.clone();
        thread::spawn(move || {
            while let Ok(Some(mut latest)) = rx.recv() {
                while let Ok(next) = rx.try_recv() {
                    match next {
                        Some(snapshot) => latest = snapshot,
                        None => {
                            let _ = handle.shutdown();
                            closed_worker.store(true, Ordering::Release);
                            return;
                        }
                    }
                }
                if handle.update(|tray| tray.snapshot = latest).is_none() {
                    closed_worker.store(true, Ordering::Release);
                    return;
                }
            }
            let _ = handle.shutdown();
            closed_worker.store(true, Ordering::Release);
        });
        Ok(Self {
            updates,
            events,
            online,
            closed,
        })
    }

    pub fn publish(&self, snapshot: Snapshot) {
        if self.updates.send(Some(snapshot)).is_err() {
            self.closed.store(true, Ordering::Release);
        }
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn is_available(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && self.online.load(Ordering::Acquire)
    }
}

impl Drop for QuickView {
    fn drop(&mut self) {
        let _ = self.updates.send(None);
    }
}

struct Indicator {
    snapshot: Snapshot,
    sender: Sender<Event>,
    online: Arc<AtomicBool>,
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
        gettext("EasyTZ Quick View")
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

    fn watcher_online(&self) {
        self.online.store(true, Ordering::Release);
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        self.online.store(false, Ordering::Release);
        true
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snapshot = &self.snapshot;
        let mut current = vec![note(gettext("Current local time (not meeting duration)"))];
        if snapshot.teammates.is_empty() {
            current.push(note(gettext("No teammates in roster")));
        } else {
            current.extend(snapshot.teammates.iter().map(note));
        }
        let windows = if snapshot.meetings.is_empty() {
            vec![note(gettext("No ranked windows"))]
        } else {
            snapshot
                .meetings
                .iter()
                .map(|window| button(&window.title, Action::Select(window.start)))
                .collect()
        };
        vec![
            button(gettext("Open EasyTZ"), Action::Open),
            MenuItem::Separator,
            note(if snapshot.heading.is_empty() {
                gettext("EasyTZ Quick View")
            } else {
                snapshot.heading.clone()
            }),
            submenu(&gettext("Teammates’ time"), current),
            submenu(
                &if snapshot.historical {
                    gettext("Historical meeting windows")
                } else {
                    gettext("Ranked meeting windows")
                },
                windows,
            ),
            MenuItem::Separator,
            button(gettext("Quit EasyTZ"), Action::Quit),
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
            online: Arc::new(AtomicBool::new(true)),
            snapshot: Snapshot {
                heading: "2026-11-01 · America/New_York · 60 min".to_owned(),
                historical: true,
                teammates: vec!["Member_A · 09:00 Sun · Working".to_owned()],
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
        let current_menu = children(&menu, "Teammates’ time");
        assert!(!menu_item(current_menu, "Current local time (not meeting duration)").enabled);
        assert!(!menu_item(current_menu, "Member__A · 09:00 Sun · Working").enabled);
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
            online: Arc::new(AtomicBool::new(true)),
            snapshot: Snapshot::default(),
        }
        .menu();
        assert!(!menu_item(children(&menu, "Teammates’ time"), "No teammates in roster").enabled);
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

    #[test]
    fn watcher_offline_and_online_update_availability_flag() {
        let (sender, _events) = mpsc::channel();
        let online = Arc::new(AtomicBool::new(true));
        let tray = Indicator {
            sender,
            online: online.clone(),
            snapshot: Snapshot::default(),
        };
        assert!(online.load(Ordering::Acquire));
        assert!(tray.watcher_offline(ksni::OfflineReason::No));
        assert!(!online.load(Ordering::Acquire));
        tray.watcher_online();
        assert!(online.load(Ordering::Acquire));
    }
}
