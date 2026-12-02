//! Durable transport and atomic, versioned graph partition storage.
mod bus;
mod store;

pub use bus::{PipelineStatus, Publisher, operator_status, publish, replay, worker};
pub use store::Store;

pub(crate) const MAX_EVENT_BYTES: usize = 768 * 1024;

fn encode_event(event: &graph_domain::Event) -> anyhow::Result<Vec<u8>> {
    event.validate()?;
    let encoded = serde_json::to_vec(event)?;
    anyhow::ensure!(
        encoded.len() <= MAX_EVENT_BYTES,
        "snapshot exceeds event byte limit"
    );
    Ok(encoded)
}

/// Preflight a producer's complete set of snapshots before publishing the first one.
pub fn validate_for_publish(event: &graph_domain::Event) -> anyhow::Result<()> {
    encode_event(event).map(drop)
}
