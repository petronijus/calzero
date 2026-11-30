#!/usr/bin/env bash
# package-public.sh — builds calzero's official Arch package, the one a
# GitHub release carries (`just package-public`).
#
# It differs from `just package` (the builder's own package) in what goes
# in: only calzero's own Google OAuth client, from the release build
# environment ($CALZERO_RELEASE_ENV, else private/release-env.sh), and
# nothing from the caller's shell or private/build-env.sh — no Workspace,
# no Mapy.com key, no Microsoft Entra app. It builds only a release: HEAD
# on a tag vX.Y.Z with a clean tree, so the version and commit the package
# reports are ones anybody can check out. The package lands in
# packaging/arch/public/ (ignored by git).
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
cd "$repo"

release_env=${CALZERO_RELEASE_ENV:-$repo/private/release-env.sh}
if [[ ! -f $release_env ]]; then
    echo "package-public: no release build environment ($release_env)" >&2
    echo "  it exports CALZERO_GOOGLE_CLIENT_ID and _SECRET (docs/development.md, \"Releases\")" >&2
    exit 2
fi

if ! tag=$(git describe --exact-match --tags --match 'v[0-9]*' HEAD 2>/dev/null); then
    echo "package-public: HEAD is not a release tag; check out vX.Y.Z (or cut one: just release)" >&2
    exit 1
fi
if ! git diff --quiet HEAD || [[ -n $(git status --porcelain --untracked-files=no) ]]; then
    echo "package-public: uncommitted changes; an official package is built from the tag alone" >&2
    exit 1
fi

# Every CALZERO_* variable of the caller's shell is dropped: the package
# gets what the release environment exports and nothing else.
clean=()
while IFS='=' read -r name _; do
    case $name in CALZERO_*) clean+=(-u "$name") ;; esac
done < <(env)

echo "package-public: $tag with $release_env"
env ${clean[@]+"${clean[@]}"} \
    CALZERO_BUILD_ENV="$release_env" \
    CALZERO_PKGDEST="$repo/packaging/arch/public" \
    "$repo/tools/dev/package.sh"

# The package must carry the release environment's client: its id (not
# printed) is in the binary. grep reads to the end, so bsdtar never meets
# a closed pipe under pipefail.
pkg=$(ls -t "$repo"/packaging/arch/public/calzero-"${tag#v}"-*.pkg.tar.zst | head -n 1)
client_id=$(
    # shellcheck source=/dev/null
    source "$release_env" >/dev/null && printf '%s' "${CALZERO_GOOGLE_CLIENT_ID:-}"
)
if [[ -z $client_id ]] ||
    ! bsdtar -xOf "$pkg" usr/bin/calzero | grep -aF -- "$client_id" >/dev/null; then
    echo "package-public: $pkg does not carry the release environment's Google OAuth client" >&2
    exit 1
fi
echo "package-public: $pkg"
