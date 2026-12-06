#!/usr/bin/env python3
from __future__ import annotations

import argparse
import ast
from collections import Counter
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[2]
PO_DIR = ROOT / "ubuntu" / "po"
DOMAIN = "easytz"
PSEUDO_LOCALE = "zz"
KEYWORDS = {
    "gettext": (None, 0, None),
    "ngettext": (None, 0, 1),
    "pgettext": (0, 1, None),
    "npgettext": (0, 1, 2),
    "dgettext": (None, 1, None),
    "dngettext": (None, 1, 2),
    "dpgettext": (1, 2, None),
    "dnpgettext": (1, 2, 3),
    "dcpgettext": (1, 2, None),
    "dcnpgettext": (1, 2, 3),
    "dcgettext": (None, 1, None),
    "dcngettext": (None, 1, 2),
}
PRINTF_POSITION = r"[1-9][0-9]*\$"
PRINTF_TYPE = r"(?:hh|h|ll|l|L|q|j|z|Z|t)?[diuoxXfFeEgGaAcspn]"
PRINTF_DIRECTIVE = (
    rf"(?:{PRINTF_POSITION}[-+0 #'I]*(?:[0-9]*|\*{PRINTF_POSITION})"
    rf"(?:\.(?:[0-9]*|\*{PRINTF_POSITION}))?{PRINTF_TYPE}"
    rf"|[-+0 #'I]*(?:[0-9]*|\*)(?:\.(?:[0-9]*|\*))?{PRINTF_TYPE}(?![^\W\d_]))"
)
TEMPLATE = re.compile(r"\{\{|\}\}|\{[^{}]*\}|" rf"%%{PRINTF_DIRECTIVE}?|%{PRINTF_DIRECTIVE}")


class CatalogError(Exception):
    pass


@dataclass(frozen=True)
class Token:
    kind: str
    value: str
    line: int


@dataclass
class Entry:
    msgid: str = ""
    msgctxt: str | None = None
    msgid_plural: str | None = None
    msgstr: str = ""
    msgstrs: dict[int, str] = field(default_factory=dict)
    refs: list[str] = field(default_factory=list)
    flags: list[str] = field(default_factory=list)
    has_msgid: bool = field(default=False, compare=False)

    def key(self) -> tuple[str | None, str, str | None]:
        return self.msgctxt, self.msgid, self.msgid_plural


def raw_string(source: str, start: int) -> tuple[int, int, str, str] | None:
    if source.startswith(("br", "cr"), start):
        prefix_end = start + 2
        kind = "other"
    elif source.startswith("r", start):
        prefix_end = start + 1
        kind = "string"
    else:
        return None
    cursor = prefix_end
    while cursor < len(source) and source[cursor] == "#":
        cursor += 1
    if cursor >= len(source) or source[cursor] != '"':
        return None
    hashes = cursor - prefix_end
    cursor += 1
    value_start = cursor
    terminator = '"' + "#" * hashes
    end = source.find(terminator, cursor)
    if end < 0:
        raise CatalogError(f"unterminated raw string at line {source.count(chr(10), 0, start) + 1}")
    return end + len(terminator), value_start, source[value_start:end], kind


