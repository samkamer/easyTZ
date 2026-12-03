# EasyTZ Feature List

EasyTZ is an offline, local-first meeting planner for distributed teams. It evaluates meeting intervals across time zones, daylight saving transitions, local working windows, and local weekends, ranking windows by squad-wise and per-person fairness.

---

## 1. Scheduling & Time-Zone Engine (`easytz-engine`)

- **Bundled offline IANA database:** Uses `jiff-tzdb` for deterministic DST, half-hour/quarter-hour offsets (such as `Asia/Kolkata` and `Asia/Kathmandu`), and historical rules independent of host `tzdata`.
- **Canonical zone normalization:** Accepts legacy `Asia/Calcutta` in saved data and imports and normalizes it to `Asia/Kolkata`.
- **Full-interval boundary evaluation:** Classifies every `[start, end)` meeting interval across its entire elapsed duration (`30`, `60`, or `90` minutes), catching mid-meeting crossings into Stretch, Off-Hours, local midnight, or local weekends.
- **Working / Stretch / Off-Hours classification:**
  - **Working (`1.0` pt):** Entire meeting falls within configured Working hours on a local weekday (supports overnight ranges).
  - **Stretch (`0.5` pt):** Falls outside Working but wholly within Working or Stretch hours on a local weekday.
  - **Off-Hours (`0.0` pt):** Any nonzero part falls outside Working/Stretch or overlaps local Saturday or Sunday (with an explicit weekend indicator).
- **DST gap & fold handling:** Excludes nonexistent spring-forward gap times and surfaces both distinct UTC-offset occurrences during fall-back folds.
- **Deterministic fairness ranking:** Scores attendees with equal weight (rounded nearest whole percent, half-point rounds up) and ranks Top 5 windows by score, Working count, lowest Off-Hours count, and earliest start instant.
- **Relative reference offsets:** Labels local times with explicit `Offset` values relative to the reference time zone (including transition ranges like `+10:45 → +09:45`).

---

## 2. Main Planner (Ubuntu Desktop)

- **Responsive GTK4 / libadwaita UI:** Adapts smoothly across desktop widths and narrow windows (`360 px` minimum), with Slate (dark-blue), system Dark/Light, and High-Contrast themes.
- **24-hour interactive availability heatmap:** Visualizes all half-hour slots for the target date with stacked Working/Stretch/Off-Hours bars, DST gap hatching, `NOW` marker, click/drag selection, keyboard navigation (`Left`, `Right`, `Home`, `End`), and tooltips.
- **Meeting controls:**
  - **Target meeting date:** Previous/next day arrows and calendar popover restricted to today and future dates, displaying `Weekday DD Mon YYYY` (for example, `Sun 29 Nov 2026`).
  - **Reference time zone:** Searchable IANA time-zone picker.
  - **Meeting duration:** `30`, `60`, or `90` minutes.
  - **Start time:** Dropdown with previous/next stepping (`Alt+Left` / `Alt+Right`) and **Now** button (`Ctrl+T`).
- **Squad-wise & named impact breakdown:**
  - **Current vs Top 5 Windows:** Shows a dedicated **Selected** tile above the 5 ranked recommendations (highlighting the matching ranked row as **Current selection** without auto-expanding both when in Top 5, and clearly labeling empty, elapsed, historical, or DST-gap selections); expanding any window shows selected participants grouped by IANA time zone with their local date, time range, and tier pills.
  - **Teammates’ time:** Local start time (`HH:MM`) and weekday badge for every teammate in your roster, sorted by offset then name, with zone and relative offset in hover tooltips.
  - **Selected meeting summary:** Reference start/end, calendar date, reference UTC offset (including DST transitions), UTC instant, overall score, and tier counts.
  - **Impact by squad / zone / flat list:** Defaults to **By Squad**; selected squads and selected time zones float to the top; **Flat List** includes an opt-in **Selected first** toggle; expandable rows list each attendee's full name, local range, tier pill, and local weekend badge.
  - **Copy summary (`Ctrl+Shift+C`):** Copies a structured plain-text summary (including squad scores, attendee local times, and weekend indicators) with clipboard status feedback.

---

## 3. Quick Meeting (Next 24 Hours, `Ctrl+M`)

