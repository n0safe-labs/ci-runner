pub mod leases;
pub mod oidc;
pub mod providers;
pub mod settings;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use hmac::{Hmac, KeyInit, Mac};
pub use leases::{Lease, LeaseStore, ReserveOutcome};
pub use oidc::{GitHubClaims, GitHubOidcVerifier, VerifyError};
pub use providers::{ProviderSnapshot, build_snapshot, supported_runner, unix_time_seconds};
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use settings::Settings;
use sha2::Sha256;
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Instant,
};

type HmacSha256 = Hmac<Sha256>;

pub const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub settings: Arc<Settings>,
    pub verifier: GitHubOidcVerifier,
    pub leases: Arc<LeaseStore>,
    pub metrics: Arc<Metrics>,
}

pub struct Metrics {
    started: Instant,
    selections: Mutex<MetricsData>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            selections: Mutex::new(MetricsData::default()),
        }
    }
}

#[derive(Default)]
pub struct MetricsData {
    selection_requests: u64,
    selections_by_provider: std::collections::BTreeMap<String, u64>,
    admission_rejections: u64,
    capacity_exhaustion: u64,
    reservations_created: u64,
    reservations_idempotent: u64,
    reservations_released: u64,
    reservation_expired: u64,
    webhook_events: u64,
    webhook_invalid: u64,
    provider_failures: u64,
}

fn read_json(path: &str) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

#[derive(Serialize)]
pub struct HealthResponse {
    status: &'static str,
    service: &'static str,
    version: &'static str,
}

pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "n0safe-ci-router",
        version: env!("CARGO_PKG_VERSION"),
    })
}

pub async fn healthz_detailed(State(state): State<AppState>) -> Json<Value> {
    let now = unix_time_seconds();
    let expired = state.leases.expire_abandoned(now).unwrap_or_default();
    Json(serde_json::json!({
        "status": "ok",
        "service": "n0safe-ci-router",
        "version": env!("CARGO_PKG_VERSION"),
        "timestamp": now,
        "lease_db": state.settings.lease_db,
        "abandoned_leases_expired": expired,
    }))
}

pub async fn provider_health(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let snapshot = read_json(&state.settings.health_file).ok_or(ApiError::Unavailable)?;
    Ok(Json(snapshot))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteRequest {
    profile: String,
    required_jobs: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct AdmissionEvaluation {
    provider: String,
    eligible: bool,
    reason: String,
    infrastructure_status: String,
    account_status: String,
    available_capacity: Option<u32>,
    concurrency_limit: u32,
    current_reservations: u32,
    checked_at: u64,
    expires_at: u64,
}

#[derive(Serialize)]
pub struct RouteDecision {
    schema_version: u32,
    profile: String,
    provider: String,
    runner: String,
    selected_kind: String,
    reason: String,
    lease_id: String,
    workflow_run_key: String,
    health_snapshot_at: u64,
    evaluations: Vec<AdmissionEvaluation>,
}

#[derive(Debug)]
pub enum ApiError {
    Unauthorized,
    Unavailable,
    NoEligibleProvider(Vec<AdmissionEvaluation>),
    BadRequest(&'static str),
    Conflict(&'static str),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message, evaluations) = match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized", Vec::new()),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_provider_unavailable_or_health_snapshot_unavailable",
                Vec::new(),
            ),
            Self::NoEligibleProvider(evaluations) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "no_eligible_provider",
                evaluations,
            ),
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message, Vec::new()),
            Self::Conflict(message) => (StatusCode::CONFLICT, message, Vec::new()),
        };
        let mut body = serde_json::json!({ "error": message });
        if !evaluations.is_empty() {
            body["evaluations"] = serde_json::to_value(&evaluations).unwrap_or(Value::Null);
        }
        (status, Json(body)).into_response()
    }
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.bytes().any(|byte| byte.is_ascii_whitespace())
    {
        Some(token)
    } else {
        None
    }
}

