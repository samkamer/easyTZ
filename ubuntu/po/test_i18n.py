from __future__ import annotations

from collections import Counter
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

    def test_nonliteral_calls_and_non_code_are_ignored(self) -> None:
        entries = self.extract(
            'fn gettext(message: &str) -> String { message.to_owned() }\n'
            'fn demo(value: &str) {\n'
            '    gettext(value);\n'
            '    gettext(dynamic!());\n'
            '    let text = "gettext(\\"not a call\\")";\n'
            '}\n'
            '// gettext("line comment")\n'
            '/* gettext("block comment") /* gettext("nested") */ */\n'
        )
        self.assertEqual(entries, [])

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

    def test_pseudo_locale_preserves_dynamic_templates(self) -> None:
        source = "Hello {name}, {0}: {{literal}} {value:.precision$} {width$} %1$s 100% á"
        translated = i18n.pseudo_text(source)
        self.assertEqual(i18n.placeholders(source), i18n.placeholders(translated))
        self.assertIn("{name}", translated)
        self.assertIn("{0}", translated)
        self.assertIn("{value:.precision$}", translated)
        self.assertIn("%1$s", translated)
        self.assertTrue(translated.startswith("⟦"))
        self.assertTrue(translated.endswith("⟧"))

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

    def test_extract_check_ignores_only_creation_time(self) -> None:
        entries = [
            i18n.Entry(msgid="", msgstr="Project-Id-Version: EasyTZ test\n", has_msgid=True),
            i18n.Entry(msgid="Quick meeting", refs=["ubuntu/src/app.rs:1"], has_msgid=True),
        ]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "easytz.pot"
            with patch.object(i18n, "pot_entries", return_value=entries):
                i18n.extract_catalog(False, output)
                i18n.extract_catalog(True, output)
            text = output.read_text(encoding="utf-8")
            output.write_text(text.replace("Quick meeting", "Changed meeting"), encoding="utf-8")
            with patch.object(i18n, "pot_entries", return_value=entries):
                with self.assertRaises(i18n.CatalogError):
                    i18n.extract_catalog(True, output)

    def test_quick_view_pseudo_value(self) -> None:
        self.assertEqual(i18n.pseudo_text("Quick view"), "⟦Qúíćķ víéw⟧")
        self.assertEqual(i18n.placeholders("{a} {a}"), Counter({"{a}": 2}))

    def test_empty_positional_placeholders_are_tracked(self) -> None:
        self.assertEqual(i18n.placeholders("Files: {} and {}"), Counter({"{}": 2}))
        self.assertEqual(i18n.placeholders("{{}}"), Counter())
        self.assertEqual(i18n.pseudo_text("Files: {}"), "⟦Fíĺéś: {}⟧")
        valid = i18n.Entry(msgid="Files: {}", msgstr="Dateien: {}", has_msgid=True)
        i18n.validate_entry(valid, require_translation=True)
        missing = i18n.Entry(msgid="Files: {}", msgstr="Dateien: fertig", has_msgid=True)
        with self.assertRaises(i18n.CatalogError):
            i18n.validate_entry(missing, require_translation=True)

    def test_pseudo_text_preserves_boundary_newlines(self) -> None:
        self.assertEqual(i18n.pseudo_text("Line\n"), "⟦Ĺíné⟧\n")
        self.assertEqual(i18n.pseudo_text("\nLine"), "\n⟦Ĺíné⟧")
        self.assertEqual(i18n.pseudo_text("\nLine\n"), "\n⟦Ĺíné⟧\n")
        self.assertEqual(i18n.pseudo_text("\n"), "\n⟦⟧\n")
        self.assertEqual(i18n.pseudo_text("First\nSecond"), "⟦Fíŕśt\nŚéćónd⟧")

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
        for locale in ("ZZ", "QPS-Ploc"):
            fake = subprocess.CompletedProcess(
                args=["dpkg-deb", "--contents", "fake.deb"],
                returncode=0,
                stdout=f"-rw-r--r-- root/root 100 2026-01-01 00:00 ./usr/share/locale/{locale}/LC_MESSAGES/easytz.mo\n",
            )
            with patch.object(i18n.subprocess, "run", return_value=fake):
                with self.assertRaisesRegex(i18n.CatalogError, "test-only locales packaged"):
                    i18n.package_catalogs(Path("fake.deb"))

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
            self.assertTrue(lookup_mo.is_file())


if __name__ == "__main__":
    unittest.main()