def quoted_string(
    source: str, start: int, line: int, allow_non_ascii_hex: bool = False
) -> tuple[int, int, str]:
    cursor = start + 1
    value: list[str] = []
    escapes = {
        "n": "\n",
        "r": "\r",
        "t": "\t",
        "\\": "\\",
        "0": "\0",
        "'": "'",
        '"': '"',
    }
    while cursor < len(source):
        char = source[cursor]
        if char == '"':
            return cursor + 1, line, "".join(value)
        if char == "\n":
            value.append(char)
            line += 1
            cursor += 1
            continue
        if char != "\\":
            value.append(char)
            cursor += 1
            continue
        cursor += 1
        if cursor >= len(source):
            break
        char = source[cursor]
        if char == "\n":
            line += 1
            cursor += 1
            while cursor < len(source) and source[cursor] in " \t\n":
                if source[cursor] == "\n":
                    line += 1
                cursor += 1
            continue
        if char in escapes:
            value.append(escapes[char])
            cursor += 1
            continue
        if char == "x":
            digits = source[cursor + 1 : cursor + 3]
            if len(digits) != 2 or not re.fullmatch(r"[0-9A-Fa-f]{2}", digits):
                raise CatalogError(f"invalid hexadecimal escape at line {line}")
            codepoint = int(digits, 16)
            if not allow_non_ascii_hex and codepoint > 0x7F:
                raise CatalogError(f"non-ASCII hexadecimal escape at line {line}")
            value.append(chr(codepoint))
            cursor += 3
            continue
        if char == "u":
            if not source.startswith("{", cursor + 1):
                raise CatalogError(f"invalid Unicode escape at line {line}")
            end = source.find("}", cursor + 2)
            if end < 0:
                raise CatalogError(f"unterminated Unicode escape at line {line}")
            digits = source[cursor + 2 : end]
            if not re.fullmatch(r"(?:[0-9A-Fa-f]_*){1,6}", digits):
                raise CatalogError(f"invalid Unicode escape at line {line}")
            codepoint = int(digits.replace("_", ""), 16)
            if codepoint > 0x10FFFF or 0xD800 <= codepoint <= 0xDFFF:
                raise CatalogError(f"invalid Unicode scalar at line {line}")
            value.append(chr(codepoint))
            cursor = end + 1
            continue
        raise CatalogError(f"invalid string escape \\{char} at line {line}")
    raise CatalogError(f"unterminated string at line {line}")


def scan(source: str) -> list[Token]:
    source = source.replace("\r\n", "\n").replace("\r", "\n")
    tokens: list[Token] = []
    cursor = 0
    line = 1
    while cursor < len(source):
        char = source[cursor]
        if char.isspace():
            if char == "\n":
                line += 1
            cursor += 1
            continue
        if source.startswith("//", cursor):
            end = source.find("\n", cursor + 2)
            cursor = len(source) if end < 0 else end
            continue
        if source.startswith("/*", cursor):
            depth = 1
            end = cursor + 2
            while end < len(source) and depth:
                if source.startswith("/*", end):
                    depth += 1
                    end += 2
                elif source.startswith("*/", end):
                    depth -= 1
                    end += 2
                else:
                    if source[end] == "\n":
                        line += 1
                    end += 1
            if depth:
                raise CatalogError(f"unterminated block comment at line {line}")
            cursor = end
            continue
        raw = raw_string(source, cursor)
        if raw:
            end, _, value, kind = raw
            token_line = line
            line += source[cursor:end].count("\n")
            tokens.append(Token(kind, value, token_line))
            cursor = end
            continue
        prefix = 0
        kind = "string"
        if char == '"':
            prefix = 1
        elif source.startswith(('b"', 'c"'), cursor):
            prefix = 2
            kind = "other"
        if prefix:
            token_line = line
            end, line, value = quoted_string(
                source, cursor + prefix - 1, line, allow_non_ascii_hex=kind == "other"
            )
            tokens.append(Token(kind, value, token_line))
            cursor = end
            continue
        if char == "'" or source.startswith("b'", cursor):
            quote = cursor if char == "'" else cursor + 1
            ident_end = quote + 1
            if ident_end < len(source) and (source[ident_end].isalpha() or source[ident_end] == "_"):
                ident_end += 1
                while ident_end < len(source) and (source[ident_end].isalnum() or source[ident_end] == "_"):
                    ident_end += 1
                if ident_end >= len(source) or source[ident_end] != "'":
                    cursor = quote + 1
                    continue
            end = quote + 1
            while end < len(source):
                if source[end] == "\\":
                    end += 2
                    continue
                if source[end] == "'":
                    end += 1
                    break
                end += 1
            else:
                raise CatalogError(f"unterminated character literal at line {line}")
            tokens.append(Token("other", source[cursor:end], line))
            cursor = end
            continue
        if char.isalpha() or char == "_":
            end = cursor + 1
            while end < len(source) and (source[end].isalnum() or source[end] == "_"):
                end += 1
            tokens.append(Token("ident", source[cursor:end], line))
            cursor = end
            continue
        tokens.append(Token("punct", char, line))
        cursor += 1
    return tokens


