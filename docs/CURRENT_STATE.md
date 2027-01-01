# Current live state — 2027-01-01

This file records the state established during setup. Re-check the ROCK Pi before relying on it after changes or reboots.

## Deployed on rockpi-4bplus

- Rust Axum router is active on \`127.0.0.1:8080\`.
- Before the Git-managed migration, its source is \`/home/sebille/projects/ci-control-plane\` and its binary is \`target/release/ci-router\`.
- \`ci-router-provider-health.service\` monitors public Blacksmith/GitHub service components and writes provider health JSON.
- \`ci-router-blacksmith-account.service\` calls Blacksmith MCP \`list_spend_limits(group=runners)\` every 60 seconds.
- Blacksmith key file: \`/etc/ci-router/blacksmith-mcp.env\`; never commit it.
- Account snapshot: \`/srv/ci-router-data/health/blacksmith-account.json\`, TTL 180 seconds.
- The Rust router reads this separate snapshot and requires \`organization=n0safe-labs\`, provider/group/scope/schema validation, fresh timestamps, \`eligible=true\`, and \`blocked=false\` before selecting Blacksmith. It does not trust the manually asserted \`account_eligibility\` field from the public health snapshot.
- The router integration deployment passed 18 Rust unit tests, release build, \`/healthz\`, unauthenticated route HTTP 401, and \`/v1/provider-health\` check.
- A Deployer PR #8131 workflow selector test returned \`provider=blacksmith\`, \`runner=blacksmith-2vcpu-ubuntu-2604\`, with reason \`provider_infrastructure_healthy_and_account_limit_not_blocking\`.

## Repository source and deployment status

- The live Rust source, Cargo manifest/lockfile, provider monitor scripts and exported systemd configuration have been committed under \`router/\` in \`n0safe-labs/ci-runner\`.
- The Git-managed systemd units, one-time migration, and update script are being added in the \`feat/rockpi-git-managed-deploy\` branch.
- The ROCK Pi has not yet been switched to \`/opt/ci-runner\`; until the migration is run, its active services still use the existing paths.
- The intended routine updater is \`sudo bash /opt/ci-runner/scripts/update-rockpi.sh\`. It must be run only after the one-time migration.

## Not yet deployed or integrated

- GitHub account/budget monitor in the live routing decision.
- Provider-neutral shared snapshot schema wired into the live Rust router.
- Atomic workflow capacity leases/reservations and release hooks.
- Accurate active concurrency measurements for either Blacksmith or GitHub-hosted runners.
- TanStack Source adapter.

## Existing CI note

During the selector-only rerun, GitHub also re-queued downstream jobs. The selector succeeded. The dependency audit separately failed because \`bun audit --audit-level=high\` found six high-severity vulnerabilities, including \`ws\` below 8.23.2. This was not a router failure.
