#!/usr/bin/env bash
# Shared root-run helpers for GitHub App-authenticated Git operations on ROCK Pi.
# Source this file from the migration/update scripts; do not execute it directly.

CI_RUNNER_GIT_TOKEN_HELPER=/usr/local/libexec/ci-runner-github-token
CI_RUNNER_GIT_ASKPASS=/usr/local/libexec/ci-runner-git-askpass
CI_RUNNER_GIT_RUNTIME_DIR=/run/ci-runner
CI_RUNNER_GIT_TOKEN_FILE="$CI_RUNNER_GIT_RUNTIME_DIR/github-token"

install_github_app_git_helpers() {
  local repo="$1"
  install -d -o root -g root -m 0755 /usr/local/libexec
  install -o root -g root -m 0755 \
    "$repo/scripts/github-app-installation-token.sh" \
    "$CI_RUNNER_GIT_TOKEN_HELPER"
  install -o root -g root -m 0755 \
    "$repo/scripts/ci-runner-git-askpass.sh" \
    "$CI_RUNNER_GIT_ASKPASS"
}

prepare_github_app_git_token() {
  local deploy_group
  deploy_group="$(id -gn "$DEPLOY_USER")"
  install -d -o root -g "$deploy_group" -m 0750 "$CI_RUNNER_GIT_RUNTIME_DIR"
  rm -f "$CI_RUNNER_GIT_TOKEN_FILE"
  if ! (umask 077; "$CI_RUNNER_GIT_TOKEN_HELPER" > "$CI_RUNNER_GIT_TOKEN_FILE"); then
    rm -f "$CI_RUNNER_GIT_TOKEN_FILE"
    return 1
  fi
  chown "root:$deploy_group" "$CI_RUNNER_GIT_TOKEN_FILE"
  chmod 0440 "$CI_RUNNER_GIT_TOKEN_FILE"
}

cleanup_github_app_git_token() {
  rm -f "$CI_RUNNER_GIT_TOKEN_FILE"
}

as_deploy_user() {
  runuser -u "$DEPLOY_USER" -- env \
    HOME="$DEPLOY_HOME" \
    USER="$DEPLOY_USER" \
    LOGNAME="$DEPLOY_USER" \
    PATH="$DEPLOY_HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    GIT_ASKPASS="$CI_RUNNER_GIT_ASKPASS" \
    GIT_TERMINAL_PROMPT=0 \
    "$@"
}

git_auth() {
  as_deploy_user git -c credential.helper= "$@"
}
