#!/usr/bin/env bash
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="${CI_RUNNER_LIVE_PROJECT:-/home/sebille/projects/ci-control-plane}"
[[ -f "$SRC/src/main.rs" ]] || { echo "Missing live Rust source: $SRC/src/main.rs" >&2; exit 1; }
mkdir -p "$ROOT/router/src" "$ROOT/router/ops" "$ROOT/router/systemd"
install -m 0644 "$SRC/src/main.rs" "$ROOT/router/src/main.rs"
install -m 0644 "$SRC/Cargo.toml" "$ROOT/router/Cargo.toml"
[[ ! -f "$SRC/Cargo.lock" ]] || install -m 0644 "$SRC/Cargo.lock" "$ROOT/router/Cargo.lock"
[[ ! -f "$SRC/ops/provider_health_monitor.py" ]] || install -m 0644 "$SRC/ops/provider_health_monitor.py" "$ROOT/router/ops/provider_health_monitor.py"
[[ ! -f "$SRC/ops/test_provider_health.py" ]] || install -m 0644 "$SRC/ops/test_provider_health.py" "$ROOT/router/ops/test_provider_health.py"
[[ ! -f "$SRC/systemd/ci-router-control-plane.conf" ]] || install -m 0644 "$SRC/systemd/ci-router-control-plane.conf" "$ROOT/router/systemd/ci-router-control-plane.conf"
if [[ -f /usr/local/lib/ci-router/blacksmith_account_monitor.py ]]; then
  install -m 0644 /usr/local/lib/ci-router/blacksmith_account_monitor.py "$ROOT/router/ops/blacksmith_account_monitor.py"
fi
if systemctl cat ci-router.service >/dev/null 2>&1; then
  systemctl cat ci-router.service > "$ROOT/router/systemd/ci-router.service-and-dropins.txt"
fi
if systemctl cat ci-router-provider-health.service >/dev/null 2>&1; then
  systemctl cat ci-router-provider-health.service > "$ROOT/router/systemd/ci-router-provider-health.service"
fi
if systemctl cat ci-router-blacksmith-account.service >/dev/null 2>&1; then
  systemctl cat ci-router-blacksmith-account.service > "$ROOT/router/systemd/ci-router-blacksmith-account.service"
fi
echo "Live router source imported into $ROOT/router. Review with git diff; no environment files or secrets were copied."
