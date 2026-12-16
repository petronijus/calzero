#!/usr/bin/env bash
# own-macos.sh — the builder's own calzero.app for a release, installed in
# /Applications (`just own-macos <tag>`): the macOS side of own-repo.sh.
#
#   tools/dev/own-macos.sh vX.Y.Z
#
# The official .dmg carries only calzero's Google client. A builder whose
# Workspace blocks it (or who wants Teams, Mapy.com) builds calzero with
# clients of their own (private/build-env.sh, "Building your own calzero").
# This builds that calzero as a Mac app:
#
# - from the release tag alone, in a clean checkout of its own
#   (packaging/own/checkout/, the git worktree own-repo.sh uses too,
#   gitignored), so its version and commit are the release's and nothing
#   uncommitted rides along;
# - with this checkout's tools/dev/macos-build.sh --own on that tree: the
#   build environment's clients, universal, signed with the Developer ID
#   (CALZERO_SIGN_IDENTITY names another certificate) and the identifier
#   the Keychain grants the sign-ins to;
# - without the update key: an app that updates itself would replace this
#   build with the official one, and its clients with calzero's alone. The
#   next release is this script again;
# - installed as /Applications/calzero.app (CALZERO_APP_DIR names another
#   directory); a calzero running there is quit first, the app it replaces
#   goes to the Trash.
set -euo pipefail

if [[ $# -ne 1 || ! $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "usage: tools/dev/own-macos.sh vX.Y.Z" >&2
    exit 2
fi
tag=$1
repo=$(git rev-parse --show-toplevel)
cd "$repo"
[[ $(uname -s) == Darwin ]] || {
    echo "own-macos: a Mac builds its own app (on Linux: just own-repo)" >&2
    exit 1
}
git rev-parse -q --verify "refs/tags/$tag" >/dev/null || {
    echo "own-macos: no tag $tag here (git fetch --tags)" >&2
    exit 1
}
build_env=${CALZERO_BUILD_ENV:-$repo/private/build-env.sh}
[[ -f $build_env ]] || {
    echo "own-macos: no $build_env (docs/development.md, \"Building your own calzero\")" >&2
    exit 1
}
apps=${CALZERO_APP_DIR:-/Applications}
[[ -d $apps && -w $apps ]] || {
    echo "own-macos: $apps is not a writable directory" >&2
    exit 1
}

# The tag, clean, in a worktree kept between releases (its target/ too,
# so the next release builds incrementally).
checkout=$repo/packaging/own/checkout
if [[ ! -d $checkout/.git && ! -f $checkout/.git ]]; then
    git worktree add --detach --quiet "$checkout" "$tag"
fi
git -C "$checkout" checkout --quiet --force --detach "$tag"
git -C "$checkout" clean --quiet -fdx -e /target/

out=$repo/packaging/own/macos/$tag
echo "own-macos: building $tag with $build_env"
# Nothing of the caller's CALZERO_* rides along: the build environment
# (sourced by with-oauth.sh) and the release's identity are all it gets.
env -i HOME="$HOME" USER="${USER:-$(id -un)}" PATH="$PATH" TERM="${TERM:-dumb}" \
    ${CALZERO_SIGN_IDENTITY:+CALZERO_SIGN_IDENTITY="$CALZERO_SIGN_IDENTITY"} \
    CALZERO_BUILD_ENV="$build_env" CALZERO_SOURCE="$checkout" \
    CALZERO_VERSION="${tag#v}" \
    CALZERO_COMMIT="$(git -C "$checkout" rev-parse --short HEAD)" \
    CALZERO_COMMIT_DATE="$(TZ=Europe/Prague git -C "$checkout" show -s --format=%cd --date=short-local HEAD)" \
    "$repo/tools/dev/with-oauth.sh" "$repo/tools/dev/macos-build.sh" "$out" --own
built=$out/calzero.app
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$built/Contents/Info.plist")
[[ $version == "${tag#v}" ]] || {
    echo "own-macos: $built is $version, not ${tag#v}" >&2
    exit 1
}

# Installed: a running calzero quits, the old app goes to the Trash.
dest=$apps/calzero.app
if pgrep -qf "^$dest/Contents/MacOS/calzero"; then
    osascript -e 'quit app id "com.petronijus.calzero"' >/dev/null 2>&1 || true
    for _ in $(seq 20); do
        pgrep -qf "^$dest/Contents/MacOS/calzero" || break
        sleep 0.5
    done
    if pgrep -qf "^$dest/Contents/MacOS/calzero"; then
        echo "own-macos: calzero in $dest is still running; quit it and run this again" >&2
        exit 1
    fi
fi
if [[ -e $dest ]]; then
    trash "$dest"
fi
ditto "$built" "$dest"
codesign --verify --strict "$dest"
echo "own-macos: calzero $version in $dest"
