# EasyTZ

EasyTZ is an offline, local-first meeting planner for distributed teams. It ranks 30, 60, and 90 minute windows by working-hour fit across squads and named teammates rather than showing only city clocks.

## Ubuntu desktop app

### Install

Download the `.deb` package from [GitHub Releases](https://github.com/samkamer/easyTZ/releases) and install it:

```bash
sudo apt install ./easytz_1.1.0_amd64.deb
```

Launch **EasyTZ** from the application grid or run `easytz` from a terminal.

### Uninstall

```bash
sudo apt remove easytz
```

Local roster data and preferences live in `~/.local/share/io.github.samkamer.EasyTZ/data.json` and are left intact on uninstall.

### Security & privacy notes

- **Local data at rest:** EasyTZ stores your roster (names, time zones, working hours, and optional calendar email addresses) in plaintext JSON protected by private directory and file permissions (`0700` / `0600`). It relies on operating-system full-disk encryption (FDE) or home-directory encryption to protect data at rest.
- **Clipboard persistence:** Choosing **Copy guest emails** in the Schedule meeting dialog copies teammate email addresses to your desktop clipboard and automatically clears the clipboard after 60 seconds if unchanged; desktop clipboard managers may still retain copied entries in their history.
- **Google Calendar handoff:** Guest email prefilling in the draft URL is opt-in (off by default); opting in adds addresses to the opened URL, which may appear in browser history.

### Ubuntu support notes

- **Ubuntu 26.04 (amd64):** Tested on GNOME Wayland.
- **Ubuntu 24.04 (amd64):** Version 0.1.1 installed in an isolated Noble container and launched under Xvfb with Ubuntu's GTK 4.14.5 and libadwaita 1.5.0. Full 24.04 GNOME/Wayland verification and Snap packaging are targeted for v1.5.
- **Status-bar quick view:** Uses `StatusNotifierItem`. On Ubuntu GNOME, top-bar icons require `gnome-shell-ubuntu-extensions` (included on standard Ubuntu desktop) or an AppIndicator extension. If unavailable, the in-app **Quick view** button provides the same view.

### Build from source

Requires Rust (`>= 1.85`) and development headers for GTK 4 and libadwaita (`libgtk-4-dev`, `libadwaita-1-dev`):

```bash
cargo test --workspace
./ubuntu/build-deb.sh
```

## Project layout

- `engine/` — Shared Rust scheduling engine (`easytz-engine`), IANA rules via bundled `jiff-tzdb`, and RC02-compatible JSON import/export.
- `ubuntu/` — Native GTK4 / libadwaita desktop app and Debian packaging script. Its `src/state.rs` owns shared planner state, `app.rs` owns lifecycle and GTK wiring, `actions.rs` handles commands and dialogs, `views.rs` renders the planner, and `widgets.rs` provides shared UI builders.
- `easytz_native_apps_specification.md` — Product and technical specification for Ubuntu and planned mobile apps.
- `easytz_easy_timezone_sync_for_global_teams vRC02.html` — Original single-file web version.
