# Current live state — 2027-01-01

This file records the state established in the setup conversation. Re-check the ROCK Pi before relying on it after changes/reboots.

## Deployed on `rockpi-4bplus`

- Rust Axum router in `/home/sebille/projects/ci-control-plane`, binary at `target/release/ci-router`, systemd `ci-router.service`, bound to `127.0.0.1:8080`.
- `ci-router-provider-health.service` monitors public Blacksmith/GitHub service components and writes provider health JSON.
- `ci-router-blacksmith-account.service` calls Blacksmith MCP `list_spend_limits(group=runners)` every 60 seconds.
- Blacksmith key file: `/etc/ci-router/blacksmith-mcp.env`; never commit it.
- Account snapshot: `/srv/ci-router-data/health/blacksmith-account.json`, TTL 180 seconds.
- The Rust router now reads this separate snapshot and requires `organization=n0safe-labs`, provider/group/scope/schema validation, fresh timestamps, `eligible=true`, and `blocked=false` before selecting Blacksmith. It no longer trusts the manually asserted `account_eligibility` field from the public health snapshot.
- The router integration deployment passed 18 Rust unit tests, release build, `/healthz`, unauthenticated route HTTP 401, and `/v1/provider-health` check.
- A fresh Deployer PR #8131 workflow selector test returned `provider=blacksmith`, `runner=blacksmith-2vcpu-ubuntu-2604`, with reason `provider_infrastructure_healthy_and_account_limit_not_blocking`.

## Not yet deployed

- GitHub account/budget monitor.
- Provider-neutral shared snapshot schema wired into the live Rust router.
- Atomic workflow capacity leases/reservations and release hooks.
- Accurate active concurrency measurements for either Blacksmith or GitHub-hosted runners.
- TanStack Source adapter.
- Full import of the current live Rust source into this repository.

## Existing CI note

During the selector-only rerun, GitHub also re-queued downstream jobs. The selector succeeded. The dependency audit separately failed because `bun audit --audit-level=high` found six high-severity vulnerabilities, including `ws` below 8.23.2. This was not a router failure.
