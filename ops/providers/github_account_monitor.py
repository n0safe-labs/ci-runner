#!/usr/bin/env python3
"""Read-only GitHub Actions account/budget monitor; standard library only.

This monitor reports account-level spend policy. It deliberately does not pretend
GitHub's hosted-runner public-IP quota endpoint is a job concurrency API.
"""
from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

ORG = os.environ.get("CI_RUNNER_GITHUB_ORG", "n0safe-labs")
API_URL = os.environ.get("CI_RUNNER_GITHUB_API_URL", "https://api.github.com").rstrip("/")
API_VERSION = os.environ.get("CI_RUNNER_GITHUB_API_VERSION", "2026-03-10")
TOKEN_FILE = Path(os.environ.get("CI_RUNNER_GITHUB_TOKEN_FILE", "/etc/ci-router/github.env"))
STATE_FILE = Path(os.environ.get("CI_RUNNER_GITHUB_STATE_FILE", "/srv/ci-router-data/health/github-account.json"))
TIMEOUT = int(os.environ.get("CI_RUNNER_GITHUB_TIMEOUT_SECONDS", "15"))
TTL = int(os.environ.get("CI_RUNNER_GITHUB_TTL_SECONDS", "180"))


class MonitorError(RuntimeError):
    pass


def load_token(path: Path = TOKEN_FILE) -> str:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError:
        raise MonitorError("credential_file_unavailable") from None
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        if key.strip() == "CI_RUNNER_GITHUB_TOKEN":
            value = value.strip().strip("\"'")
            if value:
                return value
    raise MonitorError("credential_missing")


def github_get(path: str, token: str, query: dict[str, str] | None = None) -> Any:
    url = API_URL + path
    if query:
        url += "?" + urllib.parse.urlencode(query)
    request = urllib.request.Request(
        url,
        headers={
            "Authorization": "Bearer " + token,
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": API_VERSION,
            "User-Agent": "n0safe-ci-runner-account-monitor/0.1.0",
        },
        method="GET",
    )
    try:
        with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
            if response.status != 200:
                raise MonitorError("github_http_" + str(response.status))
            return json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        # Record only safe diagnostics: the accepted-permission hint and the
        # generic GitHub error message (never raw bodies or account details).
        accepted = error.headers.get("X-Accepted-GitHub-Permissions", "") if error.headers else ""
        message = ""
        try:
            payload = json.loads(error.read().decode("utf-8"))
            if isinstance(payload, dict) and isinstance(payload.get("message"), str):
                message = payload["message"][:120]
        except Exception:
            pass
        detail = f"github_http_{error.code}"
        if accepted:
            detail += f" accepted_permissions={accepted[:120]}"
        if message:
            detail += f" message={message}"
        raise MonitorError(detail) from None
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError):
        raise MonitorError("github_transport_or_json_error") from None


def get_all_budgets(token: str) -> list[dict[str, Any]]:
    budgets: list[dict[str, Any]] = []
    page = 1
    while page <= 50:
        doc = github_get(
            f"/organizations/{urllib.parse.quote(ORG, safe='')}/settings/billing/budgets",
            token,
            {"per_page": "100", "page": str(page)},
        )
        if not isinstance(doc, dict) or not isinstance(doc.get("budgets"), list):
            raise MonitorError("github_budgets_response_invalid")
        page_items = doc["budgets"]
        if any(not isinstance(item, dict) for item in page_items):
            raise MonitorError("github_budget_item_invalid")
        budgets.extend(page_items)
        if doc.get("has_next_page") is False or len(page_items) < 100:
            return budgets
        page += 1
    raise MonitorError("github_budgets_pagination_limit")


def get_monthly_usage(token: str, now: datetime | None = None) -> list[dict[str, Any]]:
    now = now or datetime.now(timezone.utc)
    doc = github_get(
        f"/organizations/{urllib.parse.quote(ORG, safe='')}/settings/billing/usage/summary",
        token,
        {"year": str(now.year), "month": str(now.month)},
    )
    if not isinstance(doc, dict) or not isinstance(doc.get("usageItems"), list):
        raise MonitorError("github_usage_response_invalid")
    if doc.get("organization") and str(doc["organization"]).casefold() != ORG.casefold():
        raise MonitorError("github_usage_organization_mismatch")
    items = doc["usageItems"]
    if any(not isinstance(item, dict) for item in items):
        raise MonitorError("github_usage_item_invalid")
    return items


def action_sku(budget: dict[str, Any]) -> set[str]:
    values: set[str] = set()
    for key in ("budget_product_skus", "budget_product_sku"):
        raw = budget.get(key)
        if isinstance(raw, str):
            values.add(raw.casefold())
        elif isinstance(raw, list):
            values.update(str(x).casefold() for x in raw if isinstance(x, str))
    if budget.get("budget_type") == "ProductPricing" and "actions" in values:
        return {"*"}
    return {sku for sku in values if sku == "actions" or sku.startswith("actions_")}


def usage_amounts(items: list[dict[str, Any]]) -> dict[str, float]:
    totals: dict[str, float] = {}
    for item in items:
        product = str(item.get("product", "")).casefold()
        sku = str(item.get("sku", "")).casefold()
        if product != "actions" and not (sku == "actions" or sku.startswith("actions_")):
            continue
        amount = item.get("netAmount", item.get("grossAmount"))
        if isinstance(amount, (int, float)) and amount >= 0:
            totals[sku or "actions"] = totals.get(sku or "actions", 0.0) + float(amount)
    return totals


