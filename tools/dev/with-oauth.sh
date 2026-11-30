#!/usr/bin/env bash
# with-oauth.sh <command…> — runs a command (a cargo build or run) with the
# build's OAuth clients and API keys in its environment, so `option_env!`
# compiles them into calzero. Every one is optional; a build without one
# just lacks what it enables:
#
#   CALZERO_GOOGLE_CLIENT_ID, _SECRET          any Google account (src/auth.rs);
#                                              without them no Google sign-in
#   CALZERO_GOOGLE_WORKSPACE_DOMAINS           a Workspace with an Internal app
#   CALZERO_GOOGLE_WORKSPACE_NAME              how the accounts dialog names it
#   CALZERO_GOOGLE_WORKSPACE_CLIENT_ID, _SECRET  that Internal app
#   CALZERO_MAPY_API_KEY                       address suggestions (src/places.rs)
#   CALZERO_MS_CLIENT_ID, CALZERO_MS_TENANT_ID Teams meetings (src/ms/auth.rs)
#
# They come from the environment the command runs in and, first, from a
# build environment script if there is one: $CALZERO_BUILD_ENV, else
# private/build-env.sh (the checkout's private overlay, never committed).
# That script is sourced, so it can fetch secrets from a password manager
# and export them; it must never print them. It fails the build by
# returning non-zero (a client it must have and could not load).
# docs/development.md shows how to make your own Google clients.
#
# Cargo tracks the variables `option_env!` reads, so a changed or newly
# available client rebuilds the crate by itself.
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "usage: tools/dev/with-oauth.sh <command…>" >&2
    exit 2
fi

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
env_script=${CALZERO_BUILD_ENV:-$repo/private/build-env.sh}
if [[ -f $env_script ]]; then
    # shellcheck source=/dev/null
    if ! source "$env_script"; then
        echo "with-oauth: $env_script failed; not building" >&2
        exit 1
    fi
elif [[ -n ${CALZERO_BUILD_ENV:-} ]]; then
    echo "with-oauth: CALZERO_BUILD_ENV names no file: $env_script" >&2
    exit 2
fi

missing() { [[ -z ${!1:-} || -z ${!2:-} ]]; }
if [[ -n ${CALZERO_GOOGLE_CLIENT_ID:-}${CALZERO_GOOGLE_CLIENT_SECRET:-} ]] &&
    missing CALZERO_GOOGLE_CLIENT_ID CALZERO_GOOGLE_CLIENT_SECRET; then
    echo "with-oauth: half a Google OAuth client (CALZERO_GOOGLE_CLIENT_ID/_SECRET); this build cannot sign Google accounts in" >&2
fi
if [[ -n ${CALZERO_GOOGLE_WORKSPACE_DOMAINS:-} ]] &&
    missing CALZERO_GOOGLE_WORKSPACE_CLIENT_ID CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET; then
    echo "with-oauth: a Workspace without its OAuth client (CALZERO_GOOGLE_WORKSPACE_CLIENT_ID/_SECRET); its accounts cannot sign in" >&2
fi

exec "$@"
