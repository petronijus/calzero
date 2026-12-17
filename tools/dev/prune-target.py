#!/usr/bin/env python3
"""Keeps one build in a Cargo profile directory: removes what it does not use.

Every version bump, dependency update or toolchain gives the units of a build
new hashes, and cargo never removes the old ones. What the current build uses
comes from cargo itself: a build that is up to date lists its artifacts in
about a second. The recipes run this after they built, with the commands they
built with, so the listing compiles nothing.

  prune-target.py [--dry-run] target/debug \\
      "cargo test --locked --no-run" "cargo clippy --locked -- -D warnings"

Name every command whose output is worth keeping in that directory: what none
of them lists goes. A command of another workspace sharing the directory runs
where it says: "spikes/one: cargo test --no-run". Variables of one command
go in front of it: "env CC=… cargo build". Without a command (a build
that cannot be listed) only older units of the workspace's own packages go.

A unit removed before that is there again was built by a command not named
here. It says so once and keeps the unit a week, so that a forgotten command
is not compiled again after every prune.

Never fails the recipe it follows: another cargo at work, or a listing that
is not complete, leaves everything as it is. Both of cargo's layouts are
known: deps/ with .fingerprint/ (to 1.99), and build/<package>/<hash>/.
"""

import argparse
import fcntl
import filecmp
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# In `name-<hash>.ext`, `name-<hash>/`, and the new layout's `/<hash>/`.
HASH = re.compile(r"(?:-|/build/[^/]+/)([0-9a-f]{16})(?=[./]|$)")
# The own units made this close to the newest are one build.
ONE_BUILD_SECONDS = 3600
# What was removed, in the profile directory: {hash: [when, spared since]}.
MEMORY = ".prune-target.json"
SPARED_SECONDS = 7 * 86400
REMEMBERED_SECONDS = 30 * 86400
# How far a crate's incremental session may end before its unit's fingerprint:
# rustc finishes the session before it links, cargo writes the fingerprint
# after; linking calzero's 450 MB binary takes tens of seconds. Deleting the
# state of a kept unit by mistake costs one non-incremental compile of that
# crate at the next edit, never a stale build (cargo decides by fingerprints).
SESSION_SLACK = float(os.environ.get("PRUNE_TARGET_SESSION_SLACK", "600"))


def listed(commands: list[str]) -> tuple[set[str], set[Path]] | None:
    """The hashes, and the files listed without one, of the current build.

    `None` unless cargo listed all of it as up to date.
    """
    hashes: set[str] = set()
    plain: set[Path] = set()
    for command in commands:
        where, _, rest = command.rpartition(": cargo ")
        words = shlex.split(f"cargo {rest}" if where else command)
        end = words.index("--") if "--" in words else len(words)
        words.insert(end, "--message-format=json")
        run = subprocess.run(words, cwd=ROOT / where, capture_output=True, text=True, check=False)
        if run.returncode != 0:
            return None
        for line in run.stdout.splitlines():
            if not line.startswith("{"):
                continue
            message = json.loads(line)
            if message["reason"] == "compiler-artifact":
                if not message["fresh"]:
                    return None
                files = [*message["filenames"], message.get("executable") or ""]
            elif message["reason"] == "build-script-executed":
                files = [message["out_dir"]]
            else:
                continue
            for file in filter(None, files):
                found = HASH.findall(file)
                hashes.update(found)
                if not found and os.path.exists(file):
                    plain.add(Path(file))
    return (hashes, plain) if hashes else None


def same_file(path: Path, uplifted: Path) -> bool:
    """Whether `path` is the unit's file that cargo put up as `uplifted`.

    On Linux cargo hard-links it; on macOS cargo 1.100 clones it (APFS), a
    file of its own with the same bytes, so the inode alone lost the
    examples' units of the current build there.
    """
    # Its name, or its name with the unit's hash (`deps/<name>-<hash>`).
    name = uplifted.name
    if path.name != name and not re.fullmatch(re.escape(name) + "-[0-9a-f]{16}", path.name):
        return False
    a, b = path.stat(), uplifted.stat()
    if (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino):
        return True
    return a.st_size == b.st_size and filecmp.cmp(path, uplifted, shallow=False)


