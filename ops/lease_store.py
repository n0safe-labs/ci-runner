"""Atomic SQLite capacity reservations for one CI workflow per provider.

The caller must validate provider snapshots before calling reserve(). The limit
passed to reserve must be the configured/authoritative provider-wide limit.
"""
from __future__ import annotations

import sqlite3
import time
import uuid
from dataclasses import dataclass
from pathlib import Path


class LeaseConflict(RuntimeError):
    pass


@dataclass(frozen=True)
class Lease:
    lease_id: str
    workflow_run_id: str
    provider: str
    required_jobs: int
    created_at: int
    expires_at: int
    state: str


class LeaseStore:
    def __init__(self, path: str | Path):
        self.path = str(path)
        Path(self.path).parent.mkdir(parents=True, exist_ok=True)
        with self._connect() as db:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("""
                CREATE TABLE IF NOT EXISTS leases (
                    lease_id TEXT PRIMARY KEY,
                    workflow_run_id TEXT NOT NULL UNIQUE,
                    provider TEXT NOT NULL,
                    required_jobs INTEGER NOT NULL CHECK(required_jobs > 0),
                    created_at INTEGER NOT NULL,
                    expires_at INTEGER NOT NULL,
                    state TEXT NOT NULL CHECK(state IN ('active','released','expired'))
                )
            """)
            db.execute("CREATE INDEX IF NOT EXISTS idx_leases_provider_active ON leases(provider, state, expires_at)")

    def _connect(self) -> sqlite3.Connection:
        db = sqlite3.connect(self.path, timeout=10, isolation_level=None)
        db.execute("PRAGMA busy_timeout=10000")
        db.row_factory = sqlite3.Row
        return db

    @staticmethod
    def _to_lease(row: sqlite3.Row) -> Lease:
        return Lease(**dict(row))

    def reserve(
        self,
        provider: str,
        workflow_run_id: str,
        required_jobs: int,
        capacity_limit: int,
        *,
        ttl_seconds: int = 3600,
        now: int | None = None,
    ) -> Lease | None:
        if not provider or not workflow_run_id:
            raise ValueError("provider and workflow_run_id are required")
        if required_jobs < 1 or capacity_limit < 1 or ttl_seconds < 30:
            raise ValueError("required_jobs, capacity_limit or ttl_seconds is invalid")
        now = int(time.time()) if now is None else int(now)
        expires = now + ttl_seconds
        db = self._connect()
        try:
            db.execute("BEGIN IMMEDIATE")
            db.execute("UPDATE leases SET state='expired' WHERE state='active' AND expires_at <= ?", (now,))
            existing = db.execute(
                "SELECT * FROM leases WHERE workflow_run_id = ?", (workflow_run_id,)
            ).fetchone()
            if existing is not None:
                lease = self._to_lease(existing)
                if lease.state == "active" and lease.expires_at > now:
                    if lease.provider != provider or lease.required_jobs != required_jobs:
                        raise LeaseConflict("workflow_run_already_reserved_with_different_request")
                    db.execute("COMMIT")
                    return lease
                raise LeaseConflict("workflow_run_lease_already_closed")

            row = db.execute(
                "SELECT COALESCE(SUM(required_jobs), 0) AS reserved "
                "FROM leases WHERE provider = ? AND state = 'active' AND expires_at > ?",
                (provider, now),
            ).fetchone()
            reserved = int(row["reserved"])
            if reserved + required_jobs > capacity_limit:
                db.execute("COMMIT")
                return None

            lease_id = str(uuid.uuid4())
            db.execute(
                "INSERT INTO leases (lease_id, workflow_run_id, provider, required_jobs, created_at, expires_at, state) "
                "VALUES (?, ?, ?, ?, ?, ?, 'active')",
                (lease_id, workflow_run_id, provider, required_jobs, now, expires),
            )
            row = db.execute("SELECT * FROM leases WHERE lease_id = ?", (lease_id,)).fetchone()
            db.execute("COMMIT")
            return self._to_lease(row)
        except Exception:
            if db.in_transaction:
                db.execute("ROLLBACK")
            raise
        finally:
            db.close()

    def heartbeat(self, lease_id: str, *, ttl_seconds: int = 3600, now: int | None = None) -> bool:
        if ttl_seconds < 30:
            raise ValueError("ttl_seconds must be at least 30")
        now = int(time.time()) if now is None else int(now)
        with self._connect() as db:
            cursor = db.execute(
                "UPDATE leases SET expires_at = ? WHERE lease_id = ? AND state = 'active' AND expires_at > ?",
                (now + ttl_seconds, lease_id, now),
            )
            return cursor.rowcount == 1

    def release(self, lease_id: str, *, now: int | None = None) -> bool:
        now = int(time.time()) if now is None else int(now)
        with self._connect() as db:
            cursor = db.execute(
                "UPDATE leases SET state = 'released', expires_at = ? WHERE lease_id = ? AND state = 'active'",
                (now, lease_id),
            )
            return cursor.rowcount == 1

    def active_reserved(self, provider: str, *, now: int | None = None) -> int:
        now = int(time.time()) if now is None else int(now)
        with self._connect() as db:
            row = db.execute(
                "SELECT COALESCE(SUM(required_jobs), 0) AS reserved FROM leases "
                "WHERE provider = ? AND state = 'active' AND expires_at > ?",
                (provider, now),
            ).fetchone()
            return int(row["reserved"])

    def get(self, lease_id: str) -> Lease | None:
        with self._connect() as db:
            row = db.execute("SELECT * FROM leases WHERE lease_id = ?", (lease_id,)).fetchone()
            return self._to_lease(row) if row else None
