use std::sync::Arc;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};
use ci_router::{
    AppState, GitHubOidcVerifier, LeaseStore, Metrics, Settings, github_webhook, health,
    healthz_detailed, metrics, provider_health, providers_diagnostic, release, reservations, route,
    shutdown_signal,
};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

const MAX_BODY_BYTES: usize = 16 * 1024;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let settings = Arc::new(Settings::from_env()?);
    let verifier = GitHubOidcVerifier::new()?;
    let leases = LeaseStore::open(&settings.lease_db)?;
    let address: std::net::SocketAddr = settings.bind.parse()?;
    let state = AppState {
        settings,
        verifier,
        leases: Arc::new(leases),
        metrics: Arc::new(Metrics::default()),
    };
    let app = Router::new()
        .route("/healthz", get(health))
        .route("/v1/healthz", get(healthz_detailed))
        .route("/v1/provider-health", get(provider_health))
        .route("/v1/providers", get(providers_diagnostic))
        .route("/v1/route", post(route))
        .route("/v1/release", post(release))
        .route("/v1/reservations", get(reservations))
        .route("/v1/metrics", get(metrics))
        .route("/v1/webhooks/github", post(github_webhook))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state);
    let listener = TcpListener::bind(address).await?;
    tracing::info!(address = %listener.local_addr()?, "CI Router started");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
