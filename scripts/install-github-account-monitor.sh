#!/usr/bin/env bash
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ ${EUID} -ne 0 ]]; then exec sudo -E bash "$0" "$@"; fi
command -v python3 >/dev/null
install -d -o root -g root -m 0700 /etc/ci-runner
install -d -o root -g root -m 0755 /usr/local/lib/ci-runner
install -d -o root -g root -m 0750 /srv/ci-router-data/health
if [[ ! -s /etc/ci-runner/github.env ]]; then
  echo "ERROR: /etc/ci-runner/github.env is missing. Create it with CI_RUNNER_GITHUB_TOKEN before installing." >&2
  exit 1
fi
chown root:root /etc/ci-runner/github.env
chmod 0600 /etc/ci-runner/github.env
install -o root -g root -m 0755 "$ROOT/ops/providers/github_account_monitor.py" /usr/local/lib/ci-runner/github_account_monitor.py
install -o root -g root -m 0644 "$ROOT/systemd/ci-runner-github-account.service" /etc/systemd/system/ci-runner-github-account.service
if [[ ! -f /etc/ci-runner/github-monitor.env ]]; then
  cat > /etc/ci-runner/github-monitor.env <<'ENV'
CI_RUNNER_GITHUB_ORG=n0safe-labs
CI_RUNNER_GITHUB_STATE_FILE=/srv/ci-router-data/health/github-account.json
CI_RUNNER_GITHUB_POLL_SECONDS=60
CI_RUNNER_GITHUB_TTL_SECONDS=180
ENV
fi
chown root:root /etc/ci-runner/github-monitor.env
chmod 0600 /etc/ci-runner/github-monitor.env
systemctl daemon-reload
systemctl enable --now ci-runner-github-account.service
sleep 2
systemctl is-active --quiet ci-runner-github-account.service
python3 - <<'PY'
import json
p='/srv/ci-router-data/health/github-account.json'
d=json.load(open(p, encoding='utf-8'))
print('provider:', d.get('provider'))
print('organization:', d.get('organization'))
print('account_status:', d.get('account_status'))
print('eligible:', d.get('eligible'))
print('reason:', d.get('reason'))
print('expires_at_unix:', d.get('expires_at_unix'))
PY
systemctl --no-pager --full status ci-runner-github-account.service | sed -n '1,18p'
echo "GitHub account monitor installed. Router was not restarted or modified."
