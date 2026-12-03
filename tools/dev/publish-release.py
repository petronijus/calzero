#!/usr/bin/env python3
"""Publish a release's packages on GitHub (`just publish-release`).

    tools/dev/publish-release.py vX.Y.Z [--summary "One sentence."]

Takes what `just package-public` and `just package-macos` left in
packaging/release/vX.Y.Z/, checks each against the checksums its build
wrote, and puts them on the GitHub release vX.Y.Z with one SHA256SUMS for
all of them. A release that does not exist yet is created, its notes being
the summary, an install section for the packages there are, and the
CHANGELOG.md section of the version. On an existing release the packages
are replaced (`--clobber`) and only the install section of its notes is
rewritten, so a later macOS build adds itself to notes already written.

SHA256SUMS is signed (SHA256SUMS.minisig, calzero's update key: an official
calzero checks it before it updates itself), and the deb and rpm packages
become calzero's apt, dnf and pacman repositories on GitHub Pages: the gh-pages
branch of petronijus/calzero-packages, replaced each time, served at
https://petronijus.github.io/calzero-packages/ (a repository of their own:
calzero's homepage and privacy policy are the user site's /calzero/):
tools/dev/repo-build.sh in the build container, with the keys of
private/signing-env.sh.

When the build environment (private/build-env.sh) names a repository of
the builder's own (CALZERO_OWN_REPO) and this is an Arch machine, the
builder's own build of the release goes there too (tools/dev/own-repo.sh).

The tag must be on GitHub (`git push --follow-tags`): this only uploads.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BEGIN, END = "<!-- install -->", "<!-- /install -->"
REPO = "petronijus/calzero"
PACKAGES = "petronijus/calzero-packages"


def fail(message: str) -> None:
    print(f"publish-release: {message}", file=sys.stderr)
    sys.exit(1)


def gh(*args: str, capture: bool = False) -> str:
    result = subprocess.run(["gh", *args], check=False, text=True, capture_output=capture)
    if result.returncode != 0:
        fail(f"gh {' '.join(args[:2])} failed" + (f": {result.stderr.strip()}" if capture else ""))
    return result.stdout if capture else ""


def verified(folder: Path) -> list[Path]:
    """The packages in `folder`, each matching its build's checksum."""
    sums: dict[str, str] = {}
    for listing in sorted(folder.glob("SHA256SUMS-*")):
        for line in listing.read_text().splitlines():
            digest, name = line.split(maxsplit=1)
            sums[name.lstrip("*")] = digest
    if not sums:
        fail(f"no packages in {folder} (just package-public, just package-macos)")
    packages = []
    for name, digest in sorted(sums.items()):
        path = folder / name
        if not path.is_file():
            fail(f"{name} is in a checksum list but not in {folder}")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            fail(f"{name} does not match its checksum")
        packages.append(path)
    return packages


def exported(path: Path) -> dict[str, str]:
    """The CALZERO_* variables an environment file exports, read in a shell
    without the caller's."""
    if not path.is_file():
        fail(f'no {path} (docs/development.md, "Releasing")')
    script = (
        'source "$1" >/dev/null || exit 1; '
        'for n in $(compgen -e); do case $n in CALZERO_*) printf "%s=%s\\0" "$n" "${!n}";; esac; done'
    )
    result = subprocess.run(
        ["env", "-i", f"HOME={Path.home()}", f"PATH={os.environ['PATH']}", f"USER={os.environ.get('USER', '')}",
         "bash", "-c", script, "env", str(path)],
        capture_output=True, check=False,
    )  # fmt: skip
    if result.returncode != 0:
        fail(f"{path} failed: {result.stderr.decode().strip()}")
    pairs = [entry.split("=", 1) for entry in result.stdout.decode().split("\0") if "=" in entry]
    return dict(pairs)


