#!/usr/bin/env bash
# import-clients.sh [calzero] — hands your own OAuth clients and API keys
# to calzero, which keeps them in the keyring (`just import-clients`,
# src/clients.rs). Once per machine, and again after one of them changed.
#
# They come from a script that exports them ($CALZERO_CLIENTS_ENV, else
# private/clients.sh, the checkout's private overlay, never committed): it
# may fetch them from a password manager, must never print them, and fails
# by returning non-zero. An import replaces what was there, so it must
# export all of them. docs/development.md, "Clients of your own", lists the
# names. They reach calzero on its standard input: never a command line,
# never a file.
#
# Which calzero: the one named, else the installed one. On macOS the
# Keychain asks nothing when the calzero that reads them is signed by the
# same team as the one that kept them.
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
script=${CALZERO_CLIENTS_ENV:-$repo/private/clients.sh}
if [[ ! -f $script ]]; then
    echo "import-clients: no $script (docs/development.md, \"Clients of your own\")" >&2
    exit 1
fi

calzero=${1:-}
installed=/Applications/calzero.app/Contents/MacOS/calzero
if [[ -z $calzero && $(uname -s) == Darwin && -x $installed ]]; then
    calzero=$installed
elif [[ -z $calzero ]] && ! calzero=$(command -v calzero); then
    echo "import-clients: calzero is not installed; name one: just import-clients target/release/calzero" >&2
    exit 1
fi

# Read in a shell without the caller's CALZERO_* variables, and before
# calzero starts, so a locked password manager changes nothing.
# shellcheck disable=SC2016 # the inner shell expands them, not this one
lines=$(env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" bash -c '
    source "$1" >/dev/null || exit 1
    for name in $(compgen -e); do
        case $name in CALZERO_*) ;; *) continue ;; esac
        # An import replaces everything: one a locked password manager
        # did not give must not take away what is there.
        if [[ -z ${!name} ]]; then
            echo "import-clients: $name is empty" >&2
            exit 1
        fi
        printf "%s=%s\n" "$name" "${!name}"
    done
' import-clients "$script") || {
    echo "import-clients: $script failed; nothing was changed" >&2
    exit 1
}
# A pipe: a here-string is a temporary file in macOS's bash.
printf '%s\n' "$lines" | "$calzero" --import-clients -
