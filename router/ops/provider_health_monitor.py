#!/usr/bin/env python3
"""Poll provider status APIs and publish an atomic, fail-closed health snapshot.

Blacksmith's incident.io response is joined by component_id:
  {"summary": {"components": [...], "affected_components": [...],
               "ongoing_incidents": [...], "scheduled_maintenances": [...]}}
Components absent from affected_components are operational. Blacksmith account
eligibility remains a separate administrative gate.
"""
from __future__ import annotations

import json
import os
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

BLACKSMITH_STATUS_URL = "https://status.blacksmith.sh/proxy/status.blacksmith.sh"
GITHUB_COMPONENTS_URL = "https://www.githubstatus.com/api/v2/components.json"
VALID_ACCOUNT_STATES = {"eligible", "blocked", "unknown"}
OPERATIONAL = {"operational", "up", "healthy"}
DEGRADED = {"degraded_performance", "partial_outage", "minor_outage", "degraded", "minor", "under_maintenance", "maintenance", "limited", "performance_issues"}
BLOCKED = {"major_outage", "critical_outage", "major", "critical", "down", "outage"}
KNOWN_AFFECTED = OPERATIONAL | DEGRADED | BLOCKED | {"unknown"}
X86_REGIONS = ("us-west x86", "us-east x86", "eu-central x86", "eu-west x86")
DEPENDENCIES = ("api", "github actions", "github api requests")
ACTIVE_MAINTENANCE_STATES = {"in_progress", "active", "ongoing"}


def env_int(name: str, default: int, minimum: int, maximum: int) -> int:
    try:
        value = int(os.environ.get(name, str(default)))
    except (TypeError, ValueError):
        return default
    return max(minimum, min(maximum, value))


def fetch_json(url: str, timeout: int) -> Any:
    request = urllib.request.Request(url, headers={"Accept": "application/json", "User-Agent": "n0safe-ci-control-plane/1.2"}, method="GET")
    with urllib.request.urlopen(request, timeout=timeout) as response:
        if response.status != 200:
            raise RuntimeError(f"status page returned HTTP {response.status}")
        content_type = response.headers.get("Content-Type", "").lower()
        if "json" not in content_type:
            raise RuntimeError(f"status page returned non-JSON content type: {content_type or 'missing'}")
        raw = response.read(2 * 1024 * 1024)
        if len(raw) >= 2 * 1024 * 1024:
            raise RuntimeError("status page response exceeded 2 MiB limit")
        value = json.loads(raw.decode("utf-8"))
        if not isinstance(value, dict):
            raise RuntimeError("status page JSON root must be an object")
        return value


def normalize_status(value: Any) -> str:
    if not isinstance(value, str):
        return "unknown"
    return value.strip().casefold().replace(" ", "_").replace("-", "_")


def normalize_name(value: Any) -> str:
    if not isinstance(value, str):
        return ""
    return " ".join(value.strip().casefold().split())


def flatten_components(items: list[Any]) -> list[dict[str, Any]]:
    flattened: list[dict[str, Any]] = []
    for component in items:
        if not isinstance(component, dict):
            raise RuntimeError("component catalogue contains a non-object entry")
        flattened.append(component)
        children = component.get("children", [])
        if children is None:
            children = []
        if not isinstance(children, list):
            raise RuntimeError("component children must be an array")
        flattened.extend(flatten_components(children))
    return flattened


def status_class(status: str) -> str:
    normalized = normalize_status(status)
    if normalized in OPERATIONAL:
        return "healthy"
    if normalized in DEGRADED:
        return "degraded"
    if normalized in BLOCKED:
        return "blocked"
    return "unknown"


def incident_impact(incident: dict[str, Any]) -> str:
    impact = normalize_status(incident.get("impact"))
    if impact in {"major", "critical", "major_outage", "critical_outage"}:
        return "blocked"
    if impact in {"minor", "partial", "partial_outage", "minor_outage", "degraded", "degraded_performance", "maintenance", "under_maintenance"}:
        return "degraded"
    if impact in {"none", "informational", "info", ""}:
        return "healthy"
    return "unknown"


