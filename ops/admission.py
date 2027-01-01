"""Provider-neutral strict admission primitives.

Capacity reservation is deliberately injected as a callback: a read-only snapshot
check alone is not atomic and must never be treated as a reservation.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Callable


@dataclass(frozen=True)
class Decision:
    provider: str
    runner: str
    lease_id: str
    reason: str


class NoEligibleProvider(RuntimeError):
    pass


def snapshot_is_fresh(snapshot: dict[str, Any], *, now: int, max_age: int, org: str) -> bool:
    if snapshot.get("schema_version") != 1 or snapshot.get("organization") != org:
        return False
    observed = snapshot.get("observed_at_unix")
    expires = snapshot.get("expires_at_unix")
    if not isinstance(observed, int) or not isinstance(expires, int):
        return False
    return observed <= now + 60 and now - observed <= max_age and expires > now and expires > observed


def provider_passes(snapshot: dict[str, Any], *, now: int, max_age: int, org: str, required_jobs: int) -> bool:
    if required_jobs < 1 or not snapshot_is_fresh(snapshot, now=now, max_age=max_age, org=org):
        return False
    infra = snapshot.get("infrastructure", {})
    account = snapshot.get("account", {})
    capacity = snapshot.get("capacity", {})
    if infra.get("status") != "healthy":
        return False
    if account.get("status") != "eligible" or account.get("blocking") is not False:
        return False
    if capacity.get("status") != "known":
        return False
    available = capacity.get("available")
    if not isinstance(available, int) or available < required_jobs:
        return False
    return True


def select_one(
    snapshots: dict[str, dict[str, Any]],
    *,
    priority: list[tuple[str, str]],
    now: int,
    max_age: int,
    organization: str,
    required_jobs: int,
    reserve: Callable[[str, int], str | None],
) -> Decision:
    """Select and atomically reserve exactly one provider. reserve must be transactional."""
    for provider, runner in priority:
        snapshot = snapshots.get(provider)
        if not isinstance(snapshot, dict):
            continue
        if not provider_passes(snapshot, now=now, max_age=max_age, org=organization, required_jobs=required_jobs):
            continue
        lease_id = reserve(provider, required_jobs)
        if lease_id:
            return Decision(provider, runner, lease_id, "health_account_and_capacity_reserved")
    raise NoEligibleProvider("no_provider_passed_strict_admission")