def evaluate_account(budgets: list[dict[str, Any]], usage_items: list[dict[str, Any]]) -> dict[str, Any]:
    amounts = usage_amounts(usage_items)
    blocking: list[dict[str, Any]] = []
    applicable: list[dict[str, Any]] = []
    for budget in budgets:
        skus = action_sku(budget)
        if not skus:
            continue
        scope = str(budget.get("budget_scope", "")).casefold()
        stop = budget.get("prevent_further_usage")
        amount = budget.get("budget_amount")
        if not isinstance(stop, bool) or not isinstance(amount, (int, float)):
            raise MonitorError("github_actions_budget_fields_invalid")
        # This monitor is organization-wide. A blocking enterprise or repository
        # budget cannot safely be reduced to a global eligible signal without the
        # enterprise usage report or repository identity at admission time.
        if scope == "repository" and stop:
            raise MonitorError("github_repository_scoped_hard_budget_requires_repo_context")
        if scope == "enterprise" and stop:
            raise MonitorError("github_enterprise_hard_budget_requires_enterprise_usage")
        if scope not in ("organization",):
            continue
        applicable.append({"scope": scope, "skus": sorted(skus), "prevent_further_usage": stop, "budget_amount": float(amount)})
        if not stop:
            continue
        if skus == {"*"}:
            observed = sum(amounts.values())
            matched = bool(amounts)
        else:
            matched = all(sku in amounts for sku in skus)
            observed = sum(amounts.get(sku, 0.0) for sku in skus)
        if not matched:
            # Without a matching usage row we cannot assert that a hard-stop budget
            # remains below its limit. Fail closed rather than inventing $0 usage.
            raise MonitorError("github_actions_budget_usage_not_observable")
        # A $0 hard-stop budget only forbids *paid* usage; included plan
        # allowance still runs. Usage is read from netAmount (billed amount
        # after included-usage discounts), so 0 paid with a $0 budget is fine
        # and only actual paid spend blocks. A positive budget blocks once the
        # observed paid amount reaches it.
        limit = float(amount)
        exceeded = observed > 0 if limit == 0 else observed >= limit
        if exceeded:
            blocking.append({"scope": scope, "budget_type": budget.get("budget_type"), "skus": sorted(skus), "observed_month_usd": round(observed, 4), "budget_amount_usd": limit})

    return {
        "status": "blocked" if blocking else "eligible",
        "blocking": bool(blocking),
        "reason": "github_actions_hard_budget_reached" if blocking else "no_observed_enforced_actions_budget_exhausted",
        "blocking_budgets": blocking,
        "applicable_actions_budgets": applicable,
        "observed_month_usage_usd_by_sku": {k: round(v, 4) for k, v in sorted(amounts.items())},
        "usage_period": "calendar_month",
        "billing_payment_status": "not_exposed_by_this_monitor",
    }


def write_state(account: dict[str, Any], error: str | None = None) -> dict[str, Any]:
    now = int(time.time())
    state = {
        "schema_version": 1,
        "provider": "github",
        "organization": ORG,
        "source": "github_rest.billing_budgets_and_usage_summary",
        "observed_at": datetime.now(timezone.utc).isoformat(),
        "observed_at_unix": now,
        "expires_at_unix": now + TTL,
        "ttl_seconds": TTL,
        "account_status": account.get("status", "unknown"),
        "eligible": account.get("status") == "eligible",
        "blocked": account.get("blocking"),
        "reason": account.get("reason", "account_check_failed_closed"),
        "evidence": account,
        "error_class": error,
    }
    STATE_FILE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE_FILE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(state, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    # Snapshot contains policy/usage metadata only; the router user must be able
    # to read it. Root-only files would make every GitHub account check unknown.
    os.chmod(tmp, 0o640)
    group_name = os.environ.get("CI_RUNNER_GITHUB_STATE_GROUP", "sebille")
    try:
        import grp
        os.chown(tmp, 0, grp.getgrnam(group_name).gr_gid)
    except KeyError:
        pass
    os.replace(tmp, STATE_FILE)
    return state


def poll_once() -> dict[str, Any]:
    token = load_token()
    budgets = get_all_budgets(token)
    usage = get_monthly_usage(token)
    account = evaluate_account(budgets, usage)
    return write_state(account)


def poll_fail_closed(error: Exception) -> dict[str, Any]:
    return write_state({"status": "unknown", "blocking": None, "reason": "account_check_failed_closed"}, type(error).__name__ + ":" + str(error)[:80])


def main() -> int:
    once = "--once" in sys.argv
    while True:
        try:
            state = poll_once()
            print("github_account_status=" + str(state["account_status"]) + " eligible=" + str(state["eligible"]))
        except Exception as error:  # noqa: BLE001 - monitor must persist unknown on any failure
            state = poll_fail_closed(error)
            print("github_account_status=unknown eligible=False error=" + str(state["error_class"]), file=sys.stderr)
        if once:
            return 0 if state["account_status"] != "unknown" else 1
        time.sleep(max(15, int(os.environ.get("CI_RUNNER_GITHUB_POLL_SECONDS", "60"))))


if __name__ == "__main__":
    raise SystemExit(main())
