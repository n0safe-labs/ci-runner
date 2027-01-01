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

The ROCK Pi uses HTTPS authentication with a GitHub read token. The token is stored outside Git in the \`/home/sebille/.config/ci-runner/github-token\` file (mode \`0600\`). The remote URL contains no credential, and Git is configured to prompt through a small askpass helper.

The token must be able to read the private \`n0safe-labs/ci-runner\` repository (for a fine-grained PAT, grant **Contents: Read-only** on this repository). Do not use a token with unnecessary write or organization-wide permissions.

### 1. Store the token securely

Run this on the ROCK Pi. Paste the token only at the hidden prompt; it will not be echoed or placed in shell history:

\`\`\`bash
sudo -u sebille bash -lc '
  set -Eeuo pipefail
  install -d -m 0700 "$HOME/.config/ci-runner"
  read -rsp "GitHub read token: " token
  printf "\n"
  [[ -n "$token" ]] || { echo "Empty token" >&2; exit 1; }
  umask 077
  printf "%s\n" "$token" > "$HOME/.config/ci-runner/github-token"
  unset token
  chmod 0600 "$HOME/.config/ci-runner/github-token"
'
\`\`\`

### 2. Clone the private repository over HTTPS

\`\`\`bash
sudo install -d -o sebille -g sebille -m 0755 /opt/ci-runner

sudo -u sebille bash -lc '
  set -Eeuo pipefail
  TOKEN_FILE="$HOME/.config/ci-runner/github-token"
  [[ -s "$TOKEN_FILE" ]] || { echo "Missing $TOKEN_FILE" >&2; exit 1; }
  [[ -z "$(find /opt/ci-runner -mindepth 1 -maxdepth 1 -print -quit)" ]] || {
    echo "/opt/ci-runner is not empty; inspect it before proceeding" >&2
    exit 1
  }
  askpass="$(mktemp)"
  trap '\''rm -f "$askpass"'\'' EXIT
  cat > "$askpass" <<'\''ASKPASS_EOF'\''
#!/bin/sh
case "$1" in
  *Username*) printf "%s\n" "x-access-token" ;;
  *Password*) exec cat /home/sebille/.config/ci-runner/github-token ;;
  *) exit 1 ;;
esac
ASKPASS_EOF
  chmod 0700 "$askpass"
  GIT_ASKPASS="$askpass" GIT_TERMINAL_PROMPT=0 \
    git clone --branch main --single-branch \
    https://github.com/n0safe-labs/ci-runner.git /opt/ci-runner
'
\`\`\`

### 3. Migrate the live services

\`\`\`bash
sudo bash /opt/ci-runner/scripts/migrate-rockpi-to-git.sh
\`\`\`

The migration verifies the existing environment files and persistent data mount, runs Python and Rust tests, builds the release binary with one Cargo job, installs the repository-owned service units and checks the router endpoints. It retains all existing credentials and snapshots. It also installs \`/usr/local/libexec/ci-runner-git-askpass\` for future authenticated fetches. On service migration failure, it attempts to restore the previous unit files and drop-in.

**Token lifetime matters:** a fine-grained PAT can be used until its configured expiry/revocation. A GitHub App installation token is short-lived (typically one hour); storing that token will not provide unattended future updates after it expires. For fully unattended rotation, the next improvement is to have the updater mint installation tokens from the GitHub App ID, installation ID and private key.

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
