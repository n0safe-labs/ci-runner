use std::{collections::HashSet, env};

pub const TRUSTED_OWNER: &str = "n0safe-labs";
pub const TRUSTED_OWNER_ID: &str = "355735050";
pub const TRUSTED_JOB_WORKFLOW_PATHS: &[&str] = &[
    "n0safe-labs/.github/.github/workflows/ci-router-select.yml",
    "n0safe-labs/.github/.github/workflows/ci-router-release.yml",
];
pub const SUPPORTED_EVENTS: &[&str] = &["push", "pull_request", "schedule", "workflow_dispatch"];
pub const SUPPORTED_PROVIDERS: &[&str] = &["blacksmith", "github"];

#[derive(Clone)]
pub struct Settings {
    pub audience: String,
    pub owner: String,
    pub owner_id: String,
    pub allowed_events: HashSet<String>,
    pub health_file: String,
    pub max_health_age_seconds: u64,
    pub blacksmith_account_file: String,
    pub github_account_file: String,
    pub max_account_age_seconds: u64,
    pub provider_priority: Vec<String>,
    pub blacksmith_concurrency_limit: u32,
    pub github_concurrency_limit: u32,
    pub lease_db: String,
    pub lease_ttl_seconds: u64,
    pub webhook_secret: Option<String>,
    pub bind: String,
}

fn env_u64(name: &str, default: u64) -> anyhow::Result<u64> {
    match env::var(name) {
        Ok(value) => Ok(value.parse()?),
        Err(_) => Ok(default),
    }
}

fn env_optional(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

impl Settings {
    pub fn from_env() -> anyhow::Result<Self> {
        let settings = Self {
            audience: env::var("CI_ROUTER_OIDC_AUDIENCE")?,
            owner: env::var("CI_ROUTER_ALLOWED_REPOSITORY_OWNER")?,
            owner_id: env::var("CI_ROUTER_ALLOWED_OWNER_ID")?,
            allowed_events: env::var("CI_ROUTER_ALLOWED_EVENTS")?
                .split(',')
                .map(str::trim)
                .filter(|event| !event.is_empty())
                .map(str::to_owned)
                .collect(),
            health_file: env::var("CI_ROUTER_PROVIDER_HEALTH_FILE")?,
            max_health_age_seconds: env_u64("CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS", 300)?,
            blacksmith_account_file: env_optional("CI_ROUTER_BLACKSMITH_ACCOUNT_FILE")
                .unwrap_or_else(|| {
                    "/srv/ci-router-data/health/blacksmith-account.json".to_string()
                }),
            github_account_file: env_optional("CI_ROUTER_GITHUB_ACCOUNT_FILE")
                .unwrap_or_else(|| "/srv/ci-router-data/health/github-account.json".to_string()),
            max_account_age_seconds: env_u64(
                "CI_ROUTER_ACCOUNT_MAX_AGE_SECONDS",
                env_u64("CI_ROUTER_BLACKSMITH_ACCOUNT_MAX_AGE_SECONDS", 180)?,
            )?,
            provider_priority: env::var("CI_ROUTER_PROVIDER_PRIORITY")
                .unwrap_or_else(|_| "blacksmith,github".to_string())
                .split(',')
                .map(str::trim)
                .filter(|provider| !provider.is_empty())
                .map(str::to_owned)
                .collect(),
            blacksmith_concurrency_limit: env_u64("CI_ROUTER_BLACKSMITH_CONCURRENCY_LIMIT", 1)?
                as u32,
            github_concurrency_limit: env_u64("CI_ROUTER_GITHUB_CONCURRENCY_LIMIT", 1)? as u32,
            lease_db: env_optional("CI_ROUTER_LEASE_DB")
                .unwrap_or_else(|| "/srv/ci-router-data/leases.sqlite3".to_string()),
            lease_ttl_seconds: env_u64("CI_ROUTER_LEASE_TTL_SECONDS", 6 * 3600)?,
            webhook_secret: env_optional("CI_ROUTER_WEBHOOK_SECRET"),
            bind: env_optional("CI_ROUTER_BIND").unwrap_or_else(|| "127.0.0.1:8080".to_string()),
        };
        settings.validate()?;
        Ok(settings)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.owner != TRUSTED_OWNER || self.owner_id != TRUSTED_OWNER_ID {
            anyhow::bail!("router organization identity does not match the compiled trust anchor");
        }
        if self.audience != "urn:n0safe:ci-router" {
            anyhow::bail!("unexpected OIDC audience configuration");
        }
        if self.allowed_events.is_empty()
            || self
                .allowed_events
                .iter()
                .any(|event| !SUPPORTED_EVENTS.contains(&event.as_str()))
        {
            anyhow::bail!("CI_ROUTER_ALLOWED_EVENTS contains an empty or unsupported event set");
        }
        if self.provider_priority.is_empty()
            || self
                .provider_priority
                .iter()
                .any(|provider| !SUPPORTED_PROVIDERS.contains(&provider.as_str()))
            || self.provider_priority.iter().collect::<HashSet<_>>().len()
                != self.provider_priority.len()
        {
            anyhow::bail!("CI_ROUTER_PROVIDER_PRIORITY must contain unique supported providers");
        }
        if !(30..=3600).contains(&self.max_health_age_seconds) {
            anyhow::bail!("CI_ROUTER_PROVIDER_HEALTH_MAX_AGE_SECONDS must be between 30 and 3600");
        }
        if !(30..=3600).contains(&self.max_account_age_seconds) {
            anyhow::bail!("CI_ROUTER_ACCOUNT_MAX_AGE_SECONDS must be between 30 and 3600");
        }
        if !(1..=100).contains(&self.blacksmith_concurrency_limit)
            || !(1..=100).contains(&self.github_concurrency_limit)
        {
            anyhow::bail!("provider concurrency limits must be between 1 and 100");
        }
        if !(60..=86_400 * 2).contains(&self.lease_ttl_seconds) {
            anyhow::bail!("CI_ROUTER_LEASE_TTL_SECONDS must be between 60 and 172800");
        }
        Ok(())
    }

    pub fn concurrency_limit(&self, provider: &str) -> Option<u32> {
        match provider {
            "blacksmith" => Some(self.blacksmith_concurrency_limit),
            "github" => Some(self.github_concurrency_limit),
            _ => None,
        }
    }

    pub fn account_file(&self, provider: &str) -> Option<&str> {
        match provider {
            "blacksmith" => Some(&self.blacksmith_account_file),
            "github" => Some(&self.github_account_file),
            _ => None,
        }
    }
}
