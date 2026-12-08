# EasyTZ — Ubuntu and Mobile Apps Specification

**Status:** Ubuntu desktop `.deb` baseline (`v1.1.1`); Snap and Android/iOS planned

**Related documents:** `easytz_product_functional_ui_design_specification.md` and `easytz_easy_timezone_sync_for_global_teams vRC02.html` (with UI parity updates from `vRC04`–`vRC05`)

## 1. Purpose

EasyTZ helps an organizer find a meeting time for squads and people across time zones. Its distinguishing feature is not just converting time or coloring a timeline: it ranks meeting windows and makes their impact on **each squad** clear, with names, local meeting times, and explicit Working, Stretch, or Off-Hours classifications for the people within each squad.

The new apps should retain RC02's useful workflows while correcting its time-boundary and data-import limitations. This document is the proposed specification for the new applications; the existing specification remains the reference for the web build.

## 2. Product Scope

### 2.1 Scope and delivery priorities

- An installable native Ubuntu desktop app is the first priority. Android and iOS apps are both required, with mobile delivery following the Ubuntu app.
- A shared scheduling model and identical results across supported platforms when using the same time-zone data.
- Offline roster management, participant selection, meeting-window analysis, and sharing. Manual JSON transfer is sufficient initially.
- RC02-compatible roster import and export, including legacy IANA time-zone aliases supported by the app's time-zone database; see the compatibility limitations in section 7.
- Squad-wise impact as the primary analysis, with named attendee details and weekend effects within each squad.
- An Ubuntu status-bar quick view for checking squads and meeting options without opening the full window, subject to desktop integration support.
- **Ubuntu Quick Meeting:** An ad-hoc dialog for scheduling a meeting starting in the next 24 hours with temporary guests, optional roster copies, and optional automatic inclusion of the teammate marked **Self** in the saved roster. Mobile parity will follow after Ubuntu validation.
- **No account or calendar permissions** required for the core workflow.

### 2.2 Deferred from the proposed first release

- Automatic calendar availability, free/busy, out-of-office, holidays, and meeting creation.
- Automatic synchronization between devices; manual JSON transfer is sufficient initially.
- Organization-wide shared rosters, authentication, administrative controls, and a hosted backend.
- Historical fairness tracking, rotation policies, and automatic adjustment of working hours.

A score represents working-hour suitability, **not** actual availability or a guarantee that attendees can join.

## 3. Users and Primary Workflow

The primary user is a meeting organizer coordinating a distributed team. The app should make this sequence straightforward:

1. Import or create a roster and define each person's local working hours.
2. Select participating squads and, where needed, adjust individual participants.
3. Choose a meeting date, reference time zone, and duration.
4. Compare ranked windows by **squad-wise impact**, then inspect the named people within each squad.
5. Inspect an alternative on the timeline, then copy or share the proposal.

Searching, grouping, and hiding roster rows must not silently change the participants being scored.

## 4. Roster and Preferences

### 4.1 Teammate record

Each teammate has a stable unique ID, display name, squad, optional city/label, IANA time-zone identifier, local Working and Stretch start/end times, optional calendar email, and an optional Self marker (`self`). At most one teammate in a roster may be marked Self. The hours are recurring daily windows, not calendar bookings. UI labels and examples must not imply that Off-Hours means the person is asleep.

The app must support adding, editing, deleting, searching, and grouping teammates by time zone or squad, and a flat list. A deletion requires confirmation or an undo path. Global default hours apply to new people; applying them to existing people requires an explicit confirmation showing its scope. Marking a teammate as Self must allow moving Self to another teammate (replacing the previous marker clearly) or clearing it cleanly, and must preserve existing Self constraints across edits and imports.

### 4.2 Participants

- At the start of a new session, only the teammate marked `Self` is selected (falling back to all teammates when no `Self` is set). Selection can be changed individually, by squad, or using select all, clear, and invert actions.
- Scores, participant-impact details, summaries, and calendar drafts always use only the selected participants (no whole-team scoring mode).
- Search, grouping, sorting, and a show-selected-only filter affect visibility only. Group-selection actions must state whether they affect the full group or only visible search results.
- With no scored participants, show an unscored state rather than a misleading `0%` score and do not recommend windows.

### 4.3 Local state

Roster changes and durable preferences survive restarts, including an intentionally empty roster. Suggested durable preferences are theme, reference zone, duration, default hours, roster view, and sorting. Existing state migration and backup behavior are unchanged. Continue accepting the legacy `penalize_weekend` field in stored preferences for compatibility, but ignore its value and do not expose it as a setting. Start each new session with only `Self` selected (or all attendees when no `Self` is set) and without a stale search, display filter, date, or slot.

On launch, propose the earliest valid half-hour start at or after the current instant in the reference time zone, advancing the reference date if necessary. Compare actual instants, not only wall-clock labels: during a repeated hour, a later occurrence can have an earlier displayed time. When exactly on a boundary, that boundary is eligible; seconds after it are not. A separate current-time action selects the most recent valid start at or before the current instant, including the appropriate occurrence during a fold and the preceding valid start if the nominal boundary is nonexistent. It may select a start on the previous reference date.