def digest_of(profile: Path, path: Path) -> str | None:
    """The hash of the unit `path` in `profile` belongs to."""
    found = HASH.search(f"/{path.relative_to(profile)}")
    return found.group(1) if found else None


def packages_of_new_layout(profile: Path) -> list[Path]:
    """The new layout's `build/<package>/` directories.

    The old layout's `build/` holds `<name>-<hash>/` instead. Both are looked
    at whatever else is there: cargo 1.100 leaves an empty `.fingerprint/`
    and `deps/` in the new layout's profile directory, and while their mere
    presence chose the old layout, nothing was pruned (calzero, 2026-12-15 to
    12-17: 245 units, 21 GB).
    """
    build = profile / "build"
    return [
        path
        for path in (build.iterdir() if build.is_dir() else ())
        if path.is_dir() and not re.search("-[0-9a-f]{16}$", path.name)
    ]


def units(profile: Path) -> Iterator[tuple[str, str, Path]]:
    """What holds a unit's state, with its package and hash: one per unit."""
    old = profile / ".fingerprint"
    for path in old.iterdir() if old.is_dir() else ():
        name, _, digest = path.name.rpartition("-")
        if name and re.fullmatch("[0-9a-f]{16}", digest):
            yield name, digest, path
    for package in packages_of_new_layout(profile):
        for path in package.iterdir():
            if re.fullmatch("[0-9a-f]{16}", path.name):
                yield package.name, path.name, path


def recall(profile: Path) -> dict[str, list[float]]:
    try:
        memory = json.loads((profile / MEMORY).read_text())
    except (OSError, ValueError):
        return {}
    limit = time.time() - REMEMBERED_SECONDS
    return {d: at for d, at in memory.items() if max(at) > limit}


def returned(profile: Path, hashes: set[str], memory: dict[str, list[float]]) -> tuple[set[str], set[str]]:
    """The units to spare, removed before and built again since, and the
    packages of those seen so for the first time (noted in `memory`)."""
    now = time.time()
    spared: set[str] = set()
    packages: set[str] = set()
    for package, digest, path in units(profile):
        if digest in hashes or digest not in memory:
            continue
        if path.stat().st_mtime < now - SPARED_SECONDS:
            continue
        spared.add(digest)
        if not memory[digest][1]:
            memory[digest][1] = now
            packages.add(package)
    return spared, packages


def own_packages(where: Path) -> dict[str, str]:
    """The workspace's own targets (as crate names), and their packages."""
    run = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--no-deps", "--offline"],
        cwd=where,
        capture_output=True,
        text=True,
        check=True,
    )
    return {
        target["name"].replace("-", "_"): package["name"]
        for package in json.loads(run.stdout)["packages"]
        for target in package["targets"]
    }


def stale(
    profile: Path,
    hashes: set[str],
    own: dict[str, str],
    started: float,
) -> Iterator[Path]:
    """What the kept build does not use, nothing newer than `started`."""
    # Both layouts: a new layout's `build/<package>/` carries no hash of its
    # own, so the old layout's walk of `build/` passes over it.
    places = [profile / part for part in (".fingerprint", "build", "deps", "examples")]
    places += packages_of_new_layout(profile)
    for place in filter(Path.is_dir, places):
        for path in place.iterdir():
            found = digest_of(profile, path)
            if found and found not in hashes and path.lstat().st_mtime < started:
                yield path
    # Incremental state has its own names (`<crate>-<id>/s-<session>/`), not
    # the unit's hash. rustc writes a crate's session while cargo compiles that
    # unit and keeps only the newest one, and cargo writes the unit's
    # fingerprint right after; a fresh build touches neither. So a crate's state
    # belongs to the kept build when its session ends within SESSION_SLACK of
    # the last compile of a kept unit of its package. Until 2026-12-02 the rule
    # was "older than the package's oldest kept unit", which kept every later
    # variant's state while one kept unit was old (calzero: 39 GB).
    compiled: dict[str, list[float]] = {}
    for package, digest, path in units(profile):
        if digest in hashes:
            compiled.setdefault(package, []).append(last_written(path))
    incremental = profile / "incremental"
    for path in incremental.iterdir() if incremental.is_dir() else ():
        times = compiled.get(own.get(path.name.rpartition("-")[0], ""))
        if times is None:
            continue  # not one of the workspace's own crates: not ours to judge
        session = last_written(path)
        if session < started and all(abs(session - t) > SESSION_SLACK for t in times):
            yield path


