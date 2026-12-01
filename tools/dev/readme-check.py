#!/usr/bin/env python3
"""readme-check.py — keeps README.md, calzero's shop window, true and short.

docs-check.py (the harness's) proves links, paths and recipes in every doc.
This adds what only the README promises:

1. Every key it names in its "Why calzero" list and its "Features" and
   "Keys" tables exists in the app's keymap (`key_bindings` in
   src/ui/mod.rs, which takes in the bindings of src/ui/*.rs, such as the
   description editor's), so a renamed or removed shortcut cannot stay
   advertised.
2. Each "Features" row is one short line (Notes at most NOTES_MAX
   characters): the README condenses, CHANGELOG.md and docs/PLAN.md tell
   the story.

Run by `just lint-docs` and the pre-commit hook. Standard library only.
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

NOTES_MAX = 160
KEYMAP = "src/ui"
# Sections whose keys are checked, by the words in their heading.
KEY_SECTIONS = ("keys", "features", "why calzero")

BINDING = re.compile(r'KeyBinding::new\(\s*"([^"]+)"')
SPAN = re.compile(r"`([^`]+)`")
# A key as the README writes it: modifiers, then one key; or an `E` chord.
MODIFIERS = ("Ctrl", "Shift", "Alt", "Super")
NAMED = {
    "←": "left",
    "→": "right",
    "↑": "up",
    "↓": "down",
    "Enter": "enter",
    "Esc": "escape",
    "Tab": "tab",
    "Space": "space",
    "Delete": "delete",
    "Backspace": "backspace",
}
KEY = re.compile(r"^(?:(?:Ctrl|Shift|Alt|Super)\+)*(?:[A-Z0-9]|[.,/?;`←→↑↓]|Enter|Esc|Tab|Space|Delete|Backspace)$")
CHORD = re.compile(r"^[A-Z] (?:Shift\+)?[A-Z]$")


def binding_of(key: str) -> str:
    """`Ctrl+Shift+←` → `ctrl-shift-left`; `E T` → `e t` (GPUI's syntax)."""

    def one(stroke: str) -> str:
        *mods, last = stroke.split("+")
        return "-".join([*(m.lower() for m in mods), NAMED.get(last, last.lower())])

    return " ".join(one(stroke) for stroke in key.split(" "))


def is_key(span: str) -> bool:
    return span not in MODIFIERS and bool(KEY.match(span) or CHORD.match(span))


def known(binding: str, bound: set[str]) -> bool:
    """Bound, or the first stroke of bound chords (`E` of the `E` chords)."""
    return binding in bound or any(b.startswith(binding + " ") for b in bound)


def sections(lines: list[str]):
    """(heading words, [(line number, line)]) for each `## ` section."""
    title, body = "", []
    for number, line in enumerate(lines, 1):
        if line.startswith("## "):
            yield title, body
            title, body = re.sub(r"[^a-z ]", "", line[3:].lower()).strip(), []
        else:
            body.append((number, line))
    yield title, body


def cells(line: str) -> list[str]:
    return [c.strip() for c in line.strip().strip("|").split("|")]


def main() -> int:
    root = Path(
        subprocess.run(
            ["git", "-C", str(Path(__file__).resolve().parent), "rev-parse", "--show-toplevel"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    )
    readme = (root / "README.md").read_text(encoding="utf-8").splitlines()
    bound = {
        key
        for source in sorted((root / KEYMAP).glob("*.rs"))
        if source.name != "tests.rs"
        for key in BINDING.findall(source.read_text(encoding="utf-8"))
    }
    if not bound:
        print(f"readme-check: no KeyBinding::new in {KEYMAP}/*.rs; has the keymap moved?")
        return 1

    problems: list[str] = []
    for title, body in sections(readme):
        if not any(words in title for words in KEY_SECTIONS):
            continue
        for number, line in body:
            table = line.lstrip().startswith("|")
            if (not table and not line.lstrip().startswith("- ")) or set(line.strip()) <= set("|-: "):
                continue
            for span in SPAN.findall(line):
                # A range such as `2` to `9` names each end separately.
                if is_key(span) and not known(binding_of(span), bound):
                    problems.append(f"README.md:{number}: `{span}` ({binding_of(span)}) is not bound in {KEYMAP}/*.rs")
            row = cells(line) if table else []
            if "features" in title and len(row) >= 2 and row[0] != "Area":
                notes = row[-1]
                if len(notes) > NOTES_MAX:
                    problems.append(
                        f"README.md:{number}: Notes is {len(notes)} characters; keep it within {NOTES_MAX}"
                        " (one line: the story goes in CHANGELOG.md)"
                    )

    for problem in problems:
        print(problem)
    if problems:
        print(f"readme-check: {len(problems)} problem(s). The README names only what the app does today.")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
