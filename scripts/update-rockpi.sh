#!/usr/bin/env bash
set -Eeuo pipefail

# Fast-forward main, mint a fresh GitHub App installation token for the fetch,
# test/build, install repository-owned units and restart services. Roll back on
# failure after deployment begins.

if [[ $EUID -ne 0 ]]; then
  exec sudo -E bash "$0" "$@"
fi

DEPLOY_USER=sebille
DEPLOY_HOME="$(getent passwd "$DEPLOY_USER" | cut -d: -f6)"
REPO=/opt/ci-runner
EXPECTED_REMOTE=https://github.com/n0safe-labs/ci-runner.git
SYSTEMD_DIR=/etc/systemd/system
DROPIN="$SYSTEMD_DIR/ci-router.service.d/control-plane.conf"
fail() { echo "ERROR: $*" >&2; exit 1; }

[[ -d "$REPO/.git" ]] || fail "$REPO is not a Git checkout; run the one-time migration first"
[[ -r /etc/ci-router/github-app.env ]] || fail "Missing /etc/ci-router/github-app.env"
[[ -r /etc/ci-router/github-app.private-key.pem ]] || fail "Missing /etc/ci-router/github-app.private-key.pem"
mountpoint -q /srv/ci-router-data || fail "/srv/ci-router-data is not mounted"
command -v runuser >/dev/null || fail "runuser is required"

source "$REPO/scripts/lib/rockpi-github-app-auth.sh"

remote="$(as_deploy_user git -C "$REPO" remote get-url origin)"
[[ "$remote" == "$EXPECTED_REMOTE" ]] || fail "Unexpected origin: $remote"
branch="$(as_deploy_user git -C "$REPO" branch --show-current)"
[[ "$branch" == main ]] || fail "Checkout is on $branch, not main; refusing automatic deployment"
clean="$(as_deploy_user git -C "$REPO" status --porcelain)"
[[ -z "$clean" ]] || fail "Working tree is not clean; back up local changes before updating"

OLD_SHA="$(as_deploy_user git -C "$REPO" rev-parse HEAD)"

# Use the currently checked-out helper for this fetch. After fast-forwarding,
# refresh the installed helpers from the new revision for the next update.
install_github_app_git_helpers "$REPO"
trap cleanup_github_app_git_token EXIT
prepare_github_app_git_token
git_auth -C "$REPO" fetch origin main
cleanup_github_app_git_token
trap - EXIT
as_deploy_user git -C "$REPO" merge --ff-only origin/main

NEW_SHA="$(as_deploy_user git -C "$REPO" rev-parse HEAD)"
if [[ "$NEW_SHA" == "$OLD_SHA" ]]; then
  echo "Already up to date ($NEW_SHA). No services restarted."
  exit 0
fi

install_github_app_git_helpers "$REPO"

BACKUP_DIR="/srv/ci-router-data/backups/ci-runner-update-$(date -u +%Y%m%dT%H%M%SZ)"
install -d -o root -g root -m 0700 "$BACKUP_DIR"
BINARY="$REPO/router/target/release/ci-router"
if [[ -x "$BINARY" ]]; then
  cp -a "$BINARY" "$BACKUP_DIR/ci-router.previous"
else
  touch "$BACKUP_DIR/ci-router.previous.absent"
fi

for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service ci-runner-github-account.service; do
  if [[ -e "$SYSTEMD_DIR/$unit" ]]; then
    cp -a "$SYSTEMD_DIR/$unit" "$BACKUP_DIR/$unit"
  else
    touch "$BACKUP_DIR/$unit.absent"
  fi
done
if [[ -e "$DROPIN" ]]; then
  cp -a "$DROPIN" "$BACKUP_DIR/control-plane.conf"
else
  touch "$BACKUP_DIR/control-plane.conf.absent"
fi

