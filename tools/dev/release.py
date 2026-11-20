#!/usr/bin/env python3
"""release.py X.Y.Z — cuts a calzero release (`just release X.Y.Z`).

1. Checks: a semantic version newer than Cargo.toml's, on `main`, nothing
   uncommitted, and `## [Unreleased]` in CHANGELOG.md says something.
2. Moves the version: Cargo.toml (and Cargo.lock through cargo), and the
   changelog's Unreleased notes become `## [X.Y.Z] - <today, Prague>`.
3. `just ci` on the result.
4. Commits `chore(dev): release vX.Y.Z` and tags `vX.Y.Z` (annotated, the
   release's notes as its message).
5. Builds the package (`just package`): version X.Y.Z, its commit inside.

Nothing leaves the machine: installing (`just install`) and publishing
(`git push --follow-tags`) are their own steps. A failure before the
commit puts Cargo.toml, Cargo.lock and CHANGELOG.md back as they were.
"""

from __future__ import annotations

import datetime
import re
import subprocess
import sys
import zoneinfo
from pathlib import Path

SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
UNRELEASED = "## [Unreleased]"


def run(*args: str, capture: bool = False) -> str:
    done = subprocess.run(args, check=True, text=True, capture_output=capture)
    return done.stdout.strip() if capture else ""


def fail(message: str) -> None:
    print(f"release: {message}", file=sys.stderr)
    sys.exit(1)


def parse(version: str) -> tuple[int, int, int]:
    match = SEMVER.match(version)
    if not match:
        fail(f"{version!r} is not MAJOR.MINOR.PATCH")
    return tuple(int(part) for part in match.groups())  # type: ignore[return-value]


def crate_version(cargo_toml: str) -> str:
    match = re.search(r'^version = "([^"]+)"$', cargo_toml, re.MULTILINE)
    if not match:
        fail("no version in Cargo.toml")
    return match.group(1)


def notes_of(changelog: str) -> tuple[int, int, str]:
    """Where the Unreleased notes are (start, end) and what they say."""
    start = changelog.find(UNRELEASED)
    if start < 0:
        fail(f"CHANGELOG.md has no {UNRELEASED!r} section")
    body = start + len(UNRELEASED)
    following = changelog.find("\n## [", body)
    end = len(changelog) if following < 0 else following + 1
    return start, end, changelog[body:end].strip()


def main() -> None:
    if len(sys.argv) != 2:
        fail("usage: release.py X.Y.Z")
    version = sys.argv[1].removeprefix("v")
    root = Path(run("git", "rev-parse", "--show-toplevel", capture=True))
    cargo_path, changelog_path = root / "Cargo.toml", root / "CHANGELOG.md"
    cargo_toml = cargo_path.read_text()
    changelog = changelog_path.read_text()

    current = crate_version(cargo_toml)
    if parse(version) <= parse(current):
        fail(f"{version} is not newer than {current}")
    if run("git", "branch", "--show-current", capture=True) != "main":
        fail("releases are cut on main")
    if run("git", "status", "--porcelain", capture=True):
        fail("commit or stash the changes first")
    if run("git", "tag", "--list", f"v{version}", capture=True):
        fail(f"v{version} is tagged already")
    start, end, notes = notes_of(changelog)
    if not notes:
        fail(f"{UNRELEASED} says nothing: write what changed first")

    today = datetime.datetime.now(zoneinfo.ZoneInfo("Europe/Prague")).date()
    moved = [cargo_path, changelog_path, root / "Cargo.lock"]
    try:
        cargo_path.write_text(cargo_toml.replace(f'version = "{current}"', f'version = "{version}"', 1))
        run("cargo", "update", "--workspace", "--offline")
        changelog_path.write_text(
            changelog[:start]
            + f"{UNRELEASED}\n\n## [{version}] - {today.isoformat()}\n\n{notes}\n\n"
            + changelog[end:].lstrip("\n")
        )
        run("just", "ci")
    except (subprocess.CalledProcessError, KeyboardInterrupt):
        run("git", "checkout", "--", *map(str, moved))
        fail("stopped before the commit; nothing changed")

    run("git", "add", *map(str, moved))
    run("git", "commit", "-m", f"chore(dev): release v{version}")
    run("git", "tag", "-a", f"v{version}", "-m", f"calzero {version}\n\n{notes}")
    run("just", "package")
    print(f"\ncalzero {version} is tagged and packaged.\n  install:  just install\n  publish:  git push --follow-tags")


if __name__ == "__main__":
    main()
