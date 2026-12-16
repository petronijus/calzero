#!/usr/bin/env bash
# macos-build.sh — on a Mac, builds calzero's official macOS release: one
# universal calzero.app (Apple silicon and Intel), signed with a Developer
# ID, in a .dmg that Apple has notarized. tools/dev/package-macos.sh runs it,
# here or on the macOS build VM.
#
#   tools/dev/macos-build.sh <out dir> [--no-notarize | --own]
#
# The environment carries the release: CALZERO_VERSION, CALZERO_COMMIT,
# CALZERO_COMMIT_DATE, calzero's OAuth client (CALZERO_GOOGLE_CLIENT_*), the
# update key's public half (CALZERO_UPDATE_PUBKEY) and
# the notarization account (CALZERO_NOTARY_APPLE_ID, CALZERO_NOTARY_TEAM_ID,
# CALZERO_NOTARY_PASSWORD, an app-specific password). The signing identity
# is the first "Developer ID Application" certificate in the keychain, or
# CALZERO_SIGN_IDENTITY; the keychain must be unlocked. --no-notarize makes
# a signed .dmg Gatekeeper still refuses, for trying the build out.
#
# --own builds the builder's own calzero instead (tools/dev/own-macos.sh):
# the clients come from the build environment, the app carries no update
# key (the official .dmg it would update to has only calzero's client) and
# no team, nothing is notarized, and the signed calzero.app itself is left
# in <out dir>, no .dmg. CALZERO_SOURCE names the tree to build (a release
# tag's clean worktree); without it, the checkout this script is in.
#
# Needs Xcode (codesign, notarytool, iconutil, swift for the icon:
# tools/dev/svg2png.swift) and rustup; both targets are added.
set -euo pipefail

usage() {
    echo "usage: tools/dev/macos-build.sh <out dir> [--no-notarize | --own]" >&2
    exit 2
}
[[ $# -ge 1 && $# -le 2 ]] || usage
out=$1
notarize=yes
own=no
case ${2:-} in
    "") ;;
    --no-notarize) notarize=no ;;
    --own) notarize=no own=yes ;;
    *) usage ;;
esac
: "${CALZERO_VERSION:?}" "${CALZERO_COMMIT:?}" "${CALZERO_COMMIT_DATE:?}"
: "${CALZERO_GOOGLE_CLIENT_ID:?}" "${CALZERO_GOOGLE_CLIENT_SECRET:?}"
if [[ $own == yes ]]; then
    # Never updates itself to the official app (src/update/mod.rs).
    unset CALZERO_UPDATE_PUBKEY CALZERO_SIGN_TEAM CALZERO_NOTARY_TEAM_ID
else
    : "${CALZERO_UPDATE_PUBKEY:?}"
fi
if [[ $notarize == yes ]]; then
    : "${CALZERO_NOTARY_APPLE_ID:?}" "${CALZERO_NOTARY_TEAM_ID:?}" "${CALZERO_NOTARY_PASSWORD:?}"
fi
# The team the app updates only to (src/update/apply.rs): this one.
if [[ -n ${CALZERO_NOTARY_TEAM_ID:-} ]]; then
    export CALZERO_SIGN_TEAM=$CALZERO_NOTARY_TEAM_ID
fi

repo=${CALZERO_SOURCE:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}
cd "$repo"
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
# The oldest macOS the app starts on (Info.plist says the same).
minimum=12.0
export MACOSX_DEPLOYMENT_TARGET=$minimum
export CARGO_TARGET_DIR="$repo/target/macos"

identity=${CALZERO_SIGN_IDENTITY:-$(security find-identity -v -p codesigning |
    awk -F'"' '/"Developer ID Application:/ { print $2; exit }')}
if [[ -z $identity ]]; then
    echo "macos-build: no Developer ID Application certificate in the keychain" >&2
    exit 1
fi
# Two targets' builds, the toolchain and the image need room: about 6 GB
# from nothing, 1 GB on top of an earlier build of both.
need_gb=6
[[ -d $CARGO_TARGET_DIR/aarch64-apple-darwin/dist && -d $CARGO_TARGET_DIR/x86_64-apple-darwin/dist ]] && need_gb=1
free_gb=$(df -g "$repo" | awk 'NR == 2 { print $4 }')
if ((free_gb < need_gb)); then
    echo "macos-build: ${free_gb} GB free on the disk; the build needs about $need_gb" >&2
    exit 1
fi

# One binary for both architectures.
for triple in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add "$triple" >/dev/null
    cargo build --locked --profile dist --target "$triple"
