// Scenario tests for provider-neutral admission + reservations. These exercise
// the same logic as the HTTP handlers but run offline with deterministic
// fixtures and a real SQLite lease store.

use std::sync::Arc;

use ci_router::leases::{LeaseStore, ReserveOutcome};
use ci_router::providers::{AccountStatus, InfrastructureStatus, build_snapshot};
use ci_router::settings::Settings;
use serde_json::{Value, json};

fn settings() -> Settings {
    Settings {
        audience: "urn:n0safe:ci-router".to_string(),
        owner: "n0safe-labs".to_string(),
        owner_id: "355735050".to_string(),
        allowed_events: ["push", "pull_request", "schedule", "workflow_dispatch"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        health_file: "/tmp/providers.json".to_string(),
        max_health_age_seconds: 300,
        blacksmith_account_file: "/tmp/blacksmith-account.json".to_string(),
        github_account_file: "/tmp/github-account.json".to_string(),
        max_account_age_seconds: 180,
        provider_priority: vec!["blacksmith".to_string(), "github".to_string()],
        blacksmith_concurrency_limit: 1,
        github_concurrency_limit: 1,
        lease_db: "/tmp/leases.sqlite3".to_string(),
        lease_ttl_seconds: 3600,
        webhook_secret: Some("secret".to_string()),
        bind: "127.0.0.1:8080".to_string(),
    }
}

fn health(blacksmith: &str, github: &str, at: u64) -> Value {
    json!({
        "schema_version": 2,
        "generated_at": at,
        "providers": {
            "blacksmith": {"status": blacksmith, "runner": "blacksmith-2vcpu-ubuntu-2604", "checked_at": at, "reason": "status"},
            "github": {"status": github, "runner": "ubuntu-latest", "checked_at": at, "reason": "status"}
        }
    })
}

fn blacksmith_account(at: u64, status: &str, eligible: bool, blocked: bool) -> Value {
    json!({
        "schema_version": 1,
        "provider": "blacksmith",
        "organization": "n0safe-labs",
        "source": "blacksmith_mcp.list_spend_limits",
        "observed_at_unix": at,
        "expires_at_unix": at + 180,
        "ttl_seconds": 180,
        "account_status": status,
        "eligible": eligible,
        "blocked": blocked,
        "limit_action": "block",
        "limit_configured": true,
        "limit_enforced": true,
        "group": "runners",
        "scope": "org"
    })
}

fn github_account(at: u64, status: &str, eligible: bool, blocked: bool) -> Value {
    json!({
        "schema_version": 1,
        "provider": "github",
        "organization": "n0safe-labs",
        "source": "github_rest.billing_budgets_and_usage_summary",
        "observed_at_unix": at,
        "expires_at_unix": at + 180,
        "ttl_seconds": 180,
        "account_status": status,
        "eligible": eligible,
        "blocked": blocked,
        "reason": if blocked { "github_actions_hard_budget_reached" } else { "no_observed_enforced_budget_exhausted" }
    })
}

fn temp_store() -> Arc<LeaseStore> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ci-router-scenario-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    Arc::new(LeaseStore::open(dir.join("leases.sqlite3").to_str().unwrap()).unwrap())
}

