#!/usr/bin/env bash
# macos-run.sh <binary> [args…] — cargo's runner on macOS (.cargo/config.toml):
# signs calzero and the examples with a development certificate and a fixed
# identifier, then runs them.
#
# The Keychain grants a token to a program by its signature. The linker's
# ad-hoc one is a hash of the contents, so every build was a stranger and
# "Always Allow" was asked again; a certificate and an identifier stay.
#
# The certificate: $CALZERO_SIGN_IDENTITY (a name or SHA-1), else the first
# "Apple Development" one in the keychain. Without one, or if signing fails,
# the binary runs as it was built. Test binaries are never signed: they do
# not touch the Keychain.
set -euo pipefail

binary=$1
shift

# Cargo's own test binaries are in deps/.
case "$binary" in
    */deps/*) exec "$binary" "$@" ;;
esac

identity=${CALZERO_SIGN_IDENTITY:-}
if [[ -z $identity ]]; then
    identity=$(security find-identity -v -p codesigning 2>/dev/null |
        awk '/"Apple Development:/ && !found { print $2; found = 1 }') || identity=
fi

if [[ -z $identity ]]; then
    echo "macos-run: no signing certificate; the Keychain will ask for every build" >&2
elif ! said=$(codesign --force --timestamp=none --identifier com.petronijus.calzero \
    --sign "$identity" "$binary" 2>&1); then
    echo "macos-run: not signed, the Keychain will ask again: $said" >&2
fi

exec "$binary" "$@"