def arguments(tokens: list[Token], opening: int) -> list[list[Token]] | None:
    stack = ["("]
    current: list[Token] = []
    result: list[list[Token]] = []
    pairs = {")": "(", "]": "[", "}": "{"}
    for index in range(opening + 1, len(tokens)):
        token = tokens[index]
        if token.kind == "punct":
            if token.value in "([{":
                stack.append(token.value)
            elif token.value in pairs:
                if stack[-1] != pairs[token.value]:
                    return None
                stack.pop()
                if not stack:
                    if current:
                        result.append(current)
                    return result
            elif token.value == "," and len(stack) == 1:
                result.append(current)
                current = []
                continue
        current.append(token)
    return None


def literal(argument: list[Token], crate_strings: dict[str, str] | None = None) -> str | None:
    if len(argument) == 1 and argument[0].kind == "string":
        return argument[0].value
    if crate_strings is not None and len(argument) == 4:
        crate, colon1, colon2, name = argument
        if (crate.kind, crate.value) == ("ident", "crate") and all(
            (colon.kind, colon.value) == ("punct", ":") for colon in (colon1, colon2)
        ) and name.kind == "ident":
            return crate_strings.get(name.value)
    return None


def crate_string_constants(source: str) -> dict[str, str]:
    tokens = scan(source)
    constants: dict[str, str] = {}
    depth = 0
    for index, token in enumerate(tokens):
        if token.kind == "punct" and token.value in "([{":
            depth += 1
        elif token.kind == "punct" and token.value in ")]}":
            depth -= 1
        if depth or (token.kind, token.value) != ("ident", "const") or index + 7 >= len(tokens):
            continue
        name, colon, borrow, type_name, equals, initializer, semicolon = tokens[index + 1 : index + 8]
        if name.kind == "ident" and initializer.kind == "string" and [
            (part.kind, part.value) for part in (colon, borrow, type_name, equals, semicolon)
        ] == [("punct", ":"), ("punct", "&"), ("ident", "str"), ("punct", "="), ("punct", ";")]:
            constants[name.value] = initializer.value
    return constants


def test_item_end(tokens: list[Token], start: int) -> int | None:
    index = start
    while index < len(tokens):
        token = tokens[index]
        if token.kind == "punct" and token.value == ";":
            return index + 1
        if token.kind == "punct" and token.value in "([{":
            pairs = {"(": ")", "[": "]", "{": "}"}
            stack = [pairs[token.value]]
            index += 1
            while index < len(tokens) and stack:
                part = tokens[index]
                if part.kind == "punct":
                    if part.value in pairs:
                        stack.append(pairs[part.value])
                    elif part.value == stack[-1]:
                        stack.pop()
                index += 1
            if token.value == "{" and not stack:
                return index
        else:
            index += 1
    return None


def is_wrapper_forward(tokens: list[Token], index: int, args: list[list[Token]], path: str) -> bool:
    if path != "ubuntu/src/i18n.rs" or index < 3:
        return False
    expected = {
        "dgettext": ("DOMAIN", "message"),
        "dngettext": ("DOMAIN", "singular", "plural", "n"),
    }.get(tokens[index].value)
    qualifier = [(part.kind, part.value) for part in tokens[index - 3 : index]]
    return (
        expected is not None
        and qualifier == [("ident", "gettextrs"), ("punct", ":"), ("punct", ":")]
        and len(args) == len(expected)
        and all(
            len(arg) == 1 and (arg[0].kind, arg[0].value) == ("ident", name)
            for arg, name in zip(args, expected)
        )
    )