## 5. Scheduling Model

### 5.1 Inputs and time zones

- Inputs: reference calendar date and IANA time zone; a nominal start on the `00:00` through `23:30` half-hour grid; duration of 30, 60, or 90 elapsed minutes; and a scored participant set.
- The selected date belongs to the reference zone. Each teammate's local date, time, offset, weekday, and working hours are calculated from the same actual instant.
- Time-zone identifiers are validated against the actual time-zone implementation, independently of a searchable picker. Accept `Asia/Calcutta` on import/load and normalize it to canonical `Asia/Kolkata`; preserve other accepted imported identifiers without silently substituting UTC. Unsupported identifiers must be reported for correction.
- **Time-zone data:** The apps must work offline using IANA time-zone rules. The Ubuntu MVP bundles `jiff-tzdb` (updated via engine releases, see section 8); the update mechanism for mobile remains an open decision. Differing data versions must be considered when comparing results across devices.

### 5.2 DST and calendar boundaries

A meeting is the half-open interval `[start instant, end instant)`, where the end is the start plus the chosen elapsed duration. A meeting can end on a different local date or after an offset change.

For a reference-zone wall-clock start:

- If the local time does not exist because clocks move forward, show that nominal start as unavailable; do not silently map it to another time or rank it.
- If the local time occurs twice because clocks move back, offer both actual starts, labeled with their UTC offsets. Treat them as distinct candidates in ranking and sharing.
- Otherwise, offer the one corresponding instant.

A normal day has 48 nominal starts; a transition can yield fewer or more actual candidates. Timeline, ranked windows, selected summary, and shared output must agree on the actual start and end. Show dates and offsets where needed to disambiguate a rollover or offset change, including an end offset when it differs from the start offset.

### 5.3 Individual impact

For each scored person, classify the **entire meeting interval** in that person's local time:

- **Working:** every part of the meeting falls within Working hours.
- **Stretch:** at least some part falls outside Working, but every part falls within Working or Stretch.
- **Off-Hours:** any part falls outside both Working and Stretch, or any nonzero part occurs on a local Saturday or Sunday, regardless of configured hours.

Working takes precedence where the ranges overlap. Ranges include their start and exclude their end; ranges crossing midnight are supported. Equal start and end are invalid input, not an implicit 24-hour window. Evaluate boundaries throughout the interval rather than sampling only half-hour starts. This includes non-half-hour work boundaries, local midnight, and time-zone transitions.

Any weekend overlap makes the entire meeting Off-Hours for that attendee. A meeting ending exactly at local midnight does not include the following day. Show a separate weekend indicator to explain the Off-Hours classification.

### 5.4 Fairness score and ranking

Each attendee contributes 1 point for Working, 0.5 for Stretch, or 0 for Off-Hours. Each scored person has equal weight, regardless of squad size; squads are not weighted equally as groups. An attendee whose meeting overlaps their local weekend counts as Off-Hours and contributes 0. The displayed score is the attendee average multiplied by 100 and rounded to the nearest whole percent; a half percentage point rounds up.

As in RC02, rank eligible actual starts by:

1. Rounded fairness percentage, descending.
2. Number of attendees in Working, descending.
3. Number of attendees in Off-Hours, ascending.
4. Actual start instant, earliest first, for deterministic ordering.

Display up to five ranked windows; overlapping alternatives are allowed. On the current reference date, upcoming recommendations exclude actual starts before the current instant, including a current half-hour that has already begun. Past dates remain inspectable, but results must be labeled historical rather than presented as upcoming recommendations. A date with no eligible starts should show an explanatory empty state.

### 5.5 Squad-wise impact

Squad impact is the primary breakdown for a selected or ranked meeting window. For each squad represented in the scored cohort, show its name, scored attendee count, Working/Stretch/Off-Hours counts, number affected by a local weekend, and squad fairness percentage. Calculate the squad percentage using the same per-person contributions and rounding rule as the overall score, but divide by the number of scored people in that squad. Only scored people contribute; searching or hiding a member does not change the result. A squad with no scored people has no score and must not appear as `0%`.

Allow each squad to be expanded to reveal all its scored attendees by name, local time, explicit tier, and weekend impact. Show squad impact alongside the overall result so an acceptable team average cannot hide a heavily affected squad. As in RC02, the overall score weights each attendee equally; it is not an average of the squad percentages, and no additional squad-level penalty changes the ranking. Full-interval evaluation and DST corrections can still produce different results from RC02 at those boundaries.

### 5.6 Consistency

The timeline, ranked windows, selected meeting summary, squad breakdown, named impact list, and exported summary must derive from the same candidate, duration, settings, and scored participants. Changing a setting recomputes all dependent views. Show the UTC instant for the selected start, along with the reference-zone date, time, and offset.

Whenever an offset is displayed as a signed difference from the selected reference time zone, prefix the label with `Offset `, including zero differences and offset ranges. Interactive displays explain the label with the tooltip “Time difference from the selected reference time zone.” This applies consistently to current-time statuses, ranked and selected meeting views, roster rows, quick views, and copied or shared summaries; absolute UTC offsets remain explicitly labeled as UTC offsets.

