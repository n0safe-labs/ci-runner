# n0safe CI Runner Control Plane

A self-hosted, provider-neutral admission controller for selecting exactly one CI runner provider per workflow. The ROCK Pi is the control-plane node; provider-specific monitors publish short-lived eligibility snapshots, and the router makes a single decision using infrastructure health, account policy, and capacity reservations.

> **Current status (2027-01-01):** the ROCK Pi already runs the Rust router, the public provider-health monitor, and a working Blacksmith read-only MCP account monitor. The router has been updated to require a fresh Blacksmith account snapshot. This repository is the durable project home and contains the next provider-neutral implementation work. The GitHub account monitor and reservation/capacity layer are not yet deployed to the live router. The repository currently has 29 offline tests covering the provider adapters, normalized admission checks, and concurrent SQLite reservations.

## Design goals

- One routing decision per workflow; never launch a duplicate fallback workflow.
- Provider adapters own their provider-specific API details.
- `eligible` means the provider has no known account-level block in the data the provider exposes; it is not a guarantee of future provisioning.
- `unknown`, stale, malformed, unauthorized, or unavailable data is never treated as eligible.
- Account eligibility and execution capacity are separate dimensions.
- Capacity must be reserved atomically before a provider is selected, otherwise concurrent selector requests can oversubscribe a provider.
- Credentials stay on the ROCK Pi in root-owned files; they are never committed or placed in workflow outputs.

## Providers

| Provider | Account signal | Capacity signal | Status |
|---|---|---|---|
| Blacksmith | Read-only MCP `list_spend_limits(group=runners)`; checks org runner spend-limit action and `usage[].blocked` | Needs a reservation/capacity adapter; public health alone is not capacity | Account monitor running on ROCK Pi |
| GitHub-hosted | REST org budgets + billing usage summary; checks Actions budgets configured to prevent further use | GitHub publishes plan concurrency ceilings, but the inspected org endpoint does not expose live standard-runner free slots. Configure a plan ceiling and use local leases/telemetry | Monitor source and tests in this repo; not deployed |
| TanStack Source | Provider adapter contract reserved | Await provider/API access | Planned |

## Quick links

- [Architecture](docs/ARCHITECTURE.md)
- [Provider monitoring and eligibility](docs/PROVIDERS.md)
- [ROCK Pi setup](docs/SETUP_ROCK_PI.md)
- [Credential and security model](docs/SECURITY.md)
- [Current deployment state](docs/CURRENT_STATE.md)
- [Implementation roadmap](docs/ROADMAP.md)
- [Create and publish the GitHub repository](docs/GITHUB_REPOSITORY_SETUP.md)

## Local checks

Python 3.11+ and standard library only:

```bash
python3 -m unittest discover -s ops/tests -v  # 29 tests
python3 -m py_compile ops/providers/*.py ops/*.py
```

The Rust router currently deployed on the ROCK Pi remains in `/home/sebille/projects/ci-control-plane`. It will be imported into this repository after a live export, rather than fabricating a full source file from partial excerpts.

## Publish this repository

The GitHub connector available to this session cannot create a new repository. On the Mac, authenticate GitHub CLI with permission to create repositories in `n0safe-labs`, extract/clone this project, then run:

```bash
./scripts/publish-to-github.sh
```

The script creates `n0safe-labs/ci-runner` as a **private** repository if it does not exist, sets `origin`, and pushes `main`.