def classify_blacksmith(payload: Any) -> tuple[str, str, dict[str, Any]]:
    if not isinstance(payload, dict) or not isinstance(payload.get("summary"), dict):
        raise RuntimeError("Blacksmith status response has no summary object")
    summary = payload["summary"]
    if normalize_name(summary.get("name")) != "blacksmith":
        raise RuntimeError("status response does not identify the Blacksmith page")
    raw_components = summary.get("components")
    if not isinstance(raw_components, list) or not raw_components:
        raise RuntimeError("Blacksmith summary has no component catalogue")
    components = flatten_components(raw_components)

    by_id: dict[str, dict[str, Any]] = {}
    ids_by_name: dict[str, list[str]] = {}
    for component in components:
        component_id, name = component.get("id"), component.get("name")
        if not isinstance(component_id, str) or not component_id.strip():
            raise RuntimeError("Blacksmith component is missing a valid id")
        if not isinstance(name, str) or not name.strip():
            raise RuntimeError("Blacksmith component is missing a valid name")
        component_id = component_id.strip()
        if component_id in by_id:
            raise RuntimeError(f"duplicate Blacksmith component id: {component_id}")
        by_id[component_id] = component
        ids_by_name.setdefault(normalize_name(name), []).append(component_id)

    required = (*X86_REGIONS, *DEPENDENCIES)
    missing = [name for name in required if len(ids_by_name.get(name, [])) != 1]
    if missing:
        raise RuntimeError("Blacksmith status catalogue missing or duplicates required components: " + ", ".join(missing))

    affected, incidents, maintenances = (summary.get("affected_components"), summary.get("ongoing_incidents"), summary.get("scheduled_maintenances"))
    if not isinstance(affected, list):
        raise RuntimeError("Blacksmith affected_components must be an array")
    if not isinstance(incidents, list):
        raise RuntimeError("Blacksmith ongoing_incidents must be an array")
    if not isinstance(maintenances, list):
        raise RuntimeError("Blacksmith scheduled_maintenances must be an array")

    affected_by_id: dict[str, str] = {}
    rank = {"healthy": 0, "degraded": 1, "unknown": 2, "blocked": 3}
    for item in affected:
        if not isinstance(item, dict):
            raise RuntimeError("Blacksmith affected component is not an object")
        component_id = item.get("component_id")
        raw_status = normalize_status(item.get("status"))
        if not isinstance(component_id, str) or component_id not in by_id:
            raise RuntimeError("Blacksmith affected component references an unknown component id")
        if raw_status not in KNOWN_AFFECTED:
            raw_status = "unknown"
        classified = status_class(raw_status)
        prior = affected_by_id.get(component_id, "healthy")
        if rank[classified] > rank[prior]:
            affected_by_id[component_id] = classified

    def component_status(name: str) -> str:
        return affected_by_id.get(ids_by_name[name][0], "healthy")

    runner_components = {name: component_status(name) for name in X86_REGIONS}
    dependency_components = {name: component_status(name) for name in DEPENDENCIES}
    if all(value == "blocked" for value in runner_components.values()):
        runner_health = "blocked"
    elif "unknown" in runner_components.values():
        runner_health = "unknown"
    elif any(value != "healthy" for value in runner_components.values()):
        runner_health = "degraded"
    else:
        runner_health = "healthy"

    dependency_values = list(dependency_components.values())
    if "blocked" in dependency_values:
        dependency_health = "blocked"
    elif "unknown" in dependency_values:
        dependency_health = "unknown"
    elif "degraded" in dependency_values:
        dependency_health = "degraded"
    else:
        dependency_health = "healthy"

    if any(not isinstance(item, dict) for item in incidents):
        raise RuntimeError("Blacksmith ongoing incident is not an object")
    incident_impacts = [incident_impact(item) for item in incidents]
    active_maintenance = []
    for item in maintenances:
        if not isinstance(item, dict):
            raise RuntimeError("Blacksmith scheduled maintenance is not an object")
        if normalize_status(item.get("status")) in ACTIVE_MAINTENANCE_STATES:
            active_maintenance.append(item)

    if "blocked" in incident_impacts:
        state, reason = "blocked", "Blacksmith reports an active major or critical incident"
    elif dependency_health == "blocked":
        state, reason = "blocked", "Blacksmith API or GitHub Actions upstream component is reporting an outage"
    elif runner_health == "blocked":
        state, reason = "blocked", "All Blacksmith x86 runner regions are reporting an outage"
    elif "unknown" in incident_impacts or runner_health == "unknown" or dependency_health == "unknown":
        state, reason = "unknown", "Blacksmith incident or required component health could not be established"
    elif "degraded" in incident_impacts or active_maintenance:
        state, reason = "degraded", "Blacksmith reports an active partial incident or maintenance"
    elif runner_health == "degraded":
        state, reason = "degraded", "At least one Blacksmith x86 runner region is degraded or unavailable"
    elif dependency_health == "degraded":
        state, reason = "degraded", "Blacksmith API or GitHub Actions upstream is degraded"
    else:
        state, reason = "healthy", "Blacksmith API, GitHub Actions upstream and all x86 runner regions are operational"

    diagnostics = {
        "status_page": "incident.io", "components_total": len(components),
        "affected_components_total": len(affected), "runner_components": runner_components,
        "dependency_components": dependency_components, "runner_health": runner_health,
        "dependency_health": dependency_health,
        "active_incidents": [str(item.get("name", "incident"))[:160] for item in incidents[:10]],
        "active_maintenances": [str(item.get("name", "maintenance"))[:160] for item in active_maintenance[:10]],
    }
    return state, reason, diagnostics