## 6. User Experience

### 6.1 Common requirements

- Each ranked window shows reference start/end, overall score, Working/Stretch/Off-Hours counts, and a clear weekend indicator when applicable. Its squad-wise breakdown must be directly accessible without changing the selected window.
- The primary impact view groups scored people by squad and shows each squad's score and tier counts. Identify the most affected squads using their unrounded average contribution, lowest first; break ties by squad name. Show weekend counts alongside the effective tier counts.
- Expanding a squad shows each scored person's **full name**, local start/end, explicit impact tier, and weekend indicator. Within the squad, sort by the attendee's score contribution, lowest first; break ties by worst tier first, then full name and stable ID. Do not rely on color alone.
- Copy/share a plain-text summary containing the reference date, start and end, zone and applicable offsets, duration, overall score, squad names and scores, and each scored person's full name, local date/time, and impact grouped by squad. Include weekend indicators and end dates or offsets where needed to avoid ambiguity. Report whether the copy or share operation succeeded or failed.
- Allow direct selection on a half-hour timeline as well as selection from ranked windows. Preserve `:30` starts for all supported durations. Make unavailable and repeated DST times understandable.
- Allow a roster view grouped by zone or squad, and a flat view. Names remain the primary identity; location and zone are supporting context.
- Provide dark and light appearances, keyboard access where applicable, accessible labels, screen-reader announcements for significant changes, and usable contrast and touch targets.
- Empty roster, no selection, no upcoming windows, import errors, and unavailable storage must have actionable messages.

### 6.2 Ubuntu desktop

Use an installable desktop application with keyboard-friendly controls, resizable layout, native file selection, and native clipboard integration. A wide view can retain RC02's timeline, ranked windows, settings, and roster layout, while prioritizing squad-level impact and expandable named attendee details. Distribution format and toolkit are undecided.

#### Status-bar quick view

Provide an optional panel/status-bar indicator that opens a compact, accessible quick view without requiring the main window to be visible. The proposed initial contents are:

- **Status-bar indicator (`Teammates’ time` submenu):** Shows every roster teammate's current local time, weekday, and current Working/Stretch/Off-Hours status (explicitly labeled as current local time, not full-duration meeting impact; omitting relative offsets for compact display). At the current instant, local Saturday and Sunday are always Off-Hours; on weekdays use the configured hours and Working precedence.
- **In-app Quick View (`Teammates’ time` section):** Shows the selected participants' local start time and weekday at the currently selected meeting start (with zone, relative offset, and meeting-duration tier in tooltips).
- **Ranked windows:** The current planning session's scored cohort, reference date and zone, duration, and upcoming ranked windows with overall scores; label historical or empty results clearly. Selecting a window opens the full app on that same candidate and shows its squad and member breakdown.
- An action to open the main window and an action to quit. Refresh the display as time advances and when roster, settings, or session selection change. Use the same roster, time-zone rules, and scheduling engine as the main app.

The indicator should appear while the app is running. Continuing in the background after the main window closes and launching at sign-in must be explicit user choices; neither should happen silently. A fresh app session still follows section 4.3's clean-slate rules. When background operation is disabled, closing the app removes the indicator.

Ubuntu desktop integration depends on the supported environment: GNOME's top bar may require an AppIndicator-compatible extension, and behavior can vary by Ubuntu version and package format. Verify integration for the supported targets before selecting an implementation. If unavailable, explain the limitation and keep the full app usable; do not claim universal status-bar support or install extensions without consent.

### 6.3 Mobile

Use a touch-first layout instead of simply shrinking the desktop screen. Prioritize squad selection, ranked windows, squad impact, and named attendee details. A compact or expandable timeline should allow both scrolling and precise time selection without conflicting gestures. Provide native sharing and appropriate file import/export. Both Android and iOS are required, built with Flutter over the shared Rust engine (`easytz-engine`); mobile navigation design remains to be finalized before Phase 4.

## 7. Data Portability and Privacy

### 7.1 RC02 compatibility

Import both a raw roster array and an object containing a `roster` array, including RC02 exports with `exportedAt` and optional `defaultHours`. Support the RC02 member fields (`id`, `name`, `squad`, `city`, `tz`, `coreStart`, `coreEnd`, `stretchStart`, `stretchEnd`) plus optional native fields (`email`, `self`). Normalize imported `Asia/Calcutta` time zones to `Asia/Kolkata`. Empty, `_`, and case-insensitive `None` city values display `Not shared` without changing the stored label.

Export a JSON object with the RC02 roster field names plus optional native fields. A version field and additional metadata may be added without changing the roster shape. RC02 rejects empty imports and may silently change time zones outside its own allowlist to UTC; warn about those limitations when exporting for RC02. Native apps must still support importing and exporting an intentionally empty roster and must not silently change zones. If default hours are exported, their restoration must be explicit in the import preview; RC02 itself ignores them on import.

### 7.2 Validation and conflict handling