fn admit(
    settings: &Settings,
    store: &LeaseStore,
    health: &Value,
    accounts: (&Option<Value>, &Option<Value>),
    now: u64,
    workflow: &str,
    required_jobs: u32,
) -> Result<(String, String, String), String> {
    // Idempotent replay: return the existing reservation for this workflow
    // attempt before capacity accounting can reject it as "exhausted".
    if let Some(existing) = store.active_by_workflow(workflow, now).unwrap() {
        if existing.required_jobs != required_jobs {
            return Err("conflict".to_string());
        }
        let runner = match existing.provider.as_str() {
            "blacksmith" => "blacksmith-2vcpu-2604".to_string(),
            _ => "ubuntu-latest".to_string(),
        };
        return Ok((existing.provider, runner, existing.lease_id));
    }
    for provider in &settings.provider_priority {
        let account = match provider.as_str() {
            "blacksmith" => accounts.0.as_ref(),
            "github" => accounts.1.as_ref(),
            _ => None,
        };
        let limit = settings.concurrency_limit(provider).unwrap_or_default();
        let reservations = store.active_reserved(provider, now).unwrap_or(0);
        let snapshot = build_snapshot(ci_router::providers::SnapshotInputs {
            provider,
            health,
            account,
            now,
            max_age: settings.max_health_age_seconds,
            max_account_age: settings.max_account_age_seconds,
            concurrency_limit: limit,
            current_reservations: reservations,
        });
        if !snapshot.eligible {
            continue;
        }
        let runner = match provider.as_str() {
            "blacksmith" => "blacksmith-2vcpu-2604".to_string(),
            _ => "ubuntu-latest".to_string(),
        };
        let outcome = store
            .reserve(provider, workflow, required_jobs, limit, 3600, now)
            .unwrap();
        match outcome {
            ReserveOutcome::Reserved(lease) | ReserveOutcome::AlreadyReserved(lease) => {
                return Ok((provider.clone(), runner, lease.lease_id));
            }
            ReserveOutcome::CapacityExhausted => continue,
            ReserveOutcome::ClosedLease => return Err("lease_closed".to_string()),
            ReserveOutcome::Conflict => return Err("conflict".to_string()),
        }
    }
    Err("no_eligible_provider".to_string())
}

#[test]
fn scenario_a_blacksmith_healthy_eligible_capacity_is_selected() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = Some(github_account(1000, "eligible", true, false));
    let (provider, _, _) = admit(&s, &store, &h, (&bs, &gh), 1010, "run-a", 1).unwrap();
    assert_eq!(provider, "blacksmith");
}

#[test]
fn scenario_b_blacksmith_infra_unavailable_github_is_selected() {
    let s = settings();
    let store = temp_store();
    let h = health("blocked", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = Some(github_account(1000, "eligible", true, false));
    let (provider, _, _) = admit(&s, &store, &h, (&bs, &gh), 1010, "run-b", 1).unwrap();
    assert_eq!(provider, "github");
}

#[test]
fn scenario_c_blacksmith_healthy_but_account_blocked_is_rejected() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "blocked", false, true));
    let gh = None;
    let result = admit(&s, &store, &h, (&bs, &gh), 1010, "run-c", 1);
    assert!(result.is_err());
}

#[test]
fn scenario_d_blacksmith_no_capacity_is_rejected() {
    let s = settings();
    let mut s2 = s.clone();
    s2.blacksmith_concurrency_limit = 1;
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = None;
    // Occupy the single slot with another workflow.
    let _ = admit(&s2, &store, &h, (&bs, &gh), 1010, "run-other", 1).unwrap();
    let result = admit(&s2, &store, &h, (&bs, &gh), 1010, "run-d", 1);
    assert!(result.is_err());
    assert_eq!(store.active_reserved("blacksmith", 1010).unwrap(), 1);
}

#[test]
fn scenario_e_all_providers_unavailable_fails_clearly() {
    let s = settings();
    let store = temp_store();
    let h = health("blocked", "blocked", 1000);
    let bs = Some(blacksmith_account(1000, "blocked", false, true));
    let gh = Some(github_account(1000, "blocked", false, true));
    assert_eq!(
        admit(&s, &store, &h, (&bs, &gh), 1010, "run-e", 1),
        Err("no_eligible_provider".to_string())
    );
    assert_eq!(store.count_active(1010).unwrap(), 0);
}

#[test]
fn scenario_f_two_workflows_racing_for_last_slot_only_one_wins() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = None;
    let first = admit(&s, &store, &h, (&bs, &gh), 1010, "run-f1", 1);
    let second = admit(&s, &store, &h, (&bs, &gh), 1010, "run-f2", 1);
    assert!(first.is_ok());
    assert!(second.is_err());
    assert_eq!(store.active_reserved("blacksmith", 1010).unwrap(), 1);
}

