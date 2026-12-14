#!/bin/sh
# Read-only checks on an installed EC2 host. Run as root after provisioning.
set -eu
: "${DOMAIN:?set the public base domain}"
for unit in docker forkbase-imds-block forkbase-saas caddy; do
  systemctl is-active --quiet "$unit" || { echo "$unit is not active" >&2; exit 1; }
done
findmnt -n -M /srv/forkbase -S LABEL=forkbase -t xfs -o OPTIONS | grep -Eq '(^|,)(prjquota|pquota)(,|$)'
test -s /etc/forkbase/smtp-password
test -s /etc/forkbase/admin-token
/usr/local/sbin/forkbase-tenant-network check
python3 - <<'PYTHON'
import tomllib
with open("/etc/forkbase/saas.toml", "rb") as f:
    config = tomllib.load(f)
plan = config["plans"]["free"].get("env", {})
if config["runtime"] != "docker" or plan.get("FORKBASE_GATEWAY_ACTIONS", "auto") != "auto":
    raise SystemExit("Expected managed Docker projects with auto gateway actions")
if plan.get("FORKBASE_ALLOW_PRIVATE_URLS", "false") != "false":
    raise SystemExit("Private gateway destinations must remain disabled")
PYTHON
test -s /etc/caddy/origin.key
test -s /etc/caddy/origin.pem
test -s /srv/forkbase/saas.db
/usr/local/bin/forkbase -c /etc/forkbase/saas.toml saas list >/dev/null
image=$(sed -n 's/^image = "\(.*\)"/\1/p' /etc/forkbase/saas.toml)
[ "$(docker image inspect "$image" --format '{{.Architecture}}')" = arm64 ]
[ "$(docker image inspect "$image" | jq -r '.[0].Config.Env | index("FORKBASE_POLICIES=/data/policies") != null')" = true ]
curl -fsS --max-time 10 -H "Host: app.$DOMAIN" http://127.0.0.1:8080/signin >/dev/null
curl -fsS --max-time 15 "https://app.$DOMAIN/signin" >/dev/null
meta=$(curl -fsS --max-time 15 "https://app.$DOMAIN/.well-known/oauth-protected-resource/mcp")
printf '%s' "$meta" | jq -e --arg url "https://app.$DOMAIN/mcp" '.resource == $url' >/dev/null
[ "$(curl -sS --max-time 15 -o /dev/null -w '%{http_code}' -X POST "https://app.$DOMAIN/mcp")" = 401 ]
echo "Host, public console and OAuth discovery checks passed."
