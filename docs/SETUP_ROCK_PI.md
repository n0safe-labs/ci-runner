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

Create a dedicated read-only, expiring MCP key for `n0safe-labs`. Store it in `/etc/ci-router/blacksmith-mcp.env` as:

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

Create a fine-grained PAT or GitHub App installation token with access to organization `n0safe-labs` and organization `Administration: read`. The authenticated identity must be an organization admin or billing manager for the billing budget endpoint. It must not have Administration write permission. Keep the token root-owned on the ROCK Pi.

```bash
sudo install -d -o root -g root -m 0700 /etc/ci-runner
sudo install -o root -g root -m 0600 /dev/null /etc/ci-runner/github.env
sudo sh -c 'umask 077; printf "%s\\n" "CI_RUNNER_GITHUB_TOKEN=REPLACE_ON_DEVICE_ONLY" > /etc/ci-runner/github.env'
sudo chmod 0600 /etc/ci-runner/github.env
```

Replace the placeholder locally using a secure secret-management process; do not paste it into chat or a shell command that will be recorded in history.

## GitHub monitor preview

From the cloned repository:

```bash
sudo install -o root -g root -m 0755 ops/providers/github_account_monitor.py /usr/local/lib/ci-runner/github_account_monitor.py
sudo install -o root -g root -m 0644 systemd/ci-runner-github-account.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now ci-runner-github-account.service
sudo systemctl --no-pager --full status ci-runner-github-account.service
sudo cat /srv/ci-router-data/health/github-account.json
```

This produces an account snapshot only. It does **not** edit the live Rust router or claim to measure active job slots. Do not enable the GitHub provider in strict admission until capacity reservations and the route contract are integrated and tested.

## Rust builds on this board

```bash
source /home/sebille/.cargo/env
cd /home/sebille/projects/ci-control-plane
CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo test
CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo build --release
```

## Import live source into this repository

The Rust source must be copied from the device after verifying the backup and Git history. Use `scripts/import-live-router.sh` from the repository root; it copies only source and unit files, never environment files or credentials. Review the diff before committing.

## GitHub permissions

For the GitHub monitor, the authenticated identity must be an organization admin or billing manager. The fine-grained token/GitHub App access token needs only organization `Administration: read` for the budgets and billing usage APIs. Do not grant `Administration: write`; this monitor makes only GET requests and never edits budgets. See [GitHub REST Budgets](https://docs.github.com/en/rest/billing/budgets) and [Billing Usage](https://docs.github.com/en/rest/billing/usage).