def component_map(payload: Any) -> dict[str, str]:
    if not isinstance(payload, dict) or not isinstance(payload.get("components"), list):
        raise RuntimeError("GitHub status response has no component list")
    result: dict[str, str] = {}
    for component in flatten_components(payload["components"]):
        if isinstance(component.get("name"), str):
            result[normalize_name(component["name"])] = normalize_status(component.get("status"))
    return result


def classify_github(payload: Any) -> tuple[str, str, dict[str, Any]]:
    components = component_map(payload)
    actions, api_requests = components.get("actions", "unknown"), components.get("api requests", "unknown")
    classes = [status_class(actions), status_class(api_requests)]
    if "blocked" in classes:
        state, reason = "blocked", "GitHub Actions or GitHub API Requests is reporting an outage"
    elif "unknown" in classes:
        state, reason = "unknown", "GitHub Actions/API component health could not be established"
    elif "degraded" in classes:
        state, reason = "degraded", "GitHub Actions or GitHub API Requests is degraded"
    else:
        state, reason = "healthy", "GitHub Actions and GitHub API Requests are operational"
    return state, reason, {"actions_status": actions, "api_requests_status": api_requests}


def build_blacksmith_record(status: str, reason: str, diagnostics: dict[str, Any], checked_at: int, account_eligibility: str | None, runner: str) -> dict[str, Any]:
    gate = (account_eligibility or "unknown").strip().lower()
    if gate not in VALID_ACCOUNT_STATES:
        gate = "unknown"
    if gate == "blocked":
        final_status, final_reason = "blocked", "Blacksmith account eligibility is administratively marked blocked"
    elif gate != "eligible":
        final_status, final_reason = "unknown", "Blacksmith account eligibility is not verified; update CI_ROUTER_BLACKSMITH_ACCOUNT_ELIGIBILITY"
    elif status != "healthy":
        final_status, final_reason = status, reason
    else:
        final_status, final_reason = "healthy", f"{reason}; account eligibility is manually asserted eligible"
    return {"status": final_status, "runner": runner, "account_eligibility": gate, "service_status": status, "reason": final_reason[:240], "checked_at": checked_at, "eligibility_source": "manual-admin-gate", "diagnostics": diagnostics}