def sign_and_build_repositories(folder: Path, version: str) -> Path:
    """SHA256SUMS.minisig in `folder`, and the repositories' site; its path."""
    engine = shutil.which("podman") or shutil.which("docker")
    if not engine:
        fail("neither podman nor docker: signing runs in the build container")
    containerfile = ROOT / "packaging" / "linux" / "Containerfile"
    image = f"calzero-build:{hashlib.sha256(containerfile.read_bytes()).hexdigest()[:12]}"
    if subprocess.run([engine, "image", "inspect", image], capture_output=True, check=False).returncode != 0:
        subprocess.run([engine, "build", "-t", image, "-f", str(containerfile), str(containerfile.parent)], check=True)
    env = exported(ROOT / "private" / "signing-env.sh")
    env["CALZERO_UPDATE_PUBKEY"] = exported(ROOT / "private" / "release-env.sh").get("CALZERO_UPDATE_PUBKEY", "")
    env["CALZERO_VERSION"] = version
    as_me = ["--userns=keep-id"] if engine.endswith("podman") else ["--user", f"{os.getuid()}:{os.getgid()}"]
    site = folder / "site"
    rel = folder.relative_to(ROOT)
    # The keys reach the container through its environment only.
    result = subprocess.run(
        [engine, "run", "--rm", *as_me, "-v", f"{ROOT}:/src", "-w", "/src",
         *[arg for name in env for arg in ("--env", name)],
         image, "tools/dev/repo-build.sh", f"/src/{rel}", f"/src/{rel}/site"],
        env={**os.environ, **env}, check=False,
    )  # fmt: skip
    if result.returncode != 0:
        fail("signing or building the repositories failed")
    return site


def publish_site(site: Path, version: str) -> None:
    """The repositories onto GitHub Pages: the gh-pages branch, one commit
    replacing the last (only the newest packages are kept)."""
    if subprocess.run(["gh", "repo", "view", PACKAGES], capture_output=True, check=False).returncode != 0:
        gh("repo", "create", PACKAGES, "--public", "--description",
           "calzero's apt, dnf and pacman repositories (published by calzero's tools/dev/publish-release.py)",
           "--homepage", "https://github.com/petronijus/calzero#updates", capture=True)  # fmt: skip
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / "site"
        shutil.copytree(site, work)
        git = ["git", "-C", str(work)]
        subprocess.run([*git, "init", "-q", "-b", "gh-pages"], check=True)
        subprocess.run([*git, "add", "-A"], check=True)
        subprocess.run(
            [*git, "-c", "user.name=calzero release", "-c", "user.email=petronijus@users.noreply.github.com",
             "commit", "-q", "-m", f"calzero {version} packages"],
            check=True,
        )  # fmt: skip
        # Only this repository's gh-pages is ever replaced (--force): it holds
        # nothing but the newest packages.
        subprocess.run([*git, "push", "-q", "--force", f"https://github.com/{PACKAGES}.git", "gh-pages"], check=True)
    # GitHub may turn Pages on by itself for a first gh-pages push: a 409
    # ("already enabled") from turning it on is that.
    pages = subprocess.run(["gh", "api", f"repos/{PACKAGES}/pages"], capture_output=True, check=False)
    if pages.returncode != 0:
        enable = subprocess.run(
            ["gh", "api", "-X", "POST", f"repos/{PACKAGES}/pages", "-f", "source[branch]=gh-pages",
             "-f", "source[path]=/"],
            capture_output=True, text=True, check=False,
        )  # fmt: skip
        if enable.returncode != 0 and "HTTP 409" not in enable.stderr:
            sys.exit(f"publish-release: GitHub Pages for {PACKAGES}: {enable.stderr.strip()}")


def install_section(version: str, names: set[str]) -> str:
    """How to install each package there is, one line per system."""
    lines = []

    def have(name: str) -> bool:
        return name in names

    arch = [a for a in ("x86_64", "aarch64") if have(f"calzero-{version}-1-{a}.pkg.tar.zst")]
    if arch:
        lines.append(
            f"- **Arch / Omarchy** ({', '.join(arch)}): `sudo pacman -U calzero-{version}-1-<arch>.pkg.tar.zst`"
        )
    deb = [a for a in ("amd64", "arm64") if have(f"calzero_{version}-1_{a}.deb")]
    if deb:
        lines.append(
            f"- **Debian 12+ / Ubuntu 24.04+** ({', '.join(deb)}): `sudo apt install ./calzero_{version}-1_<arch>.deb`"
        )
    rpm = [a for a in ("x86_64", "aarch64") if have(f"calzero-{version}-1.{a}.rpm")]
    if rpm:
        lines.append(f"- **Fedora 37+** ({', '.join(rpm)}): `sudo dnf install ./calzero-{version}-1.<arch>.rpm`")
    tar = [a for a in ("x86_64", "aarch64") if have(f"calzero-{version}-linux-{a}.tar.gz")]
    if tar:
        lines.append(
            f"- **Other Linux** ({', '.join(tar)}, glibc 2.36+): unpack "
            f"`calzero-{version}-linux-<arch>.tar.gz` and copy its `usr/` to `~/.local` or `/usr`"
        )
    if have(f"calzero-{version}-macos-universal.dmg"):
        lines.append(
            f"- **macOS 12+** (Apple silicon and Intel): open "
            f"`calzero-{version}-macos-universal.dmg` and drag calzero to Applications"
        )
    return "\n".join(
        [
            BEGIN,
            "**Install**",
            "",
            *lines,
            "",
            "**Updates**: Debian, Ubuntu, Fedora and Arch from calzero's repository "
            "([set it up once](https://github.com/petronijus/calzero#updates)); "
            "the macOS app and the tar.gz update themselves.",
            "",
            "`SHA256SUMS` lists every file's checksum (signed: `SHA256SUMS.minisig`). "
            "Start calzero, press `A` and sign in "
            "with a Google account. Until Google has verified the app, its consent page warns "
            "that it is unverified: **Advanced \u203a Go to calzero**.",
            END,
        ]
    )


