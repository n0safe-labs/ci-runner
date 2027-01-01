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
scripts, config examples, docs and CI. The live checkout is `/opt/ci-runner`
(installed from Git; GitHub App installation tokens minted on demand, never
persisted). Routine update: `sudo bash /opt/ci-runner/scripts/update-rockpi.sh`.

## Verification status

See the final implementation report for the current commit SHAs and the
implemented / tested-offline / live-verified breakdown. The router admission,
atomic reservation, idempotent replay, release/expiry and webhook signature
paths have offline tests; the GitHub account monitor requires a real org token
configured on the device to publish live eligibility.