ROLLBACK_READY=1
rollback() {
  local rc=$?
  cleanup_github_app_git_token
  if [[ $rc -ne 0 && $ROLLBACK_READY -eq 1 ]]; then
    echo "Update failed; rolling back to $OLD_SHA..." >&2
    as_deploy_user git -C "$REPO" reset --hard "$OLD_SHA" || true
    if [[ -e "$BACKUP_DIR/ci-router.previous" ]]; then
      install -o "$DEPLOY_USER" -g "$DEPLOY_USER" -m 0755 "$BACKUP_DIR/ci-router.previous" "$BINARY" || true
    else
      rm -f "$BINARY"
    fi
    for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service ci-runner-github-account.service; do
      if [[ -e "$BACKUP_DIR/$unit" ]]; then
        cp -a "$BACKUP_DIR/$unit" "$SYSTEMD_DIR/$unit"
      else
        rm -f "$SYSTEMD_DIR/$unit"
      fi
    done
    if [[ -e "$BACKUP_DIR/control-plane.conf" ]]; then
      install -D -m 0644 "$BACKUP_DIR/control-plane.conf" "$DROPIN"
    else
      rm -f "$DROPIN"
    fi
    systemctl daemon-reload || true
    systemctl restart ci-router-blacksmith-account.service || true
    systemctl restart ci-router-provider-health.service || true
    if [[ -e "$SYSTEMD_DIR/ci-runner-github-account.service" && -r /etc/ci-router/github.env ]]; then
      systemctl restart ci-runner-github-account.service || true
    fi
    systemctl restart ci-router.service || true
    echo "Rollback attempted. Backup: $BACKUP_DIR" >&2
  fi
  exit "$rc"
}
trap rollback EXIT

# The inner script runs under bash -c and must not expand locally.
# shellcheck disable=SC2016
as_deploy_user bash -c '
  set -Eeuo pipefail
  source "$HOME/.cargo/env"
  cd "$1"
  python3 -m unittest discover -s ops/tests -v
  python3 -m py_compile ops/providers/*.py ops/*.py router/ops/*.py
  python3 router/ops/test_provider_health.py
  CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo test --locked --manifest-path router/Cargo.toml
  CARGO_BUILD_JOBS=1 nice -n 10 ionice -c 2 -n 7 cargo build --release --locked --manifest-path router/Cargo.toml
' bash "$REPO"

ROUTER_GROUP="$(id -gn "$DEPLOY_USER")"
if [[ -d /srv/ci-router-data/health ]]; then
  chown "root:$ROUTER_GROUP" /srv/ci-router-data/health
  chmod 0770 /srv/ci-router-data/health
fi

install -m 0644 "$REPO/systemd/ci-router.service" "$SYSTEMD_DIR/ci-router.service"
install -m 0644 "$REPO/systemd/ci-router-provider-health.service" "$SYSTEMD_DIR/ci-router-provider-health.service"
install -m 0644 "$REPO/systemd/ci-router-blacksmith-account.service" "$SYSTEMD_DIR/ci-router-blacksmith-account.service"
if [[ -r /etc/ci-router/github.env ]]; then
  install -m 0644 "$REPO/systemd/ci-runner-github-account.service" "$SYSTEMD_DIR/ci-runner-github-account.service"
  systemctl enable ci-runner-github-account.service
fi
rm -f "$DROPIN"

systemd-analyze verify \
  "$SYSTEMD_DIR/ci-router.service" \
  "$SYSTEMD_DIR/ci-router-provider-health.service" \
  "$SYSTEMD_DIR/ci-router-blacksmith-account.service"
if [[ -e "$SYSTEMD_DIR/ci-runner-github-account.service" ]]; then
  systemd-analyze verify "$SYSTEMD_DIR/ci-runner-github-account.service"
fi

systemctl daemon-reload
systemctl enable ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service
if [[ -r /etc/ci-router/github.env ]]; then
  systemctl enable ci-runner-github-account.service
fi
systemctl restart ci-router-provider-health.service
systemctl restart ci-router-blacksmith-account.service
if [[ -r /etc/ci-router/github.env ]]; then
  systemctl restart ci-runner-github-account.service
fi
systemctl restart ci-router.service

for unit in ci-router-provider-health.service ci-router-blacksmith-account.service ci-router.service; do
  systemctl is-active --quiet "$unit" || fail "$unit did not become active"
done
if [[ -r /etc/ci-router/github.env ]]; then
  systemctl is-active --quiet ci-runner-github-account.service || fail "ci-runner-github-account.service did not become active"
fi

healthy=0
for _ in $(seq 1 25); do
  if curl --fail --silent http://127.0.0.1:8080/healthz >/dev/null; then
    healthy=1
    break
  fi
  sleep 1
done
[[ $healthy -eq 1 ]] || fail "Router /healthz did not pass after update"
curl --fail --silent http://127.0.0.1:8080/v1/provider-health >/dev/null || fail "Router provider-health endpoint failed"
curl --fail --silent http://127.0.0.1:8080/v1/providers >/dev/null || fail "Router providers endpoint failed"

ROLLBACK_READY=0
trap - EXIT
cleanup_github_app_git_token
echo "Updated ROCK Pi from $OLD_SHA to $NEW_SHA"
echo "All three services are active and router health checks passed."
echo "Backup: $BACKUP_DIR"