- **Email addresses (privacy by default):** Roster exports omit saved `email` addresses unless the user explicitly opts in during export (with an unencrypted-file warning). Merging a backup or legacy export that omits `email` (or leaves it absent) preserves the existing teammate's stored address; an explicit empty/null `email` in an imported native record clears it on merge only after preview confirmation.
- **Self marker (`self`):** Exports include `self` when set. Replace previews notify the user if the incoming roster changes or removes the current Self teammate.
- **Validation outcomes:**
  - *Fatal (file rejected before preview changes):* unreadable JSON, unsupported version, non-boolean `self`, multiple `self = true` records in the same file, duplicate IDs, malformed emails, unsupported time zones, equal working/stretch endpoints, or invalid `HH:MM` times.
  - *Fixable/Confirmable in preview:* legacy records missing optional fields (`squad`, `city`, or working hours — proposed with defaults and noted), or merge conflicts where an incoming `self = true` targets a different person than the current Self teammate (user must confirm moving Self, or cancel the merge leaving the existing roster and Self unchanged). Merging a legacy export without `self` preserves the current Self marker; an explicit `self: false` on a matching teammate clears Self only if confirmed in preview. Deleting the Self teammate clears the marker without replacement.
- Offer a preview and explicit Merge or Replace choice. Replace must warn that it replaces the current roster. No changes are persisted until the user confirms a valid operation; cancellation or failure leaves existing data intact.
- For merge, preserve an existing ID and selection when updating a confirmed match. Propose matches using IDs and normalized names, but require explicit resolution when an ID conflicts with a different person, names are ambiguous, or multiple imported entries could target the same person. New people receive unique IDs and are selected by default. The preview must reflect the actual proposed operations.
- Make defaults or other non-roster settings a separate, explicit import choice. Successful export/import must report the outcome; failures must not be presented as success.

### 7.3 Local-first privacy

Core use requires no network, accounts, analytics, or access to contacts or calendars. Store roster data locally in app-private storage, subject to platform capabilities. Clearly warn that exported JSON and shared text may contain names, time zones, and working-hour information and are not necessarily encrypted. Do not ship real team data as sample content. Any future sync or integrations require separate consent and security design.

## 8. Proposed Architecture

Separate the scheduling and data-validation logic from presentation and platform services. One shared engine should produce the same results for Ubuntu and mobile from identical inputs and the same time-zone data. UI adapters handle local persistence, file access, clipboard, sharing, and platform-specific accessibility.

**Platform stack decisions:** The shared engine is implemented in Rust (`easytz-engine`) using bundled IANA rules (`jiff-tzdb`) so Ubuntu and Android/iOS builds produce identical DST and alias results regardless of host OS `tzdata` update schedules; on Ubuntu the system zone (`/etc/localtime`) is read only to pick the initial default reference zone. Updating bundled IANA rules requires releasing an updated engine build. The Ubuntu desktop app uses GTK4 and libadwaita. Android and iOS will use Flutter with `easytz-engine` (via `flutter_rust_bridge`) and the same bundled `jiff-tzdb` rules.

## 9. Acceptance and Test Scenarios

The Ubuntu implementation is acceptable only after automated engine tests and Ubuntu workflow tests cover the applicable scenarios below. Apply the same engine and workflow requirements to Android and iOS as each is delivered; mobile availability is not a prerequisite for the Ubuntu release.