#[test]
fn scenario_g_rerun_same_attempt_is_idempotent() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = None;
    let (p1, _, l1) = admit(&s, &store, &h, (&bs, &gh), 1010, "run-g", 1).unwrap();
    // A rerun of the same attempt reuses the active reservation even though the
    // provider now reports zero free capacity after the first reservation.
    let (p2, _, l2) = admit(&s, &store, &h, (&bs, &gh), 1011, "run-g", 1).unwrap();
    assert_eq!(p1, p2);
    assert_eq!(l1, l2);
    assert_eq!(store.active_reserved("blacksmith", 1011).unwrap(), 1);
}

#[test]
fn scenario_h_completion_or_cancel_releases_reservation() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = None;
    let _ = admit(&s, &store, &h, (&bs, &gh), 1010, "run-h", 1).unwrap();
    assert!(store.release_by_workflow("run-h", 1011).unwrap());
    assert_eq!(store.active_reserved("blacksmith", 1011).unwrap(), 0);
    assert!(admit(&s, &store, &h, (&bs, &gh), 1012, "run-h2", 1).is_ok());
}

#[test]
fn scenario_i_restart_keeps_reservations_and_expires_abandoned() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let gh = None;
    let (_, _, lease_id) = admit(&s, &store, &h, (&bs, &gh), 1010, "run-i", 1).unwrap();
    // Simulate a restart by reopening the same SQLite file.
    let reopened = LeaseStore::open(store.path()).unwrap();
    assert_eq!(reopened.active_reserved("blacksmith", 1011).unwrap(), 1);
    assert_eq!(reopened.get(&lease_id).unwrap().unwrap().state, "active");
    // Abandoned lease expires safely at its TTL.
    assert_eq!(
        reopened
            .active_reserved("blacksmith", 1010 + 3600 + 1)
            .unwrap(),
        0
    );
    let _ = reopened.expire_abandoned(1010 + 3601).unwrap();
}

#[test]
fn stale_snapshot_and_unknown_account_are_never_eligible() {
    let s = settings();
    let store = temp_store();
    let stale_health = health("healthy", "healthy", 1000);
    let fresh_account = Some(blacksmith_account(1000, "eligible", true, false));
    assert!(
        admit(
            &s,
            &store,
            &stale_health,
            (&fresh_account, &None),
            1400,
            "run-stale",
            1
        )
        .is_err()
    );
    let fresh_health = health("healthy", "healthy", 1400);
    let stale_account = Some(blacksmith_account(1000, "eligible", true, false));
    assert!(
        admit(
            &s,
            &store,
            &fresh_health,
            (&stale_account, &None),
            1410,
            "run-stale-acct",
            1
        )
        .is_err()
    );
    let unknown_account = Some(blacksmith_account(1400, "unknown", false, false));
    assert!(
        admit(
            &s,
            &store,
            &fresh_health,
            (&unknown_account, &None),
            1410,
            "run-unknown",
            1
        )
        .is_err()
    );
}

#[test]
fn missing_account_snapshot_blocks_provider() {
    let s = settings();
    let store = temp_store();
    let h = health("healthy", "healthy", 1000);
    let result = admit(&s, &store, &h, (&None, &None), 1010, "run-no-account", 1);
    assert!(result.is_err());
}

#[test]
fn provider_health_and_lease_status_types_are_strict() {
    let h = health("healthy", "healthy", 1000);
    let bs = Some(blacksmith_account(1000, "eligible", true, false));
    let snap = build_snapshot(ci_router::providers::SnapshotInputs {
        provider: "blacksmith",
        health: &h,
        account: bs.as_ref(),
        now: 1010,
        max_age: 300,
        max_account_age: 180,
        concurrency_limit: 1,
        current_reservations: 0,
    });
    assert_eq!(snap.infrastructure_status, InfrastructureStatus::Healthy);
    assert_eq!(snap.account_status, AccountStatus::Eligible);
    assert!(snap.eligible);
    assert_eq!(snap.available_capacity, Some(1));
}
