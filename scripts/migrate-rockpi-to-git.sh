#!/usr/bin/env bash
set -Eeuo pipefail

# One-time transition from the manually deployed source paths to /opt/ci-runner.
# App credentials stay under /etc; short-lived Git tokens exist only in /run.

if [[ $EUID -ne 0 ]]; then
  echo "Run with: sudo bash $0"
  exit 1
fi

DEPLOY_USER=sebille
DEPLOY_HOME="$(getent passwd "$DEPLOY_USER" | cut -d: -f6)"
REPO=/opt/ci-runner
EXPECTED_REMOTE=https://github.com/n0safe-labs/ci-runner.git
SYSTEMD_DIR=/etc/systemd/system
BOOTSTRAP_TOKEN_HELPER=/usr/local/libexec/ci-runner-github-token
BOOTSTRAP_ASKPASS=/usr/local/libexec/ci-runner-git-askpass
fail() { echo "ERROR: $*" >&2; exit 1; }

[[ -n "$DEPLOY_HOME" && -d "$DEPLOY_HOME" ]] || fail "Could not resolve home directory for $DEPLOY_USER"
[[ -r /etc/ci-router/github-app.env ]] || fail "Missing /etc/ci-router/github-app.env"
[[ -r /etc/ci-router/github-app.private-key.pem ]] || fail "Missing /etc/ci-router/github-app.private-key.pem"
[[ -r /etc/ci-router/ci-router.env ]] || fail "Missing /etc/ci-router/ci-router.env"
[[ -r /etc/ci-router/provider-health.env ]] || fail "Missing /etc/ci-router/provider-health.env"
[[ -r /etc/ci-router/blacksmith-mcp.env ]] || fail "Missing /etc/ci-router/blacksmith-mcp.env"
[[ -x "$BOOTSTRAP_TOKEN_HELPER" && -x "$BOOTSTRAP_ASKPASS" ]] || fail "GitHub App bootstrap helpers are missing; follow docs/DEPLOY_ROCK_PI_FROM_GIT.md first"
mountpoint -q /srv/ci-router-data || fail "/srv/ci-router-data is not mounted; refusing to place backups on the root filesystem"
command -v runuser >/dev/null || fail "runuser is required"
command -v git >/dev/null || fail "git is required"
command -v systemctl >/dev/null || fail "systemctl is required"

# Ensure an interrupted first clone never leaves its short-lived token behind.
trap 'rm -f /run/ci-runner/github-token' EXIT

# Establish the authenticated checkout before changing any live service.
if [[ -d "$REPO/.git" ]]; then
  remote="$(runuser -u "$DEPLOY_USER" -- git -C "$REPO" remote get-url origin)"
  [[ "$remote" == "$EXPECTED_REMOTE" ]] || fail "$REPO already exists but origin is $remote"
  clean="$(runuser -u "$DEPLOY_USER" -- git -C "$REPO" status --porcelain)"
  [[ -z "$clean" ]] || fail "$REPO has local modifications; back them up before migration"
  # Source the checked-out helper library only after confirming the checkout.
  source "$REPO/scripts/lib/rockpi-github-app-auth.sh"
  trap cleanup_github_app_git_token EXIT
  prepare_github_app_git_token
  git_auth -C "$REPO" fetch origin main
  as_deploy_user git -C "$REPO" merge --ff-only origin/main
  cleanup_github_app_git_token
  trap - EXIT
else
  if [[ -e "$REPO" ]] && [[ -n "$(find "$REPO" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]]; then
    fail "$REPO exists and is not an empty checkout; inspect it before proceeding"
  fi
  install -d -o "$DEPLOY_USER" -g "$DEPLOY_USER" -m 0755 "$REPO"
  # Bootstrap helpers were installed from the one-time setup instructions.
  install -d -o root -g "$(id -gn "$DEPLOY_USER")" -m 0750 /run/ci-runner
  if ! (umask 077; "$BOOTSTRAP_TOKEN_HELPER" > /run/ci-runner/github-token); then
    rm -f /run/ci-runner/github-token
    fail "Could not mint a GitHub App installation token"
  fi
  chown "root:$(id -gn "$DEPLOY_USER")" /run/ci-runner/github-token
  chmod 0440 /run/ci-runner/github-token
  if ! runuser -u "$DEPLOY_USER" -- env \
      HOME="$DEPLOY_HOME" GIT_ASKPASS="$BOOTSTRAP_ASKPASS" \
      GIT_TERMINAL_PROMPT=0 \
      git -c credential.helper= clone --branch main --single-branch "$EXPECTED_REMOTE" "$REPO"; then
    rm -f /run/ci-runner/github-token
    fail "GitHub App-authenticated clone failed"
  fi
  rm -f /run/ci-runner/github-token
  source "$REPO/scripts/lib/rockpi-github-app-auth.sh"
fi

# Refresh the root-owned helpers from the repository so subsequent pulls use
# the exact versioned implementation.
install_github_app_git_helpers "$REPO"

echo "== Run repository tests and build the release binary =="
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

BACKUP_DIR="/srv/ci-router-data/backups/ci-runner-migration-$(date -u +%Y%m%dT%H%M%SZ)"
install -d -o root -g root -m 0700 "$BACKUP_DIR"

for unit in ci-router.service ci-router-provider-health.service ci-router-blacksmith-account.service ci-runner-github-account.service; do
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
  cleanup_github_app_git_token
  if [[ $rc -ne 0 && $DEPLOY_STARTED -eq 1 ]]; then
    echo "Migration failed; restoring previous service definitions..." >&2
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
    echo "Previous service definitions restored. Backup: $BACKUP_DIR" >&2
  fi
  exit "$rc"
}
trap rollback EXIT

DEPLOY_STARTED=1
ROUTER_GROUP="$(id -gn "$DEPLOY_USER")"
# Provider-health runs as the router user and writes providers.json into the
# shared health dir; keep it group-writable for root and router users.
if [[ -d /srv/ci-router-data/health ]]; then
  chown "root:$ROUTER_GROUP" /srv/ci-router-data/health
  chmod 0770 /srv/ci-router-data/health
fi

echo "== Install repository-owned systemd units =="
install -m 0644 "$REPO/systemd/ci-router.service" "$SYSTEMD_DIR/ci-router.service"
install -m 0644 "$REPO/systemd/ci-router-provider-health.service" "$SYSTEMD_DIR/ci-router-provider-health.service"
install -m 0644 "$REPO/systemd/ci-router-blacksmith-account.service" "$SYSTEMD_DIR/ci-router-blacksmith-account.service"

# This old drop-in redirects ExecStart/WorkingDirectory to the detached source tree.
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
[[ $healthy -eq 1 ]] || fail "Router /healthz did not pass after migration"
curl --fail --silent http://127.0.0.1:8080/v1/provider-health >/dev/null || fail "Router provider-health endpoint failed"
curl --fail --silent http://127.0.0.1:8080/v1/providers >/dev/null || fail "Router providers endpoint failed"

DEPLOY_STARTED=0
trap - EXIT
cleanup_github_app_git_token

echo
echo "Repository-managed deployment is active."
echo "Checkout: $REPO"
echo "Router: $REPO/router/target/release/ci-router"
echo "Backup: $BACKUP_DIR"
echo "GitHub App private key remains under /etc/ci-router; runtime state remains under /srv/ci-router-data."
echo "Future updates: sudo bash $REPO/scripts/update-rockpi.sh"
