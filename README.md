# n0safe CI Runner Control Plane

A self-hosted, provider-neutral admission controller for selecting exactly one CI runner provider per workflow. The ROCK Pi is the control-plane node; provider-specific monitors publish short-lived eligibility snapshots, and the router makes a single decision using infrastructure health, account policy, and capacity reservations.

> **Current status (2027-01-01):** the ROCK Pi runs the Rust router, public provider-health monitor, and Blacksmith read-only MCP account monitor. The exact live Rust source, Cargo files, monitor scripts and service configuration have been exported into this repository under `router/`. The ROCK Pi still runs from its previous source directories until the one-time Git migration is completed. This repository now includes a migration and update workflow; see [Git-managed ROCK Pi deployment](docs/DEPLOY_ROCK_PI_FROM_GIT.md). The GitHub account monitor and reservation/capacity layer are not yet integrated into the live router.

## Design goals

- One routing decision per workflow; never launch a duplicate fallback workflow.
- Provider adapters own their provider-specific API details.
- `eligible` means the provider has no known account-level block in the data the provider exposes; it is not a guarantee of future provisioning.
- `unknown`, stale, malformed, unauthorized, or unavailable data is never treated as eligible.
- Account eligibility and execution capacity are separate dimensions.
- Capacity must be reserved atomically before a provider is selected, otherwise concurrent selector requests can oversubscribe a provider.
- Credentials stay on the ROCK Pi in protected files outside Git; they are never committed or placed in workflow outputs.

## Providers

| Provider | Account signal | Capacity signal | Status |
|---|---|---|---|
| Blacksmith | Read-only MCP `list_spend_limits(group=runners)`; checks org runner spend-limit action and `usage[].blocked` | Needs a reservation/capacity adapter; public health alone is not capacity | Account monitor running on ROCK Pi |
| GitHub-hosted | REST org budgets + billing usage summary; checks Actions budgets configured to prevent further use | GitHub publishes plan concurrency ceilings, but the inspected org endpoint does not expose live standard-runner free slots. Configure a plan ceiling and use local leases/telemetry | Monitor source and tests in this repo; not deployed |
| TanStack Source | Provider adapter contract reserved | Await provider/API access | Planned |

## Quick links

- [Architecture](docs/ARCHITECTURE.md)
- [Provider monitoring and eligibility](docs/PROVIDERS.md)
- [ROCK Pi setup and operations](docs/SETUP_ROCK_PI.md)
- [Git-managed ROCK Pi deployment](docs/DEPLOY_ROCK_PI_FROM_GIT.md)
- [Credential and security model](docs/SECURITY.md)
- [GitHub webhook release setup](docs/WEBHOOK_RELEASE_SETUP.md)
- [Current deployment state](docs/CURRENT_STATE.md)
- [Implementation roadmap](docs/ROADMAP.md)

## Local checks

Python 3.11+ and standard library only:

```bash
python3 -m unittest discover -s ops/tests -v
python3 -m py_compile ops/providers/*.py ops/*.py
python3 router/ops/test_provider_health.py
cargo test --locked --manifest-path router/Cargo.toml
```

## Repository-managed ROCK Pi deployment

After the one-time migration, the live checkout will be `/opt/ci-runner`. Merge changes into `main`, then run this on the ROCK Pi:

```bash
sudo bash /opt/ci-runner/scripts/update-rockpi.sh
```

The updater fetches and fast-forwards `main`, runs tests, rebuilds the Rust binary, applies repository-owned systemd units, restarts the services, and checks health. A plain `git pull` is not sufficient because the Rust binary and services must also be updated. The GitHub App PEM and provider credentials under `/etc/ci-router`, plus runtime state under `/srv/ci-router-data`, remain outside the repository. Installation tokens are minted on demand and are not persisted.

