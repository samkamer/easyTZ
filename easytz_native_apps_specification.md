# EasyTZ — Ubuntu and Mobile Apps Specification

**Status:** Discussion draft; requirements and proposals require agreement before implementation  
**Related documents:** `easytz_product_functional_ui_design_specification.md` and `easytz_easy_timezone_sync_for_global_teams vRC02.html`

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
- No account or calendar permissions required for the core workflow.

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

Each teammate has a stable unique ID, display name, squad, optional city/label, IANA time-zone identifier, and local Working and Stretch start/end times. The hours are recurring daily windows, not calendar bookings. UI labels and examples must not imply that Off-Hours means the person is asleep.

The app must support adding, editing, deleting, searching, and grouping teammates by time zone or squad, and a flat list. A deletion requires confirmation or an undo path. Global default hours apply to new people; applying them to existing people requires an explicit confirmation showing its scope.

### 4.2 Participants

- All teammates are selected at the start of a new session. Selection can be changed individually, by squad, or using select all, clear, and invert actions.
- Scores and participant-impact details use the selected people by default. If an optional whole-team scoring mode is provided for RC02 parity, it must clearly indicate that the whole roster, not just selected people, is being scored; the summary and export must use that same cohort.
- Search, grouping, sorting, and a show-selected-only filter affect visibility only. Group-selection actions must state whether they affect the full group or only visible search results.
- With no scored participants, show an unscored state rather than a misleading `0%` score and do not recommend windows.

### 4.3 Local state

Roster changes and durable preferences survive restarts, including an intentionally empty roster. Suggested durable preferences are theme, reference zone, duration, default hours, roster view, and sorting. Existing state migration and backup behavior are unchanged. Continue accepting the legacy `penalize_weekend` field in stored preferences for compatibility, but ignore its value and do not expose it as a setting. Start each new session with all attendees selected and without a stale search, display filter, date, or slot.

On launch, propose the earliest valid half-hour start at or after the current instant in the reference time zone, advancing the reference date if necessary. Compare actual instants, not only wall-clock labels: during a repeated hour, a later occurrence can have an earlier displayed time. When exactly on a boundary, that boundary is eligible; seconds after it are not. A separate current-time action selects the most recent valid start at or before the current instant, including the appropriate occurrence during a fold and the preceding valid start if the nominal boundary is nonexistent. It may select a start on the previous reference date.

## 5. Scheduling Model

### 5.1 Inputs and time zones

- Inputs: reference calendar date and IANA time zone; a nominal start on the `00:00` through `23:30` half-hour grid; duration of 30, 60, or 90 elapsed minutes; and a scored participant set.
- The selected date belongs to the reference zone. Each teammate's local date, time, offset, weekday, and working hours are calculated from the same actual instant.
- Time-zone identifiers are validated against the actual time-zone implementation, independently of a searchable picker. Preserve accepted imported identifiers, including aliases such as `Asia/Calcutta`, without silently substituting UTC. Unsupported identifiers must be reported for correction.
- The apps must work offline and use IANA time-zone rules. The source and update strategy for time-zone data are open decisions; differing data versions must be considered when comparing results across devices.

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

Whenever an offset is displayed as a signed difference from the selected reference time zone, prefix the label with `ref time `, including zero differences and offset ranges. This applies consistently to current-time statuses, ranked and selected meeting views, roster rows, quick views, and copied or shared summaries; absolute UTC offsets remain explicitly labeled as UTC offsets.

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

- Squads and their members' names, current local times and dates, and current Working/Stretch/Off-Hours status. Label these as **current-time** statuses, not as the full-duration impact of a proposed meeting. At the current instant, local Saturday and Sunday are always Off-Hours; on weekdays use the configured hours and Working precedence.
- The current planning session's scored cohort, reference date and zone, duration, and upcoming ranked windows with overall scores and squad impact; label historical or empty results clearly. Selecting a window opens the full app on that same candidate and shows its squad and member breakdown.
- An action to open the main window and an action to quit. Refresh the display as time advances and when roster, settings, or session selection change. Use the same roster, time-zone rules, and scheduling engine as the main app.

The indicator should appear while the app is running. Continuing in the background after the main window closes and launching at sign-in must be explicit user choices; neither should happen silently. A fresh app session still follows section 4.3's clean-slate rules. When background operation is disabled, closing the app removes the indicator.

Ubuntu desktop integration depends on the supported environment: GNOME's top bar may require an AppIndicator-compatible extension, and behavior can vary by Ubuntu version and package format. Verify integration for the supported targets before selecting an implementation. If unavailable, explain the limitation and keep the full app usable; do not claim universal status-bar support or install extensions without consent.

### 6.3 Mobile

Use a touch-first layout instead of simply shrinking the desktop screen. Prioritize squad selection, ranked windows, squad impact, and named attendee details. A compact or expandable timeline should allow both scrolling and precise time selection without conflicting gestures. Provide native sharing and appropriate file import/export. Both Android and iOS are required; navigation design, UI toolkit, and whether each uses platform-native controls remain open decisions.