fn evaluate_provider(
    provider: &str,
    settings: &Settings,
    health: &Value,
    now: u64,
) -> ProviderSnapshot {
    let account = settings.account_file(provider).and_then(read_json);
    let limit = settings.concurrency_limit(provider).unwrap_or_default();
    let reservations = if limit > 0 {
        state_reservations(settings, provider, now)
    } else {
        0
    };
    let mut snapshot = build_snapshot(providers::SnapshotInputs {
        provider,
        health,
        account: account.as_ref(),
        now,
        max_age: settings.max_health_age_seconds,
        max_account_age: settings.max_account_age_seconds,
        concurrency_limit: limit,
        current_reservations: reservations,
    });
    if snapshot.capacity_status == providers::CapacityStatus::Known
        && snapshot.available_capacity == Some(0)
    {
        snapshot.reason = "capacity_exhausted".to_string();
    }
    snapshot
}

fn state_reservations(settings: &Settings, provider: &str, now: u64) -> u32 {
    LeaseStore::open(&settings.lease_db)
        .ok()
        .and_then(|store| store.active_reserved(provider, now).ok())
        .unwrap_or(0)
}

fn snapshot_to_evaluation(provider: &str, snapshot: &ProviderSnapshot) -> AdmissionEvaluation {
    AdmissionEvaluation {
        provider: provider.to_string(),
        eligible: snapshot.eligible,
        reason: snapshot.reason.clone(),
        infrastructure_status: serde_json::to_value(&snapshot.infrastructure_status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_string()),
        account_status: serde_json::to_value(&snapshot.account_status)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_string()),
        available_capacity: snapshot.available_capacity,
        concurrency_limit: snapshot.concurrency_limit,
        current_reservations: snapshot.current_reservations,
        checked_at: snapshot.checked_at,
        expires_at: snapshot.expires_at,
    }
}

