# Repository-managed ROCK Pi deployment

The private Git repository is the source of truth for the router, provider monitors and systemd unit files. The ROCK Pi keeps a working checkout at /opt/ci-runner; the Rust binary is built from router/Cargo.toml.

## What remains on the ROCK Pi and outside Git

These are deliberately not moved into the repository:

- Router configuration: /etc/ci-router/ci-router.env
- Public provider monitor configuration: /etc/ci-router/provider-health.env
- Blacksmith read-only MCP credential: /etc/ci-router/blacksmith-mcp.env
- Provider snapshots, logs, metrics and backups: /srv/ci-router-data
- Cloudflare Tunnel configuration and service: unchanged

The migration backs up old systemd unit definitions to /srv/ci-router-data/backups. It removes only the stale router drop-in that overrides ExecStart and WorkingDirectory to point at the detached build under /home/sebille/projects/ci-control-plane. The previous source directories are not deleted.

## One-time setup

The ROCK Pi authenticates with the GitHub App installed on `n0safe-labs/ci-runner`. The App should be installed only on repository `ci-runner` and granted **Contents: Read-only**. The App ID, Client ID and Installation ID are public identifiers; the PEM private key is the secret.

The device uses:

- App ID: `6494691`
- Client ID: `Iv23liOTxD45emGebP5T`
- Installation ID: `200154330`
- Private key: `/etc/ci-router/github-app.private-key.pem`
- App configuration: `/etc/ci-router/github-app.env`

### 1. Copy the PEM private key to the ROCK Pi

From the Mac, copy the downloaded PEM to a temporary path:

```bash
scp ~/Downloads/YOUR-APP-PRIVATE-KEY.pem \
  sebille@192.168.1.34:/tmp/ci-runner-github-app.pem
```

Do not print the PEM or commit it. The bootstrap script moves it to `/etc/ci-router`, owned by root with mode `0600`. When copying the key manually, use that same destination and ownership.

### 2. Run the one-command GitHub App bootstrap

Copy the repository bootstrap script to the ROCK Pi, then run it once with
`sudo` (it prompts for your password only for this step):

```bash
scp scripts/bootstrap-rockpi-github-app.sh \
  scripts/github-app-installation-token.sh \
  scripts/ci-runner-git-askpass.sh \
  sebille@192.168.1.34:/tmp/
ssh -t sebille@192.168.1.34 'sudo bash /tmp/bootstrap-rockpi-github-app.sh'
```

The script is idempotent and does everything in one shot:

1. Moves the App PEM to `/etc/ci-router/github-app.private-key.pem` (root, 0600).
2. Writes `/etc/ci-router/github-app.env` with App ID `6494691`, Client ID
   `Iv23liOTxD45emGebP5T`, Installation ID `200154330`.
3. Installs the root-owned token-minting and Git askpass helpers under
   `/usr/local/libexec`.
4. Clones `main` into `/opt/ci-runner` as `sebille` using a short-lived
   installation token (kept in `/run/ci-runner`, deleted immediately after).
5. Runs `scripts/migrate-rockpi-to-git.sh`: runs tests, builds the ARM64
   release binary (one Cargo job), installs the repository-owned systemd units,
   restarts the services, verifies `/healthz` + `/v1/provider-health` and
   rolls back the service definitions on failure.

If the PEM is not already on the device, copy it first (hidden from logs):

```bash
scp ~/Downloads/n0safe-ci-runner-deployer.2027-01-01.private-key.pem \
  sebille@192.168.1.34:/tmp/ci-runner-github-app.pem
```

Never print the PEM or commit it.

### 3. Migrate the live services (already run by the bootstrap)

The bootstrap executes this automatically; run it again only after manual
changes:

```bash
sudo bash /opt/ci-runner/scripts/migrate-rockpi-to-git.sh
```

The migration verifies the existing environment files and persistent data mount, fetches the latest `main`, runs Python and Rust tests, builds the release binary with one Cargo job, installs the repository-owned systemd units and checks the router endpoints. It retains existing provider credentials and runtime snapshots. It also installs the version-controlled GitHub App helpers for future updates. On service migration failure, it attempts to restore the previous unit files and drop-in.

The token helper signs a short-lived JWT with RS256, using the App Client ID as the issuer, then exchanges it at GitHub's installation-token endpoint. GitHub JWTs must expire within ten minutes; installation tokens expire after one hour. The updater mints a fresh installation token for each update, so no expiring token is stored persistently. See [GitHub's JWT documentation](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/obtaining-a-json-web-token-jwt-for-a-github-app) and [installation authentication documentation](https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-as-a-github-app-installation).

## Routine updates

After changes are merged into `main`, run this single command on the ROCK Pi:

```bash
sudo bash /opt/ci-runner/scripts/update-rockpi.sh
```

The updater:

1. Requires a clean main checkout and fast-forwards from origin/main.
2. Runs the Python test suites and Rust tests.
3. Builds the release binary with CARGO_BUILD_JOBS=1, low CPU priority and low I/O priority.
4. Installs changed repository-owned systemd units and restarts the three CI services.
5. Checks that all services are active and that /healthz and /v1/provider-health respond.
6. On failure after fetching a new commit, restores the previous Git revision, router binary and service definitions.

A plain git pull is not the deployment operation: it does not rebuild the Rust binary or restart systemd. Use the updater command above.

## Verify the deployed revision

```bash
sudo -u sebille git -C /opt/ci-runner rev-parse --short HEAD
sudo systemctl --no-pager --full status \
  ci-router.service ci-router-provider-health.service \
  ci-router-blacksmith-account.service
curl --fail --silent http://127.0.0.1:8080/healthz
curl --fail --silent http://127.0.0.1:8080/v1/provider-health
```

## Rollback and recovery

The latest updater backup is under /srv/ci-router-data/backups/ci-runner-update-*; the one-time migration backup is under ci-runner-migration-*. The updater automatically attempts rollback on failure. Do not delete the old /home/sebille/projects/ci-control-plane or /home/sebille/projects/ci-router directories until the repository-managed services have been stable and verified.

## Service source paths

| Service | Repository-owned source |
|---|---|
| ci-router.service | /opt/ci-runner/router/target/release/ci-router |
| ci-router-provider-health.service | /opt/ci-runner/router/ops/provider_health_monitor.py |
| ci-router-blacksmith-account.service | /opt/ci-runner/router/ops/blacksmith_account_monitor.py |

The Cloudflare Tunnel service is not modified by these scripts.
