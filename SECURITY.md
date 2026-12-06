# Security

Forkbase stands between AI agents and real data, so we treat security reports as the most urgent thing we get.

## Reporting a vulnerability

Report it privately through [GitHub's security advisories](https://github.com/2090-labs/forkbase/security/advisories/new).
Please do not open a public issue, discussion or pull request for it.

Include the version (`forkbase --version`), the database mode, and the steps or requests that show the problem. We
reply within two working days, keep you updated while we fix it, and credit you in the release notes unless you would
rather we didn't.

## Supported versions

Fixes go into the latest release. Upgrade by running the install script again, or pull the newest
`ghcr.io/2090-labs/forkbase` image.

## In scope

Anything that lets an agent, a browser key or an unauthenticated caller do more than its role allows: writing to
`main` without a merge, skipping a merge policy or a guardrail, reading data row-level security should hide, reaching
another project's data, or reading keys from the vault.