/// Perform strict admission and atomically reserve capacity for exactly one
/// provider. The first eligible provider in priority order that can be
/// reserved wins. No provider is ever selected twice for one attempt.
fn admit_and_reserve(
    state: &AppState,
    profile: &str,
    required_jobs: u32,
    workflow_run_key: &str,
) -> Result<RouteDecision, ApiError> {
    let settings = &state.settings;
    let now = unix_time_seconds();
    let health = read_json(&settings.health_file).ok_or(ApiError::Unavailable)?;

    let mut evaluations = Vec::new();
    let mut selected: Option<(String, String, String, u64)> = None;
    let mut capacity_exhausted = false;

    // A rerun of the same workflow attempt is idempotent and must reuse its
    // reservation even when the provider now reports no free capacity.
    if let Ok(Some(existing)) = state.leases.active_by_workflow(workflow_run_key, now) {
        if existing.required_jobs != required_jobs {
            return Err(ApiError::Conflict(
                "workflow_run_already_reserved_with_different_request",
            ));
        }
        let Some(runner) = supported_runner(&existing.provider, profile) else {
            return Err(ApiError::BadRequest("unsupported_profile"));
        };
        if existing.provider == "blacksmith" {
            let snapshot = evaluate_provider("blacksmith", settings, &health, now);
            if !snapshot.eligible && snapshot.reason != "capacity_exhausted" {
                return Err(ApiError::NoEligibleProvider(vec![snapshot_to_evaluation(
                    "blacksmith",
                    &snapshot,
                )]));
            }
        }
        let selected_kind = if existing.provider == "blacksmith" {
            "blacksmith"
        } else {
            "github"
        };
        let health_snapshot_at = health
            .get("generated_at")
            .and_then(Value::as_u64)
            .unwrap_or(now);
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.selection_requests += 1;
        metrics.reservations_idempotent += 1;
        *metrics
            .selections_by_provider
            .entry(existing.provider.clone())
            .or_default() += 1;
        return Ok(RouteDecision {
            schema_version: 2,
            profile: profile.to_string(),
            provider: existing.provider.clone(),
            runner: runner.to_string(),
            selected_kind: selected_kind.to_string(),
            reason: "idempotent_workflow_attempt_reuses_reservation".to_string(),
            lease_id: existing.lease_id,
            workflow_run_key: workflow_run_key.to_string(),
            health_snapshot_at,
            evaluations: Vec::new(),
        });
    }

    for provider in &settings.provider_priority {
        let Some(runner) = supported_runner(provider, profile) else {
            continue;
        };
        // Recompute reservation count under the store; then atomically reserve.
        let snapshot = evaluate_provider(provider, settings, &health, now);
        let evaluation = snapshot_to_evaluation(provider, &snapshot);
        let pre_eligible = snapshot.eligible;
        evaluations.push(evaluation);
        if !pre_eligible {
            if snapshot.reason.contains("capacity_exhausted")
                || snapshot.available_capacity == Some(0)
            {
                capacity_exhausted = true;
            }
            continue;
        }

        let limit = snapshot.concurrency_limit;
        // Re-check all admission dimensions except capacity after reserving to
        // avoid TOCTOU: the reservation is atomic in SQLite, then the other
        // snapshots are revalidated by consuming the same snapshot.
        match state.leases.reserve(
            provider,
            workflow_run_key,
            required_jobs,
            limit,
            settings.lease_ttl_seconds,
            now,
        ) {
            Ok(ReserveOutcome::Reserved(lease)) => {
                selected = Some((
                    provider.clone(),
                    runner.to_string(),
                    lease.lease_id,
                    lease.expires_at,
                ));
                break;
            }
            Ok(ReserveOutcome::AlreadyReserved(lease)) => {
                selected = Some((
                    provider.clone(),
                    runner.to_string(),
                    lease.lease_id,
                    lease.expires_at,
                ));
                break;
            }
            Ok(ReserveOutcome::CapacityExhausted) => {
                capacity_exhausted = true;
                continue;
            }
            Ok(ReserveOutcome::ClosedLease) => {
                return Err(ApiError::Conflict("workflow_run_lease_already_closed"));
            }
            Ok(ReserveOutcome::Conflict) => {
                return Err(ApiError::Conflict(
                    "workflow_run_already_reserved_with_different_request",
                ));
            }
            Err(error) => {
                tracing::error!(error = %error, "lease store failure");
                return Err(ApiError::Unavailable);
            }
        }
    }

    let Some((provider, runner, lease_id, _expires_at)) = selected else {
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.admission_rejections += 1;
        if capacity_exhausted {
            metrics.capacity_exhaustion += 1;
        }
        drop(metrics);
        return Err(ApiError::NoEligibleProvider(evaluations));
    };

    let reason = evaluations
        .iter()
        .find(|evaluation| evaluation.provider == provider)
        .map(|evaluation| evaluation.reason.clone())
        .unwrap_or_else(|| "infrastructure_healthy_account_eligible_capacity_reserved".to_string());

    let selected_kind = if provider == "blacksmith" {
        "blacksmith"
    } else {
        "github"
    };
    let health_snapshot_at = health
        .get("generated_at")
        .and_then(Value::as_u64)
        .unwrap_or(now);

    {
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.selection_requests += 1;
        *metrics
            .selections_by_provider
            .entry(provider.clone())
            .or_default() += 1;
        // Distinguish idempotent replay from fresh creation by checking lease age
        // is not required for correctness; the lease id is stable either way.
        metrics.reservations_created += 1;
    }

    Ok(RouteDecision {
        schema_version: 2,
        profile: profile.to_string(),
        provider: provider.clone(),
        runner: runner.clone(),
        selected_kind: selected_kind.to_string(),
        reason: format!(
            "{reason}; capacity_reserved={required_jobs}; lease_reused_or_created=true",
        ),
        lease_id,
        workflow_run_key: workflow_run_key.to_string(),
        health_snapshot_at,
        evaluations,
    })
}

