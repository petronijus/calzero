#!/usr/bin/env bash
# package-public.sh — builds calzero's official Linux packages, the ones a
# GitHub release carries (`just package-public`): for x86_64 and aarch64 a
# deb, an rpm, an Arch package and a tar.gz, plus SHA256SUMS-linux.
#
#   tools/dev/package-public.sh [--on <ssh host>] [--arch x86_64|aarch64]…
#
# What goes in differs from `just package` (the builder's own package):
# only calzero's own Google OAuth client, from the release build
# environment ($CALZERO_RELEASE_ENV, else private/release-env.sh), and
# nothing from the caller's shell — no Workspace,
# no Mapy.com key, no Microsoft Entra app. It builds only a release: HEAD
# on a tag vX.Y.Z with a clean tree, so the version and commit the packages
# report are ones anybody can check out.
#
# The build runs in a container (packaging/linux/Containerfile, Debian 12)
# so the binary runs on older distributions than the builder's Arch; podman
# or docker builds the image once. The packages land in
# packaging/release/vX.Y.Z/ (ignored by git), are installed and started
# (`calzero --version`) in Debian, Ubuntu, Fedora and Arch containers, and
# must carry the release environment's client and none of the words in
# private/words.txt (tools/dev/private-words.py).
#
# --on <host> builds on another machine over ssh (a Linux box with podman,
# e.g. claudebox when the release is cut on the MacBook): it checks the tag
# out in a clone of its own (~/build/calzero), sends the release
# environment over ssh's stdin (never on a command line) and copies the
# packages back. The release environment is read here, so the remote host
# needs no password manager.
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
cd "$repo"

on=""
archs=()
while (($#)); do
    case $1 in
        --on)
            on=${2:?--on needs a host}
            shift 2
            ;;
        --arch)
            archs+=("${2:?--arch needs x86_64 or aarch64}")
            shift 2
            ;;
        *)
            echo "usage: tools/dev/package-public.sh [--on <ssh host>] [--arch x86_64|aarch64]…" >&2
            exit 2
            ;;
    esac
