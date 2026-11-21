#!/usr/bin/env bash
# with-oauth.sh <command…> — runs a command (a cargo build or run) with the
# Google OAuth clients in its environment, so `option_env!` compiles them
# into calzero (src/auth.rs, OAuthClient::built_in), and the Mapy.com API
# key for address suggestions (src/places.rs, places::API_KEY).
#
# The ids and secrets come from 1Password through `op-cache` and go
# straight into the environment: never printed, never written to the repo.
# A client whose 1Password item is missing is skipped with a note; that
# build simply cannot sign that kind of account in. Without the Mapy.com
# key the location field just suggests nothing.
#
# Cargo tracks the variables `option_env!` reads, so a changed or newly
# available client rebuilds the crate by itself.
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "usage: tools/dev/with-oauth.sh <command…>" >&2
    exit 2
fi

if ! command -v op-cache >/dev/null 2>&1; then
    echo "with-oauth: op-cache not found; building without OAuth clients" >&2
    exec "$@"
fi

# <1Password item> <environment prefix>
load_client() {
    local item=$1 prefix=$2 id secret
    if id=$(op-cache "$item" client_id 2>/dev/null) &&
        secret=$(op-cache "$item" client_secret 2>/dev/null); then
        export "${prefix}_CLIENT_ID=$id" "${prefix}_CLIENT_SECRET=$secret"
    else
        echo "with-oauth: no 1Password item \"$item\"; that account kind cannot sign in" >&2
    fi
}

load_client "calzero Google OAuth (Acme)" CALZERO_GOOGLE_ACME
load_client "calzero Google OAuth (personal)" CALZERO_GOOGLE_PERSONAL

if key=$(op-cache "calzero Mapy.com API" credential 2>/dev/null) && [[ -n $key ]]; then
    export CALZERO_MAPY_API_KEY="$key"
else
    echo "with-oauth: no 1Password item \"calzero Mapy.com API\"; no address suggestions" >&2
fi

# The Microsoft Entra app (client and tenant ids, not secrets) for signing an
# Acme Microsoft 365 account in and creating Teams meetings through Graph
# (src/ms/auth.rs). Without it calzero offers no Teams conferencing.
if id=$(op-cache "calzero Microsoft Entra app" client_id 2>/dev/null) &&
    tenant=$(op-cache "calzero Microsoft Entra app" tenant_id 2>/dev/null) &&
    [[ -n $id && -n $tenant ]]; then
    export CALZERO_MS_CLIENT_ID="$id" CALZERO_MS_TENANT_ID="$tenant"
else
    echo "with-oauth: no 1Password item \"calzero Microsoft Entra app\"; no Teams conferencing" >&2
fi

exec "$@"
