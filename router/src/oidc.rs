use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use serde::Deserialize;
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

use crate::settings::{Settings, TRUSTED_JOB_WORKFLOW_PATHS, TRUSTED_OWNER_ID};

pub const GITHUB_ISSUER: &str = "https://token.actions.githubusercontent.com";
pub const GITHUB_JWKS_URL: &str = "https://token.actions.githubusercontent.com/.well-known/jwks";
const JWKS_CACHE_TTL: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub struct GitHubOidcVerifier {
    client: reqwest::Client,
    cache: Arc<RwLock<Option<CachedJwks>>>,
}

#[derive(Clone)]
struct CachedJwks {
    fetched_at: Instant,
    keys: JwkSet,
}

#[derive(Debug)]
pub enum VerifyError {
    Rejected,
    Unavailable,
}

impl GitHubOidcVerifier {
    pub fn new() -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(8))
            .user_agent("n0safe-ci-router/0.3")
            .build()?;
        Ok(Self {
            client,
            cache: Arc::new(RwLock::new(None)),
        })
    }

    async fn load_jwks(&self, force_refresh: bool) -> Result<JwkSet, VerifyError> {
        if !force_refresh {
            let cache = self.cache.read().await;
            if let Some(cached) = cache.as_ref()
                && cached.fetched_at.elapsed() < JWKS_CACHE_TTL
            {
                return Ok(cached.keys.clone());
            }
        }

        let mut cache = self.cache.write().await;
        if !force_refresh
            && let Some(cached) = cache.as_ref()
            && cached.fetched_at.elapsed() < JWKS_CACHE_TTL
        {
            return Ok(cached.keys.clone());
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

    pub async fn verify(
        &self,
        token: &str,
        settings: &Settings,
    ) -> Result<GitHubClaims, VerifyError> {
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

#[derive(Debug, Deserialize, Clone)]
pub struct GitHubClaims {
    pub exp: u64,
    pub iss: String,
    pub aud: Value,
    pub sub: String,
    pub repository: String,
    pub repository_id: Value,
    pub repository_owner: String,
    pub repository_owner_id: Value,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub workflow_ref: String,
    pub workflow_sha: String,
    pub job_workflow_ref: String,
    pub job_workflow_sha: String,
    pub event_name: String,
    pub runner_environment: String,
    pub run_id: Value,
    pub run_attempt: Value,
}

impl GitHubClaims {
    /// Stable per workflow-attempt identity used for idempotent selection and
    /// reservation release.
    pub fn workflow_run_key(&self) -> Option<String> {
        let run_id = json_id(&self.run_id)?;
        let attempt = json_id(&self.run_attempt)?;
        Some(format!("{}#{}#{}", self.repository, run_id, attempt))
    }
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
        .filter(|id| !id.is_empty())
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

    expected.contains(&claims.sub)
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

/// The reusable workflow called must be one of the shared organization
/// workflows, pinned by SHA. Pinning is enforced by the caller; the router
/// trusts only: owner, repository name, workflow path and valid SHA identity.
fn trusted_job_workflow(claims: &GitHubClaims) -> bool {
    if !is_sha1(&claims.job_workflow_sha) {
        return false;
    }
    let Some((path, revision)) = claims.job_workflow_ref.rsplit_once('@') else {
        return false;
    };
    TRUSTED_JOB_WORKFLOW_PATHS.contains(&path)
        && !revision.is_empty()
        && claims
            .job_workflow_ref
            .eq_ignore_ascii_case(&format!("{path}@{}", claims.job_workflow_sha))
}

pub fn claims_authorized(claims: &GitHubClaims, settings: &Settings) -> bool {
    let mut repository_parts = claims.repository.split('/');
    let Some(repository_owner) = repository_parts.next() else {
        return false;
    };
    let Some(repository_name) = repository_parts.next() else {
        return false;
    };

    !repository_name.is_empty()
        && claims.exp > 0
        && claims.iss == GITHUB_ISSUER
        && !claims.aud.is_null()
        && !claims.sub.is_empty()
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
        && trusted_job_workflow(claims)
        && !claims.event_name.is_empty()
        && settings.allowed_events.contains(&claims.event_name)
        && claims.runner_environment == "github-hosted"
        && positive_id(&claims.run_id)
        && positive_id(&claims.run_attempt)
}
