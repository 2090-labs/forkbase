#!/usr/bin/env bash
# Runs the Dart, .NET and Swift SDKs' tests, unit and live, against a real Forkbase.
#
#   sdk/live-test.sh [dart] [dotnet] [swift]     # default: all three
#
# With FORKBASE_URL and FORKBASE_SERVICE_KEY set, the tests use that server. Otherwise the script starts a throwaway
# one in chronos mode, in a temporary folder, from FORKBASE_BIN (default: `forkbase` on PATH; the engine, `chronos`,
# must be on PATH too), and stops it at the end. Live tests fail rather than skip here (FORKBASE_E2E_REQUIRED=1).
# On the Chronos dev machines, run it under the build lock: `ctest exec -- sdk/live-test.sh`.
# SWIFT_TEST_FLAGS adds flags to `swift test` (e.g. the Command Line Tools workaround in sdk/swift/README.md).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
sdks=("$@")
[ ${#sdks[@]} -eq 0 ] && sdks=(dart dotnet swift)

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'; }

if [ -z "${FORKBASE_URL:-}" ] || [ -z "${FORKBASE_SERVICE_KEY:-}" ]; then
  bin="${FORKBASE_BIN:-$(command -v forkbase || true)}"
  [ -x "$bin" ] || { echo "live-test: set FORKBASE_BIN (or FORKBASE_URL and FORKBASE_SERVICE_KEY)" >&2; exit 2; }
  dir="$(mktemp -d "${TMPDIR:-/tmp}/forkbase-sdk.XXXXXX")"
  http_port="$(free_port)"; pg_port="$(free_port)"
  (cd "$dir" && "$bin" init --db chronos >/dev/null)
  sed -i.bak "s/127.0.0.1:8000/127.0.0.1:$http_port/; s/127.0.0.1:54329/127.0.0.1:$pg_port/" "$dir/forkbase.toml"
  (cd "$dir" && exec "$bin" start >"$dir/forkbase.log" 2>&1) &
  pid=$!
  trap 'kill $pid 2>/dev/null; wait $pid 2>/dev/null; rm -rf "$dir"' EXIT
  export FORKBASE_URL="http://127.0.0.1:$http_port"
  for _ in $(seq 1 60); do curl -sf "$FORKBASE_URL/health" >/dev/null && break; sleep 1; done
  curl -sf "$FORKBASE_URL/health" >/dev/null || { cat "$dir/forkbase.log" >&2; exit 1; }
  FORKBASE_SERVICE_KEY="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["service_role"])' "$dir/.forkbase/api-keys.json")"
  export FORKBASE_SERVICE_KEY
  echo "live-test: $("$bin" --version) on $FORKBASE_URL"
fi
export FORKBASE_E2E_REQUIRED=1

failed=()
for sdk in "${sdks[@]}"; do
  echo "== $sdk"
  if ! case "$sdk" in
    dart) (cd "$here/dart" && dart pub get >/dev/null && dart analyze && dart test) ;;
    dotnet) (cd "$here/dotnet" && dotnet test tests/Forkbase.Tests) ;;
    swift) (cd "$here/swift" && swift test ${SWIFT_TEST_FLAGS:-}) ;;
    *) echo "live-test: unknown SDK $sdk" >&2; exit 2 ;;
  esac; then failed+=("$sdk"); fi
done
[ ${#failed[@]} -eq 0 ] || { echo "live-test: failed: ${failed[*]}" >&2; exit 1; }
echo "live-test: passed: ${sdks[*]}"
