#!/usr/bin/env bash
set -Eeuo pipefail

# One-time root bootstrap for the ROCK Pi GitHub App checkout.
#
# Run once with sudo on the ROCK Pi:
#   sudo bash /tmp/bootstrap-rockpi-github-app.sh
#
# It:
#   1. Installs the App PEM and App config under /etc/ci-router (root, 0600).
#   2. Installs the token-minting and Git askpass helpers.
#   3. Clones n0safe-labs/ci-runner main into /opt/ci-runner as the deploy user
#      using a short-lived installation token (never persisted).
#   4. Runs scripts/migrate-rockpi-to-git.sh to switch the live services to
#      /opt/ci-runner and verify them.
#
# Idempotent: re-running refreshes the helpers and fast-forwards the checkout.

if [[ $EUID -ne 0 ]]; then
  echo "Run with: sudo bash $0" >&2
  exit 1
fi

DEPLOY_USER=sebille
DEPLOY_HOME="$(getent passwd "$DEPLOY_USER" | cut -d: -f6)"
REPO=/opt/ci-runner
EXPECTED_REMOTE=https://github.com/n0safe-labs/ci-runner.git
TOKEN_HELPER=/usr/local/libexec/ci-runner-github-token
ASKPASS=/usr/local/libexec/ci-runner-git-askpass
ETC=/etc/ci-router
KEY_DEST="$ETC/github-app.private-key.pem"
APP_ENV="$ETC/github-app.env"
APP_ID=6494691
CLIENT_ID=Iv23liOTxD45emGebP5T
INSTALLATION_ID=200154330

fail() { echo "ERROR: $*" >&2; exit 1; }

[[ -n "$DEPLOY_HOME" && -d "$DEPLOY_HOME" ]] || fail "Could not resolve home directory for $DEPLOY_USER"
command -v openssl >/dev/null || fail "openssl is required"
command -v curl >/dev/null || fail "curl is required"
command -v python3 >/dev/null || fail "python3 is required"
command -v runuser >/dev/null || fail "runuser is required"
command -v git >/dev/null || fail "git is required"
mountpoint -q /srv/ci-router-data || fail "/srv/ci-router-data is not mounted"
[[ -r "$ETC/ci-router.env" ]] || fail "Missing $ETC/ci-router.env (router configuration must exist first)"

install -d -o root -g root -m 0700 "$ETC"
install -d -o root -g root -m 0755 /usr/local/libexec

# --- 1. Locate the private key ------------------------------------------------
KEY_SRC=""
for candidate in \
  "/tmp/ci-runner-github-app.pem" \
  "$DEPLOY_HOME/.config/ci-runner/github-app.private-key.pem" \
  "$KEY_DEST"; do
  if [[ -r "$candidate" ]]; then KEY_SRC="$candidate"; break; fi
done
[[ -n "$KEY_SRC" ]] || fail "No GitHub App private key found. Copy the PEM to /tmp/ci-runner-github-app.pem or $KEY_DEST first."

openssl pkey -in "$KEY_SRC" -noout >/dev/null 2>&1 || fail "Private key at $KEY_SRC is not a valid PEM private key"

if [[ "$(readlink -f "$KEY_SRC")" != "$(readlink -f "$KEY_DEST")" ]]; then
  install -o root -g root -m 0600 "$KEY_SRC" "$KEY_DEST"
  rm -f "$KEY_SRC"
fi
chown root:root "$KEY_DEST"
chmod 0600 "$KEY_DEST"

# --- 2. App configuration ----------------------------------------------------
umask 077
cat > "$APP_ENV" <<ENV
CI_RUNNER_GITHUB_APP_ID=$APP_ID
CI_RUNNER_GITHUB_APP_CLIENT_ID=$CLIENT_ID
CI_RUNNER_GITHUB_INSTALLATION_ID=$INSTALLATION_ID
ENV
chown root:root "$APP_ENV"
chmod 0600 "$APP_ENV"
umask 022

