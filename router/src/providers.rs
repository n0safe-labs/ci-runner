use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::settings::TRUSTED_OWNER;

pub const BLACKSMITH_RUNNER: &str = "blacksmith-2vcpu-ubuntu-2604";
pub const GITHUB_RUNNER: &str = "ubuntu-latest";

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InfrastructureStatus {
    Healthy,
    Degraded,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Eligible,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CapacityStatus {
    Known,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderSnapshot {
    pub schema_version: u32,
    pub provider_id: String,
    pub infrastructure_status: InfrastructureStatus,
    pub account_status: AccountStatus,
    pub eligible: bool,
    pub blocked: bool,
    pub usage: Value,
    pub budget: Value,
    pub quota: Option<u32>,
    pub concurrency_limit: u32,
    pub current_reservations: u32,
    pub available_capacity: Option<u32>,
    pub capacity_status: CapacityStatus,
    pub supported_profiles: Vec<String>,
    pub checked_at: u64,
    pub expires_at: u64,
    pub reason: String,
}

pub fn unix_time_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn supported_runner(provider: &str, profile: &str) -> Option<&'static str> {
    if profile != "linux-2cpu" {
        return None;
    }
    match provider {
        "blacksmith" => Some(BLACKSMITH_RUNNER),
        "github" => Some(GITHUB_RUNNER),
        _ => None,
    }
}

/// Parse the public provider-health snapshot. Health never implies capacity or
/// account eligibility; it only answers the infrastructure dimension.
pub fn evaluate_infrastructure(
    provider: &str,
    health_snapshot: &Value,
    now: u64,
    max_age: u64,
) -> (InfrastructureStatus, u64, String) {
    let Some(generated_at) = health_snapshot.get("generated_at").and_then(Value::as_u64) else {
        return (
            InfrastructureStatus::Unknown,
            now,
            "health_snapshot_missing_timestamp".to_string(),
        );
    };
    if generated_at > now.saturating_add(60) || now.saturating_sub(generated_at) > max_age {
        return (
            InfrastructureStatus::Unknown,
            generated_at,
            "health_snapshot_stale".to_string(),
        );
    }
    let schema_version = health_snapshot
        .get("schema_version")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if !(1..=2).contains(&schema_version) {
        return (
            InfrastructureStatus::Unknown,
            generated_at,
            "health_snapshot_unsupported_schema".to_string(),
        );
    }
    let Some(candidate) = health_snapshot
        .get("providers")
        .and_then(Value::as_object)
        .and_then(|providers| providers.get(provider))
    else {
        return (
            InfrastructureStatus::Unknown,
            generated_at,
            "provider_health_missing".to_string(),
        );
    };
    if candidate
        .get("checked_at")
        .and_then(Value::as_u64)
        .is_some_and(|checked| {
            checked > now.saturating_add(60) || now.saturating_sub(checked) > max_age
        })
    {
        return (
            InfrastructureStatus::Unknown,
            generated_at,
            "provider_health_check_stale".to_string(),
        );
    }
    let expected_runner = match provider {
        "blacksmith" => BLACKSMITH_RUNNER,
        "github" => GITHUB_RUNNER,
        _ => {
            return (
                InfrastructureStatus::Unknown,
                generated_at,
                "unsupported_provider".to_string(),
            );
        }
    };
    if candidate.get("runner").and_then(Value::as_str) != Some(expected_runner) {
        return (
            InfrastructureStatus::Unknown,
            generated_at,
            "provider_health_runner_mismatch".to_string(),
        );
    }
    let status = match candidate.get("status").and_then(Value::as_str) {
        Some("healthy") => InfrastructureStatus::Healthy,
        Some("degraded") => InfrastructureStatus::Degraded,
        Some("blocked") | Some("down") => InfrastructureStatus::Blocked,
        _ => InfrastructureStatus::Unknown,
    };
    let reason = candidate
        .get("reason")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("provider_health")
        .chars()
        .take(240)
        .collect::<String>();
    (status, generated_at, reason)
}

struct AccountTimestamps;

fn validate_common(
    snapshot: &Value,
    provider: &str,
    now: u64,
    max_age: u64,
) -> Result<AccountTimestamps, String> {
    if snapshot.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err("account_snapshot_unsupported_schema".to_string());
    }
    if snapshot.get("provider").and_then(Value::as_str) != Some(provider) {
        return Err("account_snapshot_provider_mismatch".to_string());
    }
    if snapshot.get("organization").and_then(Value::as_str) != Some(TRUSTED_OWNER) {
        return Err("account_snapshot_organization_mismatch".to_string());
    }
    if snapshot
        .get("error_class")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
    {
        return Err("account_check_failed_closed".to_string());
    }
    let (Some(observed_at), Some(expires_at), Some(ttl)) = (
        snapshot.get("observed_at_unix").and_then(Value::as_u64),
        snapshot.get("expires_at_unix").and_then(Value::as_u64),
        snapshot.get("ttl_seconds").and_then(Value::as_u64),
    ) else {
        return Err("account_snapshot_missing_timestamps".to_string());
    };
    if !(30..=3600).contains(&ttl)
        || expires_at <= now
        || expires_at <= observed_at
        || expires_at > observed_at.saturating_add(ttl)
        || observed_at > now.saturating_add(60)
        || now.saturating_sub(observed_at) > max_age
    {
        return Err("account_snapshot_stale_or_expired".to_string());
    }
    let _ = (observed_at, expires_at);
    Ok(AccountTimestamps)
}

