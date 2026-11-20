#!/usr/bin/env bash
# package.sh — builds the Arch package from this checkout (`just package`).
#
# makepkg writes the version it works out into the PKGBUILD it runs, so it
# runs on a copy in packaging/arch/build/ (ignored by git) and the
# committed PKGBUILD stays as it is. The package lands in packaging/arch/.
# The OAuth clients come from 1Password (with-oauth.sh); the PKGBUILD
# refuses to build without them.
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
build="$repo/packaging/arch/build"
mkdir -p "$build"
cp "$repo/packaging/arch/PKGBUILD" "$build/PKGBUILD"
cd "$build"
export CALZERO_REPO="$repo" PKGDEST="$repo/packaging/arch"
exec "$repo/tools/dev/with-oauth.sh" makepkg --force --cleanbuild --nodeps "$@"
