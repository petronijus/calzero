#!/usr/bin/env bash
# linux-build.sh — inside the build container (packaging/linux/Containerfile),
# builds calzero for one architecture and makes its official packages: a
# deb, an rpm, an Arch package (nfpm, packaging/linux/nfpm.yaml) and a
# tar.gz of the same tree. tools/dev/package-public.sh runs it; nothing else
# should.
#
#   tools/dev/linux-build.sh <x86_64|aarch64> <out dir>
#
# The environment carries the release: CALZERO_VERSION, CALZERO_COMMIT,
# CALZERO_COMMIT_DATE and calzero's OAuth client (CALZERO_GOOGLE_CLIENT_*),
# all set by package-public.sh. The checkout is /src; target/linux/ holds
# the build, so a second release reuses what did not change.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: tools/dev/linux-build.sh <x86_64|aarch64> <out dir>" >&2
    exit 2
fi
arch=$1
out=$2
case $arch in
    x86_64) triple=x86_64-unknown-linux-gnu nfpm_arch=amd64 objdump=objdump machine=x86-64 ;;
    aarch64) triple=aarch64-unknown-linux-gnu nfpm_arch=arm64 objdump=aarch64-linux-gnu-objdump machine=aarch64 ;;
    *)
        echo "linux-build: no architecture $arch (x86_64 or aarch64)" >&2
        exit 2
        ;;
esac
: "${CALZERO_VERSION:?}" "${CALZERO_COMMIT:?}" "${CALZERO_COMMIT_DATE:?}"
: "${CALZERO_GOOGLE_CLIENT_ID:?}" "${CALZERO_GOOGLE_CLIENT_SECRET:?}"

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
export CARGO_TARGET_DIR="$repo/target/linux"
cargo build --locked --profile dist --target "$triple"
binary="$CARGO_TARGET_DIR/$triple/dist/calzero"

# The binary asks for no newer glibc than the image's, and is the
# architecture it says.
newest=$("$objdump" -T "$binary" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n 1)
image=$(ldd --version | sed -n '1s/.* //p')
if [[ $(printf '%s\n%s\n' "$newest" "$image" | sort -V | tail -n 1) != "$image" ]]; then
    echo "linux-build: $binary asks for glibc $newest, newer than $image" >&2
    exit 1
fi
file -b "$binary" | grep -q "$machine" || {
    echo "linux-build: $binary is not $arch: $(file -b "$binary")" >&2
    exit 1
}

staged="$CARGO_TARGET_DIR/$triple/staged"
rm -rf "$staged"
tools/dev/stage.sh "$binary" "$staged"

mkdir -p "$out"
# nfpm expands the environment in some fields only, not in a file's
# source path: the configuration gets the values written in.
config="$CARGO_TARGET_DIR/$triple/nfpm.yaml"
sed -e "s|\${CALZERO_ARCH}|$nfpm_arch|g" -e "s|\${CALZERO_VERSION}|$CALZERO_VERSION|g" \
    -e "s|\${CALZERO_STAGED}|$staged|g" packaging/linux/nfpm.yaml >"$config"
for packager in deb rpm archlinux; do
    nfpm package --config "$config" --packager "$packager" --target "$out/"
done

# The tar.gz: the same tree in a directory of its own, for any other
# distribution (unpack, copy usr/ to /usr or ~/.local).
name="calzero-$CALZERO_VERSION-linux-$arch"
rm -rf "${staged:?}.tar"
mkdir -p "$staged.tar/$name"
cp -a "$staged/usr" "$staged.tar/$name/"
tar --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime="$CALZERO_COMMIT_DATE 00:00Z" \
    -C "$staged.tar" -czf "$out/$name.tar.gz" "$name"
rm -rf "$staged.tar"
echo "linux-build: $arch done"
