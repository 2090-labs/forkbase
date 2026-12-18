# Run Forkbase SaaS

The `forkbase` executable includes the Cloud console, tenant registry, project lifecycle, admin API and project server. The original `forkbase start` command remains available for standalone installations.

## This local checkout

The tested development binary is in `dist/forkbase`. From the repository root, run `./dist/forkbase -c saas.toml saas serve`, then open [app.localhost:8080](http://app.localhost:8080). The binary, local configuration and generated secrets are excluded from Git. To rebuild or initialize another checkout, follow the steps below.

## Local setup

Build from this repository on macOS or Linux with Rust 1.89+, Node 22+, npm, tar and the Chronos executable installed beside Forkbase or on PATH. Build the dashboard first so the compiler embeds its static export.

```sh
npm ci --prefix dashboard
ctest exec -- npm --prefix dashboard run build
ctest exec -- cargo build --locked -p forkbase --bin forkbase
```

On this workspace's shared build cache the executable is at `~/.cache/chronos-ctest/forkbase-saas/target/debug/forkbase`. The following commands assume that executable is on PATH. Use a new directory for each installation.

```sh
forkbase -c saas.toml saas init
forkbase -c saas.toml saas serve
```

Open [app.localhost:8080](http://app.localhost:8080) in a browser that resolves subdomains of localhost. Create an account and a project. The first project makes its organization; you can rename it later. Each project uses its own random hostname, database, data directory, API keys and Chronos engine. Native mode dispatches HTTP requests to the project's Axum router in the same process. WebSocket upgrades and internal requests use private loopback listeners.

The generated configuration uses absolute paths under `.forkbase-saas` next to the configuration file. Keep this folder private. It contains the admin token, SQLite registry, projects and local archives. Back up all of them together while the service is stopped. The registry stores accounts, hashed session tokens, membership, lifecycle state, quotas and traffic totals. Project databases do not hold console accounts.

## Branches, functions and jobs on localhost

The generated local config sets `local_development = true`. Add this top-level option to an older local config and restart to enable development branches and function workers. This requires native mode, `base_domain = "localhost"` and a loopback listener. Only use it with trusted accounts. A deployed function can run code as your OS user. Keep this server private and do not forward it through a public tunnel.

The server starts existing sleeping projects on boot and skips automatic idle sleep and archival so scheduled jobs can run. Paused projects stay paused. Manual sleep stops workers until the next wake. Install Node for JS or TS and python3 for Python. Each project's dashboard shows the available runtimes. Branches get their own server and keys. Hosting nested projects stays disabled.

## Connect an MCP client

Select the organization in the console, then open [Account settings](http://app.localhost:8080/account#mcp). A verified owner or admin can connect a client under **Coding agents**, or make a named 30-day bearer token there for a machine with no browser. Copy it once and keep it in your client's secret store. For example, configure Codex with the token supplied through the `FORKBASE_MCP_TOKEN` environment variable.

```toml
[mcp_servers.forkbase_saas]
url = "http://app.localhost:8080/mcp"
bearer_token_env_var = "FORKBASE_MCP_TOKEN"
```

Call `list_projects`, then pass the exact `project_ref` on every project call. The token covers the selected organization's current and future projects only. The default read-only permission lists branches, functions, recent job metadata, schema and the API reference. Full admin access adds `api_request` and `execute_sql`, including writes, deletes and access to project credentials. Reserve it for trusted clients. Tokens are stored as digests and can be revoked in Account settings. Password resets, membership removal and role changes invalidate the affected tokens. Rotate any independently copied credentials as needed.

Native and Docker projects share the same organization MCP tools. The router checks the credential and current role, starts the selected project if necessary, then rechecks access. For Docker it sends a signed request to that container's loopback-published port. Each tenant has a separate signing key. The public project route denies the internal endpoint. Project-specific OAuth, agent and run credentials still use the individual project URL.

## Hosted agent actions

The default plan sets `FORKBASE_GATEWAY_ACTIONS = "auto"`. A matching webhook takes responsibility for a Slack, email or HTTP effect instead of the built-in sender. Review wildcard webhook subscriptions before rollout. Account writes and external MCP write tools use their own permission checks. The [gateway guide](gateway.md) covers payloads, connection types and action history.

1. In each project's **Settings → Connections**, add its own credentials and endpoint. Connections with the same name in different projects are independent. The project seals credentials with a key derived from its own instance secret. Keep project directories and archives private because they contain the key material as well as data. Never place a provider credential in shared plan variables or in a run payload.
2. Save a policy through `PUT /agents/v1/policies/dispatch` with the following TOML in the `toml` field. Assign it to the intended agent. Each Docker project persists its own policies in `/data/policies`.
3. Queue an `http.request` using the `orders` connection. Only a successful merge releases it. Missing or unmatched targets for built-in HTTP, Slack and email actions hold the run for review. A reviewer can explicitly approve that held action. A rejection never dispatches it.

```toml
max_rows = 5
[forkbase.actions]
"http.request" = ["orders:POST /deliver"]
```

Hosted connections require public HTTPS or encrypted SMTP. The server rejects `allow_private` in a hosted connection. Rotate a credential by replacing its secret on the same connection. Create a new connection to change the destination. Treat project administrators, admin MCP clients and functions with bound credentials as trusted. Branches of hosted projects have automatic dispatch disabled.

Each managed worker leases up to four attempts in a batch, with a one-second delay between batches. Delivery is at least once. Deduplicate HTTP requests using `Idempotency-Key`, including after a timeout or worker restart. Inspect `GET /gateway/v1/actions` and the run ledger. Hosted HTTP results retain the status code only to avoid persisting reflected credentials.

For existing installations, update the plan's environment, deploy the matching tenant image, and recreate containers under a maintenance window. First review pending actions, old connections, policies and webhooks. The explicit `off` setting still stops the built-in executor after container recreation. Independent webhooks and functions keep running. The switch cannot recall requests already sent. Keep the previous image and a tested backup.

## Operator commands

Run them against a running instance from the same host. The loopback admin API requires the token in `admin_token_file`. Treat output from project creation as secret.

```sh
forkbase -c saas.toml saas list
forkbase -c saas.toml saas get REF
forkbase -c saas.toml saas sleep REF
forkbase -c saas.toml saas pause REF
forkbase -c saas.toml saas restore REF
```

Use `forkbase saas help` for the other commands. CLI-created projects are operator-owned. Matching an account by email never transfers ownership. Console owners invite people by email as viewers or database administrators. A verified account joins at once. Anyone else gets a sign-up link by email and joins when an account with that confirmed address next opens the console; an invite works for 14 days, so invites need working `[mail]`. An administrator has access to project credentials. After removing access, rotate any keys the member may have copied. Browser dashboard grants expire after 12 hours or when the console session ends.

The default free plan allows two projects per owner across organizations. On plans with `sleeps = true` outside local development mode, the default policy sleeps projects after 6 idle hours, wakes them on demand and pauses them into the archive after 7 idle days. After another 7 days, paused projects are eligible for permanent deletion subject to the warning period. The AWS template skips these automatic transitions. Check retention and warning settings before enabling an existing registry. The Usage page shows the plan and how many of its projects are used. There is no paid checkout or payment processor.

## Hosting boundaries

- Native mode shares a process, OS identity and host resources. Use it for local or trusted workloads. Native jobs and development branches require the trusted local option above. Per-project CPU, memory and PID caps require `runtime = "docker"`. Use isolated infrastructure and review outbound network access before admitting untrusted customers.
- For Docker, set a compatible project image, a private bridge address for `hooks_listen` and a container-reachable `hooks_url`. Docker is optional. No separate Cloud executable is needed. S3 archives require the AWS CLI and SMTP requires curl. Linux XFS quotas require the corresponding host tools and mount.
- Local log mail marks new accounts verified and writes recovery links to logs. Configure SMTP for non-local use. Set the public `base_domain`, `console_host`, `console_url` and `url_scheme`, removing the local `url_port` for standard HTTPS. Route the console and wildcard project hosts through TLS, preserve Host, support upgrades and overwrite X-Real-IP with the real client address. Keep admin and hook ports private.
- Existing Cloud installations should be rehearsed on a separate host with copies of the registry, project directories, archives and settings. Stop the old service before a cutover. Explicitly select the matching runtime and check file ownership and engine compatibility. Opening a registry can migrate it and reconcile interrupted operations. Never point two servers at the same data.

## Verification

```sh
ctest check
ctest exec -- cargo test -p forkbase --lib --test saas --locked
```

The native lifecycle test uses a real Chronos executable when available. Set `FORKBASE_E2E_REQUIRED=1` to require both Chronos and Node for branch and job execution tests.

## Linux ARM64 release

Build the dashboard first as above. With the MUSL target installed and cargo-zigbuild available on macOS, run from the repository root.

```sh
ctest exec -- cargo zigbuild --locked --target aarch64-unknown-linux-musl --profile dist -p forkbase --bin forkbase
sh deploy/aws/package.sh "$HOME/.cache/chronos-ctest/forkbase-saas/target/aarch64-unknown-linux-musl/dist/forkbase"
(cd dist/linux-arm64 && shasum -a 256 -c SHA256SUMS)
```

The packaging script uses Docker to assemble the Linux tenant image from the same binary, pinned Node and Chronos images, and Python 3. The output directory contains a host executable, tenant archive, image ID, configuration template, installer and checksums. The release directory is ignored by Git.

On a disposable Linux ARM64 Docker host with the repo and output available, run the following checks. The harness uses a private registry and temporary data on ports 29880–29893. It runs as root to give each tenant volume to UID 65532. The test uses two local HTTP receivers and disposable credentials. It first checks the normal destination restrictions, then temporarily enables private URLs only for the loopback test registry. It restores the strict plan before checking jobs and branches. It does not contact AWS.

```sh
(cd dist/linux-arm64 && sha256sum -c SHA256SUMS)
docker load -i dist/linux-arm64/tenant.tar
tag="forkbase-tenant:$(sha256sum dist/linux-arm64/forkbase | cut -c1-16)"
image=$(docker image inspect "$tag" --format '{{.Id}}')
sudo python3 deploy/aws/smoke.py "$PWD/dist/linux-arm64/forkbase" "$image"
```

With Colima on Apple Silicon, the local Docker daemon already has the packaged image. Run the harness in its Linux VM.

```sh
colima ssh -- sudo -n python3 "$PWD/deploy/aws/smoke.py" "$PWD/dist/linux-arm64/forkbase" "$(cat dist/linux-arm64/image.txt)"
```

## AWS bootstrap

Use the [production deployment checklist](PRODUCTION_CHECKLIST.md) for release checks, host installation, tenant verification and rollback.

For a fresh host, install the AWS CLI and jq on the provisioning machine. For SES, verify the sending domain in the selected region and set `SMTP_USER` to the regional SES SMTP username. For Resend, verify the domain with Resend, set `SMTP_USER=resend` and use the sending API key as the SMTP password. Both paths require `SMTP_PASSWORD_PARAM` to name a Parameter Store SecureString containing the SMTP password. The instance role needs read and decrypt access to that parameter. The password stays out of EC2 user data and the S3 configuration template.

`deploy/aws/aws-up.sh` checks the parameter type before provisioning. It tags the attached data volume and verifies an enabled daily snapshot policy retaining seven snapshots. Check the first completed snapshot separately. The release defaults to `dist/linux-arm64` and can be overridden with `RELEASE_DIR`. The service requires the XFS volume labeled `forkbase` at `/srv/forkbase`.

Rerunning the provisioner leaves existing hosts untouched by cloud-init. For an existing host, update the local SMTP configuration, password file and systemd unit before restarting. Preserve the registry and existing project settings.

On a dedicated AWS host, the installer requires the default IPv4 Docker bridge at 172.17.0.1 with inter-container communication disabled. The tenant network service restricts new connections to the host to the signed mail hook, blocks private network routes and permits configured DNS resolvers. On an existing host, install the updated network script and unit from setup.sh and run the verification script before opening traffic.

The AWS free plan sets `FORKBASE_PROJECTS=off` at runtime, enables development branches independently, and runs two job workers per project. It uses 768 MiB and half a CPU per tenant. With `sleeps = false`, projects stay awake for schedules. The supervisor resumes sleeping workers after restart and checks exited workers each minute. Use pause for persistent suspension. Plan capacity for every active project and the host overhead before opening signups.

For upgrades, load the new tenant archive and replace the default image with the ID returned by `docker image inspect` on the destination host as shown above. The build host records its own ID in `image.txt`. The fresh installer compares the SHA-256 of the executable inside the image with the host binary before installation. Map each old image ID or tag to that ID in the top-level `[runtime_images]` table. Drain and recreate existing containers through the project lifecycle so they take the new image and settings. A running old container cannot serve signed MCP requests. Keep the old image available for rollback.
