#!/bin/sh
# setup.sh: configures an Ubuntu 24.04 (arm64) EC2 instance as a Forkbase SaaS host.
set -eu
: "${DOMAIN:?}" "${BUCKET:?}" "${REGION:?}" "${SMTP_USER:?}" "${SMTP_PASSWORD_PARAM:?}" "${RELEASE:?}"
export DEBIAN_FRONTEND=noninteractive
log() { echo "forkbase-saas setup: $*"; }

log "packages"
apt-get update -q
apt-get install -yq docker.io xfsprogs curl unzip gnupg iptables jq python3
if ! command -v caddy >/dev/null; then
  curl -fsSL https://dl.cloudsmith.io/public/caddy/stable/gpg.key | gpg --dearmor -o /usr/share/keyrings/caddy-stable-archive-keyring.gpg
  curl -fsSL https://dl.cloudsmith.io/public/caddy/stable/debian.deb.txt > /etc/apt/sources.list.d/caddy-stable.list
  apt-get update -q && apt-get install -yq caddy
fi
if ! command -v aws >/dev/null; then
  curl -fsSL https://awscli.amazonaws.com/awscli-exe-linux-aarch64.zip -o /tmp/awscli.zip
  unzip -qo /tmp/awscli.zip -d /tmp && /tmp/aws/install && rm -rf /tmp/aws /tmp/awscli.zip
fi

log "data disk (XFS with project quotas)"
root=$(findmnt -no SOURCE / | sed -E 's/p?[0-9]+$//')
data=""
for d in /dev/nvme?n1; do
  [ "$d" = "$root" ] && continue
  [ -b "$d" ] || continue
  [ -z "$data" ] || { echo "multiple non-root disks, refusing to choose" >&2; exit 1; }
  data=$d
done
[ -n "$data" ] || { echo "no data disk found" >&2; exit 1; }
blkid "$data" >/dev/null 2>&1 || mkfs.xfs -q -L forkbase "$data"
mkdir -p /srv/forkbase
grep -q "LABEL=forkbase" /etc/fstab || echo "LABEL=forkbase /srv/forkbase xfs defaults,prjquota,nofail 0 2" >> /etc/fstab
systemctl daemon-reload
mountpoint -q /srv/forkbase || mount /srv/forkbase
findmnt -n -M /srv/forkbase -S LABEL=forkbase -t xfs >/dev/null || { echo "wrong data mount" >&2; exit 1; }
mkdir -p /srv/forkbase/projects

log "docker isolation"
mkdir -p /etc/docker
cat > /etc/docker/daemon.json <<'EOF'
{
  "icc": false,
  "live-restore": true,
  "log-driver": "json-file",
  "log-opts": { "max-size": "10m", "max-file": "2" }
}
EOF
systemctl enable docker
systemctl restart docker
# Dedicated IPv4 Docker host. The control plane initiates connections to project APIs.
# Project-initiated traffic to the host is limited to the signed mail hook.
cat > /usr/local/sbin/forkbase-tenant-network <<'NETWORK'
#!/bin/sh
set -eu
docker network inspect bridge | jq -e '
  .[0] | .EnableIPv6 == false and
  .Options["com.docker.network.bridge.enable_icc"] == "false" and
  .IPAM.Config[0].Gateway == "172.17.0.1"' >/dev/null
ensure() {
  chain=$1
  shift
  if ! iptables -w -C "$chain" "$@" 2>/dev/null; then
    [ "$mode" = install ] || { echo "Missing tenant isolation rule on $chain" >&2; exit 1; }
    iptables -w -I "$chain" "$@"
  fi
}
mode=$1
ensure INPUT -i docker0 -m conntrack --ctstate NEW -j DROP
ensure INPUT -i docker0 -p tcp -d 172.17.0.1 --dport 8092 -j ACCEPT
for subnet in 0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 169.254.0.0/16 172.16.0.0/12 192.168.0.0/16; do
  ensure DOCKER-USER -i docker0 -m conntrack --ctstate NEW -d "$subnet" -j DROP
done
# Permit DNS only to the host's configured upstream resolvers on private networks.
resolvers=/run/systemd/resolve/resolv.conf
[ -s "$resolvers" ] || resolvers=/etc/resolv.conf
for ip in $(awk '$1 == "nameserver" && $2 ~ /^[0-9.]+$/ {print $2}' "$resolvers"); do
  for proto in udp tcp; do
    ensure DOCKER-USER -i docker0 -p "$proto" -d "$ip" --dport 53 -j RETURN
  done
