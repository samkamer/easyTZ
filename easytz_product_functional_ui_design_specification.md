# EasyTZ — Product, Functional & UI Design Specification

* **Product Name:** EasyTZ  
* **Tagline:** Easy Timezone Sync for Global Teams  
* **Document Version:** 1.0 (Aligned with `vRC02` Single-File HTML Build)  
* **Target Deployment:** Self-contained single-file HTML5/CSS3/ES2022 web application (embeddable via Google Sites Full-Page Embed or runnable locally offline)

---

## 1. Executive Summary & Goals

**EasyTZ** is a zero-dependency, client-side global meeting planner built for distributed engineering teams spanning the Americas, Europe, Asia, and Oceania. Rather than forcing organizers to manually calculate UTC offsets, daylight saving transitions, or half-hour offsets (such as `Asia/Calcutta` at `UTC+5:30`), EasyTZ models each teammate's local **Core**, **Stretch**, and **Off-Hours** windows and scores all 48 half-hour slots across a target meeting date.

### Core Design Objectives
1. **Zero External Dependencies:** No CDNs, external fonts, or third-party JavaScript libraries. All time zone and DST calculations rely on the browser's native `Intl.DateTimeFormat` API and native system font stacks (`system-ui`, `ui-monospace`).
2. **Iframe & Offline Compatibility:** Designed to run reliably inside sandboxed Google Sites iframes as well as local `file:///` environments without network access.
3. **Fairness-First Scheduling:** Evaluates the *entire* meeting duration (`30m`, `60m`, or `90m`), accounts for local weekend rollovers, and supports ad-hoc participant subsets (squads or individual attendees).

---

## 2. Architecture & Data Model

### 2.1 Single-File Architecture
The application is encapsulated in a single `.html` file containing:
* **CSS Custom Properties (`:root` and `[data-theme="light"]`):** Complete Dark Slate Engineering theme (default) and Light theme tokens.
* **Cached `Intl` Time Zone Engine:** Reuses `Intl.DateTimeFormat` instances via a `Map` cache (`dtfCache`) to avoid repeated formatter instantiation across 48 slots $\times$ $N$ teammates.
* **Client-Side Persistence (`localStorage`):** Separates durable configuration/roster data from session-only scrubber state.

### 2.2 Teammate Roster Schema
Each member in `state.roster` conforms to the following normalized schema:

```json
{
  "id": "m1",
  "name": "Aster Vale",
  "squad": "Aurora",
  "city": "Auckland",
  "tz": "Pacific/Auckland",
  "coreStart": "08:30",
  "coreEnd": "17:00",
  "stretchStart": "07:00",
  "stretchEnd": "19:00"
}
```

* **IANA Time Zone Preservation:** Explicitly retains legacy aliases present in organizational rosters (such as `Asia/Calcutta` alongside `Asia/Kolkata`) so imported records never fall back unintentionally to `UTC`.
* **City Fallback Rule:** Placeholder city values (`"_"`, `"None"`, or empty strings) automatically resolve in the UI to the human-readable city segment of the IANA identifier (e.g., `America/Los_Angeles` $\rightarrow$ `Los Angeles`).

### 2.3 Durable vs. Session-Only State (`localStorage` Tradeoff)
* **Design Decision:** Persist the roster (`easytz_roster_v2`) and durable user settings (`easytz_prefs_v2`: theme, reference time zone, default duration, weekend penalty flag, view mode, flat sort order, and default working hours), **but do not persist** `targetDate`, `slotIndex`, `selectedMemberIds`, `showSelectedOnly`, or `searchQuery`.
* **Rationale & Tradeoff:** While persisting the selected date/slot feels convenient during rapid reloads, it causes stale past dates and forgotten squad filters to linger the next time a user opens the tool days later. Starting every session on a **clean slate**—with **all teammates selected**, **today's date**, and the **next upcoming 30-minute time slot** (`Math.ceil(totalMinutes / 30)` with automatic midnight rollover)—ensures immediate readiness for live scheduling.

---

## 3. Core Scheduling & Scoring Engine

### 3.1 DST-Safe Instant Resolution (`resolveReferenceInstant`)
Given a target calendar date (`YYYY-MM-DD`), a 30-minute slot index ($i \in [0, 47]$), and a reference IANA time zone:
1. Constructs the desired wall-clock timestamp as UTC (`desiredAsUtc`).
2. Iteratively projects a candidate UTC timestamp into `refTz` via `Intl.DateTimeFormat.formatToParts` and adjusts by `desiredAsUtc - actualAsUtc` (up to 4 iterations).
3. **Spring-Forward Oscillation Guard:** Detects nonexistent local wall-clock times during DST spring-forward transitions (where `diffMs === -prevDiff`) and resolves deterministically without oscillating.

