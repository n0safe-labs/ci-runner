# Provider account and capacity monitoring

## Blacksmith

The deployed ROCK Pi account monitor uses the official MCP endpoint `https://mcp.blacksmith.sh/mcp`, read-only authentication, and `list_spend_limits` with `group=runners`. It confirms `org=n0safe-labs`, exactly one organization-scoped runner limit, the limit action (`block` or `notify`), enforcement, and every usage subject's `blocked` boolean. A blocking limit with any blocked subject disqualifies Blacksmith. Notify-only limits do not.

The current state file is `/srv/ci-router-data/health/blacksmith-account.json`; the service is `ci-router-blacksmith-account.service`; the token is `/etc/ci-router/blacksmith-mcp.env`. Current monitor cadence is 60 seconds with a 180-second TTL.

**Not covered yet:** vendor-side suspension/payment status if not exposed by MCP, live runner queue/concurrency headroom, runner-type availability, and job-provisioning latency. Do not equate public status green with available slots.

## GitHub-hosted

The monitor in `ops/providers/github_account_monitor.py` uses read-only GitHub REST endpoints:

- `GET /organizations/{org}/settings/billing/budgets` — requires org admin or billing manager and fine-grained token or GitHub App token with organization `Administration: read`.
- `GET /organizations/{org}/settings/billing/usage/summary?year=YYYY&month=MM` — enhanced billing platform usage summary, currently documented as public preview; it also requires organization `Administration: read`.
- Optional `GET /orgs/{org}/actions/hosted-runners/limits` — reports hosted-runner public-IP limits. It is **not** used as a standard job-concurrency counter.

The adapter inspects only budgets that cover the Actions product/SKUs and have `prevent_further_usage=true`. Notification-only budgets do not block dispatch. It compares current-month Actions SKU usage against matching budget amounts as an early warning/block signal. Because the budget GET schema does not expose a canonical remaining amount/reset timestamp and usage summary is month-indexed, the monitor labels the evaluation as an observed-month comparison and fails closed if needed data is unavailable. Billing-cycle alignment and payment/billing-account standing are not inferred.

### GitHub concurrency reality

GitHub's published standard hosted concurrency ceilings vary by plan (Free 20, Pro 40, Team 60, Enterprise 500 in the current Actions limits documentation). These are plan-level ceilings, not a live `free_slots` API. The org hosted-runner limits endpoint returns `public_ips.current_usage` and `public_ips.maximum`, which are unrelated to standard runner concurrency. The monitor therefore does not fabricate current headroom. The operator must configure the verified standard concurrency limit, and the router must eventually count/reserve this platform's selected workflow slots atomically.

Set `CI_RUNNER_GITHUB_STANDARD_CONCURRENCY_LIMIT` only after confirming the plan and any support-approved adjustments. Do not set it based on guesses.

## TanStack Source

A future adapter must implement the same snapshot contract. Keep authentication, plan quotas, queue capacity, region/runner availability and freshness checks inside the provider adapter. Never add TanStack-specific logic to the core selector.

## Capacity signal levels

- `known`: authoritative provider data or an atomic local reservation ledger gives a usable slot count.
- `configured`: operator supplied a documented provider ceiling, but the actual live active count is not yet measured. This is insufficient for strict live-capacity admission without a reliable reservation/accounting model.
- `unknown`: capacity data is missing/stale/unauthorized. Fail closed for strict scheduling.

### Budget-scope caveats

The GitHub budget endpoint can return organization, repository, enterprise and other scopes. This monitor is an organization-wide account signal. If it sees a **hard-stop repository** budget, it reports `unknown` until repository identity is available at route time. If it sees a **hard-stop enterprise** budget, it reports `unknown` because the organization usage summary cannot prove enterprise-wide consumption. These are deliberately conservative; they are not treated as clear/eligible.

The GitHub usage summary is documented as a public-preview API. The monitor records the current UTC calendar-month usage, and the budget response schema does not expose a canonical remaining amount/reset timestamp. Validate the monitor against the organization's billing settings before using it as a production hard gate. A missing/unsupported endpoint or insufficient permissions produces `unknown`.