done
ensure DOCKER-USER -d 169.254.169.254 -j DROP
NETWORK
chmod 755 /usr/local/sbin/forkbase-tenant-network
cat > /etc/systemd/system/forkbase-imds-block.service <<'EOF'
[Unit]
Description=Restrict Forkbase tenant network access
PartOf=docker.service
After=docker.service
Requires=docker.service

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/local/sbin/forkbase-tenant-network install

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable forkbase-imds-block
systemctl restart forkbase-imds-block

log "verify release before installing either executable"
mkdir -p /etc/forkbase
stage=$(mktemp -d)
for f in forkbase tenant.tar image.txt saas.toml forkbase-saas.service Caddyfile setup.sh verify.sh SHA256SUMS; do
  aws --region "$REGION" s3 cp --only-show-errors "s3://$BUCKET/releases/$RELEASE/$f" "$stage/$f"
done
(cd "$stage" && echo "$RELEASE  SHA256SUMS" | sha256sum -c - && sha256sum -c SHA256SUMS)
# Docker image stores can report different IDs for the same exported image.
digest=$(sha256sum "$stage/forkbase" | cut -d ' ' -f1)
tag="forkbase-tenant:$(printf %s "$digest" | cut -c1-16)"
docker load -i "$stage/tenant.tar"
image=$(docker image inspect "$tag" --format '{{.Id}}')
echo "$image" | grep -Eq '^sha256:[a-f0-9]{64}$'
inside=$(docker run --rm --network none --entrypoint /usr/bin/sha256sum "$image" /usr/local/bin/forkbase)
[ "${inside%% *}" = "$digest" ] || { echo "tenant binary mismatch" >&2; exit 1; }
install -m 755 "$stage/verify.sh" /usr/local/bin/forkbase-verify
install -m 755 "$stage/forkbase" /usr/local/bin/forkbase.new
mv /usr/local/bin/forkbase.new /usr/local/bin/forkbase
if [ ! -s /etc/forkbase/admin-token ]; then
  (umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > /etc/forkbase/admin-token)
fi
# Only the parameter name is passed through EC2 user data.
(
  umask 077
  secret=$(mktemp /etc/forkbase/smtp-password.XXXXXX)
  trap 'rm -f "$secret"' EXIT
  aws --region "$REGION" ssm get-parameter --name "$SMTP_PASSWORD_PARAM" --with-decryption \
    --query Parameter.Value --output text > "$secret"
  grep -q '[^[:space:]]' "$secret" || { echo "empty SMTP password" >&2; exit 1; }
  mv "$secret" /etc/forkbase/smtp-password
)
config=/etc/forkbase/saas.toml
if [ ! -f "$config" ]; then
  smtp_host="email-smtp.$REGION.amazonaws.com"
  if [ "$SMTP_USER" = resend ]; then smtp_host=smtp.resend.com; fi
  sed -e "s/__DOMAIN__/$DOMAIN/g" -e "s/__BUCKET__/$BUCKET/g" \
      -e "s/__SMTP_HOST__/$smtp_host/g" -e "s/__SMTP_USER__/$SMTP_USER/g" -e "s/__TENANT_IMAGE__/$image/g" "$stage/saas.toml" > "$config.new"
  mv "$config.new" "$config"
elif grep -Eq '^[[:space:]]*kind[[:space:]]*=[[:space:]]*"log"' "$config"; then
  echo "Existing $config uses log mail. Configure SMTP before restarting." >&2
  exit 1
fi
install -m 644 "$stage/forkbase-saas.service" /etc/systemd/system/forkbase-saas.service
echo "AWS_DEFAULT_REGION=$REGION" > /etc/forkbase/env
docker image inspect "$(sed -n 's/^image = "\(.*\)"/\1/p' /etc/forkbase/saas.toml)" >/dev/null
systemctl daemon-reload
systemctl enable --now forkbase-saas

log "caddy"
sed "s/__DOMAIN__/$DOMAIN/g" "$stage/Caddyfile" > /etc/caddy/Caddyfile
rm -f "$stage/tenant.tar" "$stage/forkbase"
if [ -s /etc/caddy/origin.pem ] && [ -s /etc/caddy/origin.key ]; then
  systemctl restart caddy
else
  log "put Cloudflare origin cert in /etc/caddy/origin.pem + origin.key, then: systemctl restart caddy"
fi
log "done"