def build_github_record(status: str, reason: str, diagnostics: dict[str, Any], checked_at: int, runner: str) -> dict[str, Any]:
    return {"status": status, "runner": runner, "account_eligibility": "not-applicable", "service_status": status, "reason": reason[:240], "checked_at": checked_at, "eligibility_source": "public-status-components", "diagnostics": diagnostics}


def poll_once() -> dict[str, Any]:
    timeout = env_int("CI_ROUTER_HEALTH_TIMEOUT_SECONDS", 8, 1, 20)
    checked_at = int(time.time())
    blacksmith_error = github_error = None
    status_url = os.environ.get("CI_ROUTER_BLACKSMITH_STATUS_URL") or BLACKSMITH_STATUS_URL
    github_url = os.environ.get("CI_ROUTER_GITHUB_COMPONENTS_URL", GITHUB_COMPONENTS_URL)
    try:
        bs_status, bs_reason, bs_diag = classify_blacksmith(fetch_json(status_url, timeout))
    except (OSError, ValueError, RuntimeError, urllib.error.URLError, KeyError, TypeError) as exc:
        bs_status, bs_reason, bs_diag = "unknown", "Blacksmith status check failed", {}
        blacksmith_error = f"{type(exc).__name__}: {exc}"[:240]
    try:
        gh_status, gh_reason, gh_diag = classify_github(fetch_json(github_url, timeout))
    except (OSError, ValueError, RuntimeError, urllib.error.URLError, KeyError, TypeError) as exc:
        gh_status, gh_reason, gh_diag = "unknown", "GitHub status check failed", {}
        github_error = f"{type(exc).__name__}: {exc}"[:240]
    gate = os.environ.get("CI_ROUTER_BLACKSMITH_ACCOUNT_ELIGIBILITY", "unknown")
    bs_runner = os.environ.get("CI_ROUTER_BLACKSMITH_RUNNER", "blacksmith-2vcpu-ubuntu-2604")
    gh_runner = os.environ.get("CI_ROUTER_GITHUB_RUNNER", "ubuntu-latest")
    blacksmith = build_blacksmith_record(bs_status, bs_reason, bs_diag, checked_at, gate, bs_runner)
    github = build_github_record(gh_status, gh_reason, gh_diag, checked_at, gh_runner)
    if blacksmith_error:
        blacksmith["check_error"] = blacksmith_error
    if github_error:
        github["check_error"] = github_error
    return {"schema_version": 2, "generated_at": checked_at, "providers": {"blacksmith": blacksmith, "github": github}}


def write_snapshot(snapshot: dict[str, Any], path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o750)
    tmp = path.with_name(path.name + f".tmp.{os.getpid()}")
    data = json.dumps(snapshot, separators=(",", ":"), sort_keys=True) + "\n"
    with open(tmp, "w", encoding="utf-8") as handle:
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
    os.chmod(tmp, 0o640)
    os.replace(tmp, path)


def main() -> int:
    path = Path(os.environ.get("CI_ROUTER_PROVIDER_HEALTH_FILE", "/srv/ci-router-data/health/providers.json"))
    interval = env_int("CI_ROUTER_HEALTH_INTERVAL_SECONDS", 60, 15, 3600)
    once = "--once" in sys.argv[1:]
    while True:
        snapshot = poll_once()
        write_snapshot(snapshot, path)
        providers = snapshot["providers"]
        print("provider-health: "
              f"blacksmith={providers['blacksmith']['status']} (service={providers['blacksmith']['service_status']}) "
              f"github={providers['github']['status']} snapshot={snapshot['generated_at']}", flush=True)
        if once:
            return 0
        time.sleep(interval)


if __name__ == "__main__":
    raise SystemExit(main())
