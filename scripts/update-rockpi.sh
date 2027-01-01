#!/usr/bin/env bash
set -Eeuo pipefail

# Fast-forward main, test/build, install repository-owned units and restart.
# On failure, restore the previous commit, binary and unit definitions.

if [[ $EUID -ne 0 ]]; then
  exec sudo -E bash "$0" "$@"
fi

DEPLOY_USER=sebille
DEPLOY_HOME="$(getent passwd "$DEPLOY_USER" | cut -d: -f6)"
REPO=/opt/ci-runner
TOKEN_FILE="$DEPLOY_HOME/.config/ci-runner/github-token"
ASKPASS=/usr/local/libexec/ci-runner-git-askpass
EXPECTED_REMOTE=https://github.com/n0safe-labs/ci-runner.git
SYSTEMD_DIR=/etc/systemd/system
DROPIN="$SYSTEMD_DIR/ci-router.service.d/control-plane.conf"

fail() { echo "ERROR: $*" >&2; exit 1; }

[[ -d "$REPO/.git" ]] || fail "$REPO is not a Git checkout; run the one-time migration first"
[[ -r "$TOKEN_FILE" ]] || fail "Missing/unreadable $TOKEN_FILE"
runuser -u "$DEPLOY_USER" -- test -r "$TOKEN_FILE" || fail "$DEPLOY_USER cannot read $TOKEN_FILE"
[[ -x "$ASKPASS" ]] || fail "Missing GitHub askpass helper; run the one-time migration first"
mountpoint -q /srv/ci-router-data || fail "/srv/ci-router-data is not mounted"
command -v runuser >/dev/null || fail "runuser is required"

as_deploy_user() {
  runuser -u "$DEPLOY_USER" -- env \
    HOME="$DEPLOY_HOME" \
    USER="$DEPLOY_USER" \
    LOGNAME="$DEPLOY_USER" \
    PATH="$DEPLOY_HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    GIT_ASKPASS="$ASKPASS" \
    GIT_TERMINAL_PROMPT=0 \
    "$@"
}
git_auth() {
  as_deploy_user git -c credential.helper= "$@"
}

remote="$(as_deploy_user git -C "$REPO" remote get-url origin)"
[[ "$remote" == "$EXPECTED_REMOTE" ]] || fail "Unexpected origin: $remote"
branch="$(as_deploy_user git -C "$REPO" branch --show-current)"
[[ "$branch" == main ]] || fail "Checkout is on $branch, not main; refusing automatic deployment"
clean="$(as_deploy_user git -C "$REPO" status --porcelain)"
[[ -z "$clean" ]] || fail "Working tree is not clean; back up local changes before updating"

OLD_SHA="$(as_deploy_user git -C "$REPO" rev-parse HEAD)"
git_auth -C "$REPO" fetch origin main
as_deploy_user git -C "$REPO" merge --ff-only origin/main
NEW_SHA="$(as_deploy_user git -C "$REPO" rev-parse HEAD)"

if [[ "$NEW_SHA" == "$OLD_SHA" ]]; then
  echo "Already up to date ($NEW_SHA). No services restarted."
  exit 0
fi

BACKUP_DIR="/srv/ci-router-data/backups/ci-runner-update-$(date -u +%Y%m%dT%H%M%SZ)"
install -d -o root -g root -m 0700 "$BACKUP_DIR"
BINARY="$REPO/router/target/release/ci-router"
[[ -x "$BINARY" ]] || fail "Current router binary is missing: $BINARY"
cp -a "$BINARY" "$BACKUP_DIR/ci-router.previous"

for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service; do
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
  if [[ $rc -ne 0 && $ROLLBACK_READY -eq 1 ]]; then
    echo "Update failed; rolling back to $OLD_SHA..." >&2
    as_deploy_user git -C "$REPO" reset --hard "$OLD_SHA" || true
    cp -a "$BACKUP_DIR/ci-router.previous" "$BINARY" || true
    for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service; do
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
    systemctl restart ci-router.service || true
    echo "Rollback attempted. Backup: $BACKUP_DIR" >&2
  fi
  exit "$rc"
}
trap rollback EXIT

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

install -m 0644 "$REPO/systemd/ci-router.service" "$SYSTEMD_DIR/ci-router.service"
install -m 0644 "$REPO/systemd/ci-router-provider-health.service" "$SYSTEMD_DIR/ci-router-provider-health.service"
install -m 0644 "$REPO/systemd/ci-router-blacksmith-account.service" "$SYSTEMD_DIR/ci-router-blacksmith-account.service"
rm -f "$DROPIN"

systemd-analyze verify \
  "$SYSTEMD_DIR/ci-router.service" \
  "$SYSTEMD_DIR/ci-router-provider-health.service" \
  "$SYSTEMD_DIR/ci-router-blacksmith-account.service"

systemctl daemon-reload
systemctl enable ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service
systemctl restart ci-router-provider-health.service
systemctl restart ci-router-blacksmith-account.service
systemctl restart ci-router.service

for unit in ci-router-provider-health.service ci-router-blacksmith-account.service ci-router.service; do
  systemctl is-active --quiet "$unit" || fail "$unit did not become active"
done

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

ROLLBACK_READY=0
trap - EXIT
echo "Updated ROCK Pi from $OLD_SHA to $NEW_SHA"
echo "All three services are active and router health checks passed."
echo "Backup: $BACKUP_DIR"
