#!/usr/bin/env bash
set -Eeuo pipefail
ORG="n0safe-labs"
REPO="ci-runner"
FULL="${ORG}/${REPO}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
command -v git >/dev/null || { echo "git is required" >&2; exit 1; }
command -v gh >/dev/null || { echo "GitHub CLI (gh) is required: https://cli.github.com/" >&2; exit 1; }
gh auth status >/dev/null
git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null
git -C "$ROOT" branch -M main
if gh repo view "$FULL" >/dev/null 2>&1; then
  echo "$FULL already exists; using it."
else
  gh repo create "$FULL" --private --description "Provider-neutral CI runner control plane and setup docs" --source "$ROOT" --remote origin --push
  echo "Created private repository: https://github.com/$FULL"
  exit 0
fi
if ! git -C "$ROOT" remote get-url origin >/dev/null 2>&1; then
  git -C "$ROOT" remote add origin "https://github.com/${FULL}.git"
else
  ORIGIN_URL="$(git -C "$ROOT" remote get-url origin)"
  case "$ORIGIN_URL" in
    "https://github.com/${FULL}.git"|"https://github.com/${FULL}"|"git@github.com:${FULL}.git"|"ssh://git@github.com/${FULL}.git") ;;
    *) echo "ERROR: origin points to an unexpected remote: $ORIGIN_URL" >&2; exit 1 ;;
  esac
fi
git -C "$ROOT" add -A
if ! git -C "$ROOT" diff --cached --quiet; then
  git -C "$ROOT" commit -m "chore: initialize CI runner control plane"
fi
git -C "$ROOT" push -u origin main
echo "Published: https://github.com/$FULL"
