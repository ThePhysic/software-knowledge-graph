//! Authenticated graph clients share a single query execution path.
mod auth;
mod mcp;
mod schema;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use auth::{Policy, Principal, credential, same_digest, valid_digest};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use graph_domain::Graph;
use graph_pipeline::Store;
use graph_query::{Query, QueryError, QueryResult};
use serde_json::json;
use std::{
    env,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
use tracing::Instrument;

struct App {
    store: Store,
    policy: PathBuf,
    slots: Arc<Semaphore>,
    origins: Vec<String>,
    metrics_token: Option<String>,
    metrics: Metrics,
}
#[derive(Default)]
struct Metrics {
    queries: AtomicU64,
    denied: AtomicU64,
    failed: AtomicU64,
    duration_us: AtomicU64,
    duration_count: AtomicU64,
    below: [AtomicU64; 4],
}
type Shared = Arc<App>;

#[derive(Debug, Clone, Copy)]
enum Failure {
    Unauthorized,
    Invalid,
    Missing,
    Busy,
    Unavailable,
}
impl Failure {
    fn status(self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::Missing => StatusCode::NOT_FOUND,
            Self::Busy => StatusCode::TOO_MANY_REQUESTS,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
    fn message(self) -> &'static str {
        match self {
            Self::Unauthorized => "authentication required",
            Self::Invalid => "invalid graph request",
            Self::Missing => "entity unavailable",
            Self::Busy => "query capacity reached",
            Self::Unavailable => "graph or policy temporarily unavailable",
        }
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let mut response = (self.status(), Json(json!({"error":self.message()}))).into_response();
        if matches!(self, Self::Unauthorized) {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                "Bearer".parse().expect("static header"),
            );
        }
        response
    }
}
impl From<QueryError> for Failure {
    fn from(e: QueryError) -> Self {
        match e {
            QueryError::Invalid(_) => Self::Invalid,
            QueryError::Unavailable => Self::Missing,
        }
    }
}

async fn authenticate(app: &App, headers: &HeaderMap) -> Result<Principal, Failure> {
    let denied = || {
        app.metrics.denied.fetch_add(1, Ordering::Relaxed);
        Failure::Unauthorized
    };
    let digest = credential(headers).ok_or_else(denied)?;
    let policy = Policy::read(&app.policy)
        .await
        .map_err(|_| Failure::Unavailable)?;
    policy.find(&digest).ok_or_else(denied)
}