done
if ((${#archs[@]} == 0)); then
    archs=(x86_64 aarch64)
fi

if ! tag=$(git describe --exact-match --tags --match 'v[0-9]*' HEAD 2>/dev/null); then
    echo "package-public: HEAD is not a release tag; check out vX.Y.Z (or cut one: just release)" >&2
    exit 1
fi
if ! git diff --quiet HEAD || [[ -n $(git status --porcelain --untracked-files=no) ]]; then
    echo "package-public: uncommitted changes; an official package is built from the tag alone" >&2
    exit 1
fi
version=${tag#v}
out="$repo/packaging/release/$tag"

# The release environment as NAME=value lines on stdout: what the file
# exports, in a shell that starts with none of the caller's CALZERO_*
# variables. "-" reads the lines from stdin instead (a remote build).
release_vars() {
    local file=${CALZERO_RELEASE_ENV:-$repo/private/release-env.sh}
    if [[ $file == - ]]; then
        cat
        return
    fi
    if [[ ! -f $file ]]; then
        echo "package-public: no release build environment ($file)" >&2
        echo "  it exports CALZERO_GOOGLE_CLIENT_ID and _SECRET (docs/development.md, \"Releasing\")" >&2
        return 2
    fi
    local signing=${CALZERO_SIGNING_ENV:-$repo/private/signing-env.sh}
    if [[ ! -f $signing ]]; then
        echo "package-public: no signing environment ($signing)" >&2
        echo "  it exports CALZERO_REPO_GPG_KEY, which signs the rpm (docs/development.md, \"Releasing\")" >&2
        return 2
    fi
    # What must not be in a package, for the build's check (here or on
    # another machine, which has no private overlay).
    local words
    words=$(tools/dev/private-words.py --require --pattern) || return 2
    printf 'CALZERO_PRIVATE_PATTERN=%s\n' "$words"
    # From the signing environment only the repository key: the rpm is
    # signed in the build; SHA256SUMS is signed when it is published.
    # shellcheck disable=SC2016 # the inner shell expands them, not this one
    env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" bash -c '
        source "$1" >/dev/null || exit 1
        source "$2" >/dev/null || exit 1
        for name in $(compgen -e); do
            case $name in
                CALZERO_UPDATE_SIGNING_KEY) ;;
                CALZERO_*) printf "%s=%s\n" "$name" "${!name}" ;;
            esac
        done
    ' release-env "$file" "$signing"
}

if [[ -n $on ]]; then
    # The tag must be on GitHub: the remote clone fetches it from there.
    if ! git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null; then
        echo "package-public: $tag is not on origin; push it first (git push --follow-tags)" >&2
        exit 1
    fi
    url=$(git remote get-url origin)
    case $url in git@github.com:*) url="https://github.com/${url#git@github.com:}" ;; esac
    echo "package-public: $tag on $on"
    # shellcheck disable=SC2029 # url, tag and arch are this side's, on purpose
    ssh "$on" "set -e
        mkdir -p ~/build
        [ -d ~/build/calzero/.git ] || git clone --quiet '$url' ~/build/calzero
        cd ~/build/calzero
        git fetch --quiet --tags --force origin
        git checkout --quiet --force '$tag'
        git clean --quiet -fdx -e /target/ -e /packaging/release/"
    archs_args=""
    for arch in "${archs[@]}"; do archs_args+=" --arch $arch"; done
    # shellcheck disable=SC2029 # url, tag and arch are this side's, on purpose
    release_vars | ssh "$on" "cd ~/build/calzero && CALZERO_RELEASE_ENV=- tools/dev/package-public.sh$archs_args"
    mkdir -p "$out"
    scp -q "$on:build/calzero/packaging/release/$tag/*" "$out/"
    (cd "$out" && sha256sum -c --quiet SHA256SUMS-linux)
    echo "package-public: copied to $out"
    ls -l "$out"
    exit 0
fi

# Read before anything is built, so a locked password manager fails fast.
# The values stay in this shell's memory and reach the container through
# its environment, never a command line.
vars=$(release_vars)
names=()
while IFS='=' read -r name value; do
    [[ -n $name ]] || continue
    export "$name=$value"
    names+=(--env "$name")
done < <(printf '%s\n' "$vars")
if [[ -z ${CALZERO_GOOGLE_CLIENT_ID:-} || -z ${CALZERO_GOOGLE_CLIENT_SECRET:-} ]]; then
    echo "package-public: the release environment has no Google OAuth client" >&2
    exit 1
fi

if command -v podman >/dev/null; then
    engine=podman
    as_me=(--userns=keep-id)
    cache_mount=calzero-cargo:/cache:U
elif command -v docker >/dev/null; then
    engine=docker
    as_me=(--user "$(id -u):$(id -g)")
    cache_mount=calzero-cargo:/cache
else
    echo "package-public: neither podman nor docker" >&2
    exit 1
fi

# The image is named after its Containerfile, so a change rebuilds it.
image="calzero-build:$(sha256sum packaging/linux/Containerfile | cut -c1-12)"
if ! $engine image inspect "$image" >/dev/null 2>&1; then
    echo "package-public: building the image $image"
    $engine build -t "$image" -f packaging/linux/Containerfile packaging/linux
fi

# Docker on a Mac shares the checkout with the container slowly, and lets it
# not set a large file's mode there: the build stays in the cache volume.
target=()
[[ $(uname -s) == Darwin ]] && target=(--env CARGO_TARGET_DIR=/cache/target)

# No release build needs more memory than this, so it fits a small machine and
# a Mac's Docker: a build that outgrows it fails here, on a big one too.
memory=(--memory 8g --memory-swap 8g)

# What an earlier run left; a macOS package beside it stays.
mkdir -p "$out"
rm -rf "$out"/*.deb "$out"/*.rpm "$out"/*.pkg.tar.zst "$out"/*.tar.gz "$out/SHA256SUMS-linux"
export CALZERO_VERSION=$version
export CALZERO_COMMIT CALZERO_COMMIT_DATE
CALZERO_COMMIT=$(git rev-parse --short HEAD)
CALZERO_COMMIT_DATE=$(TZ=Europe/Prague git show -s --format=%cd --date=short-local HEAD)
for arch in "${archs[@]}"; do
    echo "package-public: $tag for $arch"
    $engine run --rm "${as_me[@]}" "${memory[@]}" \
        -v "$repo:/src" -v "$cache_mount" -w /src \
        --env CARGO_HOME=/cache/cargo \
        --env CALZERO_VERSION --env CALZERO_COMMIT --env CALZERO_COMMIT_DATE \
        ${target[@]+"${target[@]}"} "${names[@]}" \
        "$image" tools/dev/linux-build.sh "$arch" "/src/packaging/release/$tag"
done

# Every package carries the release environment's client (its id, not
# printed, is in the binary), and installs and starts where it is meant to:
# a distribution's own package manager in its own container. aarch64 runs
# only where this machine can run arm64 containers (its own, or qemu binfmt).
cd "$out"
smoke() {
    local arch=$1 platform=$2 image=$3 file=$4 install=$5
    if [[ $platform == linux/arm64 && ! $(uname -m) =~ ^(arm64|aarch64)$ &&
        ! -e /proc/sys/fs/binfmt_misc/qemu-aarch64 ]]; then
        echo "package-public: $file not started (no arm64 emulation here)"
        return 0
    fi
    $engine run --rm --platform "$platform" -v "$out:/pkg:ro" \
        --env CALZERO_GOOGLE_CLIENT_ID "$image" sh -c "
            $install /pkg/$file >/dev/null 2>&1 || $install /pkg/$file
            calzero --version
            grep -qaF -- \"\$CALZERO_GOOGLE_CLIENT_ID\" /usr/bin/calzero || {
                echo 'package-public: $file does not carry the release client' >&2; exit 1; }" |
        sed "s|^|  $image ($arch): |"
}
for arch in "${archs[@]}"; do
    case $arch in
        x86_64) deb=amd64 rpm=x86_64 platform=linux/amd64 ;;
        aarch64) deb=arm64 rpm=aarch64 platform=linux/arm64 ;;
    esac
    apt="apt-get update -qq && apt-get install -y -qq"
    # Together, one architecture at a time: a tag holds one platform's image.
    tests=()
    smoke "$arch" "$platform" docker.io/library/debian:12 "calzero_${version}-1_$deb.deb" "$apt" &
    tests+=($!)
    smoke "$arch" "$platform" docker.io/library/ubuntu:24.04 "calzero_${version}-1_$deb.deb" "$apt" &
    tests+=($!)
    smoke "$arch" "$platform" registry.fedoraproject.org/fedora:latest "calzero-$version-1.$rpm.rpm" "dnf install -y -q" &
    tests+=($!)
    if [[ $arch == x86_64 ]]; then
        # pacman filters its downloader's system calls, which emulation
        # (x86_64 on an arm64 host) cannot do.
        pacman=pacman
        [[ $(uname -m) == x86_64 ]] || pacman="pacman --disable-sandbox-syscalls"
        smoke "$arch" "$platform" docker.io/library/archlinux:latest "calzero-$version-1-$arch.pkg.tar.zst" \
            "$pacman -Sy --noconfirm --needed archlinux-keyring >/dev/null && $pacman -U --noconfirm" &
        tests+=($!)
    fi
    failed=0
    for test in "${tests[@]}"; do wait "$test" || failed=1; done
    if ((failed)); then
        echo "package-public: not every $arch package installs and starts" >&2
        exit 1
    fi
    # grep reads to the end (no -q): stopping early would kill tar with
    # SIGPIPE, which pipefail reports as a failed check.
    tar -xzOf "calzero-$version-linux-$arch.tar.gz" "calzero-$version-linux-$arch/usr/bin/calzero" |
        grep -aF -- "$CALZERO_GOOGLE_CLIENT_ID" >/dev/null || {
        echo "package-public: the $arch tar.gz does not carry the release client" >&2
        exit 1
    }
    # The other packages are made of the same files.
    "$repo/tools/dev/private-words.py" --require "calzero-$version-linux-$arch.tar.gz"
done

sha256sum -- *.deb *.rpm *.pkg.tar.zst *.tar.gz >SHA256SUMS-linux
echo "package-public: $out"
ls -l "$out"