def extract_source(
    source: str, relative_path: str, crate_strings: dict[str, str] | None = None
) -> list[Entry]:
    if relative_path == "ubuntu/src/tests.rs":
        return []
    tokens = scan(source)
    entries: list[Entry] = []
    index = 0
    while index < len(tokens):
        token = tokens[index]
        if token.kind == "punct" and token.value == "#":
            for attribute in (["[", "cfg", "(", "test", ")", "]"], ["[", "test", "]"]):
                start = index + 1 + len(attribute)
                if [part.value for part in tokens[index + 1 : start]] == attribute:
                    end = test_item_end(tokens, start)
                    if end is None:
                        raise CatalogError(f"unterminated test item at {relative_path}:{token.line}")
                    index = end
                    break
            else:
                index += 1
            continue
        if token.kind != "ident" or token.value not in KEYWORDS or (
            index > 0 and tokens[index - 1].kind == "ident" and tokens[index - 1].value == "fn"
        ):
            index += 1
            continue
        opening = index + 1
        if opening < len(tokens) and tokens[opening].kind == "punct" and tokens[opening].value == "!":
            opening += 1
        if opening >= len(tokens) or tokens[opening].kind != "punct" or tokens[opening].value != "(":
            index += 1
            continue
        args = arguments(tokens, opening)
        if args is None:
            raise CatalogError(f"unterminated {token.value} call at {relative_path}:{token.line}")
        if is_wrapper_forward(tokens, index, args, relative_path):
            index += 1
            continue
        def message_at(position: int | None) -> str | None:
            if position is None or position >= len(args):
                return None
            return literal(args[position], crate_strings)

        context_index, msgid_index, plural_index = KEYWORDS[token.value]
        msgid = message_at(msgid_index)
        plural = message_at(plural_index)
        context = message_at(context_index)
        if msgid is None or (plural_index is not None and plural is None) or (
            context_index is not None and context is None
        ):
            raise CatalogError(f"expected string literals in {token.value} call at {relative_path}:{token.line}")
        index += 1
        if not msgid:
            continue
        entries.append(
            Entry(
                msgid=msgid,
                msgctxt=context,
                msgid_plural=plural,
                refs=[f"{relative_path}:{token.line}"],
                has_msgid=True,
            )
        )
    return entries


def merge_entries(incoming: list[Entry]) -> list[Entry]:
    merged: dict[tuple[str | None, str, str | None], Entry] = {}
    singular_plural: dict[tuple[str | None, str], bool] = {}
    for entry in incoming:
        identity = (entry.msgctxt, entry.msgid)
        is_plural = entry.msgid_plural is not None
        if identity in singular_plural and singular_plural[identity] != is_plural:
            raise CatalogError(f"message is both singular and plural: {entry.msgid!r}")
        singular_plural[identity] = is_plural
        if entry.key() not in merged:
            merged[entry.key()] = entry
        else:
            for reference in entry.refs:
                if reference not in merged[entry.key()].refs:
                    merged[entry.key()].refs.append(reference)
    return list(merged.values())


PO_ESCAPES = {
    "\\": "\\\\",
    '"': '\\"',
    "\a": "\\a",
    "\b": "\\b",
    "\f": "\\f",
    "\n": "\\n",
    "\r": "\\r",
    "\t": "\\t",
    "\v": "\\v",
}


def quote(value: str) -> str:
    pieces = ['"']
    for char in value:
        if char == "\0":
            raise CatalogError("NUL character is not valid in PO strings")
        if char in PO_ESCAPES:
            pieces.append(PO_ESCAPES[char])
        elif ord(char) < 0x20 or ord(char) == 0x7F:
            pieces.append(f"\\{ord(char):03o}")
        else:
            pieces.append(char)
    pieces.append('"')
    return "".join(pieces)


def field_lines(name: str, value: str) -> list[str]:
    if "\n" not in value:
        return [f"{name} {quote(value)}"]
    chunks = value.splitlines(keepends=True)
    if value and not chunks:
        chunks = [value]
    return [f'{name} ""'] + [quote(chunk) for chunk in chunks]