1. **Squad and named impact:** Each scored squad shows its selected member count, tier counts, weekend count, and score; expanding it shows every scored attendee by name with local start/end and the correct written tier. Hidden or filtered roster rows do not disappear from scoring. A squad containing one Working and one Off-Hours attendee scores 50%, a second squad with one Working attendee scores 100%, and the overall three-person score is 67%. Deselecting one person updates only the applicable squad and overall calculations.
2. **Boundary precision:** For a 30-minute meeting from 17:30 to 18:00 where Working ends at 17:45 and Stretch continues to 19:00, the attendee is Stretch, not Working. A meeting ending exactly at 17:45 does not include time after the Working boundary.
3. **Local weekend:** With Working hours of 23:00–01:00, Friday 23:45 to Saturday 00:15 is Off-Hours for the entire meeting and contributes 0; Friday 23:30 to Saturday 00:00 is Working and contributes 1. A meeting wholly within configured Working or Stretch hours on Saturday or Sunday is still Off-Hours and contributes 0. Check that current status switches to Off-Hours at Saturday 00:00 and resumes weekday classification at Monday 00:00. Verify identical results with the legacy preference absent, true, or false.
4. **DST gap and fold:** In `America/New_York`, 02:00 on 2026-03-08 is unavailable; 01:30 on 2026-11-01 offers both UTC-04:00 and UTC-05:00 occurrences, representing different instants. A 60-minute meeting starting at 01:30 before the spring jump ends at 03:30 local time, with the changed offset shown. A 60-minute meeting from the first 01:30 during the fall fold ends at the second 01:30 with the changed offset shown. Both transition dates are local Sundays, so the meetings are Off-Hours and contribute 0 regardless of configured hours.
5. **Other zones:** Verify `Asia/Kathmandu` quarter-hour offsets, `Asia/Calcutta` → `Asia/Kolkata` normalization on import/load, overnight working windows, and date changes across multiple zones.
6. **Upcoming selection:** A start at 10:00 is not recommended at 10:00:01; exact-boundary and midnight cases, including DST transitions, follow the rules above. At the first 01:45 on New York's fall-back day, the next start is the second 01:00. A past-date analysis is visibly historical.
7. **Data:** Import both supported RC02 shapes and round-trip the native export object; test invalid zones, malformed times, empty rosters, duplicate IDs, ambiguous names, merge/replace cancellation, and app restart. Failed imports never partially change the roster. Test and document RC02's empty-roster and zone-allowlist limitations.
8. **Platform workflow:** On every supported platform, create or import a roster offline, select participants, inspect rankings and per-person impact, then copy or share the same proposal. Verify file access, accessibility, and small-screen or resizable-window behavior.
9. **Cross-platform parity:** Identical inputs and the same time-zone data version yield identical instants, impact tiers, weekend flags, scores, and ordering on every supported platform.
10. **Score and rank:** Eight attendees with one Working and seven Off-Hours display 13%. For 100 attendees, compare window A (two Working, 98 Off-Hours: 2 points) with window B (one Working, two Stretch, 97 Off-Hours including one attendee whose local weekend overlaps the meeting: 2 points). Both display 2%, so A ranks first because it has more Working attendees. Exercise the remaining ranking tie-breakers.
11. **Ubuntu quick view:** On supported desktops, the status-bar indicator displays all roster teammates' current local times, weekdays, and working-hour statuses (without relative offsets), refreshes as time advances and on edits, and distinguishes current statuses from meeting-duration impact; the in-app Quick View shows selected participants' times at the selected meeting start. Opening a ranked candidate in the main window preserves the candidate and cohort. Verify opt-in background behavior and that an unavailable indicator leaves the full app usable.

12. **Quick Meeting and Self marker:** Verify at most one teammate can be marked Self, moving or clearing Self updates storage, deleting Self clears the marker, importing multiple Self markers or non-boolean `self` fails, and merging a legacy export without `self` preserves Self. In Quick Meeting, verify Self is auto-added when present (with an empty/prompt state when absent); closing without user modifications (including after automatic slot expiry or with only auto-added Self) closes without prompt, while adding guests, removing auto-added Self, or changing controls prompts before discard (and declining keeps the dialog open). Verify the 4-hour viewport (8 slots, pan bounds, keyboard Left/Right/Home/End/Enter/Space selection, screen-reader labels, DST fold offsets), date filter keeping Start time and viewport coherent across midnight rollover, 2×2 control grid within 640 px, side-by-side form and participants list (stacked on narrow screens), rolling 24-hour eligibility including DST spring gaps and fall folds, fresh validation before Calendar handoff, and zero mutation of the saved roster or main planner selection.
13. **Schedule Meeting in Google Calendar:** Verify exact UTC start/end instants in the draft URL across DST folds and midnight crossings, valid-email deduplication, missing/invalid guest reporting, opt-in guest link default OFF with history disclosure, oversized-link fallback to **Copy guest emails**, browser-launch failure without logging the URL, disabled state on unavailable slots or empty cohorts, and cancellation without opening a browser. Test both main planner and Quick Meeting entry points, plus live signed-in and signed-out Google sessions before release.
14. **Localization and RTL workflow:** Validate extraction freshness, French catalog coverage, plural/placeholder handling, expanded pseudo-locale generation (minimum 25% per-word expansion), translation lookup and English fallback, English copied meeting summaries, and packaged catalog contents. Run the targeted French lookup and GTK width checks separately from manual visual and assistive-technology review (see §14.1). Run the automated RTL planner and Quick Meeting workflow at its covered narrow and wide sizes, checking direction inheritance, mirrored navigation, responsive layout, and horizontal fit. This targeted test does not establish complete RTL support; manual coverage remains required for other dialogs, tray/quick view, popovers, keyboard navigation, themes, contrast modes, and real bidirectional text before shipping an RTL language.

## 10. Open Decisions

