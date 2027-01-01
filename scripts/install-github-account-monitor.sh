#!/usr/bin/env bash
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOKEN_FILE="/etc/ci-router/github.env"
STATE_FILE="/srv/ci-router-data/health/github-account.json"

if [[ ${EUID} -ne 0 ]]; then exec sudo -E bash "$0" "$@"; fi
command -v python3 >/dev/null
command -v systemctl >/dev/null

ROUTER_USER="$(systemctl show -p User --value ci-router.service 2>/dev/null || true)"
ROUTER_USER="${ROUTER_USER:-sebille}"
ROUTER_GROUP="$(id -gn "$ROUTER_USER")"

install -d -o root -g root -m 0700 /etc/ci-router
install -d -o root -g root -m 0755 /usr/local/lib/ci-runner
# Group-writable so the router-user health monitor and root account monitors
# can all write their snapshots into the shared health dir.
install -d -o root -g "$ROUTER_GROUP" -m 0770 /srv/ci-router-data/health

if [[ ! -s "$TOKEN_FILE" ]]; then
  cat <<'INFO'
GitHub read-only account monitor setup

Create a fine-grained GitHub token or GitHub App installation token for n0safe-labs.
Required: organization Administration: read. The account must be an org admin or billing manager.
Do not grant write access. The monitor only performs GET requests.
INFO
  read -r -s -p "Paste the GitHub read-only token (input hidden): " TOKEN
  printf '\n'
  if [[ -z "$TOKEN" || "$TOKEN" == *$'\n'* || "$TOKEN" == *$'\r'* ]]; then
    unset TOKEN
    echo "ERROR: token is empty or contains a newline." >&2
    exit 1
  fi
  umask 077
  printf 'CI_RUNNER_GITHUB_TOKEN=%s\n' "$TOKEN" > "$TOKEN_FILE"
  unset TOKEN
fi
chown root:root "$TOKEN_FILE"
chmod 0600 "$TOKEN_FILE"

install -o root -g root -m 0755 "$ROOT/ops/providers/github_account_monitor.py" /usr/local/lib/ci-runner/github_account_monitor.py
install -o root -g root -m 0644 "$ROOT/systemd/ci-runner-github-account.service" /etc/systemd/system/ci-runner-github-account.service

if [[ ! -f /etc/ci-router/github-monitor.env ]]; then
  cat > /etc/ci-router/github-monitor.env <<ENV
CI_RUNNER_GITHUB_ORG=n0safe-labs
CI_RUNNER_GITHUB_STATE_FILE=/srv/ci-router-data/health/github-account.json
CI_RUNNER_GITHUB_STATE_GROUP=$ROUTER_GROUP
CI_RUNNER_GITHUB_POLL_SECONDS=60
CI_RUNNER_GITHUB_TTL_SECONDS=180
CI_RUNNER_GITHUB_TIMEOUT_SECONDS=15
ENV
fi
chown root:root /etc/ci-router/github-monitor.env
chmod 0600 /etc/ci-router/github-monitor.env
systemctl daemon-reload
systemctl enable --now ci-runner-github-account.service
sleep 2
systemctl is-active --quiet ci-runner-github-account.service

python3 - "$STATE_FILE" <<'PY'
import json, sys, time
p = sys.argv[1]
d = json.load(open(p, encoding="utf-8"))
print("provider:", d.get("provider"))
print("organization:", d.get("organization"))
print("account_status:", d.get("account_status"))
print("eligible:", d.get("eligible"))
print("reason:", d.get("reason"))
print("expires_at_unix:", d.get("expires_at_unix"))
if d.get("account_status") == "unknown" or d.get("expires_at_unix", 0) <= int(time.time()):
    raise SystemExit("ERROR: GitHub account check is unknown or stale; it will not be eligible for routing.")
PY

systemctl --no-pager --full status ci-runner-github-account.service | sed -n '1,18p'
echo "GitHub account monitor installed. Router was not restarted or modified."
