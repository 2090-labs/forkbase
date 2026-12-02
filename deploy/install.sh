#!/bin/sh
# Installs the `forkbase` binary: picks the build for this OS and CPU, checks its SHA-256 against the release's
# SHA256SUMS, and puts it in ~/.local/bin (or $FORKBASE_INSTALL_DIR). It never runs anything as root: for
# /usr/local/bin, run it as `sudo env FORKBASE_INSTALL_DIR=/usr/local/bin sh install.sh` yourself.
#
#   curl -fsSL https://github.com/2090-labs/forkbase/releases/latest/download/install.sh | sh
#   curl -fsSL https://github.com/2090-labs/forkbase/releases/latest/download/install.sh | FORKBASE_ENGINE=1 sh
#
# FORKBASE_ENGINE=1 also installs the Chronos engine (`chronos`, which agents' worlds need) into the same folder,
# with the engine's own installer: the version this release was tested with, checked the same way.
# FORKBASE_VERSION picks a release tag (default: the release this copy came from). FORKBASE_BASE_URL overrides where
# the files come from (a release, a bucket, or file:// for tests). When cosign is on PATH it also checks the build's
# signature (keyless, Sigstore): proof it was built and signed by 2090 Labs' release builds. FORKBASE_VERIFY=1
# requires that check (and cosign); FORKBASE_VERIFY=0 skips it, with a warning.
set -eu

# everything runs from main at the end, so a download cut off halfway runs nothing
main() {
REPO="2090-labs/forkbase"
ENGINE_REPO="2090-labs/Chronos-DB"
ENGINE_VERSION="v0.9.2" # the engine this release was tested with
SIGNER_ACCOUNT="chronos-release@project-7a947b34-cb98-4716-8f2.iam.gserviceaccount.com" # the release builds' signer
VERSION="${FORKBASE_VERSION:-__VERSION__}" # filled in at release time; a copy from the repo installs latest
case "$VERSION" in
latest | __*) rel=latest/download ref= ;;
*[!A-Za-z0-9._-]*) fail "FORKBASE_VERSION must be a release tag like v0.1.0, not '$VERSION'" ;;
*) rel="download/$VERSION" ref="refs/tags/$VERSION" ;;
esac
BASE="${FORKBASE_BASE_URL:-https://github.com/$REPO/releases/$rel}"
DIR="${FORKBASE_INSTALL_DIR:-$HOME/.local/bin}"

os=$(uname -s)
cpu=$(uname -m)
case "$os/$cpu" in
Darwin/arm64 | Darwin/aarch64) target=aarch64-apple-darwin ;;
Darwin/x86_64) target=x86_64-apple-darwin ;;
Linux/x86_64 | Linux/amd64) target=x86_64-unknown-linux-musl ;;
Linux/aarch64 | Linux/arm64) target=aarch64-unknown-linux-musl ;;
*) fail "no prebuilt binary for $os $cpu yet: say which you need at https://github.com/$REPO/issues" ;;
esac

command -v curl >/dev/null || fail "needs curl"
if command -v sha256sum >/dev/null; then
    sha() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null; then
    sha() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
    fail "needs sha256sum or shasum to check the download"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp" "$DIR/.forkbase.tmp.$$"' EXIT
file="forkbase-$target.tar.gz"
curl -fsSL "$BASE/$file" -o "$tmp/$file" || fail "could not download $BASE/$file"
curl -fsSL "$BASE/SHA256SUMS" -o "$tmp/SHA256SUMS" || fail "could not download $BASE/SHA256SUMS"
want=$(awk -v f="$file" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
[ -n "$want" ] || fail "SHA256SUMS has no entry for $file"
got=$(sha "$tmp/$file")
[ "$got" = "$want" ] || fail "checksum mismatch for $file (expected $want, got $got); nothing was installed"
verify="${FORKBASE_VERIFY:-}"
if [ "$verify" = 0 ]; then
    echo "forkbase install: FORKBASE_VERIFY=0, so the signature was not checked (the checksum was)" >&2
elif [ "$verify" != 1 ] && ! command -v cosign >/dev/null; then
    echo "forkbase install: checked the checksum; install cosign to check the signature too (FORKBASE_VERIFY=1 requires it)" >&2
else
    command -v cosign >/dev/null || fail "FORKBASE_VERIFY=1 needs cosign: https://docs.sigstore.dev/cosign/system_config/installation/"
    curl -fsSL "$BASE/$file.sigstore.json" -o "$tmp/$file.sigstore.json" || fail "could not download $BASE/$file.sigstore.json"
    cosign verify-blob --bundle "$tmp/$file.sigstore.json" --certificate-identity "$SIGNER_ACCOUNT" \
        --certificate-oidc-issuer https://accounts.google.com "$tmp/$file" >/dev/null 2>&1 ||
        fail "$file has no valid signature from 2090 Labs' release builds; nothing was installed"
    echo "forkbase install: signature checked: built and signed by 2090 Labs' release builds" >&2
fi

tar -xzf "$tmp/$file" -C "$tmp"
[ -f "$tmp/forkbase" ] || fail "$file has no forkbase binary in it"
chmod +x "$tmp/forkbase"
# it runs here before anything is put in place
version=$("$tmp/forkbase" --version 2>/dev/null) || fail "the $target build doesn't run on this machine; nothing was installed"
# and it is the release asked for
if [ -n "$ref" ] && [ "$version" != "forkbase ${VERSION#v}" ]; then
    fail "asked for $VERSION but the build says '$version'; nothing was installed"
fi
mkdir -p "$DIR" 2>/dev/null && [ -w "$DIR" ] ||
    fail "can't write to $DIR; set FORKBASE_INSTALL_DIR to a folder you can write (to use $DIR, run this script with sudo yourself)"
# copy next to the target, then rename: a same-directory mv is atomic, so an interrupted install never leaves a
# half-written forkbase
cp "$tmp/forkbase" "$DIR/.forkbase.tmp.$$"
chmod +x "$DIR/.forkbase.tmp.$$"
mv -f "$DIR/.forkbase.tmp.$$" "$DIR/forkbase"
echo "installed $version ($target) to $DIR/forkbase"

if [ "${FORKBASE_ENGINE:-}" = 1 ]; then
    # the engine's own installer: its checksum and signature checks, into the same folder (Forkbase looks next to
    # itself first)
    curl -fsSL "https://github.com/$ENGINE_REPO/releases/download/$ENGINE_VERSION/install.sh" -o "$tmp/engine-install.sh" ||
        fail "could not download the engine's installer ($ENGINE_REPO $ENGINE_VERSION)"
    CHRONOS_VERSION="$ENGINE_VERSION" CHRONOS_INSTALL_DIR="$DIR" CHRONOS_VERIFY="${FORKBASE_VERIFY:-}" \
        sh "$tmp/engine-install.sh" || fail "the engine did not install (Forkbase did: everything but agents works)"
else
    echo "agents need the Chronos engine too: run again with FORKBASE_ENGINE=1, or see https://github.com/$REPO/blob/main/docs/getting-started.md"
fi
case ":$PATH:" in
*":$DIR:"*) ;;
*) echo "add it to your PATH: export PATH=\"$DIR:\$PATH\"" ;;
esac
echo "next: mkdir myapp && cd myapp && forkbase init --db chronos && forkbase start"
}

fail() {
    echo "forkbase install: $*" >&2
    exit 1
}

main "$@"
