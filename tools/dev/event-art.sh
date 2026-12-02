#!/usr/bin/env bash
# event-art.sh — the event card's illustrations (assets/events/*.webp, built
# into calzero by src/ui/art.rs) from their originals in
# assets/events/source/, at twice the size the card shows them: the card is
# 380 px wide (src/ui/panel.rs, PANEL_PX), so 760 px, one image pixel per
# screen pixel on a Retina display. Narrower than the sprite atlas' 1024 px
# pages, several share one in the GPU's memory; a wider picture gets a page
# of its own (src/ui/art.rs).
#
#   tools/dev/event-art.sh
#
# Run it after adding or changing an original; it rewrites every picture.
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
src=$repo/assets/events/source
out=$repo/assets/events
width=760
command -v magick >/dev/null || {
    echo "event-art: needs ImageMagick (magick)" >&2
    exit 1
}
for original in "$src"/*.webp; do
    name=$(basename "$original")
    magick "$original" -filter Lanczos -resize "${width}x" -strip \
        -define webp:method=6 -quality 90 "$out/$name"
done
echo "event-art: $(find "$out" -maxdepth 1 -name '*.webp' | wc -l) pictures, ${width} px wide"
