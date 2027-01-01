use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    env, fs,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::RwLock};
use tracing_subscriber::EnvFilter;

const GITHUB_ISSUER: &str = "https://token.actions.githubusercontent.com";
const GITHUB_JWKS_URL: &str = "https://token.actions.githubusercontent.com/.well-known/jwks";
const JWKS_CACHE_TTL: Duration = Duration::from_secs(3600);
const TRUSTED_OWNER: &str = "n0safe-labs";
const TRUSTED_OWNER_ID: &str = "355735050";
const TRUSTED_WORKFLOW_SHA: &str = "744189db8b137d31b72c49e46ce2a90cfd7e8679";
const TRUSTED_WORKFLOW_REF: &str = "n0safe-labs/.github/.github/workflows/ci-router-select.yml@744189db8b137d31b72c49e46ce2a90cfd7e8679";
const BLACKSMITH_RUNNER: &str = "blacksmith-2vcpu-ubuntu-2604";
const GITHUB_RUNNER: &str = "ubuntu-latest";
const SUPPORTED_EVENTS: &[&str] = &["push", "pull_request", "schedule", "workflow_dispatch"];

#[derive(Clone)]
struct Settings {
    audience: String,
    owner: String,
    owner_id: String,
    allowed_workflow_ref: String,
    allowed_workflow_sha: String,
    allowed_events: HashSet<String>,
    health_file: String,
    max_health_age_seconds: u64,
    account_file: String,
    max_account_age_seconds: u64,
    provider_priority: Vec<String>,
}

impl Settings {
    fn from_env() -> anyhow::Result<Self> {
        let settings = Self {
            audience: env::var("CI_ROUTER_OIDC_AUDIENCE")?,
            owner: env::var("CI_ROUTER_ALLOWED_REPOSITORY_OWNER")?,
            owner_id: env::var("CI_ROUTER_ALLOWED_OWNER_ID")?,
            allowed_workflow_ref: env::var("CI_ROUTER_ALLOWED_JOB_WORKFLOW_REF")?,
            allowed_workflow_sha: env::var("CI_ROUTER_ALLOWED_JOB_WORKFLOW_SHA")?,
            allowed_events: env::var("CI_ROUTER_ALLOWED_EVENTS")?
                .split(',')
                .map(str::trim)
                .filter(|event| !event.is_empty())
                .map(str::to_owned)
                .collect(),
            health_file: env::var("CI_ROUTER_PROVIDER_HEALTH_FILE")?,
            max_health_age_seconds: env::var("CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS")
                .unwrap_or_else(|_| "300".to_string())
                .parse()?,
            account_file: env::var("CI_ROUTER_BLACKSMITH_ACCOUNT_FILE").unwrap_or_else(|_| {
                "/srv/ci-router-data/health/blacksmith-account.json".to_string()
            }),
            max_account_age_seconds: env::var("CI_ROUTER_BLACKSMITH_ACCOUNT_MAX_AGE_SECONDS")
                .unwrap_or_else(|_| "180".to_string())
                .parse()?,
            provider_priority: env::var("CI_ROUTER_PROVIDER_PRIORITY")
                .unwrap_or_else(|_| "blacksmith,github".to_string())
                .split(',')
                .map(str::trim)
                .filter(|provider| !provider.is_empty())
                .map(str::to_owned)
                .collect(),
        };

        if settings.owner != TRUSTED_OWNER || settings.owner_id != TRUSTED_OWNER_ID {
            anyhow::bail!("router organization identity does not match the compiled trust anchor");
        }
        if settings.allowed_workflow_ref != TRUSTED_WORKFLOW_REF
            || settings.allowed_workflow_sha != TRUSTED_WORKFLOW_SHA
            || !is_sha1(&settings.allowed_workflow_sha)
        {
            anyhow::bail!(
                "trusted reusable workflow ref/SHA does not match the compiled trust anchor"
            );
        }
        if settings.audience != "urn:n0safe:ci-router" {
            anyhow::bail!("unexpected OIDC audience configuration");
        }
        if settings.allowed_events.is_empty()
            || settings
                .allowed_events
                .iter()
                .any(|event| !SUPPORTED_EVENTS.contains(&event.as_str()))
        {
            anyhow::bail!("CI_ROUTER_ALLOWED_EVENTS contains an empty or unsupported event set");
        }
        if settings.provider_priority.is_empty()
            || settings
                .provider_priority
                .iter()
                .any(|provider| !["blacksmith", "github"].contains(&provider.as_str()))
            || settings
                .provider_priority
                .iter()
                .collect::<HashSet<_>>()
                .len()
                != settings.provider_priority.len()
        {
            anyhow::bail!("CI_ROUTER_PROVIDER_PRIORITY must contain unique supported providers");
        }
        if settings.max_health_age_seconds < 30 || settings.max_health_age_seconds > 3600 {
            anyhow::bail!("CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS must be between 30 and 3600");
        }
        if settings.max_account_age_seconds < 30 || settings.max_account_age_seconds > 3600 {
            anyhow::bail!(
                "CI_ROUTER_BLACKSMITH_ACCOUNT_MAX_AGE_SECONDS must be between 30 and 3600"
            );
        }

        Ok(settings)
    }
}

