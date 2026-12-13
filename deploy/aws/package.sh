#!/bin/sh
# Package a matching ARM64 host and tenant runtime without a public image registry.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:?supply the cross-built Linux ARM64 forkbase executable}
out=${RELEASE_DIR:-$here/../../dist/linux-arm64}
[ -x "$bin" ] && file "$bin" | grep -Eq 'ELF 64-bit.*(ARM aarch64|aarch64)' || {
  echo "Expected a Linux ARM64 executable" >&2
  exit 1
}
mkdir -p "$out"
if ! [ "$bin" -ef "$out/forkbase" ]; then
  install -m 755 "$bin" "$out/forkbase"
fi
for f in saas.toml forkbase-saas.service Caddyfile setup.sh verify.sh; do
  cp "$here/$f" "$out/$f"
done
cd "$out"
tag="forkbase-tenant:$(shasum -a 256 forkbase | cut -c1-16)"
docker build --platform linux/arm64 -t "$tag" -f "$here/Dockerfile" .
docker image inspect "$tag" --format '{{.Id}}' > image.txt
docker image save -o tenant.tar.new "$tag"
mv tenant.tar.new tenant.tar
shasum -a 256 forkbase tenant.tar image.txt saas.toml forkbase-saas.service Caddyfile setup.sh verify.sh > SHA256SUMS
shasum -a 256 -c SHA256SUMS
printf 'Release directory %s\n' "$out"
