use std::{env, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use async_nats::{
    ConnectOptions, HeaderMap,
    jetstream::{
        self, AckKind, Message,
        consumer::{AckPolicy, DeliverPolicy, PullConsumer, pull},
        stream::{Config, DiscardPolicy, RetentionPolicy, StorageType, Stream},
    },
};
use futures_util::StreamExt;
use graph_domain::Event;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tracing::{info, warn};

use crate::{MAX_EVENT_BYTES, Store, encode_event, store::observation_row};

const EVENTS: &str = "GRAPH_EVENTS_V1";
const QUARANTINE: &str = "GRAPH_QUARANTINE_V1";
const EVENT_SUBJECT: &str = "graph.events.v1.*.*";
const DLQ_SUBJECT: &str = "graph.quarantine.v1";
const CONSUMER: &str = "graph-index-v1";
const BATCH_BYTES: usize = 4 * 1024 * 1024;

async fn context() -> Result<jetstream::Context> {
    let url = env::var("NATS_URL").unwrap_or_else(|_| "nats://127.0.0.1:4222".into());
    let parsed = reqwest::Url::parse(&url).context("invalid NATS_URL")?;
    ensure!(
        matches!(parsed.scheme(), "nats" | "tls")
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "NATS_URL must name a single NATS or TLS endpoint without credentials"
    );
    ensure!(
        env::var_os("NATS_CREDENTIALS").is_none(),
        "NKey .creds files are unsupported; configure NATS_TOKEN or NATS_TOKEN_FILE"
    );
    let token = match (env::var_os("NATS_TOKEN"), env::var_os("NATS_TOKEN_FILE")) {
        (Some(_), Some(_)) => bail!("configure only one of NATS_TOKEN and NATS_TOKEN_FILE"),
        (Some(raw), None) => Some(
            raw.into_string()
                .map_err(|_| anyhow::anyhow!("NATS_TOKEN must be UTF-8"))?,
        ),
        (None, Some(path)) => {
            let mut text = String::new();
            tokio::fs::File::open(path)
                .await
                .context("could not open NATS_TOKEN_FILE")?
                .take(16_385)
                .read_to_string(&mut text)
                .await
                .context("could not read NATS_TOKEN_FILE")?;
            ensure!(text.len() <= 16_384, "NATS_TOKEN_FILE exceeds 16 KiB");
            let body = text
                .strip_suffix("\r\n")
                .or_else(|| text.strip_suffix('\n'))
                .unwrap_or(&text);
            Some(body.to_owned())
        }
        (None, None) => None,
    };
    let options = if let Some(token) = token {
        ensure!(
            !token.trim().is_empty()
                && token.len() <= 16_384
                && !token.chars().any(char::is_control),
            "invalid NATS service token"
        );
        ConnectOptions::with_token(token)
    } else {
        ConnectOptions::new()
    };
    let client = options
        .connection_timeout(Duration::from_secs(4))
        .connect(url)
        .await
        .context("connect to NATS")?;
    Ok(jetstream::new(client))
}

fn config(name: &str, subject: &str) -> Config {
    Config {
        name: name.into(),
        subjects: vec![subject.into()],
        max_bytes: 512 * 1024 * 1024,
        max_age: Duration::from_secs(7 * 24 * 60 * 60),
        max_message_size: (MAX_EVENT_BYTES + if name == EVENTS { 1024 } else { 4096 }) as i32,
        discard: DiscardPolicy::New,
        ..Default::default()
    }
}

async fn stream(context: &jetstream::Context, name: &str, subject: &str) -> Result<Stream> {
    let expected = config(name, subject);
    let stream = context.get_or_create_stream(&expected).await?;
    // The client returns existing resources by name even when their settings differ.
    let actual = &stream.cached_info().config;
    ensure!(
        actual.subjects == expected.subjects
            && actual.storage == StorageType::File
            && actual.retention == RetentionPolicy::Limits
            && actual.discard == DiscardPolicy::New
            && actual.max_message_size == expected.max_message_size
            && !actual.no_ack
            && actual.subject_transform.is_none(),
        "incompatible settings for durable graph stream {name}"
    );
    Ok(stream)
}

fn subject(event: &Event) -> String {
    let tenant = Sha256::digest(event.tenant.as_bytes());
    let scope = Sha256::digest(event.scope.as_bytes());
    format!("graph.events.v1.{tenant:x}.{scope:x}")
}

#[derive(Clone)]
pub struct Publisher {
    context: jetstream::Context,
}

impl Publisher {
    pub async fn connect() -> Result<Self> {
        let context = context().await?;
        stream(&context, EVENTS, EVENT_SUBJECT).await?;
        Ok(Self { context })
    }

    #[tracing::instrument(name = "graph.ingestion.publish", skip_all)]
    pub async fn publish(&self, event: &Event) -> Result<u64> {
        let bytes = encode_event(event)?;
        let mut headers = HeaderMap::new();
        if let Some(parent) = graph_telemetry::traceparent() {
            headers.insert("traceparent", parent.as_str());
        }
        let ack = self
            .context
            .publish_with_headers(subject(event), headers, bytes.into())
            .await?
            .await?;
        ensure!(
            ack.stream == EVENTS,
            "unexpected event stream acknowledgment"
        );
        Ok(ack.sequence)
    }
}

pub async fn publish(event: &Event) -> Result<u64> {
    Publisher::connect().await?.publish(event).await
}

/// Operator-only replay of one retained delivery after diagnosing/fixing an outage.
/// Invalid source records require a corrected snapshot from the authoritative connector.
pub async fn replay(sequence: u64, quarantined: bool) -> Result<u64> {
    let publisher = Publisher::connect().await?;
    let stream = publisher
        .context
        .get_stream(if quarantined { QUARANTINE } else { EVENTS })
        .await?;
    let original = stream.get_raw_message(sequence).await?;
    let event: Event =
        serde_json::from_slice(&original.payload).context("retained event is invalid")?;
    let route = if quarantined {
        original
            .headers
            .get("Graph-Original-Subject")
            .context("missing original route")?
            .as_str()
    } else {
        original.subject.as_str()
    };
    ensure!(
        subject(&event) == route,
        "retained event and original route disagree"
    );
    publisher.publish(&event).await
}

fn decode_row(route: &str, payload: &[u8]) -> Result<Vec<u8>> {
    ensure!(payload.len() <= MAX_EVENT_BYTES, "oversized event");
    let event: Event = serde_json::from_slice(payload)?;
    ensure!(subject(&event) == route, "routing scope mismatch");
    observation_row(&event)
}

async fn quarantine(
    context: &jetstream::Context,
    message: &Message,
    reason: &'static str,
) -> Result<()> {
    let info = message.info().map_err(anyhow::Error::from_boxed)?;
    let mut headers = HeaderMap::new();
    let sequence = info.stream_sequence.to_string();
    let key = format!(
        "{EVENTS}-{sequence}-{}",
        info.published.unix_timestamp_nanos()
    );
    headers.insert("Nats-Msg-Id", key.as_str());
    headers.insert("Graph-Source-Sequence", sequence.as_str());
    headers.insert("Graph-Original-Subject", message.subject.as_str());
    headers.insert("Graph-Reason", reason);
    let ack = context
        .publish_with_headers(DLQ_SUBJECT, headers, message.payload.clone())
        .await?
        .await?;
    ensure!(
        ack.stream == QUARANTINE,
        "unexpected quarantine acknowledgment"
    );
    // The original is acknowledged only after a durable DLQ copy exists.
    message
        .double_ack()
        .await
        .map_err(anyhow::Error::from_boxed)?;
    warn!(
        stream_sequence = info.stream_sequence,
        reason, "delivery quarantined"
    );
    Ok(())
}

async fn consumer(stream: &Stream) -> Result<PullConsumer> {
    let consumer: PullConsumer = stream
        .get_or_create_consumer(
            CONSUMER,
            pull::Config {
                durable_name: Some(CONSUMER.into()),
                ack_policy: AckPolicy::Explicit,
                ack_wait: Duration::from_secs(setting("GRAPH_ACK_WAIT_SECONDS", 30, 300)? as u64),
                max_ack_pending: 128,
                // The worker owns retry classification. An unavailable DLQ must never silently drop a message.
                max_deliver: -1,
                filter_subject: EVENT_SUBJECT.into(),
                ..Default::default()
            },
        )
        .await?;
    let actual = &consumer.cached_info().config;
    ensure!(
        actual.durable_name.as_deref() == Some(CONSUMER)
            && actual.ack_policy == AckPolicy::Explicit
            && actual.deliver_policy == DeliverPolicy::All
            && actual.max_deliver == -1
            && actual.filter_subject == EVENT_SUBJECT
            && actual.filter_subjects.is_empty()
            && (1..=128).contains(&actual.max_ack_pending)
            && !actual.headers_only,
        "incompatible settings for durable graph consumer {CONSUMER}"
    );
    Ok(consumer)
}

fn setting(key: &str, default: usize, max: usize) -> Result<usize> {
    let value = match env::var(key) {
        Ok(raw) => raw.parse().with_context(|| format!("invalid {key}"))?,
        Err(env::VarError::NotPresent) => default,
        Err(error) => return Err(error.into()),
    };
    ensure!(
        (1..=max).contains(&value),
        "{key} outside supported range 1..={max}"
    );
    Ok(value)
}

struct Worker {
    store: Store,
    context: jetstream::Context,
    consumer: PullConsumer,
    batch: usize,
    attempts: usize,
    ack_delay: Duration,
}

impl Worker {
    async fn connect() -> Result<Self> {
        let store = Store::from_env()?;
        store.init().await?;
        let context = context().await?;
        let events = stream(&context, EVENTS, EVENT_SUBJECT).await?;
        stream(&context, QUARANTINE, DLQ_SUBJECT).await?;
        let consumer = consumer(&events).await?;
        Ok(Self {
            store,
            context,
            consumer,
            batch: setting("GRAPH_BATCH_SIZE", 16, 64)?,
            attempts: setting("GRAPH_WRITE_ATTEMPTS", 8, 100)?,
            ack_delay: Duration::from_millis(match env::var("GRAPH_ACK_DELAY_MS") {
                Ok(raw) => {
                    let delay = raw.parse::<u64>().context("invalid GRAPH_ACK_DELAY_MS")?;
                    ensure!(delay <= 15000, "GRAPH_ACK_DELAY_MS exceeds 15000");
                    delay
                }
                Err(env::VarError::NotPresent) => 0,
                Err(error) => return Err(error.into()),
            }),
        })
    }

    #[tracing::instrument(name = "graph.index.batch", skip_all)]
    async fn step(&self) -> Result<()> {
        let mut messages = self
            .consumer
            .batch()
            .max_messages(self.batch)
            .max_bytes(BATCH_BYTES)
            .expires(Duration::from_millis(250))
            .messages()
            .await?;
        let mut valid = Vec::new();
        let mut linked = false;
        while let Some(message) = messages.next().await {
            let message = message.map_err(anyhow::Error::from_boxed)?;
            if let Some(parent) = message.headers.as_ref().and_then(|h| h.get("traceparent")) {
                if linked {
                    graph_telemetry::link(parent.as_str());
                } else {
                    graph_telemetry::adopt(parent.as_str());
                    linked = true;
                }
            }
            match decode_row(message.subject.as_str(), &message.payload) {
                Ok(row) => valid.push((row, message)),
                Err(_) => {
                    if let Err(error) = quarantine(&self.context, &message, "invalid_event").await {
                        warn!(%error, "quarantine unavailable; leaving invalid delivery pending");
                    }
                }
            }
        }
        self.persist(valid).await
    }

    async fn persist(&self, valid: Vec<(Vec<u8>, Message)>) -> Result<()> {
        if valid.is_empty() {
            return Ok(());
        }
        let mut rows = Vec::with_capacity(valid.iter().map(|(row, _)| row.len()).sum());
        for (row, _) in &valid {
            rows.extend_from_slice(row);
        }
        match self.store.insert_rows(rows).await {
            Ok(()) => {
                for (_, message) in &valid {
                    let info = message.info().map_err(anyhow::Error::from_boxed)?;
                    if info.delivered > 1 || !self.ack_delay.is_zero() {
                        info!(
                            stream_sequence = info.stream_sequence,
                            deliveries = info.delivered,
                            "index write committed before acknowledgment"
                        );
                    }
                }
                if !self.ack_delay.is_zero() {
                    tokio::time::sleep(self.ack_delay).await;
                }
                for (_, message) in &valid {
                    if let Err(error) = message.double_ack().await {
                        warn!(%error, "acknowledgment unconfirmed; delivery can be retried");
                    }
                }
                info!(events = valid.len(), "index batch committed");
            }
            Err(err) => {
                warn!(error = %err, events = valid.len(), "storage write failed");
                let multiple = valid.len() > 1;
                for (row, message) in valid {
                    if let Err(error) = self.handle_write_failure(row, &message, multiple).await {
                        warn!(%error, "delivery disposition unconfirmed; retry remains pending");
                    }
                }
            }
        }
        Ok(())
    }

    async fn handle_write_failure(
        &self,
        row: Vec<u8>,
        message: &Message,
        multiple: bool,
    ) -> Result<()> {
        let delivered = message.info().map_err(anyhow::Error::from_boxed)?.delivered;
        if delivered < self.attempts as i64 {
            let delay = Duration::from_secs(1 << delivered.clamp(0, 5));
            return message
                .ack_with(AckKind::Nak(Some(delay)))
                .await
                .map_err(anyhow::Error::from_boxed);
        }
        // A failed batch does not identify the rejected row. Before quarantining
        // a last-attempt delivery, give it an independent write and acknowledgment.
        if multiple && self.store.insert_rows(row).await.is_ok() {
            return message
                .double_ack()
                .await
                .map_err(anyhow::Error::from_boxed);
        }
        quarantine(&self.context, message, "storage_retry_exhausted").await
    }
}

/// Global broker counters for infrastructure operators. Access must be separate from tenant queries.
#[derive(Debug, Serialize)]
pub struct PipelineStatus {
    pub pending: u64,
    pub ack_pending: usize,
    pub redelivered: usize,
    pub ack_floor_stream_sequence: u64,
    pub quarantine_messages: u64,
}

pub async fn operator_status() -> Result<PipelineStatus> {
    let context = context().await?;
    let stream = context.get_stream(EVENTS).await?;
    let mut worker: PullConsumer = stream
        .get_consumer(CONSUMER)
        .await
        .map_err(anyhow::Error::from_boxed)?;
    let info = worker.info().await?;
    let mut quarantine = context.get_stream(QUARANTINE).await?;
    Ok(PipelineStatus {
        pending: info.num_pending,
        ack_pending: info.num_ack_pending,
        redelivered: info.num_redelivered,
        ack_floor_stream_sequence: info.ack_floor.stream_sequence,
        quarantine_messages: quarantine.info().await?.state.messages,
    })
}

async fn shutdown() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! { result = tokio::signal::ctrl_c() => result?, _ = terminate.recv() => {} }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

pub async fn worker() -> Result<()> {
    let worker = Worker::connect().await?;
    info!(batch = worker.batch, "index worker accepting deliveries");
    let stop = shutdown();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            result = &mut stop => return result,
            result = worker.step() => {
                if let Err(error) = result {
                    warn!(%error, "worker transport failure; retrying");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn canonical_size_is_checked_before_batching_external_envelopes() -> Result<()> {
        let mut payload = serde_json::json!({
            "schema_version":1,"tenant":"test","scope":"delivery","partition":"data",
            "version":1,"event_id":"compact","occurred_at":"2025-06-01T09:05:00Z",
            "nodes": (0..128).map(|i| serde_json::json!({
                "id": format!("delivery/component/{i}"), "kind":"component", "label":""
            })).collect::<Vec<_>>(), "edges":[]
        });
        let label_size = (MAX_EVENT_BYTES - serde_json::to_vec(&payload)?.len()) / 128;
        for node in payload["nodes"].as_array_mut().unwrap() {
            node["label"] = "x".repeat(label_size).into();
        }
        let raw = serde_json::to_vec(&payload)?;
        assert!(raw.len() <= MAX_EVENT_BYTES);
        let event: Event = serde_json::from_slice(&raw)?;
        event.validate()?;
        assert!(
            decode_row(&subject(&event), &raw)
                .unwrap_err()
                .to_string()
                .contains("byte limit")
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the project's JetStream service"]
    async fn existing_incompatible_broker_resources_fail_closed() -> Result<()> {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = format!("COMPAT_{unique}");
        let route = format!("test.config.{unique}");
        let ctx = context().await?;
        let settings = Config {
            storage: StorageType::Memory,
            ..config(&name, &route)
        };
        let existing = ctx.create_stream(settings).await?;
        assert!(stream(&ctx, &name, &route).await.is_err());
        existing
            .create_consumer(pull::Config {
                durable_name: Some(CONSUMER.into()),
                ack_policy: AckPolicy::All,
                filter_subject: route,
                ..Default::default()
            })
            .await?;
        assert!(consumer(&existing).await.is_err());
        ctx.delete_stream(name).await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires the project's JetStream and ClickHouse services"]
    async fn redelivery_after_write_before_ack_and_invalid_quarantine() -> Result<()> {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let tenant = format!("test-{unique}");
        let event = Event {
            schema_version: 1,
            tenant: tenant.clone(),
            scope: "delivery".into(),
            version: 1,
            partition: "branch".into(),
            event_id: "r1".into(),
            occurred_at: "2025-06-01T09:05:00Z".into(),
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        let publisher = Publisher::connect().await?;
        let ctx = context().await?;
        let events = ctx.get_stream(EVENTS).await?;
        consumer(&events).await?;
        let quarantine = ctx
            .get_or_create_stream(config(QUARANTINE, DLQ_SUBJECT))
            .await?;
        let name = format!("crash-test-{unique}");
        let config = pull::Config {
            durable_name: Some(name.clone()),
            filter_subject: subject(&event),
            ack_wait: Duration::from_secs(1),
            ack_policy: AckPolicy::Explicit,
            ..Default::default()
        };
        let inbox = events.get_or_create_consumer(&name, config).await?;
        let store = Store::from_env()?;
        store.init().await?;
        let seq = publisher.publish(&event).await?;
        {
            let mut delivery = inbox
                .batch()
                .max_messages(1)
                .expires(Duration::from_secs(2))
                .messages()
                .await?;
            let first = delivery
                .next()
                .await
                .context("first delivery missing")?
                .map_err(anyhow::Error::from_boxed)?;
            let info = first.info().map_err(anyhow::Error::from_boxed)?;
            assert_eq!((info.stream_sequence, info.delivered), (seq, 1));
            store
                .insert_rows(decode_row(first.subject.as_str(), &first.payload)?)
                .await?;
            // Dropping the delivery and consumer after insertion recreates a lost acknowledgment.
        }
        drop(inbox);
        let mut worker = Worker {
            store: store.clone(),
            context: context().await?,
            consumer: events
                .get_consumer(&name)
                .await
                .map_err(anyhow::Error::from_boxed)?,
            batch: 4,
            attempts: 2,
            ack_delay: Duration::ZERO,
        };
        let since = Instant::now();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                worker.step().await?;
                let info = worker.consumer.info().await?;
                if info.ack_floor.stream_sequence >= seq && info.num_ack_pending == 0 {
                    ensure!(info.delivered.consumer_sequence >= 2, "expected redelivery");
                    break;
                }
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert_eq!(
            store.current(&tenant, &["delivery".into()]).await?,
            std::slice::from_ref(&event)
        );
        eprintln!(
            "stream_seq={seq} worker_disconnect_after_write=true deliveries>=2 logical_records=1 recovery_ms={}",
            since.elapsed().as_millis()
        );

        let replayed_seq = replay(seq, false).await?;
        assert!(replayed_seq > seq);
        worker.step().await?;
        assert!(worker.consumer.info().await?.ack_floor.stream_sequence >= replayed_seq);
        assert_eq!(
            store.current(&tenant, &["delivery".into()]).await?,
            std::slice::from_ref(&event)
        );

        let bad_seq = ctx
            .publish(subject(&event), "invalid-json".into())
            .await?
            .await?
            .sequence;
        worker.step().await?;
        assert!(worker.consumer.info().await?.ack_floor.stream_sequence >= bad_seq);
        // One rejected row must not quarantine a healthy neighbor just because
        // both happened to share their last allowed write attempt.
        let mut rejected = event.clone();
        rejected.event_id = "reject-me".into();
        let rejected_seq = publisher.publish(&rejected).await?;
        let mut healthy = event.clone();
        healthy.version += 1;
        healthy.event_id = "healthy".into();
        let healthy_seq = publisher.publish(&healthy).await?;
        let mut messages = worker
            .consumer
            .batch()
            .max_messages(2)
            .expires(Duration::from_secs(2))
            .messages()
            .await?;
        let mut batch = Vec::new();
        while let Some(delivery) = messages.next().await {
            let message = delivery.map_err(anyhow::Error::from_boxed)?;
            let row = if message
                .info()
                .map_err(anyhow::Error::from_boxed)?
                .stream_sequence
                == rejected_seq
            {
                // Exercise a real ClickHouse insert rejection without changing its schema.
                b"invalid-storage-row\n".to_vec()
            } else {
                decode_row(message.subject.as_str(), &message.payload)?
            };
            batch.push((row, message));
        }
        assert_eq!(batch.len(), 2);
        worker.attempts = 1;
        worker.persist(batch).await?;
        assert!(worker.consumer.info().await?.ack_floor.stream_sequence >= healthy_seq);
        assert_eq!(
            store.current(&tenant, &["delivery".into()]).await?,
            [healthy]
        );
        let mut dlq = quarantine;
        let state = dlq.info().await?.state.clone();
        let mut copied = false;
        let mut isolated = false;
        for i in (state.first_sequence..=state.last_sequence).rev().take(128) {
            let raw = dlq.get_raw_message(i).await?;
            if let Some(original) = raw.headers.get("Graph-Source-Sequence") {
                assert_ne!(original.as_str(), healthy_seq.to_string());
                if original.as_str() == rejected_seq.to_string() {
                    assert_eq!(
                        raw.headers.get("Graph-Reason").unwrap().as_str(),
                        "storage_retry_exhausted"
                    );
                    isolated = true;
                }
            }
            if raw
                .headers
                .get("Graph-Source-Sequence")
                .is_some_and(|v| v.as_str() == bad_seq.to_string())
            {
                assert_eq!(raw.payload.as_ref(), b"invalid-json");
                assert!(replay(i, true).await.is_err());
                copied = true;
            }
        }
        assert!(isolated, "storage-rejected row should be quarantined");
        assert!(copied, "quarantine copy missing");
        events.delete_consumer(&name).await?;
        Ok(())
    }
}