#[derive(Clone)]
struct AppState {
    settings: Arc<Settings>,
    verifier: GitHubOidcVerifier,
}

#[derive(Clone)]
struct GitHubOidcVerifier {
    client: reqwest::Client,
    cache: Arc<RwLock<Option<CachedJwks>>>,
}

#[derive(Clone)]
struct CachedJwks {
    fetched_at: Instant,
    keys: JwkSet,
}

#[derive(Debug)]
enum VerifyError {
    Rejected,
    Unavailable,
}

impl GitHubOidcVerifier {
    fn new() -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(8))
            .user_agent("n0safe-ci-router/0.2")
            .build()?;
        Ok(Self {
            client,
            cache: Arc::new(RwLock::new(None)),
        })
    }

    async fn load_jwks(&self, force_refresh: bool) -> Result<JwkSet, VerifyError> {
        if !force_refresh {
            let cache = self.cache.read().await;
            if let Some(cached) = cache.as_ref() {
                if cached.fetched_at.elapsed() < JWKS_CACHE_TTL {
                    return Ok(cached.keys.clone());
                }
            }
        }

        let mut cache = self.cache.write().await;
        if !force_refresh {
            if let Some(cached) = cache.as_ref() {
                if cached.fetched_at.elapsed() < JWKS_CACHE_TTL {
                    return Ok(cached.keys.clone());
                }
            }
        }

        let response = self
            .client
            .get(GITHUB_JWKS_URL)
            .send()
            .await
            .map_err(|_| VerifyError::Unavailable)?
            .error_for_status()
            .map_err(|_| VerifyError::Unavailable)?;
        let keys = response
            .json::<JwkSet>()
            .await
            .map_err(|_| VerifyError::Unavailable)?;

        *cache = Some(CachedJwks {
            fetched_at: Instant::now(),
            keys: keys.clone(),
        });
        Ok(keys)
    }

    async fn verify(&self, token: &str, settings: &Settings) -> Result<GitHubClaims, VerifyError> {
        let header = decode_header(token).map_err(|_| VerifyError::Rejected)?;
        if header.alg != Algorithm::RS256 {
            return Err(VerifyError::Rejected);
        }
        let kid = header.kid.ok_or(VerifyError::Rejected)?;
        let keys = self.load_jwks(false).await?;
        let jwk = match keys.find(&kid) {
            Some(key) => key.clone(),
            None => self
                .load_jwks(true)
                .await?
                .find(&kid)
                .cloned()
                .ok_or(VerifyError::Rejected)?,
        };
        let decoding_key = DecodingKey::from_jwk(&jwk).map_err(|_| VerifyError::Rejected)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[GITHUB_ISSUER]);
        validation.set_audience(&[settings.audience.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_exp = true;
        validation.validate_nbf = true;
        validation.leeway = 30;
        validation.reject_tokens_expiring_in_less_than = 5;

        let data = decode::<GitHubClaims>(token, &decoding_key, &validation)
            .map_err(|_| VerifyError::Rejected)?;
        let claims = data.claims;
        if !claims_authorized(&claims, settings) {
            return Err(VerifyError::Rejected);
        }
        Ok(claims)
    }
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct GitHubClaims {
    exp: u64,
    iss: String,
    aud: Value,
    sub: String,
    repository: String,
    repository_id: Value,
    repository_owner: String,
    repository_owner_id: Value,
    #[serde(rename = "ref")]
    git_ref: String,
    workflow_ref: String,
    workflow_sha: String,
    job_workflow_ref: String,
    job_workflow_sha: String,
    event_name: String,
    runner_environment: String,
}

fn id_matches(value: &Value, expected: &str) -> bool {
    value.as_str() == Some(expected)
        || value
            .as_u64()
            .map(|number| number.to_string() == expected)
            .unwrap_or(false)
}

fn positive_id(value: &Value) -> bool {
    value
        .as_str()
        .map(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()) && id != "0")
        .or_else(|| value.as_u64().map(|id| id > 0))
        .unwrap_or(false)
}

