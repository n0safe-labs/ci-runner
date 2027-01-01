#!/usr/bin/env bash
set -Eeuo pipefail
ORG="n0safe-labs"
REPO="ci-runner"
FULL="${ORG}/${REPO}"
TARGET_HTTPS="https://github.com/${FULL}.git"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

command -v git >/dev/null || { echo "git is required" >&2; exit 1; }
command -v gh >/dev/null || { echo "GitHub CLI (gh) is required: https://cli.github.com/" >&2; exit 1; }
gh auth status >/dev/null
git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null
git -C "$ROOT" branch -M main

REPO_EXISTS=0
if gh repo view "$FULL" >/dev/null 2>&1; then REPO_EXISTS=1; fi

# A repository cloned from the supplied Git bundle initially has a local-file
# origin. Convert only a verified local .bundle origin; never overwrite another
# GitHub remote silently.
if git -C "$ROOT" remote get-url origin >/dev/null 2>&1; then
  ORIGIN_URL="$(git -C "$ROOT" remote get-url origin)"
  case "$ORIGIN_URL" in
    "$TARGET_HTTPS"|"https://github.com/${FULL}"|"git@github.com:${FULL}.git"|"ssh://git@github.com/${FULL}.git") ;;
    *)
      if [[ "$ORIGIN_URL" == *.bundle && -f "$ORIGIN_URL" ]]; then
        if (( REPO_EXISTS )); then
          git -C "$ROOT" remote set-url origin "$TARGET_HTTPS"
        else
          git -C "$ROOT" remote remove origin
        fi
      else
        echo "ERROR: origin points to an unexpected remote: $ORIGIN_URL" >&2
        exit 1
      fi
      ;;
  esac
fi

if (( ! REPO_EXISTS )); then
  gh repo create "$FULL" --private \
    --description "Provider-neutral CI runner control plane and setup docs" \
    --source "$ROOT" --remote origin --push
  echo "Created private repository: https://github.com/$FULL"
  exit 0
fi

if ! git -C "$ROOT" remote get-url origin >/dev/null 2>&1; then
  git -C "$ROOT" remote add origin "$TARGET_HTTPS"
fi
git -C "$ROOT" add -A
if ! git -C "$ROOT" diff --cached --quiet; then
  git -C "$ROOT" commit -m "chore: update CI runner control plane"
fi
git -C "$ROOT" push -u origin main
echo "Published: https://github.com/$FULL"
