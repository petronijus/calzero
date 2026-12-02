#!/usr/bin/env bash
# aur-update.sh — writes the AUR package calzero-bin for a published
# release (`just aur-update vX.Y.Z`): a PKGBUILD that installs the
# release's tar.gz (x86_64 and aarch64) with the checksums of its
# SHA256SUMS, and its .SRCINFO, in a clone of the AUR repository
# (packaging/aur/calzero-bin, ignored by git). It commits there; pushing to
# the AUR is `git -C packaging/aur/calzero-bin push`, on the owner's word.
#
# The tar.gz holds the tree every package installs (tools/dev/stage.sh),
# so calzero-bin installs exactly what the release's Arch package does.
set -euo pipefail

if [[ $# -ne 1 || ! $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "usage: tools/dev/aur-update.sh vX.Y.Z" >&2
    exit 2
fi
tag=$1
version=${tag#v}
repo=$(git rev-parse --show-toplevel)
aur="$repo/packaging/aur/calzero-bin"
release="https://github.com/petronijus/calzero/releases/download/$tag"

sums=$(curl -sSfL "$release/SHA256SUMS") || {
    echo "aur-update: $tag has no SHA256SUMS on GitHub (just publish-release)" >&2
    exit 1
}
sum_of() {
    awk -v f="$1" '$2 == f { print $1 }' <<<"$sums" | grep . || {
        echo "aur-update: $1 is not in $tag's SHA256SUMS" >&2
        exit 1
    }
}
x86=$(sum_of "calzero-$version-linux-x86_64.tar.gz")
arm=$(sum_of "calzero-$version-linux-aarch64.tar.gz")

if [[ ! -d $aur/.git ]]; then
    mkdir -p "$(dirname "$aur")"
    git clone ssh://aur@aur.archlinux.org/calzero-bin.git "$aur"
fi
git -C "$aur" pull --quiet --ff-only 2>/dev/null || true

cat >"$aur/PKGBUILD" <<PKGBUILD
# Maintainer: Petr Parkan Janda <petronijus at users dot noreply dot github dot com>
#
# Written by calzero's tools/dev/aur-update.sh from the GitHub release;
# changes belong there: https://github.com/petronijus/calzero
pkgname=calzero-bin
pkgver=$version
pkgrel=1
pkgdesc="Keyboard-first Google Calendar client for the Linux desktop (official build)"
arch=('x86_64' 'aarch64')
url="https://github.com/petronijus/calzero"
license=('MIT OR Apache-2.0')
depends=('glibc' 'libxcb' 'libxkbcommon' 'libxkbcommon-x11' 'vulkan-icd-loader' 'wayland'
         'fontconfig' 'freetype2' 'libnotify' 'xdg-utils')
provides=('calzero')
conflicts=('calzero' 'chronos')
options=('!strip' '!debug')
source_x86_64=("$release/calzero-$version-linux-x86_64.tar.gz")
source_aarch64=("$release/calzero-$version-linux-aarch64.tar.gz")
sha256sums_x86_64=('$x86')
sha256sums_aarch64=('$arm')

package() {
    cp -a "\$srcdir/calzero-\$pkgver-linux-\$CARCH/usr" "\$pkgdir/"
}
PKGBUILD

(cd "$aur" && makepkg --printsrcinfo >.SRCINFO)
git -C "$aur" add PKGBUILD .SRCINFO
if git -C "$aur" diff --cached --quiet; then
    echo "aur-update: calzero-bin is already $version"
else
    git -C "$aur" commit --quiet -m "Update to $version"
    echo "aur-update: committed calzero-bin $version in $aur; push: git -C $aur push"
fi