def render_entry(entry: Entry) -> str:
    lines: list[str] = []
    if entry.refs:
        reference_text = " ".join(entry.refs)
        while len(reference_text) > 76 and " " in reference_text:
            split = reference_text.rfind(" ", 0, 74)
            if split < 0:
                break
            lines.append("#: " + reference_text[:split])
            reference_text = reference_text[split + 1 :]
        lines.append("#: " + reference_text)
    if entry.flags:
        lines.append("#, " + ", ".join(entry.flags))
    if entry.msgctxt is not None:
        lines.extend(field_lines("msgctxt", entry.msgctxt))
    lines.extend(field_lines("msgid", entry.msgid))
    if entry.msgid_plural is not None:
        lines.extend(field_lines("msgid_plural", entry.msgid_plural))
        if entry.msgstrs:
            for index in sorted(entry.msgstrs):
                lines.extend(field_lines(f"msgstr[{index}]", entry.msgstrs[index]))
        else:
            lines.extend(['msgstr[0] ""', 'msgstr[1] ""'])
    else:
        lines.extend(field_lines("msgstr", entry.msgstr))
    return "\n".join(lines)


def render(entries: list[Entry]) -> str:
    return "\n\n".join(render_entry(entry) for entry in entries) + "\n"


def parse_po(text: str) -> list[Entry]:
    entries: list[Entry] = []
    entry: Entry | None = None
    active: tuple[str, int | None] | None = None

    def finish() -> None:
        nonlocal entry, active
        if entry is not None and entry.has_msgid:
            entries.append(entry)
        entry = None
        active = None

    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            finish()
            continue
        if line.startswith("#~"):
            raise CatalogError(f"obsolete entries are not supported at line {number}")
        if line.startswith("#:"):
            if entry is None:
                entry = Entry()
            entry.refs.extend(line[2:].split())
            continue
        if line.startswith("#,"):
            if entry is None:
                entry = Entry()
            entry.flags.extend(flag.strip() for flag in line[2:].split(","))
            continue
        if line.startswith("#"):
            continue
        match = re.match(r"^(msgctxt|msgid_plural|msgid|msgstr)(?:\[(\d+)\])?\s+(\".*)\s*$", line)
        if match:
            name, index, quoted = match.groups()
            if name == "msgid" and entry is not None and entry.has_msgid:
                finish()
            if entry is None:
                entry = Entry()
            try:
                value = ast.literal_eval(quoted)
            except (SyntaxError, ValueError) as error:
                raise CatalogError(f"invalid PO string at line {number}") from error
            if not isinstance(value, str):
                raise CatalogError(f"invalid PO string at line {number}")
            plural_index = int(index) if index is not None else None
            if name == "msgid":
                entry.msgid = value
                entry.has_msgid = True
            elif name == "msgctxt":
                entry.msgctxt = value
            elif name == "msgid_plural":
                entry.msgid_plural = value
            elif plural_index is None:
                entry.msgstr = value
            else:
                entry.msgstrs[plural_index] = value
            active = name, plural_index
            continue
        if line.lstrip().startswith('"') and entry is not None and active is not None:
            try:
                value = ast.literal_eval(line.strip())
            except (SyntaxError, ValueError) as error:
                raise CatalogError(f"invalid PO continuation at line {number}") from error
            name, plural_index = active
            if name == "msgid":
                entry.msgid += value
            elif name == "msgctxt":
                entry.msgctxt = (entry.msgctxt or "") + value
            elif name == "msgid_plural":
                entry.msgid_plural = (entry.msgid_plural or "") + value
            elif plural_index is None:
                entry.msgstr += value
            else:
                entry.msgstrs[plural_index] = entry.msgstrs.get(plural_index, "") + value
            continue
        raise CatalogError(f"unrecognized PO syntax at line {number}: {line}")
    finish()
    return entries


def version() -> str:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    if not match:
        raise CatalogError("workspace version not found")
    return match.group(1)


