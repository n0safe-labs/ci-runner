use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub lease_id: String,
    pub workflow_run_key: String,
    pub provider: String,
    pub required_jobs: u32,
    pub created_at: u64,
    pub expires_at: u64,
    pub state: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReserveOutcome {
    Reserved(Lease),
    AlreadyReserved(Lease),
    CapacityExhausted,
    ClosedLease,
    Conflict,
}

pub struct LeaseStore {
    path: String,
}

impl LeaseStore {
    pub fn open(path: &str) -> Result<Self> {
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(parent)?;
        }
        let store = Self {
            path: path.to_string(),
        };
        let db = store.connect()?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS leases (
                 lease_id TEXT PRIMARY KEY,
                 workflow_run_key TEXT NOT NULL UNIQUE,
                 provider TEXT NOT NULL,
                 required_jobs INTEGER NOT NULL CHECK(required_jobs > 0),
                 created_at INTEGER NOT NULL,
                 expires_at INTEGER NOT NULL,
                 state TEXT NOT NULL CHECK(state IN ('active','released','expired'))
             );
             CREATE INDEX IF NOT EXISTS idx_leases_provider_active
                 ON leases(provider, state, expires_at);",
        )?;
        Ok(store)
    }

    fn connect(&self) -> Result<Connection> {
        let db = Connection::open(&self.path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        Ok(db)
    }

    fn row_to_lease(row: &rusqlite::Row<'_>) -> rusqlite::Result<Lease> {
        Ok(Lease {
            lease_id: row.get(0)?,
            workflow_run_key: row.get(1)?,
            provider: row.get(2)?,
            required_jobs: row.get::<_, i64>(3)? as u32,
            created_at: row.get::<_, i64>(4)? as u64,
            expires_at: row.get::<_, i64>(5)? as u64,
            state: row.get(6)?,
        })
    }

    /// Atomically reserve capacity for exactly one workflow attempt. Repeated
    /// requests for the same workflow attempt are idempotent; a request for a
    /// different provider/job count on an existing lease is a conflict.
    pub fn reserve(
        &self,
        provider: &str,
        workflow_run_key: &str,
        required_jobs: u32,
        capacity_limit: u32,
        ttl_seconds: u64,
        now: u64,
    ) -> Result<ReserveOutcome> {
        if provider.is_empty() || workflow_run_key.is_empty() {
            anyhow::bail!("provider and workflow_run_key are required");
        }
        if required_jobs == 0
            || capacity_limit == 0
            || ttl_seconds < 30
            || required_jobs > capacity_limit
        {
            anyhow::bail!("invalid reservation request");
        }
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE leases SET state='expired' WHERE state='active' AND expires_at <= ?1",
            params![now as i64],
        )?;
        let existing: Option<Lease> = tx
            .query_row(
                "SELECT lease_id, workflow_run_key, provider, required_jobs, created_at, expires_at, state
                 FROM leases WHERE workflow_run_key = ?1",
                params![workflow_run_key],
                Self::row_to_lease,
            )
            .optional()?;
        if let Some(lease) = existing {
            if lease.state == "active" && lease.expires_at > now {
                if lease.provider != provider || lease.required_jobs != required_jobs {
                    tx.commit()?;
                    return Ok(ReserveOutcome::Conflict);
                }
                tx.commit()?;
                return Ok(ReserveOutcome::AlreadyReserved(lease));
            }
            tx.commit()?;
            return Ok(ReserveOutcome::ClosedLease);
        }
        let reserved: i64 = tx.query_row(
            "SELECT COALESCE(SUM(required_jobs), 0) FROM leases
             WHERE provider = ?1 AND state = 'active' AND expires_at > ?2",
            params![provider, now as i64],
            |row| row.get(0),
        )?;
        if reserved + i64::from(required_jobs) > i64::from(capacity_limit) {
            tx.commit()?;
            return Ok(ReserveOutcome::CapacityExhausted);
        }
        let lease_id = uuid_v4(&tx)?;
        tx.execute(
            "INSERT INTO leases (lease_id, workflow_run_key, provider, required_jobs, created_at, expires_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active')",
            params![
                lease_id,
                workflow_run_key,
                provider,
                required_jobs,
                now as i64,
                now.saturating_add(ttl_seconds) as i64
            ],
        )?;
        let lease: Lease = tx.query_row(
            "SELECT lease_id, workflow_run_key, provider, required_jobs, created_at, expires_at, state
             FROM leases WHERE lease_id = ?1",
            params![lease_id],
            Self::row_to_lease,
        )?;
        tx.commit()?;
        Ok(ReserveOutcome::Reserved(lease))
    }

    pub fn active_reserved(&self, provider: &str, now: u64) -> Result<u32> {
        let db = self.connect()?;
        let reserved: i64 = db.query_row(
            "SELECT COALESCE(SUM(required_jobs), 0) FROM leases
             WHERE provider = ?1 AND state = 'active' AND expires_at > ?2",
            params![provider, now as i64],
            |row| row.get(0),
        )?;
        Ok(reserved.max(0) as u32)
    }

    pub fn active_by_workflow(&self, workflow_run_key: &str, now: u64) -> Result<Option<Lease>> {
        let db = self.connect()?;
        Ok(db
            .query_row(
                "SELECT lease_id, workflow_run_key, provider, required_jobs, created_at, expires_at, state
                 FROM leases WHERE workflow_run_key = ?1 AND state = 'active' AND expires_at > ?2",
                params![workflow_run_key, now as i64],
                Self::row_to_lease,
            )
            .optional()?)
    }

    pub fn get(&self, lease_id: &str) -> Result<Option<Lease>> {
        let db = self.connect()?;
        Ok(db
            .query_row(
                "SELECT lease_id, workflow_run_key, provider, required_jobs, created_at, expires_at, state
                 FROM leases WHERE lease_id = ?1",
                params![lease_id],
                Self::row_to_lease,
            )
            .optional()?)
    }

    pub fn release_by_id(&self, lease_id: &str, now: u64) -> Result<bool> {
        let db = self.connect()?;
        let changed = db.execute(
            "UPDATE leases SET state='released', expires_at=?1
             WHERE lease_id = ?2 AND state='active'",
            params![now as i64, lease_id],
        )?;
        Ok(changed == 1)
    }

    pub fn release_by_workflow(&self, workflow_run_key: &str, now: u64) -> Result<bool> {
        let db = self.connect()?;
        let changed = db.execute(
            "UPDATE leases SET state='released', expires_at=?1
             WHERE workflow_run_key = ?2 AND state='active'",
            params![now as i64, workflow_run_key],
        )?;
        Ok(changed == 1)
    }

    pub fn expire_abandoned(&self, now: u64) -> Result<usize> {
        let db = self.connect()?;
        let changed = db.execute(
            "UPDATE leases SET state='expired' WHERE state='active' AND expires_at <= ?1",
            params![now as i64],
        )?;
        Ok(changed)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn count_active(&self, now: u64) -> Result<u32> {
        let db = self.connect()?;
        let count: i64 = db.query_row(
            "SELECT COUNT(*) FROM leases WHERE state='active' AND expires_at > ?1",
            params![now as i64],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u32)
    }
}

/// Generate a random-enough lease id using SQLite's randomblob, avoiding a new
/// dependency while remaining unique across concurrent admissions.
fn uuid_v4(db: &Connection) -> Result<String> {
    let blob: Vec<u8> = db.query_row("SELECT randomblob(16)", [], |row| row.get(0))?;
    let mut hex_bytes = String::with_capacity(36);
    for (index, byte) in blob.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            hex_bytes.push('-');
        }
        // Set UUID v4 version and variant bits.
        let value = match index {
            6 => (byte & 0x0f) | 0x40,
            8 => (byte & 0x3f) | 0x80,
            _ => *byte,
        };
        hex_bytes.push_str(&format!("{value:02x}"));
    }
    Ok(hex_bytes)
}