### 3.2 Full-Duration Worst-Case Tier Classification (`evaluateMemberAtInstant`)
* **Design Decision:** For a meeting lasting $D \in \{30, 60, 90\}$ minutes ($K = D / 30$ consecutive 30-minute blocks), each block is evaluated in the teammate's local time zone, and the **strictest (worst-case) tier** across all $K$ blocks is assigned to the teammate (`Off-Hours` > `Stretch` > `Core`).
* **Rationale:** Scoring only the meeting's *start* minute creates false positives—for example, a 60-minute meeting starting at `17:30` local time when a teammate's `Core` ends at `18:00` pushes half the meeting into `Stretch` or `Off-Hours`. Evaluating the full span keeps the Hero Summary, 48-slot Heatmap, and Top-5 Window Ranker 100% consistent.
* **Overnight Shift Support:** Range checks support wrap-around windows (`start > end`) in addition to standard daytime ranges (`start <= end`).

### 3.3 Weighted Fairness Score Formula
For each scored participant $p$ in the active cohort:
* `Core` = $1.0$ point
* `Stretch` = $0.5$ points
* `Off-Hours` = $0.0$ points
* **Local Weekend Penalty (Optional, Default ON):** If any block of the meeting falls on Saturday or Sunday in participant $p$'s local time zone, their score is capped at $\min(\text{pts}, 0.25)$.

$$\text{Fairness \%} = \text{round}\left(\frac{\sum_{p=1}^{N} \text{pts}_p}{N} \times 100\right)$$

---

## 4. UI Layout & Interaction Design Decisions

### 4.1 Branding & Header
* **Identity:** Named **EasyTZ** with the tagline *"Easy Timezone Sync for Global Teams"*.
* **Two-Tone Inline SVG Logo:** Combines an Earth globe (`--accent`) with a superimposed clock badge (`--core-solid`). Using theme CSS variables inside an inline `<svg>` ensures crisp rendering at any DPI and automatic adaptation between Dark and Light modes with zero external image requests.
* **Decluttered Top Bar:** Administrative actions (`Default Hours`, `Light/Dark Mode`, `Backup Team Roster`, `Import Team Roster`) were moved out of the header into a dedicated **Settings** card in the left sidebar, keeping the top bar clean and focused.

### 4.2 Meeting Pain Scale Across Timezones (Main Scrubber Card)
1. **Top Controls Grid:** Target Meeting Date, Reference Time Zone selector, `-30m / +30m` time stepper (also bound to `ArrowLeft` / `ArrowRight` keys), and Meeting Duration (`30m`, `60m`, `90m`).
2. **Proposed Meeting Participants Bar (Placed Above Hero Summary):**
   * **Design Decision:** Positioned directly above the Hero Summary so organizers define *who* is attending before reading the resulting fairness score and breakdown.
   * **Squad Pill Semantics:** Clicking a squad pill when all teammates are active isolates that squad (`[Squad]`); subsequent clicks toggle additional squads in or out of the multi-select cohort, alongside `All Squads`, `Select All`, `Invert`, and `Clear` controls.
   * **Terminology:** Renamed *"Off-Hours / Sleep"* to *"Off-Hours"* to avoid assuming personal sleep schedules.
3. **Hero Summary Readout:** Displays the reference start/end time with UTC offset, reference weekday/date, exact UTC instant, and a 4-card breakdown (`Cohort/Team Fairness %`, `Core Hours`, `Stretch Hours`, `Off-Hours`).
4. **Copy Meeting Summary Action:** Placed in the card header next to `Penalize Local Weekends (Sat/Sun)` so the export action sits immediately beside the scrubber output. Uses `navigator.clipboard.writeText()` with a hidden `<textarea>` + `document.execCommand("copy")` fallback for sandboxed iframes.

### 4.3 24-Hour Interactive Heatmap Scrubber — Key Tradeoffs
* **48 Half-Hour Columns vs. Coarsening Columns by Duration:**
  * *Tradeoff Evaluated:* Coarsening the heatmap into 24 (60-min) or 16 (90-min) columns would prevent users from starting a 60- or 90-minute meeting on `:30` boundaries (such as `19:30 IST` / `09:00 EST`), which are often the highest-overlap windows for `:30`-offset time zones.
  * *Chosen Design:* Keep all **48 half-hour slots** (`00:00`–`23:30`) clickable/draggable, and visually connect **1, 2, or 3 adjacent bars** (`.in-span.span-start` $\rightarrow$ `.span-mid` $\rightarrow$ `.span-end`) for both **active selection** and **pointer hover preview** (`updateHeatmapHoverSpan`), including modulo wrap-around across midnight.
