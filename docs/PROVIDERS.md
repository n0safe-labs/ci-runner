# Provider adapters and monitoring

Every provider is evaluated through the same provider-neutral admission
pipeline. Provider-specific behavior lives only in adapters/monitors that
publish snapshots and in the mapping of provider -> runner label.

## Snapshot contract

- Infrastructure (public status): `/srv/ci-router-data/health/providers.json`
  schema_version 2, `generated_at`, `providers.<id>.{status,runner,checked_at,reason}`.
- Account/eligibility: one JSON file per provider under
  `/srv/ci-router-data/health/`, schema_version 1, including `provider`,
  `organization=n0safe-labs`, `observed_at_unix`, `expires_at_unix`,
  `ttl_seconds`, `account_status` (`eligible|blocked|unknown`), `eligible`,
  `blocked`, `reason`, and optional `evidence`.
- Both must be fresh (within `CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS` /
  `CI_ROUTER_ACCOUNT_MAX_AGE_SECONDS`) and unexpired. Any failure writes
  `unknown`; it never carries a previous positive state forward.

## Blacksmith

- `router/ops/provider_health_monitor.py` classifies the incident.io status
  page into healthy/degraded/blocked/unknown.
- `router/ops/blacksmith_account_monitor.py` polls read-only MCP
  `list_spend_limits(group=runners)` (token in `/etc/ci-router/blacksmith-mcp.env`),
  requires org `n0safe-labs`, exactly one org-scoped runner limit, and checks
  the limit action (`block`/`notify`) and every usage subject's `blocked` flag.
  Enforced `block` with any blocked subject -> `blocked`; notify-only or
  unblocked -> `eligible`; schema/API errors -> `unknown`.
- Selected only when health is `healthy`, account snapshot is fresh and
  `eligible`, Capacity is reserved. Runner: `blacksmith-2vcpu-ubuntu-2604` for
  profile `linux-2cpu`.
- Not exposed: live vendor queue/concurrency headroom. Capacity uses the local
  reservation ledger and `CI_ROUTER_BLACKSMITH_CONCURRENCY_LIMIT`.

## GitHub-hosted

- `router/ops/provider_health_monitor.py` checks GitHub status components
  (Actions + API Requests).
- `ops/providers/github_account_monitor.py` polls the org billing budgets and
  usage summary APIs for Actions SKUs. Only budgets with
  `prevent_further_usage=true` block; notification-only budgets never block.
  A `$0` hard-stop budget only forbids paid usage: usage is read from billed
  `netAmount`, so included plan allowance (`netAmount=0`) remains eligible and
  the budget blocks only once real paid spend is incurred.
  Missing usage for a hard-stop budget fails closed (`unknown`). Repository- or
  enterprise-scoped hard-stop budgets also fail closed until admission has that
  context. Credential: read-only `/etc/ci-router/github.env`
  (`CI_RUNNER_GITHUB_TOKEN`, org admin or billing manager `Administration: read`).
- GitHub does not publish a real-time free-slot API for standard hosted
  runners. Capacity is therefore conservative: the local reservation ledger with
  `CI_ROUTER_GITHUB_CONCURRENCY_LIMIT` (a configured, conservative ceiling, not
  the plan maximum). Do not assume the plan concurrency equals free capacity.
- Runner: `ubuntu-latest`.

## TanStack Source (future)

Not integrated: access is pending. Do not invent an API.

Adapter contract to add a provider:

1. Publish a health record in `providers.json` under the provider id with its
   `runner` label and `status`.
2. Publish an account snapshot following the account schema (observed/expires,
   eligible/blocked/unknown, reason, evidence).
3. Add a provider id to `SUPPORTED_PROVIDERS` and its runner mapping in
   `router/src/providers.rs` (`supported_runner`) and `settings.rs`
   (`concurrency_limit`, `account_file`).
4. Add `CI_ROUTER_<PROVIDER>_CONCURRENCY_LIMIT` and
   `CI_ROUTER_<PROVIDER>_ACCOUNT_FILE` in `config/ci-router.env.example`.
5. Add the provider to `CI_ROUTER_PROVIDER_PRIORITY`; add a systemd monitor
   unit and an install script if it needs a new monitor.
6. Add router scenario tests and a workflow label mapping in
   `ci-router-select.yml`.

Integration checklist for TanStack Source: authenticated read-only account/plan
API, quota/usage source, concurrency or queue headroom source, runner profile
mapping, freshness TTL, failure mode (fail closed), and a provider-specific
monitor service.

## Admission policy details

- `account.status=unknown` and missing account snapshots are never eligible.
- `infrastructure.status=degraded` is rejected for strict admission.
- Capacity is `known` only from the local reservation ledger; it is never
  inferred from public health.