- **Session-only ad-hoc planner:** Separate dialog (`640 px` compact width, responsive stacking on narrow screens) for immediate or next-24-hour meetings without altering the saved roster or main planner selection.
- **Auto-added Self teammate:** Automatically copies a valid **Self** teammate from the roster into the session with their configured hours, zone, and optional email (or shows an empty-state prompt that focuses Name when no Self exists). **Include me in this meeting** can exclude or reinclude Self for this session without changing the saved roster.
- **4-hour availability heatmap viewport:** Shows an 8-slot rolling window over `[now, now + 24h)` with clamped Prev/Next pan buttons, direct slot click, keyboard navigation (`Left`/`Right`/`Home`/`End`/`Enter`/`Space`), midnight/day transition labels, and DST fold UTC offsets.
- **Coherent date & start controls:** 2×2 control grid (**Meeting date**, **Reference time zone**, **Duration**, **Start time**) that filters eligible dates within the next 24 hours and handles midnight rollover cleanly.
- **Side-by-side participant builder:**
  - **Add a person:** Session-only guest entry (Name required, optional validated Email, searchable Time zone; fixed Working `09:00–17:00` / Stretch `07:00–19:00`) plus **Add from roster…** (searchable multi-select with duplicate guarding).
  - **Participants list:** Bounded scroll list that never exposes saved or copied email addresses.
- **Live expiry & discard guard:** Recomputes eligibility every 30 seconds and before calendar handoff; clears expired selections explicitly without silent substitution; prompts **Keep editing** / **Discard** only when the user has modified the session.

---

## 4. Roster Management & Self Marker (`Ctrl+R`)

- **Teammate CRUD:** Add, edit, and delete teammates with validation on IANA time zones, `HH:MM` working/stretch windows, and optional calendar email.
- **Missing city fallback:** Displays `Not shared` when `city` is empty, `"_"`, or `"None"` without mutating stored data.
- **This is me (Self) marker:** Single-Self constraint per roster; toggling Self on another teammate moves the marker cleanly and notifies the user.
- **Cohort selection & filtering:** Select/deselect individually, by squad/visible search results (**Select squad** / **Select visible**), or via **Select all**, **Clear**, and **Invert**; filter by search query or selected-only without changing the scored cohort.
- **Bulk default hours:** Update global default Working/Stretch hours in Preferences (`Ctrl+,`) and optionally apply them to all existing teammates with explicit confirmation.
- **Opt-in demo roster:** Prompts on first launch (and remains available from an empty roster) to load a fictional 10-person Marvel demo roster across 6+ time zones without shipping real team data.

---

## 5. Google Calendar Draft Handoff

- **No OAuth or background network access:** Previews an editable meeting title (default `Team sync`), exact reference-zone start/end with UTC offsets, and guest status before opening a Google Calendar draft URL in the default browser.
- **Privacy-first guest handling:** Email prefilling is opt-in (off by default) with a browser-history notice; saved roster emails are never shown in the main roster editor or Quick Meeting participant list.
- **Validation & fallback:** Deduplicates valid addresses, flags missing/invalid addresses, enforces URL length limits with a **Copy guest emails** fallback, and revalidates slot eligibility immediately before launching the browser.

---

## 6. Data Portability, Privacy & Status-Bar Quick View

- **Private local storage:** Saves state atomically to `~/.local/share/io.github.samkamer.EasyTZ/data.json` with restrictive file (`0600`) and directory (`0700`) permissions.
- **RC02-compatible JSON import & export:**
  - Supports both raw arrays and `{ roster, exportedAt, defaultHours, version }` objects.
  - Rejects malformed JSON, duplicate IDs, invalid times/zones, malformed emails, non-boolean `self`, or multiple `self: true` records before touching saved data.
  - Import preview offers **Merge** or **Replace**, flags Self conflicts and explicit clears, and keeps default-hours restoration opt-in.
  - Exports omit saved emails by default unless explicitly opted in (with an unencrypted-file warning).
- **Status-bar quick view (`Ctrl+Shift+Q`):** Optional `StatusNotifierItem` tray indicator listing **Teammates’ time** (all roster teammates' current local time, weekday, and status without offset) and ranked windows, plus a compact in-app Quick View window showing selected participants' times at the selected start and ranked windows, with an optional background-mode toggle in Preferences.
