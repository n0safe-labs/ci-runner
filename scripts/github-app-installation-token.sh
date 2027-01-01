#!/usr/bin/env bash
set -Eeuo pipefail

# Mint a short-lived GitHub App installation token. The token is written only
# to stdout so the caller can place it in a protected tmpfs file.
if [[ $EUID -ne 0 ]]; then
  echo "Run this helper as root." >&2
  exit 1
fi

CONFIG=/etc/ci-router/github-app.env
PRIVATE_KEY=/etc/ci-router/github-app.private-key.pem

command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 1; }
command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }

[[ -r "$CONFIG" ]] || { echo "Missing $CONFIG" >&2; exit 1; }
[[ -r "$PRIVATE_KEY" ]] || { echo "Missing $PRIVATE_KEY" >&2; exit 1; }

# This configuration is root-owned and created by the device administrator.
# shellcheck disable=SC1090
source "$CONFIG"

: "${CI_RUNNER_GITHUB_APP_ID:?Missing CI_RUNNER_GITHUB_APP_ID}"
: "${CI_RUNNER_GITHUB_APP_CLIENT_ID:?Missing CI_RUNNER_GITHUB_APP_CLIENT_ID}"
: "${CI_RUNNER_GITHUB_INSTALLATION_ID:?Missing CI_RUNNER_GITHUB_INSTALLATION_ID}"

[[ "$CI_RUNNER_GITHUB_APP_ID" =~ ^[0-9]+$ ]] || { echo "Invalid GitHub App ID" >&2; exit 1; }
[[ "$CI_RUNNER_GITHUB_INSTALLATION_ID" =~ ^[0-9]+$ ]] || { echo "Invalid GitHub App installation ID" >&2; exit 1; }
[[ "$CI_RUNNER_GITHUB_APP_CLIENT_ID" =~ ^[A-Za-z0-9_]+$ ]] || { echo "Invalid GitHub App Client ID" >&2; exit 1; }

openssl pkey -in "$PRIVATE_KEY" -noout >/dev/null 2>&1 || {
  echo "GitHub App private key is not a valid PEM private key" >&2
  exit 1
}

b64url() {
  openssl base64 -A | tr '+/' '-_' | tr -d '='
}

now="$(date +%s)"
iat="$((now - 60))"
exp="$((now + 540))"
header="$(printf '%s' '{"alg":"RS256","typ":"JWT"}' | b64url)"
payload="$(printf '{"iat":%s,"exp":%s,"iss":"%s"}' "$iat" "$exp" "$CI_RUNNER_GITHUB_APP_CLIENT_ID" | b64url)"
unsigned="${header}.${payload}"
signature="$(printf '%s' "$unsigned" | openssl dgst -sha256 -sign "$PRIVATE_KEY" | openssl base64 -A | tr '+/' '-_' | tr -d '=')"
jwt="${unsigned}.${signature}"

response="$(
  printf 'url = "https://api.github.com/app/installations/%s/access_tokens"\nrequest = "POST"\nheader = "Accept: application/vnd.github+json"\nheader = "Authorization: Bearer %s"\nheader = "X-GitHub-Api-Version: 2026-03-10"\nheader = "Content-Type: application/json"\ndata = "{\\"repositories\\":[\\"ci-runner\\"],\\"permissions\\":{\\"contents\\":\\"read\\"}}"\nconnect-timeout = 10\nmax-time = 30\n' \
    "$CI_RUNNER_GITHUB_INSTALLATION_ID" "$jwt" |
    curl --config - --fail --silent --show-error
)"

printf '%s' "$response" | python3 -c '
import json
import sys

try:
    value = json.load(sys.stdin).get("token")
except Exception:
    value = None

if not isinstance(value, str) or not value:
    print("GitHub did not return an installation access token.", file=sys.stderr)
    raise SystemExit(1)

print(value)
'