## 7. Data Portability and Privacy

### 7.1 RC02 compatibility

Import both a raw roster array and an object containing a `roster` array, including RC02 exports with `exportedAt` and optional `defaultHours`. Support the RC02 member fields: `id`, `name`, `squad`, `city`, `tz`, `coreStart`, `coreEnd`, `stretchStart`, and `stretchEnd`. Empty, `_`, and case-insensitive `None` city values display a readable time-zone city fallback without changing the stored label.

Export a JSON object with the RC02 roster field names. A version field and additional metadata may be added without changing the roster shape. RC02 rejects empty imports and may silently change time zones outside its own allowlist to UTC; warn about those limitations when exporting for RC02. Native apps must still support importing and exporting an intentionally empty roster and must not silently change zones. If default hours are exported, their restoration must be explicit in the import preview; RC02 itself ignores them on import.

### 7.2 Validation and conflict handling

- Validate the whole file before applying changes. Report malformed records, invalid or equal-endpoint hours, unsupported zones, duplicate IDs, and ambiguous matches; never silently replace a zone with UTC. For legacy records with missing fields, present proposed defaults or request corrections in the preview; do not silently discard records. IDs must be nonempty, unique strings in the resulting roster.
- Offer a preview and explicit Merge or Replace choice. Replace must warn that it replaces the current roster. No changes are persisted until the user confirms a valid operation; cancellation or failure leaves existing data intact.
- For merge, preserve an existing ID and selection when updating a confirmed match. Propose matches using IDs and normalized names, but require explicit resolution when an ID conflicts with a different person, names are ambiguous, or multiple imported entries could target the same person. New people receive unique IDs and are selected by default. The preview must reflect the actual proposed operations.
- Make defaults or other non-roster settings a separate, explicit import choice. Successful export/import must report the outcome; failures must not be presented as success.

### 7.3 Local-first privacy

Core use requires no network, accounts, analytics, or access to contacts or calendars. Store roster data locally in app-private storage, subject to platform capabilities. Clearly warn that exported JSON and shared text may contain names, time zones, and working-hour information and are not necessarily encrypted. Do not ship real team data as sample content. Any future sync or integrations require separate consent and security design.

## 8. Proposed Architecture

Separate the scheduling and data-validation logic from presentation and platform services. One shared engine should produce the same results for Ubuntu and mobile from identical inputs and the same time-zone data. UI adapters handle local persistence, file access, clipboard, sharing, and platform-specific accessibility.

**Ubuntu MVP decision:** The shared engine is implemented in Rust (`easytz-engine`) using bundled IANA rules (`jiff-tzdb`) so Ubuntu and future Android/iOS builds produce identical DST and alias results regardless of host OS `tzdata` update schedules; the system zone (`/etc/localtime`) is read only to pick the initial default reference zone. Updating bundled IANA rules requires releasing an updated engine build. The Ubuntu desktop app uses GTK4 and libadwaita. Mobile UI stacks for Android and iOS remain to be chosen before mobile delivery.

## 9. Acceptance and Test Scenarios

The Ubuntu implementation is acceptable only after automated engine tests and Ubuntu workflow tests cover the applicable scenarios below. Apply the same engine and workflow requirements to Android and iOS as each is delivered; mobile availability is not a prerequisite for the Ubuntu release.

1. **Squad and named impact:** Each scored squad shows its selected member count, tier counts, weekend count, and score; expanding it shows every scored attendee by name with local start/end and the correct written tier. Hidden or filtered roster rows do not disappear from scoring. A squad containing one Working and one Off-Hours attendee scores 50%, a second squad with one Working attendee scores 100%, and the overall three-person score is 67%. Deselecting one person updates only the applicable squad and overall calculations.
2. **Boundary precision:** For a 30-minute meeting from 17:30 to 18:00 where Working ends at 17:45 and Stretch continues to 19:00, the attendee is Stretch, not Working. A meeting ending exactly at 17:45 does not include time after the Working boundary.
3. **Local weekend:** With Working hours of 23:00–01:00, Friday 23:45 to Saturday 00:15 is Off-Hours for the entire meeting and contributes 0; Friday 23:30 to Saturday 00:00 is Working and contributes 1. A meeting wholly within configured Working or Stretch hours on Saturday or Sunday is still Off-Hours and contributes 0. Check that current status switches to Off-Hours at Saturday 00:00 and resumes weekday classification at Monday 00:00. Verify identical results with the legacy preference absent, true, or false.
4. **DST gap and fold:** In `America/New_York`, 02:00 on 2026-03-08 is unavailable; 01:30 on 2026-11-01 offers both UTC-04:00 and UTC-05:00 occurrences, representing different instants. A 60-minute meeting starting at 01:30 before the spring jump ends at 03:30 local time, with the changed offset shown. A 60-minute meeting from the first 01:30 during the fall fold ends at the second 01:30 with the changed offset shown. Both transition dates are local Sundays, so the meetings are Off-Hours and contribute 0 regardless of configured hours.
5. **Other zones:** Verify `Asia/Kathmandu` quarter-hour offsets, `Asia/Calcutta` alias imports, overnight working windows, and date changes across multiple zones.
6. **Upcoming selection:** A start at 10:00 is not recommended at 10:00:01; exact-boundary and midnight cases, including DST transitions, follow the rules above. At the first 01:45 on New York's fall-back day, the next start is the second 01:00. A past-date analysis is visibly historical.
7. **Data:** Import both supported RC02 shapes and round-trip the native export object; test invalid zones, malformed times, empty rosters, duplicate IDs, ambiguous names, merge/replace cancellation, and app restart. Failed imports never partially change the roster. Test and document RC02's empty-roster and zone-allowlist limitations.
8. **Platform workflow:** On every supported platform, create or import a roster offline, select participants, inspect rankings and per-person impact, then copy or share the same proposal. Verify file access, accessibility, and small-screen or resizable-window behavior.
9. **Cross-platform parity:** Identical inputs and the same time-zone data version yield identical instants, impact tiers, weekend flags, scores, and ordering on every supported platform.
10. **Score and rank:** Eight attendees with one Working and seven Off-Hours display 13%. For 100 attendees, compare window A (two Working, 98 Off-Hours: 2 points) with window B (one Working, two Stretch, 97 Off-Hours including one attendee whose local weekend overlaps the meeting: 2 points). Both display 2%, so A ranks first because it has more Working attendees. Exercise the remaining ranking tie-breakers.
11. **Ubuntu quick view:** On supported desktops, the indicator displays current named times by squad, refreshes at relevant boundaries and on edits, and distinguishes current statuses from meeting-duration impact. Opening a ranked candidate in the main window preserves the candidate and cohort. Verify opt-in background behavior and that an unavailable indicator leaves the full app usable.

