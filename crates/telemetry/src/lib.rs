use anyhow::Result;
use opentelemetry::{
    KeyValue,
    propagation::TextMapPropagator,
    trace::{TraceContextExt, TracerProvider as _},
};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::TracerProvider};
use std::collections::HashMap;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

pub fn init(service: &str) -> Result<Option<TracerProvider>> {
    let subscriber = tracing_subscriber::registry()
        .with(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,async_nats=warn,hyper=warn")),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_writer(std::io::stderr),
        );
    if let Some(endpoint) = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .ok()
        .filter(|s| !s.is_empty())
    {
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_endpoint(endpoint)
            .build()?;
        let provider = TracerProvider::builder()
            .with_resource(Resource::new(vec![KeyValue::new(
                "service.name",
                service.to_owned(),
            )]))
            .with_batch_exporter(exporter, opentelemetry_sdk::runtime::Tokio)
            .build();
        subscriber
            .with(
                tracing_opentelemetry::layer()
                    .with_tracer(provider.tracer("software-knowledge-graph")),
            )
            .try_init()?;
        Ok(Some(provider))
    } else {
        subscriber.try_init()?;
        Ok(None)
    }
}

pub fn traceparent() -> Option<String> {
    let mut headers = HashMap::new();
    TraceContextPropagator::new().inject_context(&tracing::Span::current().context(), &mut headers);
    headers.remove("traceparent")
}
pub fn adopt(traceparent: &str) {
    if traceparent.len() > 128 {
        return;
    }
    let headers = HashMap::from([("traceparent".to_owned(), traceparent.to_owned())]);
    tracing::Span::current().set_parent(TraceContextPropagator::new().extract(&headers));
}
pub fn link(traceparent: &str) {
    if traceparent.len() > 128 {
        return;
    }
    let headers = HashMap::from([("traceparent".to_owned(), traceparent.to_owned())]);
    let context = TraceContextPropagator::new().extract(&headers);
    let span = context.span();
    if span.span_context().is_valid() {
        tracing::Span::current().add_link(span.span_context().clone());
    }
}