* **Fixed Calendar Day (`00:00–23:30`) with `NOW` Marker vs. Rolling `Now + 24h` Horizon:**
  * *Tradeoff Evaluated:* A rolling 24-hour axis (`Now` $\rightarrow$ `Now + 24h`) avoids past slots on today's view, but makes picking a future date (`Target Meeting Date`) ambiguous, shifts the x-axis anchor every 30 minutes, and causes single bars and Top-5 cards to straddle two different calendar dates.
  * *Chosen Design:* Preserve the predictable `00:00–23:30` calendar-day axis for all dates. When viewing **today** in the reference time zone, tag the current slot with a **`NOW` badge**, subtly dim elapsed slots (`opacity: 0.34`, still clickable for retrospective checks), and filter **Top 5 Windows on This Date** to **upcoming slots (`>= NOW`)** so past times are never recommended.

### 4.4 Two-Column Workspace (Left Sidebar + Distributed Team Roster)
* **Left Sidebar Stack:**
  1. **Top 5 Windows on This Date:** Ranked by weighted fairness score (tie-broken by `Core` count, then fewest `Off-Hours`), with stacked mini-bars and one-click slot jumping.
  2. **Settings:** Houses `Default Hours`, `Light/Dark Mode`, `Backup Team Roster`, and `Import Team Roster`.
* **Distributed Team Roster (Right Main Card):**
  * **Header Actions:** `Show Current Time Slot` (snaps date and slot to the current 30-minute window via `Math.floor(totalMinutes / 30)`) and `+ Add Teammate`.
  * **View Modes:** `Group by Time Zone` (sorted west-to-east by ascending UTC offset), `Group by Squad` (alphabetical with per-squad `Select Only Group` / `Deselect Group` toggle and live `Core / Stretch / Active` summary), and `Flat List (Local Time)` (sortable by Local Time, Availability Tier, or Name A–Z).
  * **Show Selected Only Filter vs. Auto-Sorting Selected Rows to Top:**
    * *Tradeoff Evaluated:* Automatically floating checked rows to the top of the roster on click causes "jumping checkboxes" under the user's cursor, scrambles west-to-east geographic ordering, and creates split-group ambiguity when only part of a time zone is selected.
    * *Chosen Design:* Provide a **`Show Selected Only`** checkbox next to the search filter that hides unselected rows while **100% preserving the active grouping** (`Group by Time Zone`, `Group by Squad`, or `Flat List`) and dynamically recalculating group member counts.
  * **Long Name Truncation:** Uses a flex container on `.member-name` where `.member-name-text` truncates with an ellipsis (`min-width: 0; overflow: hidden`) and `.squad-tag` has `flex-shrink: 0` so squad badges remain visible for long names.

---

## 5. Modals, Data Portability & Safety Controls

1. **Add / Edit Teammate Modal:** Includes searchable IANA time zone dropdown, squad datalist autocomplete, city label, and 24-hour `Core` / `Stretch` start and end time pickers.
2. **Global Working Hours Template Modal:** Updates default working hours for newly added teammates (`Save as Default for New`) or bulk-applies them across the entire roster (`Apply to All N Teammates`).
3. **Smart Import Team Roster Modal (Merge vs. Replace):**
   * Inspects uploaded `.json` files (`{ roster: [...] }` or raw array), reports how many entries are **new** vs. **matching existing** (by `id` or case-insensitive `name`), and lets the user choose:
     * **Merge with Current Roster:** Updates matching teammates in place (preserving internal IDs and active cohort selections) and appends new teammates.
     * **Replace Entire Roster:** Overwrites the roster cleanly for full backup restoration.
4. **Production Guardrails:** Destructive sample-reset and clear-all buttons (`#btnResetSample`, `#btnClearRoster`) are commented out in the HTML header with inline documentation for re-enabling during testing, while their JS handlers remain safely guarded against `null` references.

---

## 6. Future Roadmap (Deferred)

* **Google Workspace Native Integration (Google Apps Script Web App):**
  * Replace browser `localStorage` with a shared Google Sheet backing `Code.gs` + `Index.html` embedded in Google Sites.
  * Query the Google Calendar API (`Calendar.Events.list` / `Calendar.Freebusy.query`) for a selected future date to automatically pull each teammate's configured **Working Hours** and overlay **Busy / Out-of-Office (OOO)** conflicts.
* **Mobile Viewport Polish (`< 600px`):**
  * Auto-scroll the 48-slot heatmap track to center the active slot on mobile screens, expand roster tabs/search inputs to full width, and reflow member rows into a two-line card layout below `520px`.