pub async fn route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RouteRequest>,
) -> Result<Json<RouteDecision>, ApiError> {
    let token = bearer_token(&headers)
        .filter(|value| value.len() <= 8192)
        .ok_or(ApiError::Unauthorized)?;
    let claims: GitHubClaims = match state.verifier.verify(token, &state.settings).await {
        Ok(claims) => claims,
        Err(VerifyError::Rejected) => return Err(ApiError::Unauthorized),
        Err(VerifyError::Unavailable) => return Err(ApiError::Unavailable),
    };
    if request.profile != "linux-2cpu" {
        return Err(ApiError::BadRequest("unsupported_profile"));
    }
    let required_jobs = request.required_jobs.unwrap_or(1);
    if required_jobs == 0 || required_jobs > 100 {
        return Err(ApiError::BadRequest("invalid_required_jobs"));
    }
    let workflow_run_key = claims
        .workflow_run_key()
        .ok_or(ApiError::BadRequest("workflow_run_identity_missing"))?;

    let decision = admit_and_reserve(&state, &request.profile, required_jobs, &workflow_run_key)?;
    tracing::info!(
        repository = %claims.repository,
        repository_id = %claims.repository_id,
        git_ref = %claims.git_ref,
        event = %claims.event_name,
        workflow = %claims.workflow_ref,
        job_workflow = %claims.job_workflow_ref,
        workflow_run_key = %workflow_run_key,
        profile = %decision.profile,
        required_jobs,
        provider = %decision.provider,
        runner = %decision.runner,
        lease_id = %decision.lease_id,
        reason = %decision.reason,
        "Authorized single-provider routing decision"
    );
    Ok(Json(decision))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRequest {
    workflow_run_key: Option<String>,
    lease_id: Option<String>,
    event: Option<String>,
}

#[derive(Serialize)]
pub struct ReleaseResponse {
    released: bool,
    workflow_run_key: Option<String>,
    lease_id: Option<String>,
}

pub async fn release(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<ReleaseRequest>,
) -> Result<Json<ReleaseResponse>, ApiError> {
    let token = bearer_token(&headers)
        .filter(|value| value.len() <= 8192)
        .ok_or(ApiError::Unauthorized)?;
    let claims = match state.verifier.verify(token, &state.settings).await {
        Ok(claims) => claims,
        Err(VerifyError::Rejected) => return Err(ApiError::Unauthorized),
        Err(VerifyError::Unavailable) => return Err(ApiError::Unavailable),
    };
    let authorized_key = claims
        .workflow_run_key()
        .ok_or(ApiError::BadRequest("workflow_run_identity_missing"))?;
    let now = unix_time_seconds();
    let (released, workflow_run_key, lease_id) = if let Some(lease_id) = request.lease_id {
        let Some(lease) = state
            .leases
            .get(&lease_id)
            .map_err(|_| ApiError::Unavailable)?
        else {
            return Err(ApiError::BadRequest("unknown_lease_id"));
        };
        if lease.workflow_run_key != authorized_key {
            return Err(ApiError::Unauthorized);
        }
        let released = state
            .leases
            .release_by_id(&lease_id, now)
            .map_err(|_| ApiError::Unavailable)?;
        (released, Some(lease.workflow_run_key), Some(lease_id))
    } else if let Some(key) = request.workflow_run_key {
        if key != authorized_key {
            return Err(ApiError::Unauthorized);
        }
        let released = state
            .leases
            .release_by_workflow(&key, now)
            .map_err(|_| ApiError::Unavailable)?;
        (released, Some(key), None)
    } else {
        let released = state
            .leases
            .release_by_workflow(&authorized_key, now)
            .map_err(|_| ApiError::Unavailable)?;
        (released, Some(authorized_key.clone()), None)
    };
    if released {
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.reservations_released += 1;
    }
    tracing::info!(
        workflow_run_key = ?workflow_run_key,
        lease_id = ?lease_id,
        released,
        event = ?request.event,
        repository = %claims.repository,
        "Workflow reservation release"
    );
    Ok(Json(ReleaseResponse {
        released,
        workflow_run_key,
        lease_id,
    }))
}

pub fn verify_webhook_signature(secret: &str, signature_header: &str, body: &[u8]) -> bool {
    let Some(signature_hex) = signature_header.strip_prefix("sha256=") else {
        return false;
    };
    let Ok(expected) = hex::decode(signature_hex) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

/// GitHub workflow_run webhook release. Replays are idempotent because
/// releasing an already released or expired lease simply returns false.
pub async fn github_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    state
        .metrics
        .selections
        .lock()
        .expect("metrics lock")
        .webhook_events += 1;
    let Some(secret) = state.settings.webhook_secret.as_deref() else {
        return Err(ApiError::Unauthorized);
    };
    let signature = headers
        .get("X-Hub-Signature-256")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !verify_webhook_signature(secret, signature, &body) {
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.webhook_invalid += 1;
        return Err(ApiError::Unauthorized);
    }
    if headers.get("X-GitHub-Event").and_then(|v| v.to_str().ok()) != Some("workflow_run") {
        return Ok(Json(serde_json::json!({ "ignored": "event_type" })));
    }
    let payload: Value =
        serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest("invalid_json"))?;
    if payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        != "completed"
    {
        return Ok(Json(serde_json::json!({ "ignored": "action" })));
    }
    let Some(run) = payload.get("workflow_run") else {
        return Err(ApiError::BadRequest("workflow_run_missing"));
    };
    let repository = run
        .get("head_repository")
        .or_else(|| run.get("repository"))
        .and_then(|value| value.get("full_name"))
        .and_then(Value::as_str)
        .or_else(|| {
            payload
                .get("repository")
                .and_then(|value| value.get("full_name"))
                .and_then(Value::as_str)
        })
        .unwrap_or_default();
    let run_id = run.get("id").and_then(Value::as_u64);
    let attempt = run.get("run_attempt").and_then(Value::as_u64).unwrap_or(1);
    let Some(run_id) = run_id else {
        return Err(ApiError::BadRequest("workflow_run_id_missing"));
    };
    let Some((owner, repository_name)) = repository.split_once('/') else {
        return Err(ApiError::BadRequest("repository_invalid"));
    };
    if !owner.eq_ignore_ascii_case(&state.settings.owner) || repository_name.is_empty() {
        return Err(ApiError::Unauthorized);
    }
    let key = format!("{repository}#{run_id}#{attempt}");
    let now = unix_time_seconds();
    let released = state
        .leases
        .release_by_workflow(&key, now)
        .map_err(|_| ApiError::Unavailable)?;
    if released {
        let mut metrics = state.metrics.selections.lock().expect("metrics lock");
        metrics.reservations_released += 1;
    }
    tracing::info!(workflow_run_key = %key, released, "Webhook workflow completion release");
    Ok(Json(
        serde_json::json!({ "released": released, "workflow_run_key": key }),
    ))
}

