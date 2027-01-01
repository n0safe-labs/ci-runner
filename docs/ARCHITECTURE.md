# Architecture

## Control plane

The ROCK Pi 4B+ hosts the Rust router (`ci-router`) and the three provider
monitors. Workflows call the shared organization selector once
(`n0safe-labs/.github/.github/workflows/ci-router-select.yml`), which requests a
GitHub OIDC token (`aud=urn:n0safe:ci-router`) and calls
`https://ci-router.sebille.dev/v1/route` behind Cloudflare Access.

The router:

1. Verifies the OIDC JWT against GitHub's JWKS (RS256, issuer, audience, owner,
   owner id, repository, ref, event, runner environment, caller workflow path
   and the exact shared reusable workflow path pinned by SHA).
2. Derives a stable `workflow_run_key = <repo>#<run_id>#<run_attempt>`.
3. Evaluates every provider in `CI_ROUTER_PROVIDER_PRIORITY` using the same
   provider-neutral admission logic.
4. Atomically reserves `required_jobs` capacity in SQLite and returns exactly
   one provider/runner pair plus the `lease_id`.

All downstream jobs in the workflow use the returned `selected_runner`. There is
no fallback job on a second provider. Failures after selection are visible as
execution failures.

## Optional router smoke workflow

`.github/workflows/router-smoke.yml` is a manual (`workflow_dispatch`)
end-to-end diagnostic only. It routes one job via `ci-router-select.yml`,
runs a tiny smoke check on the selected runner, and always releases the lease
via `ci-router-release.yml`. It is not a required check; the required `ci`
workflow stays GitHub-hosted so repository CI works with the router offline.

## Modules (`router/src/`)

| File | Responsibility |
|---|---|
| `settings.rs` | Compile-time trust anchors, environment config, validation |
| `oidc.rs` | GitHub OIDC verification and claim authorization |
| `providers.rs` | Provider-neutral snapshot types, infrastructure/account evaluation, `build_snapshot` |
| `leases.rs` | Atomic SQLite reservation store (`BEGIN IMMEDIATE`), idempotency, expiry, release |
| `lib.rs` | Axum handlers: `/v1/route`, `/v1/release`, `/v1/providers`, `/v1/reservations`, `/v1/metrics`, `/v1/webhooks/github`, `/v1/provider-health`, `/v1/healthz` |
| `main.rs` | Process startup and HTTP server wiring |

## Provider-neutral snapshot

`ProviderSnapshot` (serialized from `/v1/providers`) contains:

- `provider_id`, `infrastructure_status` (`healthy|degraded|blocked|unknown`)
- `account_status` (`eligible|blocked|unknown`), `eligible`, `blocked`
- `usage`, `budget`, `quota`, `concurrency_limit`, `current_reservations`,
  `available_capacity`, `capacity_status` (`known|unknown`)
- `supported_profiles`, `checked_at`, `expires_at`, `reason`

Monitoring and health are separate files: `providers.json` (public status feed)
plus per-provider account snapshots (`blacksmith-account.json`,
`github-account.json`). Health is never capacity. Missing/stale/malformed
snapshots are never eligible.

## Admission pipeline

1. Validate the health snapshot schema, timestamp freshness, provider runner.
2. Require infrastructure `healthy` (degraded/blocked/unknown reject).
3. Validate the account snapshot schema, provider, organization, freshness,
   expiry and provider-specific fields; require `eligible=true`, `blocked=false`.
4. Require the requested profile (`linux-2cpu`) to map to a supported runner.
5. Reject when `available_capacity == 0`.
6. Reserve `required_jobs` atomically; skip the provider if the reservation is
   refused for capacity and continue to the next provider.
7. Return one immutable decision and lease id. The same workflow attempt always
   gets the same lease (idempotent replay) even when capacity is now full.

The decision response includes the per-provider `evaluations[]` so rejections
are auditable. No eligible provider returns HTTP 503 `no_eligible_provider`.

## Reservations and concurrency

- SQLite database: `CI_ROUTER_LEASE_DB` (default `/srv/ci-router-data/leases.sqlite3`).
- WAL journal, `BEGIN IMMEDIATE` transactions serialise concurrent admissions.
- `workflow_run_key` is UNIQUE: repeated selections for the same workflow
  attempt return the existing lease, never reserve twice.
- Capacity is reserved for `required_jobs` (default 1, set by the caller via the
  reusable workflow input). Limit is `CI_ROUTER_<PROVIDER>_CONCURRENCY_LIMIT`
  because neither vendor exposes a real-time per-account free-slot API.
- Release paths: OIDC-authenticated `POST /v1/release` from the
  `ci-router-release.yml` workflow (always-run final job), signed GitHub
  `workflow_run.completed` webhook (`POST /v1/webhooks/github`), and TTL expiry
  (`CI_ROUTER_LEASE_TTL_SECONDS`) for abandoned workflows.
- Reservations survive process/service restarts because they live in SQLite on
  the persistent microSD mount.

## Failure policy

- No healthy provider, bad OIDC, Cloudflare failure, stale snapshot, account
  blocked, capacity full: admission fails clearly (HTTP 4xx/503) and no CI job
  runs on a fallback provider.
- A provider failure after selection is an execution failure, not a reroute.
- Webhook signature failures and replays: invalid signatures are rejected
  (`401`), valid replays are idempotent no-ops.
- A monitor failure writes `account_status=unknown` (fail closed).
