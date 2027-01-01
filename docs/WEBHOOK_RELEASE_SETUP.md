# GitHub webhook release path (optional)

Lets the router release a workflow's lease the moment the Deployer workflow
completes, instead of waiting for the lease TTL (`CI_ROUTER_LEASE_TTL_SECONDS`,
currently 21600 = 6 h). Assignments still work without this: leases expire on
their own and OIDC `/v1/release` frees them.

Owner-only runbook: every step that touches root on the ROCK Pi needs the
password-gated `sudo`, so the owner runs those commands.

## How it works (for reference)

- Endpoint: `POST https://ci-router.sebille.dev/v1/webhooks/github` (router
  route in `router/src/main.rs`, handler `github_webhook` in `router/src/lib.rs`).
- Config: optional `CI_ROUTER_WEBHOOK_SECRET` in
  `/etc/ci-router/ci-router.env` (root, mode `0600`). Empty or absent disables
  the endpoint: every request returns `401`.
- Verification: the router checks `X-Hub-Signature-256` = `sha256=` + HMAC-SHA256
  of the raw request body with that secret (`verify_webhook_signature`). No
  Cloudflare Access check is used for this path; the HMAC is the authentication.
- Filtering: `X-GitHub-Event` must be `workflow_run` (otherwise ignored), and
  the JSON `action` must be `completed` (otherwise ignored). Payload must come
  from owner `n0safe-labs` or the router returns `401`.
- Release: lease key `"<repo full_name>#<run.id>#<run_attempt>"` from the
  payload's `workflow_run` (`head_repository` or `repository` `full_name`).
  Releasing an already released/expired lease is a no-op, so replays are
  idempotent (`released: false`).
- Metrics: `GET http://127.0.0.1:8080/v1/metrics` (loopback only) exposes
  `webhook_events`, `webhook_invalid`, `reservations_released`. These counters
  live in process memory and reset on service restart.

## 1. Bypass Cloudflare Access for the webhook path

Today `https://ci-router.sebille.dev` is behind Cloudflare Access:
an unauthenticated `POST` gets `302` to `n0safe.cloudflareaccess.com`, so every
GitHub delivery fails until this is fixed.

In the Cloudflare Zero Trust dashboard (one-time):

1. Go to **Access > Applications**.
2. Either:
   - open the existing self-hosted application for `ci-router.sebille.dev` and
     add a policy with **Action: Bypass**, rule
     `Path equals /v1/webhooks/github`; or
   - add a separate self-hosted application for that exact path with a
     **Bypass** policy for everyone.
3. Keep every other path (`/v1/route`, `/v1/release`, `/v1/metrics`, ...)
   protected by the existing Access policy. Only `/v1/webhooks/github` is
   bypassed; the router authenticates it with the HMAC secret.
4. Confirm from outside the LAN:

   ```bash
   curl -sS -o /dev/null -w '%{http_code}\n' -X POST https://ci-router.sebille.dev/v1/webhooks/github
   ```

   Expect `401` (router rejects the unsigned request), not `302`.

## 2. Generate the secret on the ROCK Pi

The secret is generated on the device and never leaves it except to be pasted
into the GitHub org webhook UI. Do not paste it into chat, an issue/PR, or a
commit. Run this in an interactive root shell (avoids nested ssh quoting):

```bash
ssh -t sebille@192.168.1.34
sudo -i
```

Then, in that root shell:

```bash
umask 077
f=/etc/ci-router/ci-router.env
s=$(openssl rand -hex 32)
if grep -q '^CI_ROUTER_WEBHOOK_SECRET=' "$f"; then
  sed -i "s|^CI_ROUTER_WEBHOOK_SECRET=.*|CI_ROUTER_WEBHOOK_SECRET=$s|" "$f"
else
  printf '\nCI_ROUTER_WEBHOOK_SECRET=%s\n' "$s" >> "$f"
fi
chmod 600 "$f"
systemctl restart ci-router.service
printf 'Paste this into the GitHub webhook Secret (shown once): %s\n' "$s"
```

Copy the printed value into step 3, then clear it from the terminal
(`clear` and close the shell). The command is idempotent: re-running replaces
the existing value (and restarts the service).

## 3. Create the org webhook

GitHub UI: **n0safe-labs** org **Settings > Webhooks > Add webhook**:

- Payload URL: `https://ci-router.sebille.dev/v1/webhooks/github`
- Content type: `application/json`
- Secret: the value printed in step 2
- SSL verification: **Enable SSL verification**
- Which events would you like to trigger this webhook? **Let me select individual events** -> tick **Workflow runs** (`workflow_run`); untick everything else
- Active: checked

Then **Add webhook**. Sending a `push` event is not needed; the next completed
workflow run triggers delivery.

Alternative with a token that has `admin:org_hook` (avoid putting the secret on
the command line):