def pot_entries() -> list[Entry]:
    now = datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M+0000")
    header = Entry(
        msgid="",
        msgstr=(
            f"Project-Id-Version: EasyTZ {version()}\n"
            "Report-Msgid-Bugs-To: samir.kamerkar@gmail.com\n"
            f"POT-Creation-Time: {now}\n"
            "MIME-Version: 1.0\n"
            "Content-Type: text/plain; charset=UTF-8\n"
            "Content-Transfer-Encoding: 8bit\n"
        ),
        has_msgid=True,
    )
    incoming: list[Entry] = []
    source_dir = ROOT / "ubuntu" / "src"
    crate_strings = crate_string_constants((source_dir / "main.rs").read_text(encoding="utf-8"))
    for path in sorted(source_dir.glob("*.rs")):
        source = path.read_text(encoding="utf-8")
        incoming.extend(extract_source(source, path.relative_to(ROOT).as_posix(), crate_strings))
    return [header] + merge_entries(incoming)


def comparable(entries: list[Entry]) -> list[Entry]:
    result: list[Entry] = []
    for original in entries:
        entry = Entry(
            msgid=original.msgid,
            msgctxt=original.msgctxt,
            msgid_plural=original.msgid_plural,
            msgstr=original.msgstr,
            msgstrs=dict(original.msgstrs),
            refs=list(original.refs),
            flags=list(original.flags),
            has_msgid=True,
        )
        if not entry.msgid:
            entry.msgstr = "\n".join(
                line for line in entry.msgstr.splitlines() if not line.startswith("POT-Creation-Time:")
            )
            if entry.msgstr:
                entry.msgstr += "\n"
        result.append(entry)
    return result


def display_path(path: Path) -> str:
    try:
        return path.relative_to(ROOT).as_posix()
    except ValueError:
        return str(path)


def extract_catalog(check: bool, output: Path) -> None:
    generated = render(pot_entries())
    label = display_path(output)
    if check:
        if not output.exists():
            raise CatalogError(f"missing catalog {label}")
        current = parse_po(output.read_text(encoding="utf-8"))
        expected = parse_po(generated)
        if comparable(current) != comparable(expected):
            raise CatalogError(
                f"{label} is stale; run python3 ubuntu/po/i18n.py extract"
            )
        print(f"{label} is up to date")
        return
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(generated, encoding="utf-8")
    print(f"updated {label}")


def placeholders(text: str) -> Counter[str]:
    return Counter(
        match[0] for match in TEMPLATE.finditer(text)
        if match[0] not in {"{{", "}}"} and not match[0].startswith("%%")
    )


ACCENTS = str.maketrans(
    "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "ábćdéfǵhíjķĺmnópqŕśtúvwxýźÁBĆDÉFǴHÍJĶĹMNÓPQŔŚTÚVWXÝŹ",
)
PSEUDO_WORD = re.compile(r"[^\W\d_]+")


def expand_word(match: re.Match[str]) -> str:
    word = match[0]
    count = (len(word) + 3) // 4
    return (word + word[-count:]).translate(ACCENTS)


def pseudo_text(text: str) -> str:
    leading_count = len(text) - len(text.lstrip("\r\n"))
    trailing_start = len(text.rstrip("\r\n"))
    if leading_count >= trailing_start:
        return text
    core = text[leading_count:trailing_start]
    pieces: list[str] = []
    cursor = 0
    for match in TEMPLATE.finditer(core):
        pieces.append(PSEUDO_WORD.sub(expand_word, core[cursor:match.start()]))
        pieces.append(match[0])
        cursor = match.end()
    pieces.append(PSEUDO_WORD.sub(expand_word, core[cursor:]))
    return text[:leading_count] + "⟦" + "".join(pieces) + "⟧" + text[trailing_start:]


def header_values(entry: Entry) -> dict[str, str]:
    values: dict[str, str] = {}
    for line in entry.msgstr.splitlines():
        if ":" in line:
            name, value = line.split(":", 1)
            values[name] = value.strip()
    return values


