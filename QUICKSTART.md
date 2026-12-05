# EasyTZ Quickstart Guide

Get started planning fair global meetings offline on Ubuntu (24.04+).

---

## 1. Install & Launch

Install the `.deb` package:

```bash
sudo apt install ./easytz_1.1.1_amd64.deb
```

Launch **EasyTZ** from the Ubuntu application grid or run `easytz` in a terminal.

On first launch, EasyTZ uses your system time zone as the default reference zone and prompts you to load a fictional 10-person Marvel demo roster (or start with an empty roster). All roster data and preferences stay offline on your machine at:

```text
~/.local/share/io.github.samkamer.EasyTZ/data.json
```

> **Storage & privacy:** `data.json` is saved with private permissions (`0700` / `0600`) in plaintext JSON and relies on your system's full-disk encryption (FDE) or home-directory encryption for protection at rest.
>
> **Roster limits:** EasyTZ supports up to 500 teammates. IDs are limited to 64 characters, names and cities to 120, and squads to 80. Imports and exports are limited to 10 MiB. Back up your data before upgrading; older data exceeding these limits cannot be loaded until corrected.

---

## 2. Set Up Your Roster

1. Click **Open Roster** (or **Manage roster** / press `Ctrl+R`).
2. Add teammates with **`+`** (**Add teammate**), or click **Import** to load an existing EasyTZ or RC02 JSON roster:
   - Enter **Full name**, **Squad**, optional **City or label** (leave blank to display `Not shared`), and searchable **IANA time zone**.
   - Optionally toggle **This is me (Self)** on your own record so Quick Meeting includes you automatically.
   - Optionally add a **Calendar email** for Google Calendar draft prefilling (stored privately and never shown in participant lists).
   - Confirm **Working** and **Stretch** hours in 24-hour `HH:MM` local time.
3. Click **Save changes** (or **Add teammate**).

---

## 3. Plan a Team Meeting

1. **Choose who attends:** On startup, only your **Self** teammate is selected (or everyone if no Self is set). Use the squad checkboxes in the main window (or **Select all**, **Clear**, **Invert**, or **Manage roster**) to change the selection. In **By Time Zone**, time zones with selected teammates float to the top; in **Flat List**, enable **Selected first** to float selected teammates first while preserving the active sort.
2. **Set meeting parameters:**
   - **Target meeting date:** Use `<` / `>` or click the date button (e.g., `Sun 29 Nov 2026`) to pick today or a future date from the calendar.
   - **Reference time zone:** Search and pick the zone you want to plan in.
   - **Meeting duration:** Choose **30**, **60**, or **90 minutes**.
3. **Pick a window:**
   - Check **Current vs Top 5 Windows** to compare your current selection against the highest-scoring times (expand any window to see selected participants, local times, and tier badges grouped by time zone), click/drag directly on the **24-hour availability heatmap**, or use **Start time**, `Alt+Left` / `Alt+Right`, and **Now** (`Ctrl+T`).
   - Green = **Working**, amber = **Stretch**, red/slate = **Off-Hours** (including any overlap with a teammate's local Saturday or Sunday).
4. **Inspect teammates’ time & impact:** Review **Teammates’ time** for a quick name-by-name local clock and weekday check across your roster, and expand any squad or time zone under **Impact** to verify each person's local range and tier badge (**Working** / **Stretch** / **Off-Hours** / **Weekend**).
5. **Share or schedule:**
   - Click **Copy summary** (`Ctrl+Shift+C`) to copy a formatted breakdown to your clipboard.
   - Click **Schedule meeting** to preview the event title, exact reference-zone time, and optional guest emails before opening a draft in Google Calendar. Note that **Copy guest emails** automatically clears the clipboard after 60 seconds if unchanged, though desktop clipboard managers may retain copied entries in their history.

---

## 4. Plan an Ad-Hoc Quick Meeting (`Ctrl+M`)

Use **Quick meeting** when you need an immediate or next-24-hour meeting with temporary guests without changing your saved roster:

1. Press `Ctrl+M` or click **Quick meeting** in the main window.
   - If you marked a teammate as **Self**, they are added automatically. Uncheck **Include me in this meeting** to plan for others without changing your saved roster.
2. Add temporary people on the left (**Name**, optional **Email**, **Time zone**) and click **Add person**, or click **Add from roster…** to copy teammates with their saved hours.
3. Adjust **Meeting date**, **Reference time zone**, and **Duration** in the 2×2 control grid.
4. Browse the **4-hour availability** strip using the `<` / `>` pan buttons, arrow keys (`Left`/`Right`/`Home`/`End` + `Enter`/`Space`), or the **Start time** dropdown.
5. Click **Open in Calendar…** to review and open the Google Calendar draft.

Nothing in Quick Meeting is saved to disk; closing an unmodified dialog exits immediately, and closing after making edits asks **Keep editing** vs **Discard**.

---

## 5. Preferences & Status-Bar Quick View

- **Preferences (`Ctrl+,`):** Set default Reference zone, Duration, Default Working/Stretch hours (with an option to apply to all existing teammates), Roster grouping/sort, Theme (**Slate**, **System**, **Light**, **Dark**), and Status-bar indicator / background mode.
- **Quick View (`Ctrl+Shift+Q`):** Opens a compact view of selected participants' **Teammates’ time** at the chosen start and Top 5 windows. The top-bar status icon (when enabled) also shows **Teammates’ time** for your full roster at the current time with their working-hour status.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+M` | Open Quick Meeting |
| `Ctrl+R` | Open Manage Roster |
| `Ctrl+T` | Jump to current half-hour slot |
| `Ctrl+Shift+C` | Copy selected meeting summary |
| `Ctrl+Shift+Q` | Open Quick View |
| `Ctrl+,` | Open Preferences |
| `Alt+Left` / `Alt+Right` | Step Start time backward / forward |
| `Ctrl+Q` | Quit EasyTZ |
