from __future__ import annotations

from collections import Counter
from gettext import GNUTranslations
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import i18n


class ExtractionTests(unittest.TestCase):
    def extract(self, source: str) -> list[i18n.Entry]:
        return i18n.extract_source(source, "ubuntu/src/test.rs")

    def test_multiline_raw_and_escaped_literals(self) -> None:
        entries = self.extract(
            'fn demo() {\n'
            '    gettext("First line\\nSecond {name}");\n'
            '    gettext("continued\\\n    text");\n'
            '    gettext(r#"Raw "text" with {value:>width$}"#);\n'
            '    gettext("Unicode \\u{1f600} and hex \\x41");\n'
            '}\n'
        )
        self.assertEqual(
            [entry.msgid for entry in entries],
            [
                "First line\nSecond {name}",
                "continuedtext",
                'Raw "text" with {value:>width$}',
                "Unicode 😀 and hex A",
            ],
        )

    def test_gettext_helpers_and_macro_calls(self) -> None:
        entries = self.extract(
            'gettext!("Hello {name}");\n'
            'ngettext("One file", "{count} files", count);\n'
            'pgettext("menu", "Open");\n'
            'npgettext("files", "One file", "{count} files", count);\n'
            'dgettext("domain", "Domain message");\n'
            'dngettext("domain", "One", "Many", n);\n'
            'dpgettext("domain", "verb", "Run");\n'
            'dnpgettext("domain", "items", "One", "Many", n);\n'
            'dcpgettext("domain", "context", "Categorized", LC_MESSAGES);\n'
            'dcnpgettext("domain", "context", "One categorized", "Many categorized", n, LC_MESSAGES);\n'
            'dcgettext("domain", "Category", LC_MESSAGES);\n'
            'dcngettext("domain", "One category", "Many categories", n, LC_MESSAGES);\n'
        )
        self.assertEqual(len(entries), 12)
        self.assertEqual(entries[0].msgid, "Hello {name}")
        self.assertEqual(entries[1].msgid_plural, "{count} files")
        self.assertEqual(entries[2].msgctxt, "menu")
        self.assertEqual(entries[3].msgctxt, "files")
        self.assertEqual(entries[7].msgid_plural, "Many")

    def test_declarations_and_non_code_are_ignored(self) -> None:
        entries = self.extract(
            'fn gettext(message: &str) -> String { message.to_owned() }\n'
            'let text = "gettext(\\"not a call\\")";\n'
            '// gettext("line comment")\n'
            '/* gettext("block comment") /* gettext("nested") */ */\n'
        )
        self.assertEqual(entries, [])

    def test_nonliteral_calls_report_source_location(self) -> None:
        for call in ('gettext(value)', 'gettext(dynamic!())', 'pgettext(context, "Open")',
                     'ngettext("One", plural, n)', 'gettext()'):
            with self.subTest(call=call), self.assertRaisesRegex(
                i18n.CatalogError, r"expected string literals .*ubuntu/src/test\.rs:2"
            ):
                self.extract(f"fn demo() {{\n    {call};\n}}")

    def test_test_only_items_are_ignored(self) -> None:
        entries = self.extract(
            '#[cfg(test)] pub(crate) mod fixtures { fn nested() { gettext("Fixture"); } }\n'
            '#[cfg(test)] mod external;\n'
            '#[test] #[ignore = "not for production"] fn check() { gettext(value); }\n'
            '#[cfg(not(test))] fn release() { gettext("Production"); }\n'
        )
        self.assertEqual([entry.msgid for entry in entries], ["Production"])
        self.assertEqual(i18n.extract_source('gettext("Fixture");', "ubuntu/src/tests.rs"), [])

    def test_gettext_wrapper_forwarding_is_exempt(self) -> None:
        path = "ubuntu/src/i18n.rs"
        self.assertEqual(i18n.extract_source('gettextrs::dgettext(DOMAIN, message);', path), [])
        self.assertEqual(i18n.extract_source('gettextrs::dngettext(DOMAIN, singular, plural, n,);', path), [])
        with self.assertRaises(i18n.CatalogError):
            i18n.extract_source('gettextrs::dgettext(DOMAIN, other);', path)

    def test_crate_root_string_constants_can_be_translated(self) -> None:
        constants = i18n.crate_string_constants(
            'pub(crate) const TOOLTIP: &str = "Tooltip";\n'
            'mod nested { const HIDDEN: &str = "Hidden"; }\n'
            'const ALIAS: &str = TOOLTIP;\n'
        )
        self.assertEqual(constants, {"TOOLTIP": "Tooltip"})
        entries = i18n.extract_source('gettext(crate::TOOLTIP);', "ubuntu/src/test.rs", constants)
        self.assertEqual([entry.msgid for entry in entries], ["Tooltip"])
        with self.assertRaises(i18n.CatalogError):
            i18n.extract_source('gettext(crate::ALIAS);', "ubuntu/src/test.rs", constants)

    def test_project_extraction_keeps_tooltips_and_excludes_test_fixtures(self) -> None:
        entries = i18n.pot_entries()
        by_msgid = {entry.msgid: entry for entry in entries}
        self.assertIn("Quick view", by_msgid)
        self.assertNotIn("One teammate", by_msgid)
        tooltip = by_msgid["Offset is the time difference from the selected reference time zone."]
        self.assertTrue(any(ref.startswith("ubuntu/src/roster_view.rs:") for ref in tooltip.refs))

    def test_nested_calls_in_other_arguments_are_extracted(self) -> None:
        entries = self.extract('ngettext("One", "Many", count(gettext("Nested")));')
        self.assertEqual([entry.msgid for entry in entries], ["One", "Nested"])

    def test_unicode_escape_syntax_is_checked(self) -> None:
        for escape in (r"\uX41}", r"\u{_41}", r"\u{}", r"\u{0000041}", r"\u{D800}", r"\u{110000}"):
            with self.subTest(escape=escape), self.assertRaisesRegex(i18n.CatalogError, "Unicode"):
                self.extract(f'gettext("{escape}");')
        self.assertEqual(self.extract(r'gettext("\u{4_1__}");')[0].msgid, "A")

    def test_duplicate_references_are_merged(self) -> None:
        entries = i18n.merge_entries(
            self.extract('gettext("Repeat"); gettext("Repeat");')
            + self.extract('gettext("Repeat");')
        )
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0].refs, ["ubuntu/src/test.rs:1"])

    def test_singular_plural_conflict_is_rejected(self) -> None:
        with self.assertRaises(i18n.CatalogError):
            i18n.merge_entries(self.extract('gettext("File"); ngettext("File", "Files", n);'))

    def test_c_and_byte_string_literals_are_ignored_without_error(self) -> None:
        entries = self.extract(
            'fn demo() {\n'
            '    let a = c"hello \\xff";\n'
            '    let b = b"bytes \\xff";\n'
            '    let c = cr"raw \\path\\to";\n'
            '    let d = cr#"raw " \\path {x}"#;\n'
            '    let e = br#"raw bytes \\path"#;\n'
            '    gettext("After C strings");\n'
            '}\n'
        )
        self.assertEqual([entry.msgid for entry in entries], ["After C strings"])
        with self.assertRaises(i18n.CatalogError):
            self.extract('gettext("\\xff");')


