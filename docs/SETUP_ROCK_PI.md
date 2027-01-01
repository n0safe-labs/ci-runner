# ROCK Pi setup and operations

This document records the current node configuration and the repository-managed deployment path. The Git migration changes application source paths only; it does not replace secrets, persistent state, or the Cloudflare Tunnel.

## Hardware and storage

- Device: ROCK Pi 4B+, hostname `rockpi-4bplus`, ARM64, 4 GB RAM.
- Linux user: `sebille`.
- Persistent data: microSD ext4 mounted at `/srv/ci-router-data`.
- Health snapshots: `/srv/ci-router-data/health`.
- Backups: `/srv/ci-router-data/backups`.
- Build with one Cargo job and low CPU/I/O priority to protect this small board.

## Live services

| Unit | Purpose | Runtime |
|---|---|---|
| `ci-router.service` | Rust Axum API, bound to `127.0.0.1:8080` | Active; integrated with Blacksmith account snapshot |
| `ci-router-provider-health.service` | Public provider status checks | Active |
| `ci-router-blacksmith-account.service` | Read-only Blacksmith MCP runner-limit monitor | Enabled and active |
| `cloudflared.service` | Cloudflare tunnel to local router | Active; not changed by the Git migration |

The last verified pre-migration router source/binary path is `/home/sebille/projects/ci-control-plane`. The old legacy source path is `/home/sebille/projects/ci-router`. Once the one-time migration is run, the three CI services will use the Git checkout at `/opt/ci-runner`.

Check current service state:

```bash
sudo systemctl --no-pager --full status \
  ci-router.service ci-router-provider-health.service \
  ci-router-blacksmith-account.service cloudflared.service
curl --fail --silent http://127.0.0.1:8080/healthz
sudo cat /srv/ci-router-data/health/blacksmith-account.json
```

## Configuration and persistent data — do not move into Git

These paths remain on the device before and after migration:

- Router environment: `/etc/ci-router/ci-router.env`.
- Provider health environment: `/etc/ci-router/provider-health.env`.
- Blacksmith MCP credential: `/etc/ci-router/blacksmith-mcp.env`.
- Provider snapshots, logs, metrics and backups: `/srv/ci-router-data`.

The Blacksmith credential file must remain root-owned and mode `0600`:

```bash
sudo chown root:root /etc/ci-router/blacksmith-mcp.env
sudo chmod 0600 /etc/ci-router/blacksmith-mcp.env
```

Never commit the real key, paste it into chat, or print it in workflow logs.

## Git-managed deployment

Follow [DEPLOY_ROCK_PI_FROM_GIT.md](DEPLOY_ROCK_PI_FROM_GIT.md) for the GitHub App PEM setup, automatic token bootstrap, HTTPS clone and migration.

After the migration, the only routine deployment command is:

```bash
sudo bash /opt/ci-runner/scripts/update-rockpi.sh
```

It fast-forwards the `main` branch, runs the Python and Rust test suites, builds the ARM64 release binary with one job and low CPU/I/O priority, installs the service files from Git, restarts the three CI services, and checks the local router endpoints. It creates a backup under `/srv/ci-router-data/backups` and attempts rollback if deployment fails.

Do not use a plain `git pull` as the deployment command; it does not rebuild or restart the router. Do not delete the old source directories until the Git-managed services have been stable and verified.

## Blacksmith read-only credential

The live monitor reads `/etc/ci-router/blacksmith-mcp.env`. Its format is:

```dotenv
CI_ROUTER_BLACKSMITH_MCP_TOKEN=REPLACE_ON_DEVICE_ONLY
```

The repository's service unit points to `/opt/ci-runner/router/ops/blacksmith_account_monitor.py` after migration. It keeps running as root with a read-only secret file and writes only under `/srv/ci-router-data/health`.

Do not run a second copy of the Blacksmith account monitor or install another competing service against the same snapshot path.

## GitHub account monitor (preview only)

The GitHub account monitor code exists in this repository but is not yet connected to the live routing decision. The GitHub App installation used for repository pulls has only repository Contents read permission; it is not the billing-monitor credential. The authenticated identity for the GitHub budgets API must be an organization admin or billing manager and have only the required read access. Do not grant write permission. Review the monitor and provider capacity lifecycle before enabling GitHub-hosted runners in strict admission.

## Verify the repository-managed deployment

```bash
sudo -u sebille git -C /opt/ci-runner rev-parse --short HEAD
sudo systemctl --no-pager --full status \
  ci-router.service ci-router-provider-health.service \
  ci-router-blacksmith-account.service
curl --fail --silent http://127.0.0.1:8080/healthz
curl --fail --silent http://127.0.0.1:8080/v1/provider-health
```

