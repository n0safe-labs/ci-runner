# ROCK Pi setup and operations

This document records the current deployed layout and the planned repository-managed layout. Do not overwrite the live service until the source import and migration tests are complete.

## Hardware and storage

- Device: ROCK Pi 4B+, hostname `rockpi-4bplus`, ARM64, 4 GB RAM.
- User: `sebille`.
- LAN address used during setup: `192.168.1.34` (may change; use DNS/DHCP reservation in your environment).
- Persistent data: microSD ext4 mounted at `/srv/ci-router-data`.
- Health snapshots: `/srv/ci-router-data/health`.
- Backups: `/srv/ci-router-data/backups`.
- Build with one Cargo job and low CPU/I/O priority to protect this small board.

## Current live services

| Unit | Purpose | Current state in deployment session |
|---|---|---|
| `ci-router.service` | Rust Axum API, bound to `127.0.0.1:8080` | Active; integrated with Blacksmith account snapshot |
| `ci-router-provider-health.service` | Public provider status checks | Active; still writes legacy/manual account metadata that the router no longer trusts |
| `ci-router-blacksmith-account.service` | Read-only Blacksmith MCP runner-limit monitor | Enabled and active |
| `cloudflared.service` | Cloudflare tunnel to local router | Previously configured and active |

Check:

```bash
sudo systemctl --no-pager --full status \
  ci-router.service ci-router-provider-health.service \
  ci-router-blacksmith-account.service cloudflared.service
curl --fail --silent http://127.0.0.1:8080/healthz
sudo cat /srv/ci-router-data/health/blacksmith-account.json
```

## Existing paths

- Live Rust project: `/home/sebille/projects/ci-control-plane`
- Older legacy project: `/home/sebille/projects/ci-router`
- Router unit: `/etc/systemd/system/ci-router.service`
- Router environment: `/etc/ci-router/ci-router.env` (never copy values to Git)
- Blacksmith MCP credential: `/etc/ci-router/blacksmith-mcp.env` (never copy to Git)
- Blacksmith account snapshot: `/srv/ci-router-data/health/blacksmith-account.json`
- Public health snapshot: path configured by `CI_ROUTER_PROVIDER_HEALTH_FILE` in the router environment

## Blacksmith read-only credential

The currently deployed legacy service uses `/etc/ci-router/blacksmith-mcp.env`. A fresh repository-managed installation uses `/etc/ci-runner/blacksmith.env`. Both files must contain the same variable name, be root-owned, and use mode `0600`.

Create a dedicated read-only, expiring MCP key for `n0safe-labs`. The repository-managed installer prompts for it with hidden input. The current legacy file format is:

```dotenv
CI_ROUTER_BLACKSMITH_MCP_TOKEN=REPLACE_ON_DEVICE_ONLY
```

Then lock down permissions:

```bash
sudo chown root:root /etc/ci-router/blacksmith-mcp.env
sudo chmod 0600 /etc/ci-router/blacksmith-mcp.env
```

Never put the real key in this repository, GitHub Actions logs, or chat messages.

## GitHub read-only credential (not yet deployed)

Create a fine-grained PAT or GitHub App installation token with access to organization `n0safe-labs` and organization `Administration: read`. The authenticated identity must be an organization admin or billing manager for the billing budget endpoint. It must not have Administration write permission. The installer prompts for the token with hidden input and stores it root-only; never paste it into chat.

## Install the GitHub account monitor (preview only)

From the cloned repository on the ROCK Pi:

```bash
sudo bash scripts/install-github-account-monitor.sh
```

This installs `ci-runner-github-account.service`, polls the organization budgets and monthly Actions usage, and writes `/srv/ci-router-data/health/github-account.json`. It does not change or restart the Rust router. Review `account_status` and the evidence before integrating it into routing. A provider with an `unknown` state is not eligible.

This produces an account snapshot only. It does **not** measure live job slots or edit the live Rust router. Do not enable the GitHub provider in strict admission until the capacity reservation lifecycle is integrated and tested.

## Rust builds on this board

```bash
source /home/sebille/.cargo/env
cd /home/sebille/projects/ci-control-plane
CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo test
CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo build --release
```

## Import live source into this repository

After the private repository has been published, clone it on the ROCK Pi and import the active source:

```bash
mkdir -p /home/sebille/projects
cd /home/sebille/projects
git clone git@github.com:n0safe-labs/ci-runner.git
cd /home/sebille/projects/ci-runner
./scripts/import-live-router.sh
git diff --stat
git diff --check
```

The importer copies the live Rust source, Cargo manifest/lockfile, provider monitor code, and systemd unit/drop-in definitions. It does **not** copy `/etc/ci-router/*.env`, API keys, OIDC configuration values, or any secret values. Review the import and then commit/push it:

```bash
git add router
git commit -m "chore: import deployed ROCK Pi router source"
git push
```

## Install the repository-managed Blacksmith monitor

For a fresh deployment, run:

```bash
sudo bash scripts/install-blacksmith-account-monitor.sh
```

The installer detects the router service account, prompts for a read-only expiring MCP key if needed, installs the monitor and service, validates the first snapshot, and does not restart the router. It refuses to run while the legacy `ci-router-blacksmith-account.service` is active, preventing two monitor processes from racing to write the same snapshot. Migrate deliberately before using it on the already-configured ROCK Pi.

## GitHub permissions

For the GitHub monitor, the authenticated identity must be an organization admin or billing manager. The fine-grained token/GitHub App access token needs only organization `Administration: read` for the budgets and billing usage APIs. Do not grant `Administration: write`; this monitor makes only GET requests and never edits budgets. See [GitHub REST Budgets](https://docs.github.com/en/rest/billing/budgets) and [Billing Usage](https://docs.github.com/en/rest/billing/usage).
