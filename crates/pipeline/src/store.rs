use std::{env, time::Duration};

use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use graph_domain::Event;
use reqwest::{Client, RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::encode_event;

const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_PARTITIONS: usize = 4096;

#[derive(Clone)]
pub struct Store {
    http: Client,
    url: Url,
    database: String,
    user: String,
    password: String,
}

#[derive(Serialize)]
struct Observation<'a> {
    #[serde(flatten)]
    event: &'a Event,
    digest: String,
}

#[derive(Deserialize)]
struct Published {
    #[serde(flatten)]
    event: Event,
    conflict: u8,
}

/// Validate and encode a complete storage row before it joins a worker batch.
/// A compact external envelope can grow when serde fills omitted default fields.
pub(crate) fn observation_row(event: &Event) -> Result<Vec<u8>> {
    let encoded = encode_event(event)?;
    let digest = format!("{:x}", Sha256::digest(encoded));
    let mut row = serde_json::to_vec(&Observation { event, digest })?;
    row.push(b'\n');
    Ok(row)
}

impl Store {
    pub fn from_env() -> Result<Self> {
        let url: Url = env::var("CLICKHOUSE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8123".into())
            .parse()
            .context("invalid CLICKHOUSE_URL")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "CLICKHOUSE_URL must be an HTTP(S) endpoint without embedded credentials or parameters"
        );
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self {
            http,
            url,
            database: env::var("CLICKHOUSE_DATABASE").unwrap_or_else(|_| "default".into()),
            user: env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "default".into()),
            password: env::var("CLICKHOUSE_PASSWORD").unwrap_or_default(),
        })
    }

    fn request(&self) -> RequestBuilder {
        self.http
            .post(self.url.clone())
            .basic_auth(&self.user, Some(&self.password))
            .query(&[
                ("database", self.database.as_str()),
                ("wait_end_of_query", "1"),
            ])
    }

    async fn execute(&self, request: RequestBuilder, limit: usize) -> Result<Vec<u8>> {
        let response = request
            .send()
            .await
            .map_err(|err| err.without_url())
            .context("ClickHouse transport unavailable")?;
        // Database exception bodies can contain source records and query parameters.
        ensure!(
            response.status().is_success()
                && !response
                    .headers()
                    .contains_key("x-clickhouse-exception-code"),
            "ClickHouse request failed (HTTP {}, exception {})",
            response.status(),
            response
                .headers()
                .get("x-clickhouse-exception-code")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unspecified")
        );
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| err.without_url())?;
            ensure!(
                chunk.len() <= limit.saturating_sub(bytes.len()),
                "ClickHouse response exceeds query budget"
            );
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub async fn init(&self) -> Result<()> {
        self.execute(
            self.request()
                .body(include_str!("../sql/001_observations.sql")),
            1024,
        )
        .await?;
        self.ready().await
    }

    pub async fn ready(&self) -> Result<()> {
        self.execute(self.request().body("SELECT tenant, scope, partition, version, schema_version, event_id, occurred_at, digest, nodes, edges FROM graph_observations_v1 LIMIT 0"), 1024).await?;
        Ok(())
    }

    pub async fn write(&self, event: &Event) -> Result<()> {
        self.write_batch(&[event]).await
    }

    #[tracing::instrument(name = "graph.storage.write", skip_all, fields(events = events.len()))]
    pub async fn write_batch(&self, events: &[&Event]) -> Result<()> {
        ensure!(events.len() <= 64, "batch exceeds limit");
        if events.is_empty() {
            return Ok(());
        }
        let mut rows = Vec::new();
        for &event in events {
            rows.extend(observation_row(event)?);
        }
        self.insert_rows(rows).await
    }

    #[tracing::instrument(name = "graph.storage.insert", skip_all)]
    pub(crate) async fn insert_rows(&self, rows: Vec<u8>) -> Result<()> {
        let request = self
            .request()
            .query(&[
                (
                    "query",
                    "INSERT INTO graph_observations_v1 FORMAT JSONEachRow",
                ),
                ("input_format_json_named_tuples_as_objects", "1"),
            ])
            .body(rows);
        self.execute(request, 1024).await?;
        Ok(())
    }

    /// Hydrate exactly the partitions visible to the current authenticated subject.
    #[tracing::instrument(name = "graph.storage.current", skip_all)]
    pub async fn current(&self, tenant: &str, scopes: &[String]) -> Result<Vec<Event>> {
        if scopes.is_empty() {
            return Ok(Vec::new());
        }
        ensure!(
            !tenant.is_empty()
                && tenant.len() <= 256
                && scopes.len() <= 256
                && scopes
                    .iter()
                    .all(|scope| !scope.is_empty() && scope.len() <= 256),
            "invalid storage access scope"
        );
        let scopes = serde_json::to_string(scopes)?;
        let request = self
            .request()
            .query(&[("param_tenant", tenant), ("param_scopes", scopes.as_str())])
            .body(include_str!("../sql/current.sql"));
        let bytes = self.execute(request, MAX_RESPONSE).await?;
        let mut events = Vec::new();
        for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
            ensure!(
                events.len() < MAX_PARTITIONS,
                "partition count exceeds query budget"
            );
            let row: Published =
                serde_json::from_slice(line).context("invalid ClickHouse graph record")?;
            ensure!(
                row.conflict == 0,
                "conflicting latest partition revision; reconcile from source"
            );
            events.push(row.event);
        }
        Ok(events)
    }
}