def validate_entry(entry: Entry, require_translation: bool = False) -> None:
    if "fuzzy" in entry.flags:
        return
    translations: list[tuple[str, str]]
    if entry.msgid_plural is not None:
        translations = [
            (entry.msgid, entry.msgstrs.get(0, "")),
            (entry.msgid_plural, entry.msgstrs.get(1, "")),
        ]
        translations.extend(
            (entry.msgid_plural, translated)
            for index, translated in sorted(entry.msgstrs.items())
            if index > 1
        )
    else:
        translations = [(entry.msgid, entry.msgstr)]
    singular = placeholders(entry.msgid)
    plural = placeholders(entry.msgid_plural) if entry.msgid_plural is not None else singular
    required, allowed = singular & plural, singular | plural
    for source, translated in translations:
        if require_translation and not translated:
            raise CatalogError(f"missing pseudo-locale translation for {source!r}")
        if not translated:
            continue
        minimum, maximum = required, allowed
        if require_translation:
            minimum = maximum = placeholders(source)
        actual = placeholders(translated)
        if minimum - actual or actual - maximum:
            raise CatalogError(
                f"format placeholders differ for {source!r}: "
                f"required {dict(minimum)}, allowed {dict(maximum)}, got {dict(actual)}"
            )


def require_msgfmt() -> str:
    executable = shutil.which("msgfmt")
    if not executable:
        raise CatalogError("msgfmt is required; install GNU gettext")
    return executable


def compile_catalog(msgfmt: str, source: Path, output: Path) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [msgfmt, "--check", "--check-format", "--output-file", str(output), str(source)],
        check=True,
    )


def pseudo_catalog(output_dir: Path, only: set[str] | None = None) -> None:
    source_path = PO_DIR / f"{DOMAIN}.pot"
    entries = parse_po(source_path.read_text(encoding="utf-8"))
    if not entries or entries[0].msgid:
        raise CatalogError("catalog header is missing")
    headers = header_values(entries[0])
    headers.update(
        {
            "Project-Id-Version": f"EasyTZ {version()}",
            "Language": PSEUDO_LOCALE,
            "PO-Revision-Date": "2000-01-01 00:00+0000",
            "Last-Translator": "EasyTZ pseudo-locale",
            "Language-Team": "EasyTZ pseudo-locale",
            "MIME-Version": "1.0",
            "Content-Type": "text/plain; charset=UTF-8",
            "Content-Transfer-Encoding": "8bit",
            "Plural-Forms": "nplurals=2; plural=(n != 1);",
        }
    )
    headers.pop("POT-Creation-Time", None)
    header_text = "".join(f"{name}: {value}\n" for name, value in headers.items())
    translated: list[Entry] = [Entry(msgid="", msgstr=header_text, has_msgid=True)]
    matched: set[str] = set()
    for entry in entries[1:]:
        if not entry.msgid or (only is not None and entry.msgid not in only):
            continue
        matched.add(entry.msgid)
        result = Entry(
            msgid=entry.msgid,
            msgctxt=entry.msgctxt,
            msgid_plural=entry.msgid_plural,
            refs=list(entry.refs),
            has_msgid=True,
        )
        if entry.msgid_plural is not None:
            result.msgstrs = {0: pseudo_text(entry.msgid), 1: pseudo_text(entry.msgid_plural)}
        else:
            result.msgstr = pseudo_text(entry.msgid)
        validate_entry(result, require_translation=True)
        translated.append(result)
    if only is not None and matched != only:
        raise CatalogError(f"pseudo-locale messages not found: {sorted(only - matched)}")
    output_dir.mkdir(parents=True, exist_ok=True)
    po_path = output_dir / f"{PSEUDO_LOCALE}.po"
    mo_path = output_dir / PSEUDO_LOCALE / "LC_MESSAGES" / f"{DOMAIN}.mo"
    po_path.write_text(render(translated), encoding="utf-8")
    compile_catalog(require_msgfmt(), po_path, mo_path)
    print(f"generated test-only catalog {display_path(mo_path)}")


def source_catalogs() -> list[Path]:
    catalogs = sorted(PO_DIR.glob("*.po"))
    for path in catalogs:
        locale = path.name.removesuffix(".po")
        if not re.fullmatch(r"[A-Za-z0-9_.@-]+", locale) or locale in {".", ".."} or is_forbidden_locale(locale):
            raise CatalogError(f"invalid or test-only locale in {display_path(path)}")
    return catalogs