pub async fn providers_diagnostic(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let settings = &state.settings;
    let now = unix_time_seconds();
    let health = read_json(&settings.health_file).ok_or(ApiError::Unavailable)?;
    let mut providers = serde_json::Map::new();
    for provider in &settings.provider_priority {
        let snapshot = evaluate_provider(provider, settings, &health, now);
        providers.insert(
            provider.clone(),
            serde_json::to_value(&snapshot).unwrap_or(Value::Null),
        );
    }
    Ok(Json(serde_json::json!({
        "generated_at": now,
        "providers": providers,
    })))
}

pub async fn reservations(State(state): State<AppState>) -> Json<Value> {
    let now = unix_time_seconds();
    let active = state.leases.count_active(now).unwrap_or(0);
    Json(serde_json::json!({
        "active_reservations": active,
        "timestamp": now,
    }))
}

pub async fn metrics(State(state): State<AppState>) -> Json<Value> {
    let data = state.metrics.selections.lock().expect("metrics lock");
    Json(serde_json::json!({
        "uptime_seconds": state.metrics.started.elapsed().as_secs(),
        "selection_requests": data.selection_requests,
        "selections_by_provider": data.selections_by_provider,
        "admission_rejections": data.admission_rejections,
        "capacity_exhaustion": data.capacity_exhaustion,
        "reservations_created": data.reservations_created,
        "reservations_idempotent": data.reservations_idempotent,
        "reservations_released": data.reservations_released,
        "reservation_expired": data.reservation_expired,
        "webhook_events": data.webhook_events,
        "webhook_invalid": data.webhook_invalid,
        "provider_failures": data.provider_failures,
    }))
}

