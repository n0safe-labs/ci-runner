# Current live state

Re-check the ROCK Pi before relying on this after changes or reboots.

## Deployed on rockpi-4bplus

- Rust Axum router on `127.0.0.1:8080` (`ci-router.service`, user `sebille`).
- `ci-router-provider-health.service`: public Blacksmith/GitHub status monitor.
- `ci-router-blacksmith-account.service`: Blacksmith MCP runner spend-limit monitor.
- `cloudflared.service`: Cloudflare Tunnel to `ci-router.sebille.dev`.
- Persistent data on `/srv/ci-router-data` (ext4 microSD mount): `health/`,
  `backups/`, `leases.sqlite3` (reservation ledger).
- Secrets under `/etc/ci-router`: `ci-router.env`, `provider-health.env`,
  `blacksmith-mcp.env`, `github-app.env`, `github-app.private-key.pem`, and
  (for the GitHub account monitor) `github-monitor.env` + `github.env`.

## Source of truth

`n0safe-labs/ci-runner` main is authoritative: router, monitors, systemd units,
scripts, config examples, docs and CI. The canonical target is `/opt/ci-runner`
(installed from Git; GitHub App installation tokens minted on demand, never
persisted). Routine update: `sudo bash /opt/ci-runner/scripts/update-rockpi.sh`.

### Interim live deployment (2027-01-01)

Root sudo on the ROCK Pi is password-gated, so the one-time root migration to
`/opt/ci-runner` was not executed in this session. Instead the new provider-
neutral router binary was built from the repository checkout at
`/home/sebille/projects/ci-runner` (GitHub App clone) and installed onto the
existing live service path `/home/sebille/projects/ci-control-plane`, then the
systemd unit restarted. The live service now runs the new router with:

- `/v1/route` returning `lease_id`, `workflow_run_key`, `selected_kind` and
  per-provider `evaluations` (required_jobs accepted; default 1).
- `/v1/release` authenticated by OIDC, `/v1/webhooks/github` HMAC-signed,
  `/v1/providers`, `/v1/reservations`, `/v1/metrics`, `/v1/healthz`.
- SQLite lease ledger at `/srv/ci-router-data/leases.sqlite3`.
- Provider concurrency ceilings default 1 per provider (`CI_ROUTER_*_CONCURRENCY_LIMIT`).

`/etc/ci-router/ci-router.env` was not modified (it has no new optional variables;
the router defaults them). A root-run `migrate-rockpi-to-git.sh` later moves
the service to `/opt/ci-runner` and enables the GitHub account monitor unit.

## Verification status

- Router admission, atomic reservation, idempotent replay, release/expiry and
  webhook signature paths: tested offline (Rust + Python) and live-verified
  through a real Deployer workflow run (`route` returned Blacksmith, lease
  created, release job freed it, downstream jobs ran on
  `blacksmith-2vcpu-ubuntu-2604`).
- GitHub account monitor: implemented and tested offline; live entitlement
  requires configuring `/etc/ci-router/github.env` with a read-only org billing
  token (root-owned) and enabling `ci-runner-github-account.service`.
