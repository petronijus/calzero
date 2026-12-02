#!/usr/bin/env bash
# own-repo.sh — the builder's own calzero for a release, in a pacman
# repository of their own (`just own-repo <tag>`; `just publish-release`
# runs it when the build environment names one).
#
#   tools/dev/own-repo.sh vX.Y.Z
#
# The official packages carry only calzero's Google client. A builder whose
# Workspace blocks it (or who wants Teams, Mapy.com) builds calzero with
# clients of their own (private/build-env.sh, "Building your own calzero"),
# and such a build never learnt of updates. This makes that build an
# updatable one:
#
# - built from the release tag alone, in a clean checkout of its own
#   (packaging/own/checkout/, a git worktree, gitignored), so its version
#   and commit are the release's and nothing uncommitted rides along;
# - with the build environment's clients and the update key's public half
#   (CALZERO_UPDATE_PUBKEY, private/release-env.sh), so it looks for new
#   releases like an official build;
# - signed with the repositories' key (CALZERO_REPO_GPG_KEY,
#   private/signing-env.sh) into the pacman repository in
#   $CALZERO_OWN_REPO/<arch>/ (from the build environment): a directory
#   pacman reads as `Server = file://$CALZERO_OWN_REPO/$arch` in a
#   `[calzero]` section of pacman.conf, in place of calzero's public one.
#   pacman downloads as its own user (DownloadUser), so the directory must
#   be readable by everybody, which a home directory usually is not:
#   /srv/calzero, say, created once and owned by the builder.
#
# `pacman -Syu` then brings the builder's own build of each release, and
# calzero's update bar says so (src/update/install.rs). Arch only, for the
# machine's own architecture.
set -euo pipefail

if [[ $# -ne 1 || ! $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "usage: tools/dev/own-repo.sh vX.Y.Z" >&2
    exit 2
fi
tag=$1
version=${tag#v}
repo=$(git rev-parse --show-toplevel)
cd "$repo"
arch=$(uname -m)
for tool in makepkg repo-add gpg; do
    command -v "$tool" >/dev/null || {
        echo "own-repo: no $tool (an Arch machine builds its own repository)" >&2
        exit 1
    }
done
git rev-parse -q --verify "refs/tags/$tag" >/dev/null || {
    echo "own-repo: no tag $tag here" >&2
    exit 1
}

# What the environments export, each read in a shell of its own without
# the caller's CALZERO_* variables (the build environment is sourced again
# by with-oauth.sh for the build itself).
read_var() { # <file> <name>
    # shellcheck disable=SC2016 # the inner shell expands them
    env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" bash -c \
        'source "$1" >/dev/null 2>&1 || exit 1; printf "%s" "${!2:-}"' own-repo "$1" "$2"
}
build_env=${CALZERO_BUILD_ENV:-$repo/private/build-env.sh}
release_env=${CALZERO_RELEASE_ENV:-$repo/private/release-env.sh}
signing_env=${CALZERO_SIGNING_ENV:-$repo/private/signing-env.sh}
for file in "$build_env" "$release_env" "$signing_env"; do
    [[ -f $file ]] || {
        echo "own-repo: no $file (docs/development.md, \"Your own updates\")" >&2
        exit 1
    }
done
own=$(read_var "$build_env" CALZERO_OWN_REPO)
if [[ -z $own || $own != /* ]]; then
    echo "own-repo: $build_env sets no CALZERO_OWN_REPO (an absolute directory)" >&2
    exit 1
fi
dir=$own/$arch
mkdir -p "$dir" 2>/dev/null || true
if [[ ! -w $dir ]]; then
    echo "own-repo: $dir is not writable; create it once:" >&2
    echo "  sudo install -d -o $(id -un) -m 755 $own" >&2
    exit 1
fi
pubkey=$(read_var "$release_env" CALZERO_UPDATE_PUBKEY)
[[ -n $pubkey ]] || {
    echo "own-repo: $release_env exports no CALZERO_UPDATE_PUBKEY" >&2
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

pkgdest=$repo/packaging/own/pkg/$tag
rm -rf "$pkgdest"
mkdir -p "$pkgdest"
echo "own-repo: building $tag with $build_env"
(
    cd "$checkout"
    export CALZERO_BUILD_ENV=$build_env CALZERO_PKGDEST=$pkgdest CALZERO_UPDATE_PUBKEY=$pubkey
    # The tag passed `just ci` when it was cut; the package's check()
    # would only run the tests again.
    tools/dev/package.sh --nocheck
)
pkg=calzero-$version-1-$arch.pkg.tar.zst
[[ -f $pkgdest/$pkg ]] || {
    echo "own-repo: makepkg made no $pkg (a .dirty or .rN version is not the release)" >&2
    ls "$pkgdest" >&2
    exit 1
}
# It looks for updates: the key is in the binary.
bsdtar -xOf "$pkgdest/$pkg" usr/bin/calzero | grep -aF -- "$pubkey" >/dev/null || {
    echo "own-repo: $pkg does not carry the update key" >&2
    exit 1
}

# Signed into the repository; only the newest package is kept (-R).
keys=$(mktemp -d)
trap 'rm -rf "$keys"' EXIT
GNUPGHOME=$keys && export GNUPGHOME && chmod 700 "$GNUPGHOME"
read_var "$signing_env" CALZERO_REPO_GPG_KEY | base64 -d | gpg --batch --quiet --import
cp "$pkgdest/$pkg" "$dir/"
gpg --batch --yes --detach-sign -o "$dir/$pkg.sig" "$dir/$pkg"
(cd "$dir" && repo-add --quiet --remove calzero.db.tar.gz "$pkg")
for db in calzero.db calzero.files; do
    rm -f "$dir/$db" "$dir/$db.sig"
    cp "$dir/$db.tar.gz" "$dir/$db"
    gpg --batch --yes --detach-sign -o "$dir/$db.sig" "$dir/$db"
    gpg --batch --verify "$dir/$db.sig" "$dir/$db" 2>/dev/null
done
chmod -R a+rX "$own"
echo "own-repo: $pkg in $dir"
echo "own-repo: pacman.conf: [calzero] SigLevel = Required, Server = file://$own/\$arch"