```bash
read -rsp 'Webhook secret: ' SECRET; echo
gh api orgs/n0safe-labs/hooks -X POST \
  -f name=web -f 'config[url]=https://ci-router.sebille.dev/v1/webhooks/github' \
  -f 'config[content_type]=json' -f "config[secret]=$SECRET" \
  -f 'config[insecure_ssl]=0' -F active=true \
  -f 'events[]=workflow_run'
unset SECRET
```

Passing the secret via `-f` would put it in shell history; the `read -rs` above
keeps it in a variable.

## 4. Verify

Open a shell on the device (`ssh sebille@192.168.1.34`) and snapshot metrics
before a run:

```bash
curl -sS http://127.0.0.1:8080/v1/metrics
```

Wait for a real Deployer workflow run to complete (one that obtained a lease),
then check:

1. Delivery: GitHub org **Settings > Webhooks >** the hook **> Recent
   Deliveries** shows a `workflow_run` delivery with response **200** and a
   JSON body like `{"released":true,"workflow_run_key":"n0safe-labs/...#<run_id>#<attempt>"}`.
2. Metrics again: `webhook_events` increased by at least 1, `webhook_invalid`
   stayed `0`, and `reservations_released` increased by 1 for that run.
3. Replay idempotency: **Redeliver** that delivery in GitHub. Second response
   is `200` with `{"released":false,...}`; `webhook_events` goes up, `webhook_invalid`
   stays `0`, `reservations_released` does not change.
4. Service log:

   ```bash
   journalctl -u ci-router.service -n 20 --no-pager | grep -i webhook
   ```

   Expect `Webhook workflow completion release` with `released=true` then
   `released=false` on the replay.

Troubleshooting: a `302` in Recent Deliveries means the Access bypass (step 1)
is missing or the path does not match; `401` means a secret mismatch (re-run
step 2 and paste the new value into the GitHub webhook); `webhook_events`
rising with `webhook_invalid` rising and no release means the HMAC failed.

## 5. Optional knobs

From `config/ci-router.env.example`; current live values shown. Edit
`/etc/ci-router/ci-router.env` as root and
`sudo systemctl restart ci-router.service` after any change.

| Variable | Live value | Purpose |
| --- | --- | --- |
| `CI_ROUTER_OIDC_AUDIENCE` | `urn:n0safe:ci-router` | OIDC audience required by POD identity |
| `CI_ROUTER_ALLOWED_REPOSITORY_OWNER` | `n0safe-labs` | Trusted org (compiled check) |
| `CI_ROUTER_ALLOWED_OWNER_ID` | `355735050` | Trusted org ID (compiled check) |
| `CI_ROUTER_ALLOWED_EVENTS` | `push,pull_request,schedule,workflow_dispatch` | Events accepted by `/v1/route` |
| `CI_ROUTER_BIND` | `127.0.0.1:8080` | Loopback bind (tunnel fronts it) |
| `CI_ROUTER_PROVIDER_HEALTH_FILE` | `/srv/ci-router-data/health/providers.json` | Provider status snapshot |
| `CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS` | `300` | Snapshot freshness (30-3600) |
| `CI_ROUTER_BLACKSMITH_ACCOUNT_FILE` | `/srv/ci-router-data/health/blacksmith-account.json` | Blacksmith spend snapshot |
| `CI_ROUTER_GITHUB_ACCOUNT_FILE` | `/srv/ci-router-data/health/github-account.json` | GitHub account snapshot |
| `CI_ROUTER_ACCOUNT_MAX_AGE_SECONDS` | `180` | Account snapshot freshness (30-3600) |
| `CI_ROUTER_PROVIDER_PRIORITY` | `blacksmith,github` | First eligible+reservable provider wins |
| `CI_ROUTER_LEASE_DB` | `/srv/ci-router-data/leases.sqlite3` | SQLite lease ledger |
| `CI_ROUTER_LEASE_TTL_SECONDS` | `21600` | Lease expiry (60-172800) |
| `CI_ROUTER_BLACKSMITH_CONCURRENCY_LIMIT` | `1` | Blacksmith slots (1-100) |
| `CI_ROUTER_GITHUB_CONCURRENCY_LIMIT` | `1` | GitHub-hosted slots (1-100) |
| `CI_ROUTER_WEBHOOK_SECRET` | *(unset until this runbook is applied)* | HMAC secret; empty disables webhook |

Capacity note: a ceiling of `1` per provider means at most **2** concurrent
provider-backed workflow runs org-wide (one on Blacksmith + one on GitHub).
`required_jobs` in a calling workflow is the per-run slot request (default and
currently `1`); the router reserves that many slots from one provider's limit.
Raise `CI_ROUTER_BLACKSMITH_CONCURRENCY_LIMIT` / `CI_ROUTER_GITHUB_CONCURRENCY_LIMIT`
only once real provider capacity is known.
