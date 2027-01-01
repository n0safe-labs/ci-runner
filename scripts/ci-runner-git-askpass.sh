#!/usr/bin/env bash
set -Eeuo pipefail

case "${1:-}" in
  *Username*) printf '%s\n' 'x-access-token' ;;
  *Password*)
    token_file=/run/ci-runner/github-token
    [[ -r "$token_file" ]] || { echo "Temporary GitHub token is unavailable." >&2; exit 1; }
    exec cat "$token_file"
    ;;
  *) exit 1 ;;
esac