/// Evaluate an account/budget snapshot. `None` (missing file) is never eligible.
pub fn evaluate_account(
    provider: &str,
    account_snapshot: Option<&Value>,
    now: u64,
    max_age: u64,
) -> (AccountStatus, u64, String, Value) {
    let Some(snapshot) = account_snapshot else {
        return (
            AccountStatus::Unknown,
            now,
            "account_snapshot_missing".to_string(),
            Value::Null,
        );
    };
    if let Err(reason) = validate_common(snapshot, provider, now, max_age) {
        return (AccountStatus::Unknown, now, reason, Value::Null);
    }
    let observed_at = snapshot["observed_at_unix"].as_u64().unwrap_or(now);
    let evidence = snapshot.get("evidence").cloned().unwrap_or(Value::Null);
    let common_blocked = snapshot.get("blocked").and_then(Value::as_bool);
    let common_eligible = snapshot.get("eligible").and_then(Value::as_bool);
    let account_status = snapshot
        .get("account_status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let reason = snapshot
        .get("reason")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("account_check_missing_reason")
        .chars()
        .take(240)
        .collect::<String>();

    match provider {
        "blacksmith" => {
            let limit_action = snapshot.get("limit_action").and_then(Value::as_str);
            let limit_configured = snapshot.get("limit_configured").and_then(Value::as_bool);
            let limit_enforced = snapshot.get("limit_enforced").and_then(Value::as_bool);
            if snapshot.get("group").and_then(Value::as_str) != Some("runners")
                || snapshot.get("scope").and_then(Value::as_str) != Some("org")
                || !matches!(limit_action, Some("block" | "notify"))
                || limit_configured.is_none()
                || limit_enforced.is_none()
            {
                return (
                    AccountStatus::Unknown,
                    observed_at,
                    "blacksmith_account_snapshot_invalid".to_string(),
                    evidence,
                );
            }
        }
        "github" => {}
        _ => {
            return (
                AccountStatus::Unknown,
                observed_at,
                "unsupported_provider".to_string(),
                evidence,
            );
        }
    }

    match (account_status, common_eligible, common_blocked) {
        ("eligible", Some(true), Some(false)) => {
            (AccountStatus::Eligible, observed_at, reason, evidence)
        }
        ("blocked", Some(false), Some(true)) => {
            (AccountStatus::Blocked, observed_at, reason, evidence)
        }
        _ => (
            AccountStatus::Unknown,
            observed_at,
            "account_snapshot_not_eligible".to_string(),
            evidence,
        ),
    }
}

pub struct SnapshotInputs<'a> {
    pub provider: &'a str,
    pub health: &'a Value,
    pub account: Option<&'a Value>,
    pub now: u64,
    pub max_age: u64,
    pub max_account_age: u64,
    pub concurrency_limit: u32,
    pub current_reservations: u32,
}

pub fn build_snapshot(input: SnapshotInputs<'_>) -> ProviderSnapshot {
    let SnapshotInputs {
        provider,
        health,
        account,
        now,
        max_age,
        max_account_age,
        concurrency_limit,
        current_reservations,
    } = input;
    let (infra_status, health_checked_at, health_reason) =
        evaluate_infrastructure(provider, health, now, max_age);
    let (account_status, account_checked_at, account_reason, evidence) =
        evaluate_account(provider, account, now, max_account_age);
    let account_ok = account_status == AccountStatus::Eligible;
    let infra_ok = infra_status == InfrastructureStatus::Healthy;
    let available = concurrency_limit.saturating_sub(current_reservations);
    let profile_supported = supported_runner(provider, "linux-2cpu").is_some();
    let eligible = infra_ok && account_ok && profile_supported && available > 0;
    let reason = if !infra_ok {
        format!("infrastructure_{:?}:{}", infra_status, health_reason).to_lowercase()
    } else if !account_ok {
        format!("account_{:?}:{}", account_status, account_reason).to_lowercase()
    } else if available == 0 {
        "capacity_exhausted".to_string()
    } else if !profile_supported {
        "profile_unsupported".to_string()
    } else {
        "infrastructure_healthy_account_eligible_capacity_available".to_string()
    };
    let account_status_for_snapshot = account_status.clone();
    ProviderSnapshot {
        schema_version: SCHEMA_VERSION,
        provider_id: provider.to_string(),
        infrastructure_status: infra_status,
        account_status: account_status_for_snapshot,
        eligible,
        blocked: account_status == AccountStatus::Blocked,
        usage: evidence
            .get("observed_month_usage_usd_by_sku")
            .cloned()
            .unwrap_or(Value::Null),
        budget: evidence
            .get("applicable_actions_budgets")
            .cloned()
            .unwrap_or(Value::Null),
        quota: Some(concurrency_limit),
        concurrency_limit,
        current_reservations,
        available_capacity: Some(available),
        capacity_status: CapacityStatus::Known,
        supported_profiles: vec!["linux-2cpu".to_string()],
        checked_at: health_checked_at.max(account_checked_at),
        expires_at: now + max_account_age.min(max_age),
        reason,
    }
}
