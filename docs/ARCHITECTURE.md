# Architecture

## Control plane

The ROCK Pi 4B+ hosts the router and provider monitors. Workflows call the shared organization selector once, passing their profile and authenticated GitHub OIDC identity. The router validates organization/repository/workflow claims, reads the provider snapshots, performs admission, and returns one provider/runner pair. Downstream jobs consume that fixed result.

## Provider adapter contract

Each provider monitor writes a snapshot with this normalized shape:

```json
{
  "schema_version": 1,
  "provider": "github",
  "organization": "n0safe-labs",
  "observed_at_unix": 1798801477,
  "expires_at_unix": 1798801657,
  "infrastructure": {"status": "healthy", "source": "provider-status"},
  "account": {
    "status": "eligible",
    "blocking": false,
    "reason": "no_enforced_actions_budget_exhausted"
  },
  "capacity": {
    "status": "unknown",
    "limit": null,
    "reserved": null,
    "available": null,
    "source": "not_configured"
  }
}
```

Do not infer missing fields. `account.status=unknown` is not eligible. `capacity.status=unknown` is not schedulable for a strict admission decision.

## Eligibility pipeline

1. Validate snapshot schema, provider, organization, source, timestamp, and expiry.
2. Require infrastructure health `healthy` (degraded is an explicit policy decision, not implicitly healthy).
3. Require account status `eligible` and `blocking=false`.
4. Require provider runner/profile compatibility.
5. Require enough available capacity for the requested `required_jobs`.
6. Atomically reserve capacity with a unique workflow-run lease.
7. Return one provider decision and lease ID; do not reconsider it during that workflow.
8. Release or expire the lease when all selected-provider jobs finish or the workflow is cancelled.

## Why a lease manager is mandatory

A monitor that reads `active_jobs=3` and a configured limit of `4` cannot safely approve two simultaneous workflows: both requests may observe one remaining slot and both dispatch. The router needs an atomic reservation store (SQLite is suitable on one ROCK Pi node) with a transaction that checks `reserved + required_jobs <= limit` and records the lease before replying. The lease lifetime, heartbeat and release lifecycle must be wired into the shared reusable workflow. Until this exists, capacity is not claimed to be live or race-safe.

## Failure policy

- Provider monitor failure, bad credentials, permission error, malformed response, stale snapshot: provider is `unknown` and not eligible.
- An explicit hard-stop budget reached: account is `blocked`.
- Alert-only budget: does not block account eligibility.
- A known provider-specific capacity shortage: not eligible for that request.
- No eligible provider: return service unavailable; do not create a second/fallback runner job.
