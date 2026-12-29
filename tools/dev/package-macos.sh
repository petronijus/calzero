#!/usr/bin/env bash
# package-macos.sh — builds calzero's official macOS release, a notarized
# universal .dmg, for the GitHub release (`just package-macos`).
#
#   tools/dev/package-macos.sh [--no-notarize]
#
# On a Mac it builds here (tools/dev/macos-build.sh). Anywhere else it
# borrows the macOS build VM (tools/dev/vm-lease.sh: makes room on the
# Proxmox host, starts it, and afterwards shuts it down and starts again
# what it stopped, whatever the build did), builds there in a clone of its
# own (~/build/calzero) and copies the .dmg back.
#
# Like package-public.sh it builds only a release tag with a clean tree,
# with the release build environment (private/release-env.sh) and nothing
# of the caller's. The notarization account comes from
# $CALZERO_NOTARY_ENV, else private/notary-env.sh (CALZERO_NOTARY_APPLE_ID,
# _TEAM_ID, _PASSWORD); on the VM the keychain is unlocked with
# CALZERO_VM_KEYCHAIN_PASSWORD from the same file. Secrets reach the VM on
# ssh's stdin and stay in the build's environment: never on a command line,
# never in a file. The .dmg lands in packaging/release/vX.Y.Z/.
set -euo pipefail

repo=$(git rev-parse --show-toplevel)
cd "$repo"
notarize_flag=""
case ${1:-} in
    "") ;;
    --no-notarize) notarize_flag=--no-notarize ;;
    *)
        echo "usage: tools/dev/package-macos.sh [--no-notarize]" >&2
        exit 2
        ;;
esac

if ! tag=$(git describe --exact-match --tags --match 'v[0-9]*' HEAD 2>/dev/null); then
    echo "package-macos: HEAD is not a release tag; check out vX.Y.Z (or cut one: just release)" >&2
    exit 1
fi
if ! git diff --quiet HEAD || [[ -n $(git status --porcelain --untracked-files=no) ]]; then
    echo "package-macos: uncommitted changes; an official package is built from the tag alone" >&2
    exit 1
fi
out="$repo/packaging/release/$tag"

# NAME=value lines of what an environment file exports, read in a shell
# without the caller's CALZERO_* variables.
exported() {
    if [[ ! -f $1 ]]; then
        echo "package-macos: no $1" >&2
        return 2
    fi
    # shellcheck disable=SC2016 # the inner shell expands them, not this one
    env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" bash -c '
        source "$1" >/dev/null || exit 1
        for name in $(compgen -e); do
            case $name in CALZERO_*) printf "%s=%s\n" "$name" "${!name}" ;; esac
        done
    ' exported "$1"
}
vars=$(
    exported "${CALZERO_RELEASE_ENV:-$repo/private/release-env.sh}"
    exported "${CALZERO_NOTARY_ENV:-$repo/private/notary-env.sh}"
)
# What must not be in the app, for the build's check: the VM has no
# private overlay.
words=$(tools/dev/private-words.py --require --pattern)
vars+=$'\n'"CALZERO_PRIVATE_PATTERN=$words"
vars+=$'\n'"CALZERO_VERSION=${tag#v}"
vars+=$'\n'"CALZERO_COMMIT=$(git rev-parse --short HEAD)"
vars+=$'\n'"CALZERO_COMMIT_DATE=$(TZ=Europe/Prague git show -s --format=%cd --date=short-local HEAD)"

if [[ $(uname -s) == Darwin ]]; then
    # Exported in a subshell, so they end with the build.
    (
        while IFS='=' read -r name value; do
            [[ -n $name ]] && export "$name=$value"
        done < <(printf '%s\n' "$vars")
        tools/dev/macos-build.sh "$out" $notarize_flag
    )
    ls -l "$out"
    exit 0
fi

# The VM: its ssh destination from the lease's configuration.
config=${CALZERO_VM_CONFIG:-$repo/private/build-vm.sh}
# shellcheck source=/dev/null
VM_SSH=$(source "$config" && printf '%s' "$VM_SSH")
if ! git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null; then
    echo "package-macos: $tag is not on origin; push it first (git push --follow-tags)" >&2
    exit 1
fi
url=$(git remote get-url origin)
case $url in git@github.com:*) url="https://github.com/${url#git@github.com:}" ;; esac

tools/dev/vm-lease.sh up
# Whatever happens from here, the VM is returned.
trap 'tools/dev/vm-lease.sh down' EXIT

vm() { ssh -o BatchMode=yes -o ServerAliveInterval=30 "$VM_SSH" "$@"; }
echo "package-macos: $tag on $VM_SSH"
vm "set -e
    export PATH=\"\$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:\$PATH\"
    # A freshly started Mac answers on ssh before its route out is up:
    # up to two minutes for GitHub.
    tries=0
    until curl -sSfI -o /dev/null --max-time 5 https://github.com; do
        tries=\$((tries + 1))
        [ \$tries -lt 24 ] || { echo 'package-macos: the VM does not reach github.com' >&2; exit 1; }
        sleep 5
    done
    # Homebrew has no rustup bottle for Intel Macs: rustup's own installer.
    command -v rustup >/dev/null || curl -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal
    # The route still flaps for a while after the first answer: each
    # network step is tried again.
    again() {
        n=0
        until \"\$@\"; do
            n=\$((n + 1))
            [ \$n -lt 6 ] || return 1
            sleep 10
        done
    }
    mkdir -p ~/build
    [ -d ~/build/calzero/.git ] || again git clone --quiet '$url' ~/build/calzero
    cd ~/build/calzero
    again git fetch --quiet --tags --force origin
    git checkout --quiet --force '$tag'
    git clean --quiet -fdx -e /target/ -e /packaging/release/
    rm -rf packaging/release/'$tag' ~/calzero-build.done"

# The build runs detached from this ssh session (a dropped connection must
# not kill a half-hour build): the secrets are read from stdin, exported,
# and inherited by the detached build; nothing is written down.
printf '%s\n' "$vars" | vm "set -e
    while IFS='=' read -r name value; do
        [ -n \"\$name\" ] && export \"\$name=\$value\"
    done
    security unlock-keychain -p \"\$CALZERO_VM_KEYCHAIN_PASSWORD\" ~/Library/Keychains/login.keychain-db
    unset CALZERO_VM_KEYCHAIN_PASSWORD
    cd ~/build/calzero
    nohup bash -c 'tools/dev/macos-build.sh packaging/release/$tag $notarize_flag; echo \$? > ~/calzero-build.done' \
        > ~/calzero-build.log 2>&1 < /dev/null &"

echo "package-macos: building (log: $VM_SSH:calzero-build.log)"
while ! vm 'test -f ~/calzero-build.done' 2>/dev/null; do
    sleep 30
done
status=$(vm 'cat ~/calzero-build.done')
vm 'tail -n 20 ~/calzero-build.log'
if [[ $status != 0 ]]; then
    echo "package-macos: the build failed ($status); the whole log: ssh $VM_SSH cat calzero-build.log" >&2
    exit 1
fi
mkdir -p "$out"
scp -q "$VM_SSH:build/calzero/packaging/release/$tag/*" "$out/"
(cd "$out" && shasum -a 256 -c SHA256SUMS-macos)
ls -l "$out"