fn is_sha1(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn json_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|number| number.to_string()))
}

fn valid_subject(claims: &GitHubClaims) -> bool {
    let Some(repository_id) = json_id(&claims.repository_id) else {
        return false;
    };
    let legacy_repository = format!("repo:{}", claims.repository);
    let immutable_repository = format!(
        "repo:{}@{}/{}@{}",
        claims.repository_owner,
        TRUSTED_OWNER_ID,
        claims
            .repository
            .split_once('/')
            .map(|(_, name)| name)
            .unwrap_or_default(),
        repository_id
    );

    let expected = if claims.event_name == "pull_request" {
        vec![
            format!("{legacy_repository}:pull_request"),
            format!("{immutable_repository}:pull_request"),
        ]
    } else {
        vec![
            format!("{legacy_repository}:ref:{}", claims.git_ref),
            format!("{immutable_repository}:ref:{}", claims.git_ref),
        ]
    };

    expected.iter().any(|subject| claims.sub == *subject)
}

fn caller_workflow_matches_repository(claims: &GitHubClaims) -> bool {
    let prefix = format!("{}/.github/workflows/", claims.repository);
    let Some(caller_path) = claims.workflow_ref.strip_prefix(&prefix) else {
        return false;
    };
    let Some((workflow_file, workflow_revision)) = caller_path.rsplit_once('@') else {
        return false;
    };
    !workflow_file.is_empty() && !workflow_revision.is_empty() && is_sha1(&claims.workflow_sha)
}

