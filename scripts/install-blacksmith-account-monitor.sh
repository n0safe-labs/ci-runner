#!/usr/bin/env bash
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOKEN_FILE="/etc/ci-runner/blacksmith.env"
STATE_FILE="/srv/ci-router-data/health/blacksmith-account.json"

if [[ ${EUID} -ne 0 ]]; then exec sudo -E bash "$0" "$@"; fi
command -v python3 >/dev/null
command -v systemctl >/dev/null

# Avoid two independent writers racing on the same state file during migration.
if systemctl is-active --quiet ci-router-blacksmith-account.service || systemctl is-enabled --quiet ci-router-blacksmith-account.service; then
  echo "ERROR: legacy ci-router-blacksmith-account.service is active or enabled." >&2
  echo "Stop and disable that service deliberately before installing this repository-managed replacement." >&2
  exit 1
fi

ROUTER_USER="$(systemctl show -p User --value ci-router.service 2>/dev/null || true)"
ROUTER_GROUP="$(systemctl show -p Group --value ci-router.service 2>/dev/null || true)"
ROUTER_USER="${ROUTER_USER:-root}"
getent passwd "$ROUTER_USER" >/dev/null || { echo "Unknown router user: $ROUTER_USER" >&2; exit 1; }
if [[ -z "$ROUTER_GROUP" ]]; then ROUTER_GROUP="$(id -gn "$ROUTER_USER")"; fi
getent group "$ROUTER_GROUP" >/dev/null || { echo "Unknown router group: $ROUTER_GROUP" >&2; exit 1; }

install -d -o root -g root -m 0700 /etc/ci-runner
install -d -o root -g root -m 0755 /usr/local/lib/ci-runner
install -d -o root -g "$ROUTER_GROUP" -m 0750 /srv/ci-router-data/health

if [[ ! -s "$TOKEN_FILE" ]]; then
  cat <<'INFO'
Blacksmith read-only MCP account monitor setup

Create a dedicated Blacksmith MCP key scoped to n0safe-labs.
It must have READ-ONLY permissions and an expiry. Do not create a read/write key.
INFO
  read -r -s -p "Paste the Blacksmith read-only MCP key (input hidden): " TOKEN
  printf '\n'
  if [[ -z "$TOKEN" || "$TOKEN" == *$'\n'* || "$TOKEN" == *$'\r'* ]]; then
    unset TOKEN
    echo "ERROR: token is empty or contains a newline." >&2
    exit 1
  fi
  umask 077
  printf 'CI_ROUTER_BLACKSMITH_MCP_TOKEN=%s\n' "$TOKEN" > "$TOKEN_FILE"
  unset TOKEN
fi
chown root:root "$TOKEN_FILE"
chmod 0600 "$TOKEN_FILE"

install -o root -g root -m 0755 "$ROOT/ops/providers/blacksmith_account_monitor.py" /usr/local/lib/ci-runner/blacksmith_account_monitor.py
sed "s/__ROUTER_GROUP__/${ROUTER_GROUP}/g" "$ROOT/systemd/ci-runner-blacksmith-account.service" > /etc/systemd/system/ci-runner-blacksmith-account.service
chown root:root /etc/systemd/system/ci-runner-blacksmith-account.service
chmod 0644 /etc/systemd/system/ci-runner-blacksmith-account.service

systemctl daemon-reload
systemctl enable --now ci-runner-blacksmith-account.service
sleep 2
systemctl is-active --quiet ci-runner-blacksmith-account.service

python3 - "$STATE_FILE" <<'PY'
import json, sys, time
p = sys.argv[1]
d = json.load(open(p, encoding="utf-8"))
for key in ("provider", "organization", "account_status", "eligible", "blocked", "reason", "expires_at_unix"):
    print(f"{key}: {d.get(key)}")
if d.get("provider") != "blacksmith" or d.get("organization") != "n0safe-labs":
    raise SystemExit("ERROR: invalid Blacksmith account snapshot identity.")
if d.get("account_status") == "unknown" or d.get("expires_at_unix", 0) <= int(time.time()):
    raise SystemExit("ERROR: Blacksmith account check is unknown or stale; it will not be eligible for routing.")
PY

systemctl --no-pager --full status ci-runner-blacksmith-account.service | sed -n '1,18p'
echo "Blacksmith account monitor installed. Router was not restarted or modified."
