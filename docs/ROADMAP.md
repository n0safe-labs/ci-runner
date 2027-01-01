# Roadmap

## Phase 0 — Preserve the current system (done)

- Blacksmith read-only MCP credential and monitor on ROCK Pi.
- Fail-closed account snapshot with 60-second polling and 180-second TTL.
- Rust router gates Blacksmith on a fresh matching account snapshot.
- Local Rust tests and live GitHub selector smoke test passed.

## Phase 1 — Provider account adapters (in progress)

- [x] Blacksmith monitor source and account schema tests captured in this repo.
- [x] GitHub REST budget/usage monitor implementation and offline tests.
- [ ] Configure GitHub read-only token on ROCK Pi and confirm endpoint access.
- [ ] Compare monitor output with GitHub billing settings/UI and a known usage period.
- [ ] Define how enterprise, org, repository, and SKU-scoped budgets affect a request for a specific repository.

## Phase 2 — Normalized provider snapshots

- [ ] Migrate existing provider health data into a versioned common schema.
- [ ] Keep provider-specific account status separate from health and capacity.
- [ ] Add schema compatibility/versioning and monitor freshness alerts.

## Phase 3 — Atomic capacity accounting (required before claiming cap-aware scheduling)

- [ ] Implement SQLite lease store with immediate transactions and unique workflow run IDs.
- [ ] Reserve `required_jobs` before router responds.
- [ ] Add bounded lease expiry/heartbeat and idempotent release.
- [ ] Update reusable workflow contract to request capacity estimate and release lease in an always-run finalizer.
- [ ] Account for workflow matrix/fan-out, retries, cancellation and abandoned workflows.
- [ ] For Blacksmith, query provider jobs/queue telemetry if the read-only MCP exposes sufficient current state; otherwise clearly expose unknown capacity.
- [ ] For GitHub, use a verified plan-level ceiling plus this router's lease ledger; don't claim it is the entire organization's concurrency if jobs can bypass this router.

## Phase 4 — Router integration and CI

- [ ] Import full live Rust `main.rs` and tests from the ROCK Pi.
- [ ] Integrate normalized snapshots and lease reservation in the existing authenticated OIDC handler.
- [ ] Add integration tests for concurrent decisions, stale/missing snapshots, overlapping budgets, no provider and idempotent release.
- [ ] Run end-to-end selector and fan-out tests on the deployed router.

## Phase 5 — Additional providers

- [ ] Implement TanStack Source adapter when credentials/API access are available.
- [ ] Define provider-specific capacity freshness, queue pressure and runner size mapping.

## Done means

A provider is selected only when its infrastructure, account policy, runner profile, and reserved capacity all pass. The decision is auditable and stable for the workflow lifetime. Provider failure after selection is reported, not silently switched to a second runner.
