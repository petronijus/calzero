#!/usr/bin/env bash
# repo-build.sh — inside the build container (packaging/linux/Containerfile),
# signs a release and builds calzero's package repositories from it.
# tools/dev/publish-release.py runs it; nothing else should.
#
#   tools/dev/repo-build.sh <release dir> <site dir>
#
# In the release directory (packaging/release/vX.Y.Z/, with the combined
# SHA256SUMS): SHA256SUMS.minisig, the signature an official calzero checks
# before it updates itself (src/update/), its trusted comment naming the
# release. In the site directory, what GitHub Pages serves at
# https://petronijus.github.io/calzero-packages/ (the repository
# petronijus/calzero-packages; calzero's own pages stay under /calzero/):
#
#   calzero.asc, calzero.gpg   the repositories' public key (armored; binary
#                              for apt's signed-by)
#   apt/                       dists/stable/main/binary-{amd64,arm64}, the
#                              debs in pool/; Release signed (InRelease,
#                              Release.gpg)
#   rpm/{x86_64,aarch64}/      the rpms (signed by linux-build.sh) and
#                              repodata, repomd.xml signed (repomd.xml.asc)
#   calzero.repo               the dnf repository file
#   arch/{x86_64,aarch64}/     the Arch packages, each with its signature,
#                              and the database (calzero.db, signed)
#
# The environment: CALZERO_VERSION, CALZERO_REPO_GPG_KEY and
# CALZERO_UPDATE_SIGNING_KEY (base64, private/signing-env.sh), and
# CALZERO_UPDATE_PUBKEY (private/release-env.sh): the signing key must be
# the one the builds verify with.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: tools/dev/repo-build.sh <release dir> <site dir>" >&2
    exit 2
fi
release=$1
site=$2
: "${CALZERO_VERSION:?}" "${CALZERO_REPO_GPG_KEY:?}" "${CALZERO_UPDATE_SIGNING_KEY:?}" "${CALZERO_UPDATE_PUBKEY:?}"
version=$CALZERO_VERSION
base=https://petronijus.github.io/calzero-packages

keys=$(mktemp -d)
trap 'rm -rf "$keys"' EXIT
GNUPGHOME="$keys/gnupg" && export GNUPGHOME && mkdir -m 700 "$GNUPGHOME"
printf '%s' "$CALZERO_REPO_GPG_KEY" | base64 -d | gpg --batch --quiet --import
printf '%s' "$CALZERO_UPDATE_SIGNING_KEY" | base64 -d >"$keys/update.key"

# SHA256SUMS, signed; the key must be the builds' (its public half again
# from the secret one).
minisign -R -s "$keys/update.key" -p "$keys/update.pub" >/dev/null
if [[ $(sed -n 2p "$keys/update.pub") != "$CALZERO_UPDATE_PUBKEY" ]]; then
    echo "repo-build: the update signing key is not the one the builds verify with" >&2
    exit 1
fi
rm -f "$release/SHA256SUMS.minisig"
minisign -S -s "$keys/update.key" -m "$release/SHA256SUMS" -x "$release/SHA256SUMS.minisig" \
    -t "calzero v$version" </dev/null >/dev/null
minisign -V -p "$keys/update.pub" -m "$release/SHA256SUMS" -x "$release/SHA256SUMS.minisig" -q

rm -rf "$site"
mkdir -p "$site"
gpg --batch --armor --export >"$site/calzero.asc"
gpg --batch --export >"$site/calzero.gpg"
touch "$site/.nojekyll"

# apt: one suite (stable), one component (main), both architectures.
apt=$site/apt
mkdir -p "$apt/pool/main/c/calzero"
cp "$release"/calzero_"$version"-1_*.deb "$apt/pool/main/c/calzero/"
for arch in amd64 arm64; do
    dir=$apt/dists/stable/main/binary-$arch
    mkdir -p "$dir"
    (cd "$apt" && apt-ftparchive --arch "$arch" packages pool) >"$dir/Packages"
    gzip -9kn "$dir/Packages"
done
(cd "$apt" && apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=calzero \
    -o APT::FTPArchive::Release::Label=calzero \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    -o APT::FTPArchive::Release::Components=main \
    -o "APT::FTPArchive::Release::Description=calzero, a keyboard-first Google Calendar client" \
    release dists/stable) >"$keys/Release"
mv "$keys/Release" "$apt/dists/stable/Release"
gpg --batch --yes --clearsign -o "$apt/dists/stable/InRelease" "$apt/dists/stable/Release"
gpg --batch --yes --armor --detach-sign -o "$apt/dists/stable/Release.gpg" "$apt/dists/stable/Release"
gpg --batch --verify "$apt/dists/stable/InRelease" 2>/dev/null

# dnf: one repository per architecture.
for arch in x86_64 aarch64; do
    dir=$site/rpm/$arch
    mkdir -p "$dir"
    cp "$release/calzero-$version-1.$arch.rpm" "$dir/"
    createrepo_c --quiet "$dir"
    gpg --batch --yes --armor --detach-sign -o "$dir/repodata/repomd.xml.asc" "$dir/repodata/repomd.xml"
done
cat >"$site/calzero.repo" <<REPO
[calzero]
name=calzero
baseurl=$base/rpm/\$basearch
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$base/calzero.asc
REPO

# pacman: one repository per architecture; packages and database signed,
# repo-add puts each package's signature into the database too.
for arch in x86_64 aarch64; do
    dir=$site/arch/$arch
    pkg=calzero-$version-1-$arch.pkg.tar.zst
    mkdir -p "$dir"
    cp "$release/$pkg" "$dir/"
    gpg --batch --yes --detach-sign -o "$dir/$pkg.sig" "$dir/$pkg"
    (cd "$dir" && repo-add --quiet calzero.db.tar.gz "$pkg")
    # Pages serves no symlinks: the names pacman asks for are copies.
    for db in calzero.db calzero.files; do
        rm "$dir/$db"
        cp "$dir/$db.tar.gz" "$dir/$db"
        gpg --batch --yes --detach-sign -o "$dir/$db.sig" "$dir/$db"
        gpg --batch --verify "$dir/$db.sig" "$dir/$db" 2>/dev/null
    done
    rm "$dir"/calzero.*.tar.gz*
done

cat >"$site/index.html" <<HTML
<!doctype html>
<meta charset="utf-8">
<title>calzero packages</title>
<h1>calzero packages</h1>
<p>calzero $version. How to install it and get its updates:
<a href="https://github.com/petronijus/calzero#install">the README</a>.</p>
HTML
echo "repo-build: signed $release/SHA256SUMS; repositories in $site"
