#!/usr/bin/env python3
"""private-words.py — refuses what must never be public.

    tools/dev/private-words.py --staged           what a commit adds (pre-commit)
    tools/dev/private-words.py --message <file>   a commit message (commit-msg)
    tools/dev/private-words.py --push <remote>    the commits of a push, git's lines
                                                  about it on stdin (pre-push)
    tools/dev/private-words.py --require <file>…  built files, a release's notes; a
                                                  .tar.gz is looked into
    tools/dev/private-words.py --require --pattern  the words, for a build elsewhere

This repository and the packages are public. The words that would say who
their author works for (an employer, a Workspace's domain) are themselves
private, so they are listed in the private overlay: private/words.txt of
the checkout, or of the main one from a git worktree, or
$CALZERO_PRIVATE_WORDS. One regular expression a line, `#` starts a comment,
upper and lower case alike. A build on another machine, which has no
overlay, gets them in its environment ($CALZERO_PRIVATE_PATTERN, what
--pattern prints; package-public.sh, package-macos.sh).

Without a list, in anybody else's clone, there is nothing to look for and it
passes; with --require, for what is about to be published, that is an error.

In a program only readable text of 8 characters and more is looked at: in
tens of megabytes of machine code a word of four letters turns up by chance.
Do not anchor a word with \\b: there one text follows another without a gap.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TEXT = re.compile("[^\x00-\x1f\x7f\ufffd]{8,}")
NO_COMMIT = re.compile("^0+$")


def git(*args: str) -> bytes:
    return subprocess.run(["git", *args], check=True, capture_output=True).stdout


def listing() -> Path | None:
    """The list of words, if there is one here."""
    named = os.environ.get("CALZERO_PRIVATE_WORDS")
    if named:
        return Path(named)
    # private/ is not in git, so a worktree has none of its own.
    common = subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "--path-format=absolute", "--git-common-dir"],
        capture_output=True,
        text=True,
        check=False,
    )
    checkouts = [ROOT, *([Path(common.stdout.strip()).parent] if common.returncode == 0 else [])]
    lists = (checkout / "private" / "words.txt" for checkout in checkouts)
    return next((path for path in lists if path.is_file()), None)


def words() -> str:
    """The words as one regular expression; empty when there are none here."""
    given = os.environ.get("CALZERO_PRIVATE_PATTERN")
    if given:
        return given
    path = listing()
    if path is None:
        return ""
    lines = (re.sub(r"(^|\s)#.*", "", line).strip() for line in path.read_text(encoding="utf-8").splitlines())
    return "|".join(f"(?:{word})" for word in lines if word)


def has_one(data: bytes, pattern: re.Pattern[str]) -> bool:
    text = data.decode(errors="replace")
    if "\0" in text:
        return any(pattern.search(run) for run in TEXT.findall(text))
    return pattern.search(text) is not None


def added(diff: bytes, pattern: re.Pattern[str]) -> list[str]:
    """Where the lines a diff adds have one. Lines end at a line feed only:
    git puts a "+" before each of those, not after a carriage return."""
    found: list[str] = []
    name, at, inside = "?", 0, False
    for line in diff.split(b"\n"):
        if line.startswith(b"diff --git "):
            inside = False
        elif line.startswith(b"@@"):
            hunk = re.search(rb"\+(\d+)", line)
            at, inside = int(hunk[1]) if hunk else 0, True
        elif not inside and line.startswith(b"+++ "):
            name = line[4:].decode(errors="replace").removeprefix("b/")
        elif inside and line.startswith(b"+"):
            if pattern.search(line[1:].decode(errors="replace")):
                found.append(f"{name}:{at}")
            at += 1
    return found


# Every change as text, and a renamed or an empty file as a new one.
DIFF = ("--no-color", "--no-ext-diff", "--no-textconv", "--text", "--unified=0", "--no-renames", "--diff-filter=d")


def named(names: bytes, pattern: re.Pattern[str]) -> list[str]:
    """The files whose names have one, from a list with NUL after each."""
    files = (name.decode(errors="replace") for name in names.split(b"\0"))
    return [f"{name}: its name" for name in files if pattern.search(name)]


def staged(pattern: re.Pattern[str]) -> list[str]:
    names = git("diff", "--cached", "--name-only", "-z", "--no-renames", "--diff-filter=d")
    return named(names, pattern) + added(git("diff", "--cached", *DIFF), pattern)


def pushed(remote: str, lines: list[str], pattern: re.Pattern[str]) -> list[str]:
    """What a push would make public: the commits the remote does not have
    yet, their messages, authors and changes, and the tags."""
    found = []
    for line in lines:
        local_ref, local, remote_ref, _remote = line.split()
        if NO_COMMIT.match(local):
            continue  # A branch deleted there.
        found += [f"{ref}: its name" for ref in dict.fromkeys((local_ref, remote_ref)) if pattern.search(ref)]
        if git("cat-file", "-t", local).strip() == b"tag" and has_one(git("cat-file", "-p", local), pattern):
            found.append(f"the tag {local_ref}")
        for commit in git("rev-list", local, "--not", f"--remotes={remote}").decode().split():
            short = commit[:9]
            if has_one(git("show", "-s", "--format=%an%n%ae%n%cn%n%ce%n%B", commit), pattern):
                found.append(f"{short}: its message or author")
            of_commit = ("diff-tree", "--root", "-r", "-m", "--no-commit-id")
            names = git(*of_commit, "--name-only", "-z", "--no-renames", "--diff-filter=d", commit)
            changes = git(*of_commit, "-p", *DIFF, commit)
            found += [f"{short}: {place}" for place in dict.fromkeys(named(names, pattern) + added(changes, pattern))]
    return found


def built(path: Path, pattern: re.Pattern[str]) -> list[str]:
    """A built file, or the members of a .tar.gz, that have one."""
    if not path.name.endswith(".tar.gz"):
        return [str(path)] if has_one(path.read_bytes(), pattern) else []
    found = []
    with tarfile.open(path) as tar:
        for member in tar:
            data = tar.extractfile(member) if member.isfile() else None
            if pattern.search(member.name) or (data and has_one(data.read(), pattern)):
                found.append(f"{path.name}: {member.name}")
    return found


def main() -> int:
    args = sys.argv[1:]
    require = args[:1] == ["--require"]
    args = args[require:]
    if not args or (args[0] in ("--message", "--push") and len(args) != 2):
        print(__doc__, file=sys.stderr)
        return 2
    listed = words()
    if require and not listed:
        print("private-words: no words to look for (private/words.txt); not published without them", file=sys.stderr)
        return 2
    if args == ["--pattern"]:
        print(listed)
        return 0
    if not listed:
        return 0
    pattern = re.compile(listed, re.IGNORECASE)
    if args == ["--staged"]:
        found = staged(pattern)
    elif args[0] == "--push":
        found = pushed(args[1], sys.stdin.read().splitlines(), pattern)
    elif args[0] == "--message":
        found = ["the commit message"] if has_one(Path(args[1]).read_bytes(), pattern) else []
    else:
        found = [place for path in args for place in built(Path(path), pattern)]
    for place in found:
        print(f"private-words: {place} has a word of private/words.txt; it must not be public", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