class CatalogTests(unittest.TestCase):
    def test_po_round_trip(self) -> None:
        entries = [
            i18n.Entry(msgid="", msgstr="Content-Type: text/plain; charset=UTF-8\n", has_msgid=True),
            i18n.Entry(
                msgid="Hello\n{name}",
                msgctxt="greeting",
                msgstr="Translated\n{name}",
                refs=["ubuntu/src/app.rs:10"],
                flags=["rust-format"],
                has_msgid=True,
            ),
            i18n.Entry(
                msgid="One file",
                msgid_plural="{count} files",
                msgstrs={0: "One", 1: "Many"},
                has_msgid=True,
            ),
        ]
        self.assertEqual(i18n.parse_po(i18n.render(entries)), entries)

    def test_french_source_catalog_is_complete(self) -> None:
        pot_path = i18n.PO_DIR / f"{i18n.DOMAIN}.pot"
        po_path = i18n.PO_DIR / "fr.po"
        template = i18n.parse_po(pot_path.read_text(encoding="utf-8"))
        entries = i18n.parse_po(po_path.read_text(encoding="utf-8"))
        self.assertTrue(entries, "fr.po is missing its header")
        header, *messages = entries
        self.assertEqual(header.key(), (None, "", None))
        self.assertNotIn("fuzzy", header.flags)
        headers = i18n.header_values(header)
        self.assertEqual(headers.get("Language"), "fr")
        self.assertRegex(headers.get("Content-Type", ""), r"(?i)\Atext/plain;\s*charset=UTF-8\Z")
        self.assertRegex(
            headers.get("Plural-Forms", ""),
            r"\Anplurals\s*=\s*2\s*;\s*plural\s*=\s*(?:\(\s*n\s*>\s*1\s*\)|n\s*>\s*1)\s*;\Z",
        )
        self.assertCountEqual(
            [entry.key() for entry in messages], [entry.key() for entry in template[1:]]
        )
        seen = set()
        for entry in messages:
            with self.subTest(key=entry.key()):
                key = (entry.msgctxt, entry.msgid)
                self.assertNotIn(key, seen, "duplicate French catalog entry")
                seen.add(key)
                self.assertNotIn("fuzzy", entry.flags)
                if entry.msgid_plural is None:
                    self.assertTrue(entry.msgstr.strip(), "empty msgstr")
                else:
                    self.assertEqual(set(entry.msgstrs), {0, 1})
                    for index, translation in entry.msgstrs.items():
                        self.assertTrue(translation.strip(), f"empty msgstr[{index}]")

    def test_german_source_catalog_is_complete(self) -> None:
        pot_path = i18n.PO_DIR / f"{i18n.DOMAIN}.pot"
        po_path = i18n.PO_DIR / "de.po"
        template = i18n.parse_po(pot_path.read_text(encoding="utf-8"))
        entries = i18n.parse_po(po_path.read_text(encoding="utf-8"))
        self.assertTrue(entries, "de.po is missing its header")
        header, *messages = entries
        self.assertEqual(header.key(), (None, "", None))
        self.assertNotIn("fuzzy", header.flags)
        headers = i18n.header_values(header)
        self.assertEqual(headers.get("Language"), "de")
        self.assertRegex(headers.get("Content-Type", ""), r"(?i)\Atext/plain;\s*charset=UTF-8\Z")
        self.assertRegex(
            headers.get("Plural-Forms", ""),
            r"\Anplurals\s*=\s*2\s*;\s*plural\s*=\s*(?:\(\s*n\s*!=\s*1\s*\)|n\s*!=\s*1)\s*;\Z",
        )
        self.assertCountEqual(
            [entry.key() for entry in messages], [entry.key() for entry in template[1:]]
        )
        seen = set()
        for entry in messages:
            with self.subTest(key=entry.key()):
                key = (entry.msgctxt, entry.msgid)
                self.assertNotIn(key, seen, "duplicate German catalog entry")
                seen.add(key)
                self.assertNotIn("fuzzy", entry.flags)
                if entry.msgid_plural is None:
                    self.assertTrue(entry.msgstr.strip(), "empty msgstr")
                else:
                    self.assertEqual(set(entry.msgstrs), {0, 1})
                    for index, translation in entry.msgstrs.items():
                        self.assertTrue(translation.strip(), f"empty msgstr[{index}]")

    def test_arabic_source_catalog_is_initialized(self) -> None:
        """Arabic catalog is initialized with partial translations awaiting professional translation."""
        po_path = i18n.PO_DIR / "ar.po"
        entries = i18n.parse_po(po_path.read_text(encoding="utf-8"))
        self.assertTrue(entries, "ar.po is missing its header")
        header, *messages = entries
        self.assertEqual(header.key(), (None, "", None))
        headers = i18n.header_values(header)
        self.assertEqual(headers.get("Language"), "ar")
        self.assertRegex(headers.get("Content-Type", ""), r"(?i)\Atext/plain;\s*charset=UTF-8\Z")
        self.assertRegex(
            headers.get("Plural-Forms", ""),
            r"\Anplurals\s*=\s*2\s*;\s*plural\s*=\s*(?:\(\s*n\s*>\s*1\s*\)|n\s*>\s*1)\s*;\Z",
        )

    def test_hebrew_source_catalog_is_initialized(self) -> None:
        """Hebrew catalog is initialized with partial translations awaiting professional translation."""
        po_path = i18n.PO_DIR / "he.po"
        entries = i18n.parse_po(po_path.read_text(encoding="utf-8"))
        self.assertTrue(entries, "he.po is missing its header")
        header, *messages = entries
        self.assertEqual(header.key(), (None, "", None))
        headers = i18n.header_values(header)
        self.assertEqual(headers.get("Language"), "he")
        self.assertRegex(headers.get("Content-Type", ""), r"(?i)\Atext/plain;\s*charset=UTF-8\Z")
        self.assertRegex(
            headers.get("Plural-Forms", ""),
            r"\Anplurals\s*=\s*2\s*;\s*plural\s*=\s*(?:\(\s*n\s*!=\s*1\s*\)|n\s*!=\s*1)\s*;\Z",
        )

    def test_pseudo_locale_preserves_dynamic_templates(self) -> None:
        source = "Hello {name}, {0}: {{literal}} {value:.precision$} {width$} %1$s 100% á"
        translated = i18n.pseudo_text(source)
        self.assertEqual(i18n.placeholders(source), i18n.placeholders(translated))
        self.assertEqual(
            translated,
            "⟦Héĺĺóĺó {name}, {0}: {{ĺítéŕáĺáĺ}} {value:.precision$} {width$} %1$s 100% áá⟧",
        )

    def test_pseudo_expansion_goes_beyond_the_wrappers(self) -> None:
        source = "Stretch these words across the whole dialog."
        translated = i18n.pseudo_text(source)
        self.assertEqual(translated, i18n.pseudo_text(source))
        self.assertGreaterEqual(len(translated[1:-1]), len(source) * 1.25)
        self.assertEqual(i18n.pseudo_text("a I rhythm"), "⟦áá ÍÍ ŕhýthmhm⟧")
        self.assertEqual(i18n.pseudo_text("{} {a} %d %% {{}} 123…"), "⟦{} {a} %d %% {{}} 123…⟧")

    def test_placeholder_reordering_is_allowed_but_loss_is_not(self) -> None:
        entry = i18n.Entry(
            msgid="{first} and {second}",
            msgstr="{second} áńd {first}",
            has_msgid=True,
        )
        i18n.validate_entry(entry, require_translation=True)
        entry.msgstr = "{first} only"
        with self.assertRaises(i18n.CatalogError):
            i18n.validate_entry(entry, require_translation=True)

    def test_nested_and_escaped_template_braces(self) -> None:
        text = "{stray {inner}} {{literal}} {{{wrapped}}} {unfinished"
        self.assertEqual(i18n.placeholders(text), Counter({"{inner}": 1, "{wrapped}": 1}))
        self.assertEqual(
            i18n.pseudo_text(text), "⟦{śtŕáýáý {inner}} {{ĺítéŕáĺáĺ}} {{{wrapped}}} {únfíníśhédhéd⟧"
        )

    def test_percent_prose_is_not_a_format(self) -> None:
        text = "100% complete, 80% of files, %off, %%1$s, %1$s"
        self.assertEqual(i18n.placeholders(text), Counter({"%1$s": 1}))
        self.assertEqual(i18n.pseudo_text(text), "⟦100% ćómpĺétété, 80% óff fíĺéśéś, %ófff, %%1$s, %1$s⟧")
        i18n.validate_entry(i18n.Entry(msgid="100% complete", msgstr="100 % terminé"))

    def test_pseudo_text_preserves_printf_directives_and_escapes(self) -> None:
        text = "Copy %s/%04d %*.*f %2$*3$.*4$f %% %%1$s %%s %%%s done."
        translated = i18n.pseudo_text(text)
        self.assertEqual(translated, "⟦Ćópýý %s/%04d %*.*f %2$*3$.*4$f %% %%1$s %%s %%%s dónéé.⟧")
        expected = Counter({"%s": 2, "%04d": 1, "%*.*f": 1, "%2$*3$.*4$f": 1})
        self.assertEqual(i18n.placeholders(text), expected)
        self.assertEqual(i18n.placeholders(translated), expected)

    def test_plural_placeholders_do_not_assume_english_plural_indices(self) -> None:
        entry = i18n.Entry(
            msgid="{team}: one file",
            msgid_plural="{team}: {count} files",
            msgstrs={0: "{count} Dateien: {team}", 1: "Eine Datei: {team}", 2: "{team}: {count} Dateien"},
        )
        i18n.validate_entry(entry)
        for invalid in ("{count} Dateien", "{team}: {other} Dateien", "{team}: {count} {count} Dateien"):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(i18n.CatalogError, "format placeholders"):
                entry.msgstrs[2] = invalid
                i18n.validate_entry(entry)
        entry.msgstrs = {0: "{team}: one file", 1: "{team}: {count} files"}
        i18n.validate_entry(entry, require_translation=True)
        entry.msgstrs[1] = "{team}: files"
        with self.assertRaisesRegex(i18n.CatalogError, "format placeholders"):
            i18n.validate_entry(entry, require_translation=True)

    def test_extract_check_ignores_only_creation_time(self) -> None:
        entries = [
            i18n.Entry(
                msgid="",
                msgstr="Project-Id-Version: EasyTZ test\nPOT-Creation-Time: 2000-01-01 00:00+0000\n",
                has_msgid=True,
            ),
            i18n.Entry(msgid="Quick meeting", refs=["ubuntu/src/app.rs:1"], has_msgid=True),
        ]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "easytz.pot"
            with patch.object(i18n, "pot_entries", return_value=entries):
                i18n.extract_catalog(False, output)
                text = output.read_text(encoding="utf-8").replace("2000-01-01", "2001-02-03")
                self.assertIn("POT-Creation-Time: 2001-02-03", text)
                output.write_text(text, encoding="utf-8")
                i18n.extract_catalog(True, output)
                for old, new in (("Quick meeting", "Changed meeting"), ("EasyTZ test", "EasyTZ changed")):
                    with self.subTest(field=old), self.assertRaisesRegex(i18n.CatalogError, "stale"):
                        output.write_text(text.replace(old, new), encoding="utf-8")
                        i18n.extract_catalog(True, output)

    def test_quick_view_pseudo_value(self) -> None:
        self.assertEqual(i18n.pseudo_text("Quick view"), "⟦Qúíćķćķ víéww⟧")
        self.assertEqual(i18n.placeholders("{a} {a}"), Counter({"{a}": 2}))

    def test_empty_positional_placeholders_are_tracked(self) -> None:
        self.assertEqual(i18n.placeholders("Files: {} and {}"), Counter({"{}": 2}))
        self.assertEqual(i18n.placeholders("{{}}"), Counter())
        self.assertEqual(i18n.pseudo_text("Files: {}"), "⟦Fíĺéśéś: {}⟧")
        valid = i18n.Entry(msgid="Files: {}", msgstr="Dateien: {}", has_msgid=True)
        i18n.validate_entry(valid, require_translation=True)
        missing = i18n.Entry(msgid="Files: {}", msgstr="Dateien: fertig", has_msgid=True)
        with self.assertRaises(i18n.CatalogError):
            i18n.validate_entry(missing, require_translation=True)

    def test_pseudo_text_preserves_boundary_newlines(self) -> None:
        for leading, trailing in (("", "\n"), ("\n", ""), ("\n\n", "\n\n"), ("\r\n", "\r\n")):
            with self.subTest(leading=leading, trailing=trailing):
                self.assertEqual(i18n.pseudo_text(f"{leading}Line{trailing}"), f"{leading}⟦Ĺínéé⟧{trailing}")
        for text in ("", "\n", "\n\n", "\r\n\r\n"):
            self.assertEqual(i18n.pseudo_text(text), text)
        self.assertEqual(i18n.pseudo_text("First\nSecond"), "⟦Fíŕśtśt\nŚéćóndnd⟧")

    def test_quote_escapes_po_controls_and_rejects_nul(self) -> None:
        text = "a\x1b7b\x07\x0b\x7f0"
        quoted = i18n.quote(text)
        self.assertNotIn("\\u00", quoted)
        self.assertIn("\\033", quoted)
        self.assertIn("\\a", quoted)
        self.assertIn("\\v", quoted)
        self.assertIn("\\177", quoted)
        entries = [
            i18n.Entry(
                msgid="",
                msgstr=(
                    "Project-Id-Version: EasyTZ test\n"
                    "PO-Revision-Date: 2000-01-01 00:00+0000\n"
                    "Last-Translator: EasyTZ test\n"
                    "Language-Team: EasyTZ test\n"
                    "Language: en\n"
                    "MIME-Version: 1.0\n"
                    "Content-Type: text/plain; charset=UTF-8\n"
                    "Content-Transfer-Encoding: 8bit\n"
                ),
                has_msgid=True,
            ),
            i18n.Entry(msgid=text, msgstr=text, has_msgid=True),
        ]
        rendered = i18n.render(entries)
        self.assertEqual(i18n.parse_po(rendered), entries)
        with self.assertRaises(i18n.CatalogError):
            i18n.quote("a\0b")
        msgfmt = shutil.which("msgfmt")
        if msgfmt:
            with tempfile.TemporaryDirectory() as directory:
                po_path = Path(directory) / "controls.po"
                mo_path = Path(directory) / "controls.mo"
                po_path.write_text(rendered, encoding="utf-8")
                i18n.compile_catalog(msgfmt, po_path, mo_path)
                self.assertTrue(mo_path.is_file())

    def test_forbidden_locales_rejected_case_insensitively(self) -> None:
        for locale in ("zz", "ZZ", "Zz", "zz_ZZ", "ZZ_foo", "zz-Latn", "qps", "QPS", "qps-ploc", "QPS-Ploc"):
            self.assertTrue(i18n.is_forbidden_locale(locale), locale)
        for locale in ("en", "en_US", "fr", "sr@latin", "zza"):
            self.assertFalse(i18n.is_forbidden_locale(locale), locale)

    def test_validate_rejects_forbidden_source_locale_before_compilation(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            po_dir = Path(directory)
            for locale in ("ZZ", "QPS-Ploc", "has space"):
                catalog = po_dir / f"{locale}.po"
                catalog.touch()
                with self.subTest(locale=locale), patch.object(i18n, "PO_DIR", po_dir):
                    with self.assertRaisesRegex(i18n.CatalogError, "invalid or test-only locale"):
                        i18n.validate_catalogs()
                catalog.unlink()

    @unittest.skipUnless(shutil.which("dpkg-deb"), "dpkg-deb is required")
    def test_package_checks_archive_paths_and_types(self) -> None:
        with tempfile.TemporaryDirectory(prefix="i18n package ") as directory:
            root = Path(directory)
            tree = root / "tree"
            control = tree / "DEBIAN" / "control"
            control.parent.mkdir(parents=True)
            control.write_text(
                "Package: easytz-test\nVersion: 1\nArchitecture: all\n"
                "Maintainer: EasyTZ Test\nDescription: catalog fixture\n",
                encoding="utf-8",
            )
            po_dir = root / "po"
            po_dir.mkdir()
            (po_dir / "fr.po").touch()
            deb = root / "test package.deb"
            mo = tree / "usr/share/locale/fr/LC_MESSAGES/easytz.mo"
            mo.parent.mkdir(parents=True)
            mo.touch()
            (tree / "catalog link").symlink_to(mo.relative_to(tree))

            def check() -> None:
                subprocess.run(["dpkg-deb", "--build", str(tree), str(deb)], check=True, capture_output=True)
                i18n.package_catalogs(deb)

            with patch.object(i18n, "PO_DIR", po_dir):
                check()
                extra = tree / "usr/share/locale/extra space/LC_MESSAGES/easytz.mo"
                extra.parent.mkdir(parents=True)
                extra.touch()
                with self.assertRaisesRegex(i18n.CatalogError, "package catalogs differ: .*extra space"):
                    check()
                extra.unlink()
                nested = tree / "opt/extra space/share/locale/QPS-Ploc/LC_MESSAGES/easytz.mo"
                nested.parent.mkdir(parents=True)
                nested.symlink_to("missing target")
                with self.assertRaisesRegex(i18n.CatalogError, "test-only locales packaged: .*QPS-Ploc"):
                    check()
                nested.unlink()
                mo.unlink()
                mo.symlink_to("missing target")
                with self.assertRaisesRegex(i18n.CatalogError, "package catalogs must be regular files"):
                    check()

    @unittest.skipUnless(shutil.which("msgfmt"), "msgfmt is required")
    def test_pseudo_catalog_compiles_outside_root(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            out_dir = Path(directory) / "full"
            i18n.pseudo_catalog(out_dir)
            mo_path = out_dir / i18n.PSEUDO_LOCALE / "LC_MESSAGES" / f"{i18n.DOMAIN}.mo"
            self.assertTrue(mo_path.is_file())
            self.assertIn(mo_path.read_bytes()[:4], {b"\xde\x12\x04\x95", b"\x95\x04\x12\xde"})
            lookup_dir = Path(directory) / "lookup"
            i18n.pseudo_catalog(lookup_dir, only={"Quick view"})
            lookup_mo = lookup_dir / i18n.PSEUDO_LOCALE / "LC_MESSAGES" / f"{i18n.DOMAIN}.mo"
            with lookup_mo.open("rb") as stream:
                catalog = GNUTranslations(stream)
            self.assertEqual(catalog.gettext("Quick view"), "⟦Qúíćķćķ víéww⟧")
            self.assertEqual(catalog.gettext("Quick meeting"), "Quick meeting")


if __name__ == "__main__":
    unittest.main()