fn claims_authorized(claims: &GitHubClaims, settings: &Settings) -> bool {
    let mut repository_parts = claims.repository.split('/');
    let Some(repository_owner) = repository_parts.next() else {
        return false;
    };
    let Some(repository_name) = repository_parts.next() else {
        return false;
    };

    !repository_name.is_empty()
        && repository_parts.next().is_none()
        && repository_owner.eq_ignore_ascii_case(&settings.owner)
        && claims
            .repository_owner
            .eq_ignore_ascii_case(&settings.owner)
        && id_matches(&claims.repository_owner_id, &settings.owner_id)
        && positive_id(&claims.repository_id)
        && !claims.git_ref.is_empty()
        && valid_subject(claims)
        && caller_workflow_matches_repository(claims)
        && claims.job_workflow_ref == settings.allowed_workflow_ref
        && claims
            .job_workflow_sha
            .eq_ignore_ascii_case(&settings.allowed_workflow_sha)
        && claims.event_name.len() > 0
        && settings.allowed_events.contains(&claims.event_name)
        && claims.runner_environment == "github-hosted"
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
    version: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "n0safe-ci-router",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteRequest {
    profile: String,
}

#[derive(Serialize)]
struct RouteDecision {
    profile: String,
    provider: String,
    runner: String,
    reason: String,
    health_snapshot_at: u64,
}

#[derive(Debug)]
enum ApiError {
    Unauthorized,
    Unavailable,
    NoEligibleProvider,
    BadRequest,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "identity_provider_unavailable_or_health_snapshot_unavailable",
            ),
            Self::NoEligibleProvider => (StatusCode::SERVICE_UNAVAILABLE, "no_eligible_provider"),
            Self::BadRequest => (StatusCode::BAD_REQUEST, "unsupported_profile"),
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

fn unix_time_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read_provider_snapshot(path: &str) -> Result<Value, ApiError> {
    let raw = fs::read_to_string(path).map_err(|_| ApiError::Unavailable)?;
    serde_json::from_str(&raw).map_err(|_| ApiError::Unavailable)
}

fn read_account_snapshot(path: &str) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn blacksmith_account_is_eligible(snapshot: Option<&Value>, now: u64, settings: &Settings) -> bool {
    let Some(account) = snapshot else {
        return false;
    };

    let schema_version = account.get("schema_version").and_then(Value::as_u64);
    let observed_at = account.get("observed_at_unix").and_then(Value::as_u64);
    let expires_at = account.get("expires_at_unix").and_then(Value::as_u64);
    let ttl = account.get("ttl_seconds").and_then(Value::as_u64);
    let limit_action = account.get("limit_action").and_then(Value::as_str);
    let limit_configured = account.get("limit_configured").and_then(Value::as_bool);
    let limit_enforced = account.get("limit_enforced").and_then(Value::as_bool);

    if schema_version != Some(1)
        || account.get("provider").and_then(Value::as_str) != Some("blacksmith")
        || account.get("organization").and_then(Value::as_str) != Some(TRUSTED_OWNER)
        || account.get("group").and_then(Value::as_str) != Some("runners")
        || account.get("scope").and_then(Value::as_str) != Some("org")
        || account.get("account_status").and_then(Value::as_str) != Some("eligible")
        || account.get("eligible").and_then(Value::as_bool) != Some(true)
        || account.get("blocked").and_then(Value::as_bool) != Some(false)
        || !matches!(limit_action, Some("block" | "notify"))
        || limit_configured.is_none()
        || limit_enforced.is_none()
    {
        return false;
    }

    let (Some(observed_at), Some(expires_at), Some(ttl)) = (observed_at, expires_at, ttl) else {
        return false;
    };

    if !(30..=3600).contains(&ttl)
        || expires_at <= now
        || expires_at <= observed_at
        || expires_at > observed_at.saturating_add(ttl)
        || observed_at > now.saturating_add(60)
        || now.saturating_sub(observed_at) > settings.max_account_age_seconds
    {
        return false;
    }

    true
}

fn select_provider(
    snapshot: &Value,
    account_snapshot: Option<&Value>,
    now: u64,
    settings: &Settings,
) -> Result<(String, String, String, u64), ApiError> {
    let generated_at = snapshot
        .get("generated_at")
        .and_then(Value::as_u64)
        .ok_or(ApiError::Unavailable)?;
    if generated_at > now.saturating_add(60)
        || now.saturating_sub(generated_at) > settings.max_health_age_seconds
    {
        return Err(ApiError::Unavailable);
    }

    let providers = snapshot
        .get("providers")
        .and_then(Value::as_object)
        .ok_or(ApiError::Unavailable)?;

    for provider in &settings.provider_priority {
        let Some(candidate) = providers.get(provider) else {
            continue;
        };
        if candidate.get("status").and_then(Value::as_str) != Some("healthy") {
            continue;
        }

        let runner = candidate
            .get("runner")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_runner = match provider.as_str() {
            "blacksmith" => BLACKSMITH_RUNNER,
            "github" => GITHUB_RUNNER,
            _ => continue,
        };
        if runner != expected_runner {
            continue;
        }

        if provider == "blacksmith"
            && !blacksmith_account_is_eligible(account_snapshot, now, settings)
        {
            continue;
        }

        // The public status feed only establishes infrastructure health. The
        // live account monitor is authoritative for Blacksmith runner eligibility.
        let reason = if provider == "blacksmith" {
            "provider_infrastructure_healthy_and_account_limit_not_blocking".to_string()
        } else {
            candidate
                .get("reason")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("provider_healthy")
                .chars()
                .take(240)
                .collect::<String>()
        };
        return Ok((provider.clone(), runner.to_string(), reason, generated_at));
    }

    Err(ApiError::NoEligibleProvider)
}

async fn provider_health(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let snapshot = read_provider_snapshot(&state.settings.health_file)?;
    Ok(Json(snapshot))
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

async fn route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RouteRequest>,
) -> Result<Json<RouteDecision>, ApiError> {
    let token = bearer_token(&headers)
        .filter(|value| value.len() <= 8192)
        .ok_or(ApiError::Unauthorized)?;
    let claims = match state.verifier.verify(token, &state.settings).await {
        Ok(claims) => claims,
        Err(VerifyError::Rejected) => return Err(ApiError::Unauthorized),
        Err(VerifyError::Unavailable) => return Err(ApiError::Unavailable),
    };
    if request.profile != "linux-2cpu" {
        return Err(ApiError::BadRequest);
    }

    let snapshot = read_provider_snapshot(&state.settings.health_file)?;
    // A missing, malformed, blocked or expired account snapshot only disqualifies
    // Blacksmith; a healthy GitHub provider can still be selected.
    let account_snapshot = read_account_snapshot(&state.settings.account_file);
    let (provider, runner, reason, health_snapshot_at) = select_provider(
        &snapshot,
        account_snapshot.as_ref(),
        unix_time_seconds(),
        &state.settings,
    )?;

    tracing::info!(
        repository = %claims.repository,
        repository_id = %claims.repository_id,
        git_ref = %claims.git_ref,
        event = %claims.event_name,
        workflow = %claims.workflow_ref,
        job_workflow = %claims.job_workflow_ref,
        profile = %request.profile,
        provider = %provider,
        runner = %runner,
        reason = %reason,
        "Authorized single-provider routing decision"
    );

    Ok(Json(RouteDecision {
        profile: request.profile,
        provider,
        runner,
        reason,
        health_snapshot_at,
    }))
}

async fn shutdown_signal() {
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let settings = Arc::new(Settings::from_env()?);
    let verifier = GitHubOidcVerifier::new()?;
    let bind = env::var("CI_ROUTER_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
    let address: SocketAddr = bind.parse()?;
    let state = AppState { settings, verifier };
    let app = Router::new()
        .route("/healthz", get(health))
        .route("/v1/provider-health", get(provider_health))
        .route("/v1/route", post(route))
        .layer(DefaultBodyLimit::max(4096))
        .with_state(state);
    let listener = TcpListener::bind(address).await?;
    tracing::info!(address = %listener.local_addr()?, "CI Router started");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_settings() -> Settings {
        let sha = "a".repeat(40);
        Settings {
            audience: "urn:n0safe:ci-router".to_string(),
            owner: "n0safe-labs".to_string(),
            owner_id: TRUSTED_OWNER_ID.to_string(),
            allowed_workflow_ref: format!(
                "n0safe-labs/.github/.github/workflows/ci-router-select.yml@{sha}"
            ),
            allowed_workflow_sha: sha,
            allowed_events: ["push", "pull_request", "schedule", "workflow_dispatch"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            health_file: "/tmp/providers.json".to_string(),
            max_health_age_seconds: 300,
            account_file: "/tmp/blacksmith-account.json".to_string(),
            max_account_age_seconds: 180,
            provider_priority: vec!["blacksmith".to_string(), "github".to_string()],
        }
    }

    fn test_claims() -> GitHubClaims {
        GitHubClaims {
            exp: 1,
            iss: GITHUB_ISSUER.to_string(),
            aud: Value::String("urn:n0safe:ci-router".to_string()),
            sub: "repo:n0safe-labs/deployer:ref:refs/heads/main".to_string(),
            repository: "n0safe-labs/deployer".to_string(),
            repository_id: Value::String("123456".to_string()),
            repository_owner: "n0safe-labs".to_string(),
            repository_owner_id: Value::String(TRUSTED_OWNER_ID.to_string()),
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
        }
    }

    #[test]
    fn allows_any_repository_within_the_trusted_organization() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.repository = "n0safe-labs/another-project".to_string();
        claims.sub = "repo:n0safe-labs/another-project:ref:refs/heads/main".to_string();
        claims.workflow_ref =
            "n0safe-labs/another-project/.github/workflows/test.yml@refs/heads/main".to_string();
        assert!(claims_authorized(&claims, &settings));
    }

    #[test]
    fn accepts_supported_push_and_pull_request_events() {
        let settings = test_settings();
        let mut claims = test_claims();
        assert!(claims_authorized(&claims, &settings));
        claims.event_name = "pull_request".to_string();
        claims.git_ref = "refs/pull/42/merge".to_string();
        claims.sub = "repo:n0safe-labs/deployer:pull_request".to_string();
        assert!(claims_authorized(&claims, &settings));
        claims.sub = format!(
            "repo:n0safe-labs@{}/deployer@123456:pull_request",
            TRUSTED_OWNER_ID
        );
        assert!(claims_authorized(&claims, &settings));
    }

    #[test]
    fn accepts_immutable_subject_format() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.sub = format!(
            "repo:n0safe-labs@{}/deployer@123456:ref:refs/heads/main",
            TRUSTED_OWNER_ID
        );
        assert!(claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_wrong_organization_name_or_id() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.repository_owner = "another-org".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.repository_owner_id = Value::String("999999".to_string());
        assert!(!claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_repository_identity_or_caller_workflow_mismatch() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.repository = "another-org/repo".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.workflow_ref =
            "another-org/repo/.github/workflows/ci.yml@refs/heads/main".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.repository_id = Value::Null;
        assert!(!claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_untrusted_reusable_workflow_or_sha() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.job_workflow_ref =
            "n0safe-labs/.github/.github/workflows/other.yml@refs/heads/main".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.job_workflow_sha = "c".repeat(40);
        assert!(!claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_unapproved_events_and_non_github_runners() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.event_name = "pull_request_target".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.runner_environment = "self-hosted".to_string();
        assert!(!claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_subject_that_does_not_match_repository_or_ref() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.sub = "repo:n0safe-labs/another-project:ref:refs/heads/main".to_string();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.sub = "repo:n0safe-labs/deployer:ref:refs/heads/another-branch".to_string();
        assert!(!claims_authorized(&claims, &settings));
    }

    #[test]
    fn rejects_missing_subject_or_malformed_caller_workflow() {
        let settings = test_settings();
        let mut claims = test_claims();
        claims.sub.clear();
        assert!(!claims_authorized(&claims, &settings));
        let mut claims = test_claims();
        claims.workflow_sha = "not-a-sha".to_string();
        assert!(!claims_authorized(&claims, &settings));
    }

    fn test_snapshot(blacksmith_status: &str, github_status: &str, generated_at: u64) -> Value {
        serde_json::json!({
            "schema_version": 1,
            "generated_at": generated_at,
            "providers": {
                "blacksmith": {
                    "status": blacksmith_status,
                    "account_eligibility": "eligible",
                    "runner": BLACKSMITH_RUNNER,
                    "reason": "Blacksmith status operational; account gate eligible"
                },
                "github": {
                    "status": github_status,
                    "account_eligibility": "eligible",
                    "runner": GITHUB_RUNNER,
                    "reason": "GitHub Actions status operational"
                }
            }
        })
    }

    fn test_account_snapshot(
        observed_at: u64,
        account_status: &str,
        eligible: bool,
        blocked: bool,
    ) -> Value {
        serde_json::json!({
            "schema_version": 1,
            "provider": "blacksmith",
            "organization": TRUSTED_OWNER,
            "source": "blacksmith_mcp.list_spend_limits",
            "observed_at_unix": observed_at,
            "expires_at_unix": observed_at + 180,
            "ttl_seconds": 180,
            "account_status": account_status,
            "eligible": eligible,
            "blocked": blocked,
            "limit_action": "block",
            "limit_configured": true,
            "limit_enforced": true,
            "group": "runners",
            "scope": "org"
        })
    }

    #[test]
    fn selects_blacksmith_when_healthy_and_account_eligible() {
        let settings = test_settings();
        let mut snapshot = test_snapshot("healthy", "healthy", 1000);
        // This legacy/manual field is intentionally ignored by routing.
        snapshot["providers"]["blacksmith"]["account_eligibility"] =
            Value::String("blocked".to_string());
        let account = test_account_snapshot(1000, "eligible", true, false);
        let selected = select_provider(&snapshot, Some(&account), 1010, &settings).unwrap();
        assert_eq!(selected.0, "blacksmith");
        assert_eq!(selected.1, BLACKSMITH_RUNNER);
    }

    #[test]
    fn selects_github_when_blacksmith_is_blocked() {
        let settings = test_settings();
        let snapshot = test_snapshot("blocked", "healthy", 1000);
        let account = test_account_snapshot(1000, "eligible", true, false);
        let selected = select_provider(&snapshot, Some(&account), 1010, &settings).unwrap();
        assert_eq!(selected.0, "github");
        assert_eq!(selected.1, GITHUB_RUNNER);
    }

    #[test]
    fn rejects_stale_provider_health_snapshot() {
        let settings = test_settings();
        let snapshot = test_snapshot("healthy", "healthy", 1000);
        assert!(matches!(
            select_provider(
                &snapshot,
                Some(&test_account_snapshot(1000, "eligible", true, false)),
                1400,
                &settings
            ),
            Err(ApiError::Unavailable)
        ));
    }

    #[test]
    fn refuses_to_select_when_no_provider_is_healthy() {
        let settings = test_settings();
        let snapshot = test_snapshot("blocked", "unknown", 1000);
        assert!(matches!(
            select_provider(
                &snapshot,
                Some(&test_account_snapshot(1000, "eligible", true, false)),
                1010,
                &settings
            ),
            Err(ApiError::NoEligibleProvider)
        ));
    }

    #[test]
    fn refuses_blacksmith_without_account_eligibility() {
        let settings = test_settings();
        let snapshot = test_snapshot("healthy", "blocked", 1000);
        let account = test_account_snapshot(1000, "blocked", false, true);
        assert!(matches!(
            select_provider(&snapshot, Some(&account), 1010, &settings),
            Err(ApiError::NoEligibleProvider)
        ));
    }

    #[test]
    fn selects_github_when_blacksmith_account_limit_is_blocking() {
        let settings = test_settings();
        let snapshot = test_snapshot("healthy", "healthy", 1000);
        let account = test_account_snapshot(1000, "blocked", false, true);
        let selected = select_provider(&snapshot, Some(&account), 1010, &settings).unwrap();
        assert_eq!(selected.0, "github");
        assert_eq!(selected.1, GITHUB_RUNNER);
    }

    #[test]
    fn selects_github_when_blacksmith_account_snapshot_is_missing() {
        let settings = test_settings();
        let snapshot = test_snapshot("healthy", "healthy", 1000);
        let selected = select_provider(&snapshot, None, 1010, &settings).unwrap();
        assert_eq!(selected.0, "github");
    }

    #[test]
    fn selects_github_when_blacksmith_account_snapshot_is_stale_or_expired() {
        let mut settings = test_settings();
        settings.max_account_age_seconds = 60;
        let snapshot = test_snapshot("healthy", "healthy", 1000);
        let stale_but_unexpired = test_account_snapshot(900, "eligible", true, false);
        let expired = test_account_snapshot(700, "eligible", true, false);
        assert_eq!(
            select_provider(&snapshot, Some(&stale_but_unexpired), 1010, &settings)
                .unwrap()
                .0,
            "github"
        );
        assert_eq!(
            select_provider(&snapshot, Some(&expired), 1010, &settings)
                .unwrap()
                .0,
            "github"
        );
    }

    #[test]
    fn rejects_account_snapshot_for_another_organization() {
        let settings = test_settings();
        let snapshot = test_snapshot("healthy", "healthy", 1000);
        let mut account = test_account_snapshot(1000, "eligible", true, false);
        account["organization"] = Value::String("another-org".to_string());
        assert_eq!(
            select_provider(&snapshot, Some(&account), 1010, &settings)
                .unwrap()
                .0,
            "github"
        );
    }
}
