#!/usr/bin/env bash
# package.sh — builds the Arch package from this checkout (`just package`).
#
# makepkg writes the version it works out into the PKGBUILD it runs, so it
# runs on a copy in packaging/arch/build/ (ignored by git) and the
# committed PKGBUILD stays as it is. The package lands in packaging/arch/
# ($CALZERO_PKGDEST names another directory: `just package-public` builds
# into packaging/arch/public/), where the last two are kept.
# The OAuth clients come from the build environment (with-oauth.sh); the
# PKGBUILD refuses to build without them.
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
build="$repo/packaging/arch/build"
mkdir -p "$build"
cp "$repo/packaging/arch/PKGBUILD" "$build/PKGBUILD"
cd "$build"
dest=${CALZERO_PKGDEST:-$repo/packaging/arch}
mkdir -p "$dest"
export CALZERO_REPO="$repo" PKGDEST="$dest"
"$repo/tools/dev/with-oauth.sh" makepkg --force --cleanbuild --nodeps "$@"

# The newest package and the one before it, to go back to; the rest is
# moved to the trash.
cd "$dest"
mapfile -t old < <(find . -maxdepth 1 -name '*.pkg.tar.zst' -printf '%T@ %f\n' | sort -rn | tail -n +3 | cut -d' ' -f2-)
if ((${#old[@]})); then
    # The trash refuses a bind mount (~/Documents/Dev here): the same
    # directory through the filesystem's own mount.
    read -r target source fsroot < <(findmnt -nro TARGET,SOURCE,FSROOT -T .)
    real=$PWD
    if [[ $fsroot != / ]]; then
        whole=$(findmnt -nro TARGET,FSROOT -S "${source%%\[*}" | awk '$2 == "/" { print $1; exit }')
        [[ -z $whole ]] || real="$whole$fsroot${PWD#"$target"}"
    fi
    if gio trash -- "${old[@]/#/$real/}"; then
        echo "trashed ${#old[@]} older packages"
    else
        echo "package: the older packages were not removed" >&2
    fi
fi