def changelog_section(version: str) -> str:
    text = (ROOT / "CHANGELOG.md").read_text()
    match = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n(.*?)(?=^## \[|\Z)", text, re.M | re.S)
    if not match:
        fail(f"CHANGELOG.md has no section for {version}")
    return match.group(1).strip()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("tag", help="the release tag, vX.Y.Z")
    parser.add_argument("--summary", help="the notes' first sentence, for a new release")
    args = parser.parse_args()
    if not re.fullmatch(r"v\d+\.\d+\.\d+", args.tag):
        fail(f"{args.tag} is not vX.Y.Z")
    version = args.tag[1:]
    folder = ROOT / "packaging" / "release" / args.tag
    packages = verified(folder)
    names = {p.name for p in packages}

    sums = folder / "SHA256SUMS"
    sums.write_text("".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in packages))
    site = sign_and_build_repositories(folder, version)
    signature = folder / "SHA256SUMS.minisig"
    with tempfile.TemporaryDirectory() as tmp:
        exists = subprocess.run(["gh", "release", "view", args.tag], capture_output=True, check=False).returncode == 0
        install = install_section(version, names)
        if exists:
            body = json.loads(gh("release", "view", args.tag, "--json", "body", capture=True))["body"]
            if BEGIN in body and END in body:
                body = body[: body.index(BEGIN)] + install + body[body.index(END) + len(END) :]
            else:
                # A release from before the install section had markers: its
                # first paragraph is the summary, the old install line goes.
                paragraphs = body.split("\n\n")
                kept = [p for p in paragraphs[1:] if not p.startswith("**Install")]
                body = "\n\n".join([paragraphs[0], install, *kept])
            notes = Path(tmp) / "notes.md"
            notes.write_text(body)
            gh("release", "upload", args.tag, *map(str, packages), str(sums), str(signature), "--clobber")
            gh("release", "edit", args.tag, "--notes-file", str(notes))
        else:
            if not args.summary:
                fail("a new release needs --summary (its notes' first sentence)")
            notes = Path(tmp) / "notes.md"
            notes.write_text(f"{args.summary}\n\n{install}\n\n{changelog_section(version)}\n")
            gh(
                "release", "create", args.tag, *map(str, packages), str(sums), str(signature),
                "--title", f"calzero {version}", "--notes-file", str(notes), "--verify-tag",
            )  # fmt: skip
    publish_site(site, version)
    print(f"publish-release: {len(packages)} packages, SHA256SUMS and its signature on {args.tag}")
    print("publish-release: the apt, dnf and pacman repositories on https://petronijus.github.io/calzero-packages/")
    for p in packages:
        print(f"  {p.name}")
    own_repo(args.tag)


def own_repo(tag: str) -> None:
    """The builder's own build of the release into their own repository,
    when the build environment names one and this machine builds Arch
    packages."""
    build_env = ROOT / "private" / "build-env.sh"
    if not build_env.is_file() or not exported(build_env).get("CALZERO_OWN_REPO"):
        return
    if not shutil.which("makepkg"):
        print(f"publish-release: not an Arch machine; build your own with `just own-repo {tag}` on one")
        return
    if subprocess.run([str(ROOT / "tools" / "dev" / "own-repo.sh"), tag], check=False).returncode != 0:
        fail(f"your own build failed; the release is published, run `just own-repo {tag}` again")


if __name__ == "__main__":
    main()