# --- 3. Install the token + askpass helpers ----------------------------------
# Helpers are installed from the checkout when available; otherwise use the
# copies next to this bootstrap script so the first clone can bootstrap itself.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
helper_src=""
askpass_src=""
for base in "$SCRIPT_DIR" "$REPO/scripts" "$DEPLOY_HOME/projects/ci-runner/scripts"; do
  if [[ -r "$base/github-app-installation-token.sh" && -r "$base/ci-runner-git-askpass.sh" ]]; then
    helper_src="$base/github-app-installation-token.sh"
    askpass_src="$base/ci-runner-git-askpass.sh"
    break
  fi
done
[[ -n "$helper_src" && -n "$askpass_src" ]] || fail "Token helper scripts not found. Copy github-app-installation-token.sh and ci-runner-git-askpass.sh from scripts/ next to $0, then re-run."

install -o root -g root -m 0755 "$helper_src" "$TOKEN_HELPER"
install -o root -g root -m 0755 "$askpass_src" "$ASKPASS"

# --- 4. Clone or fast-forward /opt/ci-runner ---------------------------------
install -d -o root -g "$(id -gn "$DEPLOY_USER")" -m 0750 /run/ci-runner
trap 'rm -f /run/ci-runner/github-token' EXIT

mint_token() {
  rm -f /run/ci-runner/github-token
  if ! (umask 077; "$TOKEN_HELPER" > /run/ci-runner/github-token 2>/dev/null); then
    rm -f /run/ci-runner/github-token
    fail "Could not mint a GitHub App installation token"
  fi
  chown "root:$(id -gn "$DEPLOY_USER")" /run/ci-runner/github-token
  chmod 0440 /run/ci-runner/github-token
}

git_as_deploy() {
  runuser -u "$DEPLOY_USER" -- env \
    HOME="$DEPLOY_HOME" USER="$DEPLOY_USER" LOGNAME="$DEPLOY_USER" \
    GIT_ASKPASS="$ASKPASS" GIT_TERMINAL_PROMPT=0 \
    git -c credential.helper= "$@"
}

if [[ -d "$REPO/.git" ]]; then
  remote="$(runuser -u "$DEPLOY_USER" -- git -C "$REPO" remote get-url origin)"
  [[ "$remote" == "$EXPECTED_REMOTE" ]] || fail "$REPO already exists but origin is $remote"
  clean="$(runuser -u "$DEPLOY_USER" -- git -C "$REPO" status --porcelain)"
  [[ -z "$clean" ]] || fail "$REPO has local modifications; back them up before bootstrap"
  mint_token
  git_as_deploy -C "$REPO" fetch origin main
  rm -f /run/ci-runner/github-token
  runuser -u "$DEPLOY_USER" -- git -C "$REPO" merge --ff-only origin/main
else
  if [[ -e "$REPO" ]] && [[ -n "$(find "$REPO" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]]; then
    fail "$REPO exists and is not an empty checkout; inspect it before proceeding"
  fi
  install -d -o "$DEPLOY_USER" -g "$DEPLOY_USER" -m 0755 "$REPO"
  mint_token
  git_as_deploy clone --branch main --single-branch "$EXPECTED_REMOTE" "$REPO"
  rm -f /run/ci-runner/github-token
fi
trap - EXIT

# Refresh helpers from the checked-out revision.
install -o root -g root -m 0755 "$REPO/scripts/github-app-installation-token.sh" "$TOKEN_HELPER"
install -o root -g root -m 0755 "$REPO/scripts/ci-runner-git-askpass.sh" "$ASKPASS"

echo "GitHub App bootstrap complete; checkout at $REPO ($(git -C "$REPO" rev-parse --short HEAD))."
echo

# --- 5. Migrate the live services to the repository-owned checkout -----------
exec bash "$REPO/scripts/migrate-rockpi-to-git.sh"
