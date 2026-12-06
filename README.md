# EasyTZ

EasyTZ is an offline, local-first meeting planner for distributed teams. It ranks 30, 60, and 90 minute windows by working-hour fit across squads and named teammates rather than showing only city clocks.

## Ubuntu desktop app

### Install

Download the `.deb` package from [GitHub Releases](https://github.com/samkamer/easyTZ/releases) and install it:

```bash
sudo apt install ./easytz_1.1.1_amd64.deb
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

Requires Rust (`>= 1.85`), Python 3, GNU gettext (`msgfmt`, `msginit`, and `msgmerge`), and development headers for GTK 4 and libadwaita (`libgtk-4-dev`, `libadwaita-1-dev`):

```bash
cargo test --workspace --locked
./ubuntu/build-deb.sh
```

### Translation catalogs

English source strings are the message IDs. The tracked template is `ubuntu/po/easytz.pot`; each future real language belongs in `ubuntu/po/<locale>.po`. No real-language catalogs are shipped yet. The `zz` pseudo-locale is generated under `target/` for testing only and must not be added to `ubuntu/po/` or packaged.

After changing a `gettext`/`ngettext` source string, regenerate the template:

```bash
python3 ubuntu/po/i18n.py extract
```

To add a language, replace `YOUR_LOCALE` with its locale identifier, create its catalog, and translate the `msgstr` values:

```bash
locale=YOUR_LOCALE
msginit --no-translator --input=ubuntu/po/easytz.pot \
  --locale="$locale" --output-file="ubuntu/po/$locale.po"
```

When the template changes, merge it into that existing catalog without discarding translations:

```bash
python3 ubuntu/po/i18n.py extract
msgmerge --update --backup=none "ubuntu/po/$locale.po" ubuntu/po/easytz.pot
```

Review `fuzzy` entries and new empty translations. Keep every `{name}`, `{count}`, positional/printf placeholder, and its occurrence count intact; placeholders may be reordered when the target grammar requires it. Do not translate message IDs, placeholders, or IANA time-zone identifiers. Plural catalogs need the language's correct `Plural-Forms` header and every required `msgstr[n]` form. Use `ngettext` in source for count-dependent English text rather than concatenating translated fragments.

Validate the template and all real-language source catalogs, and run the catalog tool tests with:

```bash
python3 ubuntu/po/i18n.py extract --check
python3 ubuntu/po/i18n.py validate
python3 -m unittest discover -s ubuntu/po -p 'test_*.py' -v
```

`validate` checks catalog syntax, stale message IDs, placeholder preservation, and GNU `msgfmt --check --check-format`; it also compiles catalogs into `target/i18n/validate/`. It intentionally permits an empty real-language translation, which falls back to English. To compile one catalog explicitly:

```bash
mkdir -p "target/i18n/manual/$locale/LC_MESSAGES"
msgfmt --check --check-format \
  --output-file="target/i18n/manual/$locale/LC_MESSAGES/easytz.mo" \
  "ubuntu/po/$locale.po"
```

The development app loads installed catalogs from `/usr/share/locale`; files under `target/i18n/` are test/build artifacts, not an application locale search path.

### Pseudo-locale verification

Generate the complete test-only catalog (`target/i18n/zz/LC_MESSAGES/easytz.mo`) and run its GTK workflow test from the repository root:

```bash
python3 ubuntu/po/i18n.py pseudo
env GTK_A11Y=none xvfb-run -a cargo test -p easytz --locked -- \
  --ignored --exact tests::full_pseudo_locale_ui_and_english_fallback
```

To also run the single-entry lookup and untranslated-fallback check used in CI:

```bash
python3 ubuntu/po/i18n.py pseudo --output-dir target/i18n/lookup --only 'Quick view'
env GTK_A11Y=none \
  EASYTZ_TEST_LOCALE_DIR="$PWD/target/i18n/lookup" \
  EASYTZ_TEST_EXPECTED='⟦Qúíćķćķ víéww⟧' \
  EASYTZ_TEST_EXPECTED_SINGULAR='One teammate' \
  EASYTZ_TEST_EXPECTED_PLURAL='{count} teammates' \
  LC_ALL=en_US.UTF-8 LANGUAGE=zz \
  xvfb-run -a cargo test -p easytz --locked -- \
  --ignored --exact i18n::tests::catalog_lookup_in_planner
```

The generated `zz` pseudo-locale accents ASCII letters, deterministically expands each alphabetic word by at least 25% (repeating its trailing `ceil(len / 4)` characters while leaving placeholders, digits, and punctuation unexpanded), and wraps core text in `⟦`/`⟧` delimiters while preserving boundary newlines and format placeholders. The Python unit tests (`ubuntu/po/test_i18n.py`) verify this expansion and placeholder handling. `tests::full_pseudo_locale_ui_and_english_fallback` runs in two subprocesses (`pseudo` against `target/i18n` and `fallback` against a missing catalog directory) to verify translated planner and Quick Meeting strings, markup escaping, localized engine validation errors, English fallback, and that copied meeting summaries remain English by design. It does **not** assert layout fit, overflow, truncation, or wrapping under expanded text, nor does 25% word expansion prove that arbitrarily long real translations fit. Locale-aware date formatting is future work.

For an interactive pseudo-locale run to visually inspect layout, truncation, and wrapping with the expanded text, temporarily install the generated catalog, launch with an available UTF-8 base locale, and remove the test catalog afterward:

```bash
sudo install -Dm644 target/i18n/zz/LC_MESSAGES/easytz.mo \
  /usr/share/locale/zz/LC_MESSAGES/easytz.mo
LC_ALL=en_US.UTF-8 LANGUAGE=zz cargo run -p easytz
sudo rm /usr/share/locale/zz/LC_MESSAGES/easytz.mo
```

### Packaging translation catalogs

`ubuntu/build-deb.sh` compiles every `ubuntu/po/*.po` file to `usr/share/locale/<locale>/LC_MESSAGES/easytz.mo` in the `.deb`. It rejects test-only `zz`/`qps` locale names. Build and verify that the package contains exactly the expected regular catalog files and no pseudo-locale:

```bash
./ubuntu/build-deb.sh
python3 ubuntu/po/i18n.py package target/deb/easytz_*_amd64.deb
```

Use the package's actual architecture suffix instead of `amd64` when building on another architecture.

### RTL verification

Run the automated GTK RTL workflow with:

```bash
env GTK_A11Y=none xvfb-run -a cargo test -p easytz --locked -- \
  --ignored --exact tests::rtl_planner_and_quick_meeting_layout
```

It forces GTK right-to-left direction and checks direction inheritance, mirrored navigation order, horizontal containment, and breakpoint orientation in the planner at 360, 640, and 1240 px. It also checks direction, mirrored navigation, and horizontal containment in Quick Meeting's wide layout at 640 px. The existing CI GTK loop runs this ignored test in its own process. Narrow Quick Meeting is not yet width-verified: exploratory Ubuntu 24.04 runs reported a 446 px toolbar request with 350 px available at 360 px and toolbar overflow at 480 px. These need a separate layout fix. This is targeted coverage, not a declaration that every view or future RTL translation is complete.

For manual verification, generate an RTL locale such as `ar_EG.UTF-8`, then run `LC_ALL=ar_EG.UTF-8 cargo run -p easytz`. No Arabic translation is added; the English interface is only being exercised with RTL layout. Repeat at narrow and wide sizes, with long pseudo-locale text where useful, and inspect alignment, navigation icons, truncation, wrapping, scrolling, keyboard order, popovers, and dialogs. Before claiming broader RTL readiness, manually cover Roster, Settings, Quick view/tray, Calendar handoff, all themes and contrast modes, and actual translator-reviewed bidirectional text. Report untested areas explicitly.

## Project layout

- `engine/` — Shared Rust scheduling engine (`easytz-engine`), IANA rules via bundled `jiff-tzdb`, and RC02-compatible JSON import/export.
- `ubuntu/` — Native GTK4 / libadwaita desktop app and Debian packaging script. Its `src/state.rs` owns shared planner state, `app.rs` owns lifecycle and GTK wiring, `actions.rs` handles commands and dialogs, `views.rs` renders the planner, and `widgets.rs` provides shared UI builders.
- `easytz_native_apps_specification.md` — Product and technical specification for Ubuntu and planned mobile apps.
- `easytz_easy_timezone_sync_for_global_teams vRC02.html` — Original single-file web version.