def validate_catalogs() -> None:
    catalogs = source_catalogs()
    source_path = PO_DIR / f"{DOMAIN}.pot"
    pot = parse_po(source_path.read_text(encoding="utf-8"))
    source_keys = {entry.key() for entry in pot[1:]}
    if not catalogs:
        return
    msgfmt = require_msgfmt()
    for path in catalogs:
        entries = parse_po(path.read_text(encoding="utf-8"))
        if not entries or entries[0].msgid:
            raise CatalogError(f"catalog header is missing in {path}")
        for entry in entries[1:]:
            if entry.key() not in source_keys:
                raise CatalogError(f"stale message {entry.msgid!r} in {path.relative_to(ROOT)}")
            validate_entry(entry)
        compile_catalog(msgfmt, path, ROOT / "target" / "i18n" / "validate" / path.name.replace(".po", ".mo"))
        print(f"validated {path.relative_to(ROOT)}")


def is_forbidden_locale(locale: str) -> bool:
    lowered = locale.casefold()
    prefixes = (
        f"{PSEUDO_LOCALE}_",
        f"{PSEUDO_LOCALE}-",
        f"{PSEUDO_LOCALE}@",
        f"{PSEUDO_LOCALE}.",
        "qps-",
        "qps_",
        "qps@",
        "qps.",
    )
    return lowered in {PSEUDO_LOCALE, "qps"} or lowered.startswith(prefixes)


def package_catalogs(deb: Path) -> None:
    actual: set[str] = set()
    nonregular: set[str] = set()
    shipped_pseudo: set[str] = set()
    command = ["dpkg-deb", "--fsys-tarfile", str(deb)]
    try:
        with subprocess.Popen(command, stdout=subprocess.PIPE) as process:
            assert process.stdout is not None
            with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
                for member in archive:
                    path = PurePosixPath(member.name)
                    if path.parts[-2:] != ("LC_MESSAGES", f"{DOMAIN}.mo"):
                        continue
                    actual.add(str(path))
                    if not member.isfile():
                        nonregular.add(str(path))
                    if is_forbidden_locale(path.parent.parent.name):
                        shipped_pseudo.add(str(path))
            while process.stdout.read(65536):
                pass
            if returncode := process.wait():
                raise subprocess.CalledProcessError(returncode, command)
    except tarfile.TarError as error:
        raise CatalogError(f"invalid package archive {deb}: {error}") from error
    if shipped_pseudo:
        raise CatalogError(f"test-only locales packaged: {sorted(shipped_pseudo)}")
    if nonregular:
        raise CatalogError(f"package catalogs must be regular files: {sorted(nonregular)}")
    expected = {
        f"usr/share/locale/{path.stem}/LC_MESSAGES/{DOMAIN}.mo" for path in source_catalogs()
    }
    if actual != expected:
        raise CatalogError(f"package catalogs differ: expected {sorted(expected)}, got {sorted(actual)}")
    print(f"verified translation catalogs in {deb}")


def main() -> int:
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    extract = commands.add_parser("extract")
    extract.add_argument("--check", action="store_true")
    extract.add_argument("--output", type=Path, default=PO_DIR / f"{DOMAIN}.pot")
    commands.add_parser("validate")
    pseudo = commands.add_parser("pseudo")
    pseudo.add_argument("--output-dir", type=Path, default=ROOT / "target" / "i18n")
    pseudo.add_argument("--only", action="append")
    package = commands.add_parser("package")
    package.add_argument("deb", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "extract":
            output = args.output if args.output.is_absolute() else ROOT / args.output
            extract_catalog(args.check, output)
        elif args.command == "validate":
            validate_catalogs()
        elif args.command == "pseudo":
            output_dir = args.output_dir if args.output_dir.is_absolute() else ROOT / args.output_dir
            pseudo_catalog(output_dir, set(args.only) if args.only is not None else None)
        elif args.command == "package":
            package_catalogs(args.deb)
    except (CatalogError, OSError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