## 10. Open Decisions

1. Should the first release include a whole-team scoring mode, or always score exactly the selected participants?
2. What are the supported Ubuntu versions and desired distribution formats? What are the supported Android and iOS versions?
3. Which engine language, UI toolkit(s), and time-zone data source/update strategy should be selected after a proof of concept?
4. Does the proposed status-bar quick view show the right information, and should closing the window offer a prompt to keep the indicator running?
5. Should first launch use an empty roster or an explicitly fictional demo roster?
6. Should meeting durations beyond 30/60/90 minutes be included now or later?
7. What are the success criteria and accessibility level for the first release, and who will validate the design with real users?

## 11. Suggested Delivery Phases

1. **Agree scope:** Confirm the remaining product and technical decisions, including supported Ubuntu indicator environments.
2. **Engine proof of concept:** Validate time-zone correctness, representative tests, RC02 JSON import, Ubuntu integration, and status-bar feasibility. Assess Android and iOS binding and packaging feasibility before locking in a shared-engine choice.
3. **Ubuntu MVP and release:** Implement roster management, squad and participant selection, ranked windows with squad and named impacts, timeline, local persistence, sharing, and the supported status-bar quick view. Test accessibility, packaging, upgrades, backups, and DST scenarios.
4. **Android and iOS apps:** Adapt the squad-first workflows for touch, test file transfer and sharing, and verify parity with Ubuntu using the same engine rules and time-zone data.
5. **Later improvements:** Plan calendar integration or automatic sync separately if desired.

## 12. Schedule Meeting in Google Calendar

The Ubuntu app’s **Selected meeting** section includes a **Schedule meeting** action. It previews an editable title, reference-zone start and end, and guest information before opening a Google Calendar event draft in the default browser. Google handles sign-in or account selection. EasyTZ does not use OAuth, collect Google credentials, create an event, or send invitations. The organizer reviews the draft and saves it in Google Calendar.

- Prefill the title and exact UTC start and end instants from the selected window. The preview shows reference-zone dates and offsets so DST folds and crossings of midnight remain unambiguous. The browser may display the same instants in a different time zone.
- The optional `email` field in Add/Edit Teammate is backward-compatible with older rosters. Prefilling uses only selected participants, validates and deduplicates their addresses, and never infers addresses from names. The preview identifies people with missing or invalid addresses for manual addition and notes duplicate addresses. Neither working hours nor fairness scores are sent.
- Guest prefilling is off by default. Opting in adds the guest addresses to the draft link, which may be stored in browser history. The organizer can instead copy the addresses and paste them in Google Calendar. Roster exports omit email addresses unless explicitly included; merging a backup without an address preserves the existing one. Within EasyTZ, saved addresses are displayed only in the calendar draft preview. The teammate editor leaves the field blank; enter a replacement or choose **Remove saved email on save**.
- The dialog stays open so the organizer can reopen the draft after signing in or use **Copy guest emails** if Google drops the prefilled addresses. If including guests would make the draft link too long, suggest opening it without them and using the clipboard. Browser handoff does not confirm that Google retained the fields or that the organizer saved the event. Test real signed-in and signed-out sessions before release; OAuth-based API integration is a separate decision.
- Disable scheduling for unavailable slots and empty participant selections. Cancellation must not open a browser. Report browser-launch failure without logging the draft link or claiming an event was created.
