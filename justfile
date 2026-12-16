# calzero task runner — https://just.systems. `just` lists the recipes.
# The fast lane (`just check`) is what the pre-push hook and the Claude Code
# Stop hook run; `just ci` is the full gate before a change counts as done.
# There is no hosted CI: these recipes are the CI, run on the Omarchy desktop.

set shell := ["bash", "-euo", "pipefail", "-c"]

# List the recipes
default:
    @just --list --unsorted

# ── setup ────────────────────────────────────────────────────────────────

# One-time setup of a clone on a new machine (idempotent)
setup: doctor
    lefthook install
    cargo fetch --locked

# Check this machine against the pinned toolchain
doctor:
    tools/dev/doctor.sh

# ── fast lane (≲ 1 min once the dependency cache is warm) ───────────────

# Formatting, clippy, the docs check and the unit tests
check: fmt-check lint lint-docs test && prune

# Format every source file in place
fmt:
    tools/dev/format.sh --all

# Fail if any source file is not formatted
fmt-check:
    tools/dev/format.sh --check --all

# Clippy on every target, warnings are errors
lint:
    cargo clippy --locked --all-targets -- -D warnings

# Docs name only recipes, files, headings and imports that exist; the README only keys that exist, in short rows
lint-docs:
    tools/dev/docs-check.py
    tools/dev/readme-check.py

# Unit tests (library and binary)
test:
    cargo test --locked

# ── full gate ────────────────────────────────────────────────────────────

# Everything: the fast lane plus an optimised build of the app
ci: check build && prune-release

# ── everyday ─────────────────────────────────────────────────────────────

# Optimised build (target/release/calzero), OAuth clients from the build environment
build:
    tools/dev/with-oauth.sh cargo build --locked --release

# Remove from target/debug what the current build does not use (after every check)
prune:
    tools/dev/prune-target.py target/debug \
        "cargo test --locked --no-run" \
        "cargo clippy --locked --all-targets -- -D warnings"

# The same in target/release (after ci)
prune-release:
    tools/dev/prune-target.py target/release "cargo build --locked --release"

# Run the app (debug build, OAuth clients from the build environment); arguments go to calzero
run *args:
    tools/dev/with-oauth.sh cargo run --locked -- {{args}}

# Open calzero on a throwaway store of fictional calendars (examples/demo_store.rs), for screenshots; nothing reaches Google
demo:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=$(mktemp -d -t calzero-demo.XXXXXX)
    mkdir -m 700 "$dir/runtime"
    cargo run --locked -q --example demo_store -- "$dir/data/calzero/calzero.sqlite3"
    # Its own runtime directory, so it runs beside your calzero (one
    # instance per runtime directory) instead of showing that one.
    wayland=${WAYLAND_DISPLAY:-wayland-0}
    [[ $wayland == /* ]] || wayland="${XDG_RUNTIME_DIR:?}/$wayland"
    CALZERO_DEMO=1 XDG_RUNTIME_DIR="$dir/runtime" WAYLAND_DISPLAY="$wayland" \
        XDG_DATA_HOME="$dir/data" XDG_CONFIG_HOME="$dir/config" XDG_CACHE_HOME="$dir/cache" \
        cargo run --locked -q

# Sign a real Google account in (phase 0 spike); kind: google or workspace
sign-in-spike kind="google":
    tools/dev/with-oauth.sh cargo run --locked --example sign_in_spike -- {{kind}}

# Sync signed-in accounts into the local store (phase 1 spike); no e-mails = every stored account
sync-spike *emails:
    tools/dev/with-oauth.sh cargo run --locked --example sync_spike -- {{emails}}

# Run the poller against the signed-in accounts for a while (phase 1 spike)
poll-spike seconds="120":
    tools/dev/with-oauth.sh cargo run --locked --example poll_spike -- {{seconds}}

# Write to two test calendars end to end: insert, patch, move, etag conflicts, delete (phase 2 spike)
write-spike email calendar second:
    tools/dev/with-oauth.sh cargo run --locked --example write_spike -- {{email}} {{calendar}} {{second}}

# Formatted descriptions at Google: written, read back, compared, deleted (a test calendar, no guests)
description-spike email calendar:
    tools/dev/with-oauth.sh cargo run --locked --example description_spike -- {{email}} {{calendar}}

# A test calendar's default reminders at Google: set, stale-etag 412, none clears, restored (phase 6 spike)
reminders-spike email calendar:
    tools/dev/with-oauth.sh cargo run --locked --example reminders_spike -- {{email}} {{calendar}}

# ── desktop ──────────────────────────────────────────────────────────────

# Build the Arch package from this checkout, OAuth clients from the build environment (packaging/arch); version from the last release tag
package:
    tools/dev/package.sh
    tools/dev/prune-target.py target/dist

# Official Linux packages for a GitHub release: deb, rpm, Arch, tar.gz for x86_64 and aarch64, in a Debian 12 container (on a release tag; --on <host> builds over ssh)
package-public *args:
    tools/dev/package-public.sh {{args}}

# Official macOS package for a GitHub release: a notarized universal .dmg, here on a Mac, else on the macOS build VM (private/build-vm.sh)
package-macos *args:
    tools/dev/package-macos.sh {{args}}

# Put packaging/release/<tag>/ on the GitHub release with one SHA256SUMS (creates it with --summary when it does not exist)
[positional-arguments]
publish-release tag *args:
    tools/dev/publish-release.py "$@"

# Your own build of a release (clients from the build environment) into your own signed pacman repository, $CALZERO_OWN_REPO
own-repo tag:
    tools/dev/own-repo.sh {{tag}}

# Your own build of a release as a Mac app (clients from the build environment), installed in /Applications
own-macos tag:
    tools/dev/own-macos.sh {{tag}}

# Write the AUR package calzero-bin for a published release into packaging/aur/ and commit it there (pushing is yours)
aur-update tag:
    tools/dev/aur-update.sh {{tag}}

# The macOS build VM by hand: up (make room, start), down (shut down, restart what was stopped), status
build-vm action="status":
    tools/dev/vm-lease.sh {{action}}

# Install the newest package built (asks for sudo)
install:
    pkg=$(ls -t packaging/arch/calzero-*.pkg.tar.zst | head -n 1) && sudo pacman -U "$pkg"

# Cut a release: version bump, changelog, `just ci`, commit, tag vX.Y.Z, package (nothing is pushed); --readme-reviewed when the README rightly stays as it was
release version *flags:
    tools/dev/release.py {{version}} {{flags}}

# Link the Omarchy bar widget into the shell's user plugins: the installed package's copy when there is one (it updates with the package), else this checkout's; `omarchy restart shell` loads a new version
install-bar-widget:
    mkdir -p "$HOME/.config/omarchy/plugins"
    src="/usr/share/calzero/omarchy/petronijus.calzero"; [[ -d "$src" ]] || src="$(pwd)/integrations/omarchy/petronijus.calzero"; \
    dst="$HOME/.config/omarchy/plugins/petronijus.calzero"; \
    former="$HOME/.config/omarchy/plugins/petronijus.chronos"; \
    if [[ -L "$former" ]]; then gio trash "$former" && echo "trashed the former widget's link $former"; fi; \
    if [[ -e "$dst" && ! -L "$dst" ]]; then echo "$dst exists and is not a link: left as it is" >&2; exit 1; fi; \
    ln -sfn "$src" "$dst" && echo "linked $dst -> $src"