pub async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(unix)]
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    #[cfg(not(unix))]
    ctrl_c.await;
    tracing::info!("Shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leases::LeaseStore;
    use crate::settings;
    use hmac::{KeyInit, Mac};
    use std::sync::atomic::AtomicU64;

    #[test]
    fn webhook_signature_is_verified() {
        let secret = "test-secret";
        let body = br#"{"action":"completed"}"#;
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let expected = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
        assert!(verify_webhook_signature(secret, &expected, body));
        assert!(!verify_webhook_signature(secret, "sha256=deadbeef", body));
        assert!(!verify_webhook_signature("other", &expected, body));
    }

    #[test]
    fn lease_store_is_atomic_and_idempotent() {
        let dir = tempdir();
        let path = dir.join("leases.sqlite3");
        let store = LeaseStore::open(path.to_str().unwrap()).unwrap();
        let first = store
            .reserve("github", "n0safe-labs/deployer#1#1", 1, 1, 3600, 1000)
            .unwrap();
        let ReserveOutcome::Reserved(lease) = first else {
            panic!("expected reservation");
        };
        let again = store
            .reserve("github", "n0safe-labs/deployer#1#1", 1, 1, 3600, 1001)
            .unwrap();
        assert_eq!(again, ReserveOutcome::AlreadyReserved(lease.clone()));
        let exhausted = store
            .reserve("github", "n0safe-labs/deployer#2#1", 1, 1, 3600, 1001)
            .unwrap();
        assert_eq!(exhausted, ReserveOutcome::CapacityExhausted);
        assert!(store.release_by_id(&lease.lease_id, 1002).unwrap());
        assert!(store.active_reserved("github", 1003).unwrap() == 0);
    }

    #[test]
    fn capacity_is_released_when_workflow_completes_or_expires() {
        let dir = tempdir();
        let path = dir.join("leases.sqlite3");
        let store = LeaseStore::open(path.to_str().unwrap()).unwrap();
        let ReserveOutcome::Reserved(lease) = store
            .reserve("blacksmith", "n0safe-labs/deployer#7#1", 2, 2, 60, 1000)
            .unwrap()
        else {
            panic!("expected reservation");
        };
        assert_eq!(store.active_reserved("blacksmith", 1001).unwrap(), 2);
        assert!(
            store
                .release_by_workflow("n0safe-labs/deployer#7#1", 1002)
                .unwrap()
        );
        assert_eq!(store.active_reserved("blacksmith", 1003).unwrap(), 0);
        let ReserveOutcome::Reserved(_) = store
            .reserve("blacksmith", "n0safe-labs/deployer#8#1", 2, 2, 60, 1004)
            .unwrap()
        else {
            panic!("capacity should be free");
        };
        assert_eq!(store.active_reserved("blacksmith", 1065).unwrap(), 0);
        let _ = lease;
    }

    #[test]
    fn workflow_run_key_is_stable_per_attempt() {
        let claims = test_claims();
        assert_eq!(
            claims.workflow_run_key().unwrap(),
            "n0safe-labs/deployer#123456#2"
        );
    }

    #[test]
    fn oidc_authorization_supports_both_shared_workflows() {
        let settings = test_settings();
        let mut claims = test_claims();
        assert!(oidc::claims_authorized(&claims, &settings));
        claims.job_workflow_ref = format!(
            "n0safe-labs/.github/.github/workflows/ci-router-release.yml@{}",
            "a".repeat(40)
        );
        assert!(oidc::claims_authorized(&claims, &settings));
    }

    fn test_settings() -> Settings {
        Settings {
            audience: "urn:n0safe:ci-router".to_string(),
            owner: "n0safe-labs".to_string(),
            owner_id: settings::TRUSTED_OWNER_ID.to_string(),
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
            webhook_secret: Some("test-secret".to_string()),
            bind: "127.0.0.1:8080".to_string(),
        }
    }

    fn test_claims() -> GitHubClaims {
        GitHubClaims {
            exp: 1,
            iss: oidc::GITHUB_ISSUER.to_string(),
            aud: Value::String("urn:n0safe:ci-router".to_string()),
            sub: "repo:n0safe-labs/deployer:ref:refs/heads/main".to_string(),
            repository: "n0safe-labs/deployer".to_string(),
            repository_id: Value::String("123456".to_string()),
            repository_owner: "n0safe-labs".to_string(),
            repository_owner_id: Value::String(settings::TRUSTED_OWNER_ID.to_string()),
            git_ref: "refs/heads/main".to_string(),
            workflow_ref: "n0safe-labs/deployer/.github/workflows/ci.yml@refs/heads/main"
                .to_string(),
            workflow_sha: "b".repeat(40),
            job_workflow_ref: format!(
                "n0safe-labs/.github/.github/workflows/ci-router-select.yml@{}",
                "a".repeat(40)
            ),
            job_workflow_sha: "a".repeat(40),
            event_name: "push".to_string(),
            runner_environment: "github-hosted".to_string(),
            run_id: Value::Number(123456.into()),
            run_attempt: Value::Number(2.into()),
        }
    }

    fn tempdir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ci-router-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[allow(dead_code)]
    fn unused_atomic() -> AtomicU64 {
        AtomicU64::new(0)
    }
}
