CREATE TABLE IF NOT EXISTS graph_observations_v1
(
    tenant LowCardinality(String),
    scope LowCardinality(String),
    partition String,
    version UInt64,
    schema_version UInt16,
    event_id String,
    occurred_at String,
    digest FixedString(64),
    nodes Array(Tuple(id String, kind String, label String, properties Map(String, String))),
    edges Array(Tuple(`from` String, `to` String, kind String,
        evidence Tuple(source String, revision String, locator String, method String, simulated Bool))),
    indexed_at DateTime64(3, 'UTC') DEFAULT now64(3)
)
ENGINE = MergeTree
ORDER BY (tenant, scope, partition, version, digest)