def last_written(path: Path) -> float:
    """The newest mtime of `path` and what is directly in it (and one level below)."""
    newest = path.lstat().st_mtime
    for child in path.iterdir() if path.is_dir() else ():
        newest = max(newest, child.lstat().st_mtime)
        if child.is_dir() and not child.is_symlink():
            newest = max([newest, *(g.lstat().st_mtime for g in child.iterdir())])
    return newest


def size(path: Path) -> int:
    """The bytes removing `path` frees (a hard link's go with its last)."""
    files = [p for p in path.rglob("*") if p.is_file()] if path.is_dir() else [path]
    return sum(i.st_blocks * 512 // max(i.st_nlink, 1) for i in (f.lstat() for f in files))


def prune(profile: Path, commands: list[str], dry_run: bool) -> str | None:
    """Prunes one profile directory; what there is to say about it."""
    if not any(True for _ in units(profile)):
        return None
    started = time.time()
    where = ROOT / commands[0].rpartition(": cargo ")[0] if commands else ROOT
    own = own_packages(where)
    if commands:
        found = listed(commands)
        if found is None:
            return "the build is not up to date; nothing removed"
        hashes, plain = found
        # A program listed by its plain name is a copy of the hashed one (a
        # hard link or a clone): that hash names its other files and its state.
        linked = ("deps/*", "examples/*", "build/*/*/*", "build/*/*/out/*")
        for path in (p for pattern in linked for p in profile.glob(pattern)):
            digest = digest_of(profile, path)
            if (
                digest
                and path.is_file()
                and not path.is_symlink()
                and any(same_file(path, uplifted) for uplifted in plain)
            ):
                hashes.add(digest)
    else:
        mine = set(own.values())
        made = [(p, d, u.stat().st_mtime) for p, d, u in units(profile)]
        newest = max((at for p, _, at in made if p in mine), default=0.0)
        limit = newest - ONE_BUILD_SECONDS
        hashes = {d for p, d, at in made if p not in mine or at >= limit}
    freed = 0
    locks = []
    try:
        # The locks cargo holds while it builds.
        for path in profile.glob(".cargo*lock"):
            locks.append(path.open("a"))
            fcntl.flock(locks[-1], fcntl.LOCK_EX | fcntl.LOCK_NB)
        memory = recall(profile) if commands else {}
        spared, packages = returned(profile, hashes, memory)
        hashes |= spared
        for path in list(stale(profile, hashes, own, started)):
            freed += size(path)
            digest = digest_of(profile, path)
            if digest and commands:
                memory[digest] = [started, memory.get(digest, [0, 0])[1]]
            if dry_run:
                continue
            # Build output, made again when needed: not for the trash.
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path, ignore_errors=True)
            else:
                path.unlink(missing_ok=True)
        if commands and not dry_run:
            (profile / MEMORY).write_text(json.dumps(memory))
    except BlockingIOError:
        return "cargo is at work; nothing removed"
    finally:
        for lock in locks:
            lock.close()
    said = []
    if freed >= 1e7:
        said.append(f"{'would free' if dry_run else 'freed'} {freed / 1e9:.1f} GB of old builds")
    if packages:
        said.append(
            f"kept {', '.join(sorted(packages))}: built again by a command not named in this"
            " call; name it if a recipe runs it before this one"
        )
    return "; ".join(said) or None


def main() -> None:
    parser = argparse.ArgumentParser(description="Keep one build in a Cargo profile directory")
    parser.add_argument("profile", help="the profile directory, from the repo's root")
    parser.add_argument("commands", nargs="*", help="the cargo commands whose build is kept")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    said = prune(ROOT / args.profile, args.commands, args.dry_run)
    if said:
        print(f"prune-target: {args.profile}: {said}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
        print(f"prune-target: {e}; the rest was left", file=sys.stderr)