done
work="$CARGO_TARGET_DIR/bundle"
rm -rf "$work"
mkdir -p "$work"
lipo -create -output "$work/calzero" \
    "$CARGO_TARGET_DIR/aarch64-apple-darwin/dist/calzero" \
    "$CARGO_TARGET_DIR/x86_64-apple-darwin/dist/calzero"
# One architecture per call: newer lipo (Xcode 26) takes a second one for
# another input file.
for arch in arm64 x86_64; do
    lipo "$work/calzero" -verify_arch "$arch"
done
grep -qaF -- "$CALZERO_GOOGLE_CLIENT_ID" "$work/calzero" || {
    echo "macos-build: the binary does not carry the build's Google client" >&2
    exit 1
}

# The bundle: binary, icon (every size, rendered from the SVG), Info.plist.
app="$work/staging/calzero.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$work/calzero" "$app/Contents/MacOS/calzero"
iconset="$work/calzero.iconset"
mkdir -p "$iconset" "$work/png"
swift tools/dev/svg2png.swift assets/icon/calzero.svg "$work/png" 16 32 64 128 256 512 1024
for size in 16 32 128 256 512; do
    cp "$work/png/$size.png" "$iconset/icon_${size}x${size}.png"
    cp "$work/png/$((size * 2)).png" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/calzero.icns"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>calzero</string>
    <key>CFBundleDisplayName</key><string>calzero</string>
    <key>CFBundleIdentifier</key><string>com.petronijus.calzero</string>
    <key>CFBundleExecutable</key><string>calzero</string>
    <key>CFBundleIconFile</key><string>calzero</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$CALZERO_VERSION</string>
    <key>CFBundleVersion</key><string>$CALZERO_VERSION</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>LSMinimumSystemVersion</key><string>$minimum</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSHumanReadableCopyright</key><string>MIT OR Apache-2.0</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null

# Signed with the hardened runtime and a secure timestamp, as notarization
# asks; the identifier is the one the Keychain grants the sign-ins to
# (tools/dev/macos-run.sh signs development builds the same way).
codesign --force --options runtime --timestamp --identifier com.petronijus.calzero \
    --sign "$identity" "$app"
codesign --verify --strict --verbose=2 "$app"

if [[ $own == yes ]]; then
    mkdir -p "$out"
    rm -rf "$out/calzero.app"
    ditto "$app" "$out/calzero.app"
    echo "macos-build: $out/calzero.app"
    exit 0
fi

# The disk image: the app and a link to /Applications to drag it to.
ln -s /Applications "$work/staging/Applications"
mkdir -p "$out"
dmg="$out/calzero-$CALZERO_VERSION-macos-universal.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "calzero $CALZERO_VERSION" -srcfolder "$work/staging" \
    -fs HFS+ -format UDZO -ov "$dmg"
codesign --force --timestamp --sign "$identity" "$dmg"

if [[ $notarize == yes ]]; then
    # notarytool takes the app-specific password on its command line, where
    # `ps` shows it, or at a prompt: it gets the prompt, and keeps the
    # password in the keychain as a profile the submission names. The
    # prompt discards input typed ahead of it, so expect waits for it and
    # answers; log_user 0 keeps the dialogue, which echoes the password,
    # out of every output and log. Stored afresh each time, so a new
    # password in the notarization environment takes effect.
    export NOTARY_PROFILE=calzero-notary
    # shellcheck disable=SC2016 # Tcl expands $env(...), not the shell
    expect -c '
        log_user 0
        set timeout 120
        spawn xcrun notarytool store-credentials $env(NOTARY_PROFILE) --apple-id $env(CALZERO_NOTARY_APPLE_ID) --team-id $env(CALZERO_NOTARY_TEAM_ID)
        expect {
            -nocase "password" { send -- "$env(CALZERO_NOTARY_PASSWORD)\r" }
            timeout { exit 2 }
            eof { exit 3 }
        }
        expect {
            timeout { exit 4 }
            eof
        }
        exit [lindex [wait] 3]
    ' || {
        echo "macos-build: notarytool did not store the notarization credentials (expect: $?);" \
            "check CALZERO_NOTARY_APPLE_ID, _TEAM_ID and _PASSWORD" >&2
        exit 1
    }
    profile=$NOTARY_PROFILE
    xcrun notarytool submit "$dmg" --wait --timeout 1h --keychain-profile "$profile" |
        tee "$work/notary.log"
    grep -q 'status: Accepted' "$work/notary.log" || {
        echo "macos-build: notarization was not accepted (xcrun notarytool log <id> says why)" >&2
        exit 1
    }
    xcrun stapler staple "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$dmg"
fi
(cd "$out" && shasum -a 256 "$(basename "$dmg")" >SHA256SUMS-macos)
echo "macos-build: $dmg"