1. ~~Should the first release include a whole-team scoring mode, or always score exactly the selected participants?~~ **Decided:** Always score only the selected participants; do not include a whole-team scoring mode.
2. ~~What are the supported Ubuntu versions and desired distribution formats? What are the supported Android and iOS versions?~~ **Decided:** Ubuntu 24.04 and above (`.deb` verified on 26.04 for `v1.0.0`; 24.04 verification and Snap packaging targeted for `v1.5`); Android 14+ and iOS 17+.
3. ~~Which mobile UI toolkit(s) and mobile time-zone data update strategy should be selected after the Ubuntu MVP?~~ **Decided:** Flutter over `easytz-engine` (via `flutter_rust_bridge`), sharing the same bundled `jiff-tzdb` rules and app-release `tzdata` update model as Ubuntu.
4. ~~Does the proposed status-bar quick view show the right information, and should closing the window offer a prompt to keep the indicator running?~~ **Decided:** Keep the current explicit Settings toggle as-is (off by default, no close-time prompt). Replace **Current squad times** with **Teammates’ time**: the status-bar indicator lists all roster teammates at `now` with `HH:MM Day · Status` (no offset), and the in-app Quick View lists selected participants at the selected meeting start (`Name` + `HH:MM Day`).
5. ~~Should first launch use an empty roster or an explicitly fictional demo roster?~~ **Decided:** On first launch (when no roster exists yet), show a prompt dialog offering to load a fictional demo roster of 10 Marvel superhero names spread across at least 6 different time zones (or start with an empty roster).
6. ~~Should meeting durations beyond 30/60/90 minutes or configurable weekend days be included now or later?~~ **Decided:** Keep the fixed `30`, `60`, and `90` minute durations and fixed Saturday/Sunday weekends for v1; defer custom durations and configurable weekend days to a later release.
7. ~~What are the success criteria and accessibility level for the first release, and who will validate the design with real users?~~ **Decided (`v1.0.0`):** All automated engine, storage, and GTK workflow tests pass; `cargo fmt --check` and strict `cargo clippy -D warnings` pass; keyboard navigation, High Contrast theme, `Gtk.Accessible` labels/relations, and screen-reader announcements are implemented; `.deb` package installs and runs cleanly on Ubuntu 26.04; and live signed-in Google Calendar handoff and GNOME status-bar tray integration are verified by the maintainer (with Ubuntu 24.04 GNOME/Wayland verification and Snap packaging deferred to `v1.5`).

## 11. Suggested Delivery Phases

