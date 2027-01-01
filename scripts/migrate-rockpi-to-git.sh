#!/usr/bin/env bash
set -Eeuo pipefail

# One-time transition from manually deployed source paths to /opt/ci-runner.
# Secrets under /etc and persistent state under /srv are deliberately retained.

if [[ $EUID -ne 0 ]]; then
  echo "Run with: sudo bash $0"
  exit 1
fi

DEPLOY_USER=sebille
DEPLOY_HOME="$(getent passwd "$DEPLOY_USER" | cut -d: -f6)"
REPO=/opt/ci-runner
TOKEN_FILE="$DEPLOY_HOME/.config/ci-runner/github-token"
ASKPASS=/usr/local/libexec/ci-runner-git-askpass
EXPECTED_REMOTE=https://github.com/n0safe-labs/ci-runner.git
SYSTEMD_DIR=/etc/systemd/system
fail() { echo "ERROR: $*" >&2; exit 1; }

[[ -n "$DEPLOY_HOME" && -d "$DEPLOY_HOME" ]] || fail "Could not resolve home directory for $DEPLOY_USER"
[[ -r "$TOKEN_FILE" ]] || fail "Missing/unreadable $TOKEN_FILE. Store your GitHub read token there first."
runuser -u "$DEPLOY_USER" -- test -r "$TOKEN_FILE" || fail "$DEPLOY_USER cannot read $TOKEN_FILE"
[[ -r /etc/ci-router/ci-router.env ]] || fail "Missing/unreadable /etc/ci-router/ci-router.env"
[[ -r /etc/ci-router/provider-health.env ]] || fail "Missing/unreadable /etc/ci-router/provider-health.env"
[[ -r /etc/ci-router/blacksmith-mcp.env ]] || fail "Missing/unreadable /etc/ci-router/blacksmith-mcp.env"
mountpoint -q /srv/ci-router-data || fail "/srv/ci-router-data is not mounted; refusing to place backups on the root filesystem"
command -v runuser >/dev/null || fail "runuser is required"
command -v git >/dev/null || fail "git is required"
command -v systemctl >/dev/null || fail "systemctl is required"

install -d -o root -g root -m 0755 /usr/local/libexec
cat > "$ASKPASS" <<'ASKPASS_EOF'
#!/bin/sh
set -eu
TOKEN_FILE=/home/sebille/.config/ci-runner/github-token
case "${1:-}" in
  *Username*) printf '%s\\n' 'x-access-token' ;;
  *Password*) exec cat "$TOKEN_FILE" ;;
  *) exit 1 ;;
esac
ASKPASS_EOF
chown root:root "$ASKPASS"
chmod 0755 "$ASKPASS"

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

if [[ -d "$REPO/.git" ]]; then
  remote="$(as_deploy_user git -C "$REPO" remote get-url origin)"
  [[ "$remote" == "$EXPECTED_REMOTE" ]] || fail "$REPO already exists but origin is $remote"
  clean="$(as_deploy_user git -C "$REPO" status --porcelain)"
  [[ -z "$clean" ]] || fail "$REPO has local modifications; back them up before migration"
  git_auth -C "$REPO" fetch origin main
  as_deploy_user git -C "$REPO" merge --ff-only origin/main
else
  if [[ -e "$REPO" ]] && [[ -n "$(find "$REPO" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]]; then
    fail "$REPO exists and is not an empty Git checkout; move it aside before migration"
  fi
  install -d -o "$DEPLOY_USER" -g "$DEPLOY_USER" -m 0755 "$REPO"
  git_auth clone --branch main --single-branch "$EXPECTED_REMOTE" "$REPO"
fi

echo "== Run repository tests and build the release binary =="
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

BACKUP_DIR="/srv/ci-router-data/backups/ci-runner-migration-$(date -u +%Y%m%dT%H%M%SZ)"
install -d -o root -g root -m 0700 "$BACKUP_DIR"

for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service; do
  if [[ -e "$SYSTEMD_DIR/$unit" ]]; then
    cp -a "$SYSTEMD_DIR/$unit" "$BACKUP_DIR/$unit"
  else
    touch "$BACKUP_DIR/$unit.absent"
  fi
done

DROPIN="$SYSTEMD_DIR/ci-router.service.d/control-plane.conf"
if [[ -e "$DROPIN" ]]; then
  cp -a "$DROPIN" "$BACKUP_DIR/control-plane.conf"
else
  touch "$BACKUP_DIR/control-plane.conf.absent"
fi

DEPLOY_STARTED=0
rollback() {
  local rc=$?
  if [[ $rc -ne 0 && $DEPLOY_STARTED -eq 1 ]]; then
    echo "Migration failed; restoring previous service definitions..." >&2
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
    echo "Previous service definitions restored. Backup: $BACKUP_DIR" >&2
  fi
  exit "$rc"
}
trap rollback EXIT

DEPLOY_STARTED=1
echo "== Install repository-owned systemd units =="
install -m 0644 "$REPO/systemd/ci-router.service" "$SYSTEMD_DIR/ci-router.service"
install -m 0644 "$REPO/systemd/ci-router-provider-health.service" "$SYSTEMD_DIR/ci-router-provider-health.service"
install -m 0644 "$REPO/systemd/ci-router-blacksmith-account.service" "$SYSTEMD_DIR/ci-router-blacksmith-account.service"

# This old drop-in redirects ExecStart/WorkingDirectory to the detached source tree.
rm -f "$DROPIN"
DEPLOY_STARTED=1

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
[[ $healthy -eq 1 ]] || fail "Router /healthz did not pass after migration"
curl --fail --silent http://127.0.0.1:8080/v1/provider-health >/dev/null || fail "Router provider-health endpoint failed"

DEPLOY_STARTED=0
trap - EXIT

echo
echo "Repository-managed deployment is active."
echo "Checkout: $REPO"
echo "Router: $REPO/router/target/release/ci-router"
echo "Backup: $BACKUP_DIR"
echo "Secrets in /etc/ci-router and state in /srv/ci-router-data were retained."
echo "Future updates: sudo bash $REPO/scripts/update-rockpi.sh"
