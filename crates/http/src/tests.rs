use super::*;
use axum::body::{self, Body};
use axum::http::Request;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tower::ServiceExt;

async fn setup() -> (Router, TempDir) {
    let (app, dir) = setup_state().await;
    (router(app), dir)
}
async fn setup_state() -> (Shared, TempDir) {
    let dir = TempDir::new().unwrap();
    let policy = dir.path().join("policy.json");
    let hash = hex::encode(Sha256::digest(b"fixture-token"));
    tokio::fs::write(
        &policy,
        json!({"principals":[{"tenant":"example","scopes":[],"token_sha256":hash}]}).to_string(),
    )
    .await
    .unwrap();
    (
        Arc::new(App {
            store: Store::from_env().unwrap(),
            policy,
            slots: Arc::new(Semaphore::new(2)),
            origins: vec!["http://localhost:8080".into()],
            metrics_token: None,
            metrics: Metrics::default(),
        }),
        dir,
    )
}
#[tokio::test]
async fn in_flight_revocation_covers_negative_lookups() {
    let (app, dir) = setup_state().await;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        "Bearer fixture-token".parse().unwrap(),
    );
    let grant = authenticate(&app, &headers).await.unwrap();
    tokio::fs::write(dir.path().join("policy.json"), br#"{"principals":[]}"#)
        .await
        .unwrap();
    for value in [
        json!({"op":"lookup","start":"example/service/missing"}),
        json!({"op":"status"}),
    ] {
        let outcome = execute(
            &app,
            &headers,
            grant.clone(),
            serde_json::from_value(value).unwrap(),
        )
        .await;
        assert!(matches!(outcome, Err(Failure::Unauthorized)));
    }
}
async fn post(
    app: &Router,
    path: &str,
    payload: Value,
    token: &str,
    origin: &str,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("origin", origin)
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(request).await.unwrap();
    let status = resp.status();
    let bytes = body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
#[tokio::test]
async fn policy_replacement_and_failure_are_effective_on_rest_and_mcp() {
    let (app, dir) = setup().await;
    let rest = json!({"op":"status"});
    let rpc = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{"name":"get_index_status","arguments":{}}});
    let local = "http://localhost:8080";
    let query = post(
        &app,
        "/v1/graph/query",
        rest.clone(),
        "fixture-token",
        local,
    )
    .await;
    let tool = post(&app, "/mcp", rpc.clone(), "fixture-token", local).await;
    assert_eq!(query.0, StatusCode::OK);
    assert_eq!(tool.1["result"]["structuredContent"], query.1);
    assert_eq!(
        post(
            &app,
            "/mcp",
            rpc.clone(),
            "fixture-token",
            "https://untrusted.invalid"
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    tokio::fs::write(dir.path().join("policy.json"), br#"{"principals":[]}"#)
        .await
        .unwrap();
    for (uri, payload) in [("/mcp", rpc.clone()), ("/v1/graph/query", rest.clone())] {
        assert_eq!(
            post(&app, uri, payload, "fixture-token", local).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    tokio::fs::write(dir.path().join("policy.json"), "invalid")
        .await
        .unwrap();
    assert_eq!(
        post(&app, "/mcp", rpc, "fixture-token", local).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
}
#[tokio::test]
async fn mcp_initialization_notification_list_and_argument_bounds() {
    let (app, _dir) = setup().await;
    let local = "http://localhost:8080";
    let init = json!({"id":0,"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"tester","version":"1"}}});
    assert_eq!(
        post(&app, "/mcp", init, "fixture-token", local).await.1["result"]["protocolVersion"],
        "2025-06-18"
    );
    let note = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(
        post(&app, "/mcp", note, "fixture-token", local).await.0,
        StatusCode::ACCEPTED
    );
    let list = json!({"id":"a","jsonrpc":"2.0","method":"tools/list"});
    let tools = post(&app, "/mcp", list, "fixture-token", local).await.1["result"]["tools"].clone();
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    let call = |args: Value| json!({"id":2,"jsonrpc":"2.0","method":"tools/call","params":{"name":"search_entities","arguments":args}});
    for args in [json!({"op":"status"}), json!({"tenant":"foreign"})] {
        assert_eq!(
            post(&app, "/mcp", call(args), "fixture-token", local)
                .await
                .1["error"]["code"],
            -32602
        );
    }
    assert_eq!(
        post(
            &app,
            "/mcp",
            call(json!({"limit":500})),
            "fixture-token",
            local
        )
        .await
        .1["result"]["isError"],
        true
    );
}
