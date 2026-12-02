#!/usr/bin/env bash
# stage.sh — lays calzero out under a root directory the way a Linux
# package installs it: the binary, the desktop entry, the licence, the icon
# in every size, the Omarchy bar widget. One layout for every package: the
# PKGBUILD's package() (`just package`) and the official packages
# (`just package-public`: nfpm's deb, rpm and Arch package, the tar.gz)
# all stage with it.
#
#   tools/dev/stage.sh <binary> <root>
#
# Needs rsvg-convert (librsvg) for the PNG icons.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: tools/dev/stage.sh <binary> <root>" >&2
    exit 2
fi
binary=$1
root=$2
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)

install -Dm755 "$binary" "$root/usr/bin/calzero"
install -Dm644 "$repo/packaging/calzero.desktop" "$root/usr/share/applications/calzero.desktop"
install -Dm644 "$repo/LICENSE-MIT" "$root/usr/share/licenses/calzero/LICENSE-MIT"
install -Dm644 "$repo/LICENSE-APACHE" "$root/usr/share/licenses/calzero/LICENSE-APACHE"

# The icon: the SVG for every size a theme scales, and PNGs rendered from
# it for the fixed sizes some launchers and bars only look up.
icon="$repo/assets/icon/calzero.svg"
icons="$root/usr/share/icons/hicolor"
install -Dm644 "$icon" "$icons/scalable/apps/calzero.svg"
for size in 16 22 24 32 48 64 128 256 512; do
    install -dm755 "$icons/${size}x${size}/apps"
    rsvg-convert -w "$size" -h "$size" "$icon" -o "$icons/${size}x${size}/apps/calzero.png"
done

# The Omarchy bar widget: linked into ~/.config/omarchy/plugins by the user
# (`just install-bar-widget` does it), never placed there by a package.
plugin="$repo/integrations/omarchy/petronijus.calzero"
for f in "$plugin"/*; do
    install -Dm644 "$f" "$root/usr/share/calzero/omarchy/petronijus.calzero/$(basename "$f")"
done
