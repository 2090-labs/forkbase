# Forkbase SaaS production deployment checklist

Use one copy per release. This covers the [AWS deployment](../deploy/aws/) with a single ARM64 EC2 host, Docker projects, XFS on EBS, S3 archives and Cloudflare in front of Caddy. A host outage affects every tenant. Keep customer traffic closed until the applicable checks pass.

| Release record | Fill in before cutover |
| --- | --- |
| Owner and rollback operator | |
| Account, region, domain and change window | |
| Git revision, Linux binary SHA-256 and tenant image digest | |
| Previous release, snapshot ID and restore evidence | |
| Accepted downtime and maximum data loss | |
| Decision, time and evidence link | |

## 1. Confirm the product being released

- [ ] Run the [Docker release test](SAAS.md#linux-arm64-release) against the exact packaged artifacts. Require two isolated projects, a running development branch, JavaScript, TypeScript and Python jobs, and successful archive recovery.
- [ ] Verify the organization MCP endpoint lists seven tools for read-only access and nine for explicit admin access. Keep `local_development` off. Admin grants can run SQL and call project APIs.
- [ ] Confirm the free plan and retention policy match the published offer. The AWS template allows two projects per owner and keeps workers awake for schedules. Size the host for all active tenants. Pausing and deletion are manual. Paid checkout is absent.
- [ ] Verify [hosted agent actions](SAAS.md#hosted-agent-actions) on two projects with separate credentials. Check policy holds, approval, rejection, automatic webhook delegation, retry deduplication and rotation. Inspect the ledger for exposed secrets.
- [ ] Before rollout, verify each intended provider connection against a sandbox endpoint with its own credentials. Check outstanding actions before enabling delivery on existing projects.

## 2. Package a reproducible release

- [ ] Verify the release commit includes the SaaS source, assets, tests, dashboard and deployment files. Verify the sanitized AWS template is tracked. Keep the root configuration, tokens and tenant data private.
- [ ] Run these checks from a clean checkout with the [build prerequisites](SAAS.md#local-setup). Stop on any failure.

```sh
git ls-files --error-unmatch deploy/aws/saas.toml deploy/aws/setup.sh deploy/aws/aws-up.sh \
  deploy/aws/Caddyfile deploy/aws/forkbase-saas.service dashboard/app/components.css \
  deploy/aws/Dockerfile deploy/aws/package.sh deploy/aws/smoke.py deploy/aws/smoke_actions.py deploy/aws/verify.sh
sh -n deploy/aws/aws-up.sh && sh -n deploy/aws/setup.sh
sh deploy/aws/test-preflight.sh
npm ci --prefix dashboard
ctest exec -- npm --prefix dashboard run build
ctest exec -- env FORKBASE_E2E_REQUIRED=1 cargo test -p fb-core -p forkbase --lib --test saas --locked
```

- [ ] Follow the [Linux ARM64 release steps](SAAS.md#linux-arm64-release). Check the host ELF architecture and `SHA256SUMS`. Record the immutable tenant image ID on the target Docker host after loading the archive. Run the release test on an isolated Linux host.
- [ ] Retain the previous verified release and configuration. Provisioning stores each version under `releases/<manifest-sha256>/`. Record the image assigned to existing projects. A new default only affects new projects.

## 3. Prepare AWS and the origin

- [ ] Check `aws sts get-caller-identity` against the approved account. Confirm region, default VPC, subnet connectivity, ARM64 capacity and a dedicated bucket. The script replaces the bucket lifecycle configuration. Verify the alert mailbox and operating budget.
- [ ] Set `DOMAIN`, `BUCKET`, `ALERT_EMAIL`, `REGION`, `SMTP_USER`, `SMTP_PASSWORD_PARAM` and optionally `RELEASE_DIR` in the provisioning environment. Use the password parameter's name only. Verify AWS CLI, shasum, jq, curl and Session Manager access.
- [ ] For SES, confirm the sender domain and [SES production access](https://docs.aws.amazon.com/ses/latest/dg/request-production-access.html) in the selected region. Store the corresponding [regional SMTP password](https://docs.aws.amazon.com/ses/latest/dg/smtp-credentials.html) as a SecureString. For Resend, set `SMTP_USER=resend`, verify the sender domain and store the sending API key as a SecureString. Verify the instance role can retrieve and decrypt the selected parameter.
- [ ] Review instance permissions. Limit artifact access to reads and archive writes to the intended prefix. Confirm project containers cannot access instance credentials or other tenants' data. Verify CPU, memory, PID and disk limits with two active projects.
- [ ] Prepare a certificate valid for `*.$DOMAIN`, including the console and project hosts. Confirm the intended origin address, Cloudflare proxy and [Full (strict) TLS](https://developers.cloudflare.com/ssl/origin-configuration/ssl-modes/full-strict/). The script's default path uses an Elastic IP. A tunnel requires separate setup.

## 4. Install or upgrade

**Fresh host**

- [ ] After approval, run `sh deploy/aws/aws-up.sh` once. This creates billable resources. Record the instance, address, data volume and snapshot policy IDs. Check for partial resources if it fails.
- [ ] Connect through Session Manager. Wait for `sudo cloud-init status --wait` to finish successfully. Verify the mounted volume matches the recorded data volume before creating any projects.
- [ ] Install the origin certificate and private key at `/etc/caddy/origin.pem` and `/etc/caddy/origin.key`. Restrict key access to the required service identity. Validate the Caddyfile as the service user, then restart Caddy.

**Existing host**

- [ ] Rehearse migrations on a separate copy. Drain traffic, stop writes including background workers, and take a [consistent EBS snapshot](https://docs.aws.amazon.com/ebs/latest/userguide/ebs-creating-snapshot.html). Back up `/etc/forkbase`, TLS material and the S3 archive inventory separately. Never run two control planes on one registry.
- [ ] Replace the binary and reviewed configuration explicitly. Preserve the registry, tenant directories, admin token and existing credentials. Reload systemd after unit changes and restart the service. Rerunning the provisioner does not install an update on an existing host.

**Both paths**

- [ ] Set `DOMAIN` in the host shell. Require the expected XFS mount with project quotas, active services, a valid Caddyfile, successful admin access and a working console. Compare the binary checksum with the release record.

```sh
sudo findmnt -M /srv/forkbase -S LABEL=forkbase -t xfs -o SOURCE,TARGET,FSTYPE,OPTIONS
sudo xfs_quota -x -c 'state' /srv/forkbase
sudo systemctl is-active docker && sudo systemctl is-active forkbase-imds-block &&
  sudo systemctl is-active forkbase-saas && sudo systemctl is-active caddy
sudo -u caddy caddy validate --config /etc/caddy/Caddyfile
sha256sum /usr/local/bin/forkbase
sudo /usr/local/bin/forkbase -c /etc/forkbase/saas.toml saas list >/dev/null
curl -fsS -H "Host: app.$DOMAIN" http://127.0.0.1:8080/signin >/dev/null
```

- [ ] Run `sudo DOMAIN="$DOMAIN" /usr/local/bin/forkbase-verify` after the certificate and restricted DNS are active. Check actual ingress rules, tenant network restrictions, DNS resolution, signed mail hooks, budget notifications and snapshot status separately.
- [ ] Confirm only Cloudflare reaches public HTTPS. Keep admin and project listeners on loopback and email hooks on the private Docker bridge. Bypass caching for authenticated pages, APIs and MCP.

## 5. Prove readiness before opening traffic

Use dedicated test accounts, two organizations and a disposable project in each. Keep staging and production data separate. Test the final hostnames through restricted access before admitting customers.

- [ ] Verify proxied DNS for `app.$DOMAIN` and project subdomains. Confirm TLS, console sign-in, project `/health` on an awake project and a realtime WebSocket subscription.
- [ ] Complete signup, email verification, password reset and a project auth email. Confirm delivery to the intended inbox.
- [ ] Write distinct sample rows in both projects. Verify the dashboard, API and storage show only the intended project. Confirm role changes and membership removal take effect.
- [ ] Launch two dashboards from one session. Sign out in one. Expect the central `https://app.$DOMAIN/signin` page and invalidated sibling grants. A separate browser session should remain signed in.
- [ ] Test OAuth discovery at `/.well-known/oauth-protected-resource/mcp`, authorization, denial and revocation with a real MCP client. Confirm each organization's connection lists only its own projects. Check that a read-only request cannot obtain admin access.
- [ ] Verify a scheduled job completes once after a host reboot without project traffic. Test sleep and wake, then archive and restore a disposable project. Compare the restored data. Confirm usage separates successes and errors. Check mobile and desktop charts.
- [ ] Verify an actual completed snapshot and restore a copy to an isolated host. Confirm the registry and project data agree. Record restore time and the newest recovered write.
- [ ] Load-test expected concurrency and cold starts. Confirm alarms reach the operator for failed health checks, elevated errors, memory pressure, disk use, mail failures and overdue backups.

## 6. Cut over or roll back

- [ ] Record the release decision. Open traffic gradually and watch sign-in, project creation, wake latency, error rate and resource use. Recheck the first scheduled backup after launch.
- [ ] **Stop admission immediately** on tenant crossover, incorrect storage, missing data, persistent login failures or unavailable projects. Preserve logs and a copy of the failed state. Escalate suspected data exposure to the incident owner.
- [ ] Drain writes. Restore the previous application, unit, configuration and tenant image if compatible with current data. If migrations prevent downgrade, restore a verified snapshot to a separate volume and reconcile newer writes before switching. Preserve the original volume.
- [ ] Repeat the health, isolation and sign-out checks before reopening. Record the final release, incident timeline and any remaining follow-up.
