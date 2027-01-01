#!/usr/bin/env bash
set -Eeuo pipefail

# Read-only CI control plane diagnostic. Prints no secrets and never mutates
# state. Intended to be run as root on the ROCK Pi:
#   sudo bash /opt/ci-runner/router/ops/diagnose-rockpi.sh

if [[ $EUID -ne 0 ]]; then
  echo "Run with: sudo bash $0" >&2
  exit 1
fi
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }

REPO="${CI_RUNNER_REPO:-/opt/ci-runner}"
ROUTER_URL="${CI_ROUTER_URL:-http://127.0.0.1:8080}"
HEALTH_DIR=/srv/ci-router-data/health
LEASE_DB=/srv/ci-router-data/leases.sqlite3

echo "== Services =="
for unit in ci-router.service ci-router-provider-health.service \
  ci-router-blacksmith-account.service ci-runner-github-account.service cloudflared.service; do
  state="$(systemctl is-active "$unit" 2>/dev/null || true)"
  enabled="$(systemctl is-enabled "$unit" 2>/dev/null || true)"
  printf '%-42s active=%-10s enabled=%s\n' "$unit" "${state:-unknown}" "${enabled:-unknown}"
done

echo
echo "== Router version =="
if [[ -d "$REPO/.git" ]]; then
  printf 'git_commit=%s\n' "$(git -C "$REPO" rev-parse HEAD 2>/dev/null || echo unknown)"
  printf 'git_branch=%s\n' "$(git -C "$REPO" branch --show-current 2>/dev/null || echo unknown)"
fi
curl --fail --silent --max-time 5 "$ROUTER_URL/healthz" 2>/dev/null || echo "healthz=unavailable"
echo
curl --fail --silent --max-time 5 "$ROUTER_URL/v1/providers" 2>/dev/null || echo "providers=unavailable"

echo
echo "== Snapshot freshness (seconds ago; negative means clock skew) =="
python3 - "$HEALTH_DIR" <<'PY'
import json, os, sys, time
health_dir = sys.argv[1]
now = int(time.time())
for name in ("providers.json", "blacksmith-account.json", "github-account.json"):
    path = os.path.join(health_dir, name)
    if not os.path.exists(path):
        print(f"{name}: missing")
        continue
    try:
        doc = json.load(open(path, encoding="utf-8"))
    except Exception as exc:
        print(f"{name}: invalid json ({type(exc).__name__})")
        continue
    observed = doc.get("observed_at_unix") or doc.get("generated_at")
    expires = doc.get("expires_at_unix")
    age = now - int(observed) if isinstance(observed, int) else "unknown"
    remaining = int(expires) - now if isinstance(expires, int) else "unknown"
    print(f"{name}: age_seconds={age} expires_in_seconds={remaining}")
PY

echo
echo "== Reservations =="
curl --fail --silent --max-time 5 "$ROUTER_URL/v1/reservations" 2>/dev/null || echo "reservations=unavailable"
echo
if [[ -r "$LEASE_DB" ]]; then
  python3 - "$LEASE_DB" <<'PY'
import sqlite3, sys, time
now = int(time.time())
db = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True, timeout=5)
rows = db.execute(
    "SELECT provider, state, COUNT(*), COALESCE(SUM(required_jobs), 0) FROM leases GROUP BY provider, state"
).fetchall()
for provider, state, count, jobs in rows:
    print(f"{provider} state={state} leases={count} required_jobs={jobs}")
recent = db.execute(
    "SELECT workflow_run_key, provider, required_jobs, state, expires_at FROM leases ORDER BY created_at DESC LIMIT 10"
).fetchall()
for key, provider, jobs, state, expires in recent:
    print(f"recent workflow={key} provider={provider} jobs={jobs} state={state} expires_in={int(expires) - now}s")
PY
else
  echo "lease_db=missing-or-unreadable"
fi

echo
echo "== Recent selections =="
journalctl -u ci-router.service --no-pager -n 20 2>/dev/null | grep -E "routing decision|reservation release|Shutdown|started" || true

echo
echo "== Metrics =="
curl --fail --silent --max-time 5 "$ROUTER_URL/v1/metrics" 2>/dev/null || echo "metrics=unavailable"

echo
echo "== Storage and memory =="
df -h / /srv/ci-router-data 2>/dev/null | sed 's/  */ /g'
free -m | head -2

echo
echo "== Cloudflare connectivity =="
if command -v cloudflared >/dev/null 2>&1; then
  systemctl is-active --quiet cloudflared && echo "cloudflared=active" || echo "cloudflared=inactive"
fi
if curl --silent --max-time 8 --output /dev/null --write-out 'public_router_http=%{http_code}\n' \
  https://ci-router.sebille.dev/healthz 2>/dev/null; then
  :
else
  echo "public_router_http=unreachable"
fi
echo "(Public /healthz is expected to be protected by Cloudflare Access and may return 302/403.)"
