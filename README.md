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

Requires Rust (`>= 1.85`), Python 3, GNU gettext (`msgfmt`, `msginit`, `msgmerge`, and `msgattrib`), and development headers for GTK 4 and libadwaita (`libgtk-4-dev`, `libadwaita-1-dev`):

```bash
cargo test --workspace --locked
./ubuntu/build-deb.sh
```

### Translation catalogs

English source strings are the message IDs. French (`fr`, issue #18), German (`de`, issue #19), Arabic (`ar`, issue #20), and Hebrew (`he`, issue #21) catalogs are included: `ubuntu/po/fr.po`, `ubuntu/po/de.po`, `ubuntu/po/ar.po`, and `ubuntu/po/he.po` are built into the Ubuntu `.deb`. French, German, and Arabic/Hebrew RTL are verified in automated tests. The tracked source template is `ubuntu/po/easytz.pot`. The `zz` pseudo-locale is generated under `target/` for testing only and must not be added to `ubuntu/po/` or packaged. Copied meeting summaries intentionally remain English; locale-aware date/time formatting is deferred.

**Note on Arabic and Hebrew:** Initial catalogs are initialized with partial translations. Professional translators are needed to complete all 587 message IDs. See `ubuntu/po/TRANSLATION_GUIDE_AR_HE.md` for the translation workflow and terminology reference.

To update French, German, Arabic, or Hebrew after source strings change, refresh the template and merge it into the existing catalog from the repository root (using `locale=fr` for French, `locale=de` for German, `locale=ar` for Arabic, or `locale=he` for Hebrew):

```bash
locale=fr  # or de for German
catalog="ubuntu/po/$locale.po"
python3 ubuntu/po/i18n.py extract &&
  msgmerge --update --backup=none "$catalog" ubuntu/po/easytz.pot &&
  msgattrib --no-obsolete --output-file="$catalog" "$catalog"
```

`i18n.py` rejects obsolete `#~` entries. `msgmerge` may leave them behind even with `--no-fuzzy-matching`; the `msgattrib --no-obsolete` step strips them from the merged catalog. Review the catalog diff before submitting it.

To add a language, use `fr.po` as a reference for catalog structure and UI context, but initialize a fresh catalog from the template. Replace `YOUR_LOCALE` with the target locale identifier and translate the `msgstr` values:

```bash
locale=YOUR_LOCALE
msginit --no-translator --input=ubuntu/po/easytz.pot \
  --locale="$locale" --output-file="ubuntu/po/$locale.po"
```

For subsequent updates, use the merge and cleanup commands above with your locale. Review `fuzzy` entries (clear the flag only after checking the translation), fill new empty translations, and check terminology in context, especially compact labels, tooltips, and accessible names. Preserve every `{name}`, `{count}`, and positional/printf placeholder and its occurrence count; reorder only where the format allows it. Do not translate message IDs or IANA time-zone identifiers. Keep the target language's `Plural-Forms` header and fill every required `msgstr[n]`. In French, review counts 0, 1, and 2: the rule `nplurals=2; plural=(n > 1);` uses form 0 for 0 and 1, and form 1 for 2 and above. Review explicit zero-count messages separately. Use `ngettext` in source for count-dependent English text rather than concatenating translated fragments.

Validate the template and all real-language source catalogs, and run the catalog tool tests with:

```bash
python3 ubuntu/po/i18n.py extract --check
python3 ubuntu/po/i18n.py validate
python3 -m unittest discover -s ubuntu/po -p 'test_*.py' -v
```

`validate` checks catalog syntax, stale message IDs, placeholder preservation, and GNU `msgfmt --check --check-format`; it also compiles catalogs into `target/i18n/validate/`. The generic validator permits empty translations (which fall back to English), but the French completeness test requires a non-fuzzy translation for every template message and all its plural forms. To compile one catalog explicitly (use `locale=fr` for French):

```bash
mkdir -p "target/i18n/manual/$locale/LC_MESSAGES"
msgfmt --check --check-format \
  --output-file="target/i18n/manual/$locale/LC_MESSAGES/easytz.mo" \
  "ubuntu/po/$locale.po"
```

### Test French, German, Arabic, and Hebrew

Run the automated French GTK workflow without installing the catalog system-wide (requires `msgfmt`, `en_US.UTF-8`, and Xvfb):

```bash
env GTK_A11Y=none xvfb-run -a cargo test -p easytz --locked -- \
  --ignored --exact tests::french_gtk_workflow
```

The test compiles `fr.po` into a temporary locale directory. It checks selected planner and roster strings and Quick Meeting horizontal fit at 360, 480, 640, and 1240 px. German, Arabic, and Hebrew tests follow the same pattern (once their translations are complete).

For a quick lookup and plural smoke check without installing anything system-wide, compile with `locale=fr` as above, then run these from the repository root (or use `locale=de`, `locale=ar`, or `locale=he`). Use an available non-`C` UTF-8 locale (see `locale -a`); it need not match the target language because `LANGUAGE=<locale>` selects the catalog:

```bash
export TEXTDOMAINDIR="$PWD/target/i18n/manual"
LC_ALL=en_US.UTF-8 LANGUAGE=fr gettext -d easytz 'Quick view'; printf '\n'
for count in 0 1 2; do
  LC_ALL=en_US.UTF-8 LANGUAGE=fr ngettext -d easytz \
    '{count} teammate' '{count} teammates' "$count"
  printf '\n'
done
unset TEXTDOMAINDIR
```

Check that lookup returns the target language rather than the English IDs and that plurals use the correct forms. `ngettext` returns the template; EasyTZ substitutes `{count}` at runtime. `TEXTDOMAINDIR` here is for the command-line tools, not the EasyTZ app, which binds to `/usr/share/locale`. For interactive review without changing your host, install the built `.deb` in a disposable Ubuntu desktop VM and launch `LC_ALL=en_US.UTF-8 LANGUAGE=fr easytz` there (with that base locale available). If the package is already installed, the same command selects its French catalog; quit any running EasyTZ instance first.

Automated French lookup and GTK width checks cover selected strings and widget geometry, not translation quality or a visual or assistive-technology review. Manual review is complete: wording and clipping/wrapping at compact and desktop widths, keyboard focus and navigation, and an Orca screen-reader pass in both French and English all passed. One keyboard focus issue found in that pass is tracked in issue #29 and does not block release. German localization is complete; full manual review is deferred to a future release. Arabic and Hebrew translations are initialized; professional translation is needed to complete all message IDs (see `ubuntu/po/TRANSLATION_GUIDE_AR_HE.md`).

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

The generated `zz` pseudo-locale accents ASCII letters, deterministically expands each alphabetic word by at least 25% (repeating its trailing `ceil(len / 4)` characters while leaving placeholders, digits, and punctuation unexpanded), and wraps core text in `⟦`/`⟧` delimiters while preserving boundary newlines and format placeholders. The Python unit tests (`ubuntu/po/test_i18n.py`) verify this expansion and placeholder handling. `tests::full_pseudo_locale_ui_and_english_fallback` runs in two subprocesses (`pseudo` against `target/i18n` and `fallback` against a missing catalog directory) to verify translated planner and Quick Meeting strings, markup escaping, localized engine validation errors, English fallback, and that copied meeting summaries remain English by design. That lookup test does **not** assert layout fit, overflow, truncation, or wrapping. The separate `tests::pseudo_quick_meeting_fits_compact_widths` test checks Quick Meeting horizontal fit at 360, 480, 640, and 1240 px. Neither targeted check replaces visual inspection or proves that arbitrarily long real translations fit.

For an interactive pseudo-locale run to visually inspect layout, truncation, and wrapping with the expanded text, temporarily install the generated catalog, launch with an available UTF-8 base locale, and remove the test catalog afterward:

```bash
sudo install -Dm644 target/i18n/zz/LC_MESSAGES/easytz.mo \
  /usr/share/locale/zz/LC_MESSAGES/easytz.mo
LC_ALL=en_US.UTF-8 LANGUAGE=zz cargo run -p easytz
sudo rm /usr/share/locale/zz/LC_MESSAGES/easytz.mo
```

### Packaging translation catalogs

`ubuntu/build-deb.sh` auto-discovers `ubuntu/po/*.po` and installs the compiled catalogs in the `.deb`. French is included at `usr/share/locale/fr/LC_MESSAGES/easytz.mo` and German at `usr/share/locale/de/LC_MESSAGES/easytz.mo`; no per-language packaging change is needed. The script rejects test-only `zz`/`qps` locale names. Build and verify that the package contains exactly the expected regular catalog files and no pseudo-locale:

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

It forces GTK right-to-left direction and checks direction inheritance, mirrored navigation order, horizontal containment, and breakpoint orientation in the planner at 360, 640, and 1240 px. It also checks direction, mirrored navigation, and horizontal containment in Quick Meeting at 360, 480, 640, and 1240 px. The existing CI GTK loop runs this ignored test in its own process. This is targeted coverage, not a declaration that every view or future RTL translation is complete.

For manual verification, generate an RTL locale such as `ar_EG.UTF-8`, then run `LC_ALL=ar_EG.UTF-8 cargo run -p easytz`. No Arabic translation is added; the English interface is only being exercised with RTL layout. Repeat at narrow and wide sizes, with long pseudo-locale text where useful, and inspect alignment, navigation icons, truncation, wrapping, scrolling, keyboard order, popovers, and dialogs. Before claiming broader RTL readiness, manually cover Roster, Settings, Quick view/tray, Calendar handoff, all themes and contrast modes, and actual translator-reviewed bidirectional text. Report untested areas explicitly.

## Project layout

- `engine/` — Shared Rust scheduling engine (`easytz-engine`), IANA rules via bundled `jiff-tzdb`, and RC02-compatible JSON import/export.
- `ubuntu/` — Native GTK4 / libadwaita desktop app and Debian packaging script. Its `src/state.rs` owns shared planner state, `app.rs` owns lifecycle and GTK wiring, `actions.rs` handles commands and dialogs, `views.rs` renders the planner, and `widgets.rs` provides shared UI builders.
- `easytz_native_apps_specification.md` — Product and technical specification for Ubuntu and planned mobile apps.
- `easytz_easy_timezone_sync_for_global_teams vRC02.html` — Original single-file web version.