1. **Agree scope:** Confirm the remaining product and technical decisions, including supported Ubuntu indicator environments.
2. **Engine proof of concept:** Validate time-zone correctness, representative tests, RC02 JSON import, Ubuntu integration, and status-bar feasibility. Assess Android and iOS binding and packaging feasibility for the shared Rust engine before starting mobile UI work.
3. **Ubuntu MVP and release:** Implement roster management, squad and participant selection, ranked windows with squad and named impacts, timeline, Quick Meeting, Calendar handoff, local persistence, sharing, and the supported status-bar quick view. Test accessibility, packaging, upgrades, backups, and DST scenarios.
4. **Android and iOS apps:** Adapt the squad-first and Quick Meeting workflows for touch, test file transfer and sharing, and verify parity with Ubuntu using the same engine rules and time-zone data.
5. **Later improvements:** Plan calendar Free/Busy or automatic sync separately if desired.
   - **Internationalization:** French (`fr`, issue #18) is the first real-language Ubuntu gettext catalog and is included in the `.deb`. The test-only pseudo-locale, catalog/package validation, and targeted automated layout tests support future translations. Locale-aware date/time formatting remains deferred; copied meeting summaries intentionally remain English.
   - **Security & privacy TODOs:**
     - Evaluate optional at-rest encryption for `data.json` (e.g., OS keyring / Secret Service integration or user-passphrase encryption) to reduce reliance on OS full-disk / home-directory encryption.
     - ~~Add an optional clipboard auto-clear / TTL (clearing the clipboard only if unchanged) after using **Copy guest emails** in the Schedule meeting dialog.~~ **Shipped (v1.1.0):** **Copy guest emails** automatically clears the clipboard after 60 seconds if unchanged. Desktop clipboard managers may still retain copied entries in their history.

**Maintenance / refactoring notes:** The Ubuntu application has been split into focused modules. Consider selectively splitting `engine/src/roster.rs`'s `parse_import` and `plan_merge`, and adopting incremental row diffing if rosters grow large enough to warrant it.

## 12. Schedule Meeting in Google Calendar

The Ubuntu app's **Selected meeting** section and **Quick Meeting** dialog (section 13) include a **Schedule meeting** / **Open in Calendar…** action. It previews an editable title (default `"Team sync"`), reference-zone start and end, and guest information before opening a Google Calendar event draft in the default browser. Google handles sign-in or account selection. EasyTZ does not use OAuth, collect Google credentials, create an event, or send invitations. The organizer reviews the draft and saves it in Google Calendar.

- Prefill the title and exact UTC start and end instants from the selected window. The preview shows reference-zone dates and offsets so DST folds and crossings of midnight remain unambiguous. The browser may display the same instants in a different time zone.
- The optional `email` field in Add/Edit Teammate is backward-compatible with older rosters. Prefilling uses only the active scored cohort (in the main planner, the selected participants, and in Quick Meeting, the session participants), validates and deduplicates their addresses, and never infers addresses from names. The preview identifies people with missing or invalid addresses for manual addition and notes duplicate addresses. Neither working hours nor fairness scores are sent.
- Guest prefilling is off by default. Opting in adds the guest addresses to the draft link, which may be stored in browser history. The organizer can instead copy the addresses and paste them in Google Calendar. Within EasyTZ, saved roster addresses are displayed only in the calendar draft preview; the teammate editor leaves the field blank (enter a replacement or choose **Remove saved email on save**), and Quick Meeting participant lists never display saved or copied email addresses.
- The dialog stays open so the organizer can reopen the draft after signing in or use **Copy guest emails** if Google drops the prefilled addresses. Link length is enforced client-side before launch: if including guests would make the draft link exceed the browser-safe limit, refuse to silently drop guests and prompt the user to open without them and use **Copy guest emails**. Browser handoff does not confirm that Google retained the fields or that the organizer saved the event. Test real signed-in and signed-out sessions before release; OAuth-based API integration is a separate decision.
- Disable scheduling for unavailable slots and empty participant selections. Cancellation must not open a browser. Report browser-launch failure without logging the draft link or claiming an event was created.

## 13. Quick Meeting (Next 24 Hours)

Quick Meeting is a separate, session-only dialog for planning an immediate or next-24-hour meeting without changing the saved roster or main planner selection. Temporary attendees, their email addresses, and the selected slot are kept in memory only and discarded when the dialog closes.

### 13.1 Roster Self Marker

- A teammate record may carry an optional `self` flag (`bool`, omitted or `false` by default). At most one teammate in a roster may have `self = true`.
- In Add/Edit Teammate, allow marking the teammate as **This is me (Self)** or clearing it. Marking a new teammate as Self replaces any previous Self marker (with clear feedback); clearing it leaves no Self teammate.
- When Quick Meeting opens and a valid Self teammate exists in the saved roster, copy that teammate into the session automatically using their configured working hours, time zone, and optional email (without displaying the email in the Participants list). Allow excluding or reincluding Self via **Include me in this meeting**, checked by default, without removing the participant or changing the saved roster. Excluded Self is omitted from scoring and Calendar guests; when nobody is included, disable scheduling and show a clear message. Preserve the selected start if it remains eligible. Allow removing Self from that Quick Meeting session without changing the roster's Self flag.
- If no Self teammate exists, Quick Meeting opens with an empty participant list, an unscored state with scheduling disabled, and a clear prompt in the empty heatmap viewport to add a participant (activating the prompt focuses the Name entry).

### 13.2 Layout and Width

Keep the dialog compact (`640 px` desktop content width, responsive stacking at narrow widths) and order its sections top to bottom:

1. **4-Hour Availability Heatmap Viewport:**
   - Displays a contiguous 8-slot (4-hour) window over the eligible starts in `[now, now + 24h)`, anchored at open to the first eligible start (or the first eligible start on the selected Meeting date).
   - Provide Previous/Next pan buttons (stepping by 4 hours / 8 slots, clamped at the first and last eligible starts) plus direct slot click and keyboard navigation (`Left`/`Right` step slots across the 24h horizon and auto-pan when moving outside the 8-slot viewport; `Home`/`End` jump to first/last eligible start; `Enter`/`Space` activates the focused slot). Each slot exposes an accessible label with date, start–end time, UTC offset when in a DST fold, and fairness/tier breakdown, and announces selection and pan changes to screen readers.
   - Panning the viewport does not change the selected start; selecting a start from the Start time dropdown outside the current 4-hour window automatically pans the viewport to reveal it. Label midnight/day transitions on the axis and distinguish DST-fold slots with UTC offsets.
   - When `now` advances and removes the earliest slot, keep the user's viewport anchored cleanly and shift into bounds only if empty.
2. **Meeting Controls (2×2 Grid):** Arranged in two rows of two controls to fit comfortably within `640 px` (stacking to one column on narrow screens):
   - Row 1: **Meeting date** — lists only reference dates that currently have at least one eligible start in `[now, now + 24h)` (defaulting to the date of the earliest eligible start). Selecting a date filters the **Start time** dropdown to starts on that date, jumps the heatmap viewport to the first eligible start on that date, and clears the chosen start (never silently substituting a time) if the previously chosen start was on the other date. If midnight rollover leaves the currently chosen date with zero eligible starts, switch the date filter to the remaining eligible date and announce the change.
   - Row 1: **Reference time zone** — searchable IANA list, defaulting to the planner's current reference zone. Changing it recomputes eligible dates/starts and preserves the selected instant if still eligible.
   - Row 2: **Duration** — `30`, `60`, or `90` minutes (default `60`).
   - Row 2: **Start time** — initially **unselected** (`Choose a start time`) on open, listing eligible starts for the selected **Meeting date** in chronological order, keeping `:30` starts and DST-fold offsets.
3. **Participants (Side-by-Side):**
   - **Left column:** **Add a person** inputs (**Name** required, **Email** optional and validated, **Time zone** searchable IANA picker), with **Add from roster…** and **Add person** directly underneath. Temporary entries use fixed local **Working `09:00–17:00`** and **Stretch `07:00–19:00`** (2 hours on each side); local weekends are always Off-Hours, and nothing here is persisted to the roster.
   - **Right column:** **Participants** list in a bounded scroll region so growing lists do not push the heatmap or meeting controls off screen. Session copies show name, squad/origin, city/zone, and hours, but never display saved or copied email addresses. On narrow screens or large text sizes, stack the form above the participants list preserving logical Tab order.
4. **Impact and Action:** Show the selected start's fairness summary, named participant local times, tiers, and weekend flags, and an **Open in Calendar…** button leading to the reviewed Google Calendar draft (section 12). Do **not** include Top 5 ranked windows or a Copy summary button.

### 13.3 Eligibility, Expiry, and Discard Guard

- Only actual reference-zone half-hour starts `start` satisfying `start >= now && start < now + 24h` are eligible (a meeting may end beyond `now + 24h`). Nonexistent DST-gap times are excluded.
- Recompute eligibility every 30 seconds, on every render/control change, and immediately before opening Google Calendar. If the chosen start remains eligible, preserve it. If it expires, clear the selection, report the expired time with its UTC offset, disable scheduling, and require the user to choose another start—never silently substitute a different slot.
- **Dirty/Discard guard:** Track whether the user modified the session (added or removed any participant—including removing the auto-added Self—or changed reference zone, date, duration, or start selection). Automatic expiry-clearing or midnight date rollover does **not** arm the discard prompt by itself. Closing an unmodified session (empty or only initial auto-added Self with unchanged defaults) closes immediately; closing a modified session via Close, Escape, or window close prompts **Keep editing** vs **Discard** (default **Keep editing**).
- **Add from roster…** copies selected roster teammates with their own configured working/stretch hours and email, guards against duplicating a roster teammate already in the Quick Meeting by roster ID (including an already-added Self), and leaves the saved roster and main planner selection untouched.

## 14. Internationalization and RTL

### 14.1 Catalog and packaging workflow

- User-facing Ubuntu strings use English gettext message IDs, with `ngettext` for count-dependent text. `ubuntu/po/easytz.pot` is the extracted source template. Issue #18 adds `ubuntu/po/fr.po` as the first real-language catalog and the reference for future `ubuntu/po/<locale>.po` catalogs. German (`ubuntu/po/de.po`) has been added as a second real-language catalog.
- The [README translator workflow](README.md#translation-catalogs) covers extraction, initialization, updates with `msgmerge`, post-merge removal of obsolete entries with `msgattrib --no-obsolete` (required by `i18n.py`), and review of placeholders and language-specific plural forms. It also covers validation, local `msgfmt` compilation, and `.deb` verification. Packaging auto-discovers real `.po` files, including French at `usr/share/locale/fr/LC_MESSAGES/easytz.mo` and German at `usr/share/locale/de/LC_MESSAGES/easytz.mo`, and rejects test-only pseudo-locales.
- The generated `zz` pseudo-locale accents ASCII letters, deterministically expands each alphabetic word by at least 25% (repeating its trailing `ceil(len / 4)` characters while leaving placeholders, digits, and punctuation unexpanded), and wraps core text in `⟦`/`⟧` delimiters without altering placeholders or boundary newlines. Pseudo-locale generation covers every extracted message (with `--only` available for targeted lookup checks); missing real-language entries fall back to English. Automated tests verify expansion and placeholder preservation in `ubuntu/po/test_i18n.py` and run headless GTK lookup/fallback checks (`tests::full_pseudo_locale_ui_and_english_fallback` and `i18n::tests::catalog_lookup_in_planner`), including markup safety, localized engine validation errors, and English copied summaries. Those lookup tests do not assert layout fit. The separate `tests::pseudo_quick_meeting_fits_compact_widths` test checks Quick Meeting horizontal fit at 360, 480, 640, and 1240 px. Neither that targeted check nor 25% word expansion guarantees visual fit for real translations.
- French automated checks cover catalog completeness and selected GTK strings, including planner buttons and roster labels and tooltips. `tests::french_gtk_workflow` also checks Quick Meeting horizontal fit at 360, 480, 640, and 1240 px. They do not establish correct wording, visual fit in every view, or screen-reader behavior. For full manual French review, inspect compact and desktop layouts for truncation and wrapping (especially toolbar buttons, menus, rows, and dialogs), and verify keyboard focus, accessible names, and announcements. The [README French test instructions](README.md#test-french) describe local lookup without system-wide installation and interactive review in an isolated desktop.
- Copied meeting summaries remain English as a deliberate interoperability choice. Locale-aware date/time formatting is deferred and must not be inferred from gettext support alone.

### 14.2 RTL verification and limits

- Automated GTK coverage forces right-to-left direction for the planner and Quick Meeting. It checks inherited direction, mirrored previous/next navigation, horizontal containment, and breakpoint orientation for the planner at 360, 640, and 1240 px, plus direction, mirrored navigation, and horizontal containment for Quick Meeting at 360, 480, 640, and 1240 px. The test runs independently in the headless CI GTK loop.
- Passing this test is not a complete RTL acceptance claim. Before shipping an RTL translation, manually verify translator-reviewed bidirectional text and the planner, Quick Meeting, Roster, Settings, Quick view/tray, Calendar handoff, menus/popovers, keyboard/focus order, scrolling, long text, supported themes, and high-contrast modes at narrow and wide sizes.
- Force layout direction without adding or shipping a real RTL language during infrastructure testing. Record the environments, views, widths, and modes actually tested, and leave unverified combinations documented rather than implied.