#[tracing::instrument(name="graph.query",skip_all,fields(operation=?query.op))]
async fn execute(
    app: &Shared,
    headers: &HeaderMap,
    principal: Principal,
    query: Query,
) -> Result<QueryResult, Failure> {
    query.validate()?;
    let permit = app
        .slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Failure::Busy)?;
    let now = Instant::now();
    app.metrics.queries.fetch_add(1, Ordering::Relaxed);
    let compute = async {
        let events = app
            .store
            .current(&principal.tenant, &principal.scopes)
            .await
            .map_err(|_| Failure::Unavailable)?;
        if !events
            .iter()
            .all(|e| e.tenant == principal.tenant && principal.scopes.contains(&e.scope))
        {
            return Err(Failure::Unavailable);
        }
        let scopes = principal.scopes.clone();
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _guard = span.enter();
            let graph = Graph::from_events(events).map_err(|_| Failure::Unavailable)?;
            graph_query::execute(&graph, &scopes, &query).map_err(Failure::from)
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let outcome = compute.await;
        // A negative lookup also carries information about the original grant.
        if authenticate(app, headers).await? != principal {
            return Err(Failure::Unauthorized);
        }
        outcome
    })
    .await
    .unwrap_or(Err(Failure::Unavailable));
    let micros = now.elapsed().as_micros() as u64;
    app.metrics.duration_us.fetch_add(micros, Ordering::Relaxed);
    app.metrics.duration_count.fetch_add(1, Ordering::Relaxed);
    for (i, bound) in [10000, 100000, 500000, 2000000].iter().enumerate() {
        if micros <= *bound {
            app.metrics.below[i].fetch_add(1, Ordering::Relaxed);
        }
    }
    if result.is_err() {
        app.metrics.failed.fetch_add(1, Ordering::Relaxed);
    }
    result
}
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
}
async fn query(State(app): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    let principal = match authenticate(&app, &headers).await {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    if !is_json(&headers) {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let Ok(q) = serde_json::from_slice(&body) else {
        return Failure::Invalid.into_response();
    };
    match execute(&app, &headers, principal, q).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => e.into_response(),
    }
}
async fn ready(State(app): State<Shared>) -> StatusCode {
    if Policy::read(&app.policy).await.is_ok() && app.store.ready().await.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
async fn metrics(State(app): State<Shared>, headers: HeaderMap) -> Response {
    if !app
        .metrics_token
        .as_deref()
        .zip(credential(&headers))
        .is_some_and(|(expected, actual)| same_digest(expected, &actual))
    {
        return Failure::Unauthorized.into_response();
    }
    let m = &app.metrics;
    let load = |value: &AtomicU64| value.load(Ordering::Relaxed);
    let mut body = format!(
        "# TYPE graph_queries_total counter\ngraph_queries_total {}\n# TYPE graph_auth_denials_total counter\ngraph_auth_denials_total {}\n# TYPE graph_query_failures_total counter\ngraph_query_failures_total {}\n# TYPE graph_query_duration_seconds histogram\n",
        load(&m.queries),
        load(&m.denied),
        load(&m.failed)
    );
    for (i, bound) in ["0.01", "0.1", "0.5", "2"].iter().enumerate() {
        body.push_str(&format!(
            "graph_query_duration_seconds_bucket{{le=\"{bound}\"}} {}\n",
            load(&m.below[i])
        ));
    }
    // A query is counted in the histogram only once it ends.
    let n = load(&m.duration_count);
    body.push_str(&format!("graph_query_duration_seconds_bucket{{le=\"+Inf\"}} {n}\ngraph_query_duration_seconds_count {n}\ngraph_query_duration_seconds_sum {}\n",load(&m.duration_us) as f64 / 1e6));
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

async fn boundary(State(app): State<Shared>, request: Request, next: Next) -> Response {
    let origins = request.headers().get_all(header::ORIGIN);
    if origins.iter().count() > 1
        || origins.iter().any(|o| {
            !o.to_str()
                .ok()
                .is_some_and(|o| app.origins.iter().any(|v| v == o))
        })
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let route = request.uri().path();
    let named = match route {
        "/mcp" => "mcp",
        "/v1/graph/query" => "rest.query",
        "/ready" => "ready",
        "/metrics" => "metrics",
        _ => "http",
    };
    let mut response = async {
        if let Some(parent) = request
            .headers()
            .get("traceparent")
            .and_then(|s| s.to_str().ok())
        {
            graph_telemetry::adopt(parent);
        }
        next.run(request).await
    }
    .instrument(tracing::info_span!("graph.request", route = named))
    .await;
    let h = response.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        "no-store".parse().expect("static header"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        "nosniff".parse().expect("static header"),
    );
    h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'".parse().expect("static header"));
    response
}

fn router(app: Shared) -> Router {
    Router::new()
        .route(
            "/",
            get(async || Html(include_str!("../../../frontend/index.html"))),
        )
        .route(
            "/explorer.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../../../frontend/explorer.css"),
                )
            }),
        )
        .route(
            "/explorer.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../../../frontend/explorer.js"),
                )
            }),
        )
        .route("/health", get(async || StatusCode::OK))
        .route("/ready", get(ready))
        .route("/metrics", get(metrics))
        .route("/openapi.json", get(async || Json(schema::openapi())))
        .route("/v1/graph/query", post(query))
        .route("/mcp", post(mcp::request))
        .layer(DefaultBodyLimit::max(32768))
        .layer(middleware::from_fn_with_state(app.clone(), boundary))
        .with_state(app)
}

pub async fn serve() -> Result<()> {
    let bind = env::var("GRAPH_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let origins = env::var("GRAPH_ALLOWED_ORIGINS")
        .unwrap_or_else(|_| "http://localhost:8080,http://127.0.0.1:8080".into());
    let policy =
        PathBuf::from(env::var("GRAPH_POLICY_FILE").context("GRAPH_POLICY_FILE is required")?);
    Policy::read(&policy)
        .await
        .context("cannot initialize authorization policy")?;
    let metrics_token = env::var("GRAPH_METRICS_TOKEN_SHA256").ok();
    anyhow::ensure!(
        metrics_token.as_deref().is_none_or(valid_digest),
        "invalid metrics credential digest"
    );
    let slots: usize = env::var("GRAPH_QUERY_SLOTS")
        .unwrap_or_else(|_| "4".into())
        .parse()
        .context("invalid GRAPH_QUERY_SLOTS")?;
    anyhow::ensure!(
        (1..=64).contains(&slots),
        "GRAPH_QUERY_SLOTS must be 1 through 64"
    );
    let app = Arc::new(App {
        store: Store::from_env()?,
        policy,
        slots: Arc::new(Semaphore::new(slots)),
        origins: origins.split(',').map(|s| s.trim().to_owned()).collect(),
        metrics_token,
        metrics: Metrics::default(),
    });
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!(bind=%bind,"serving graph queries");
    axum::serve(listener, router(app))
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _=tokio::signal::ctrl_c()=>{}, _=terminate.recv()=>{} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
