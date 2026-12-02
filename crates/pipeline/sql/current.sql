SELECT tenant, scope, partition,
    snapshot.1 AS version, snapshot.2 AS schema_version, snapshot.3 AS event_id,
    snapshot.4 AS occurred_at, snapshot.5 AS nodes, snapshot.6 AS edges,
    low_digest != high_digest AS conflict
FROM (
    SELECT tenant, scope, partition,
        argMax(tuple(version, schema_version, event_id, occurred_at, nodes, edges), version) AS snapshot,
        argMin(digest, tuple(-toInt128(version), digest)) AS low_digest,
        argMax(digest, tuple(version, digest)) AS high_digest
    FROM graph_observations_v1
    PREWHERE tenant = {tenant:String}
        AND scope IN (SELECT arrayJoin(JSONExtract({scopes:String}, 'Array(String)')))
    GROUP BY tenant, scope, partition
)
ORDER BY scope, partition
LIMIT 4097
SETTINGS max_rows_to_read = 2000000,
    max_bytes_to_read = 536870912,
    max_result_bytes = 16777216, max_memory_usage = 268435456,
    max_execution_time = 8, read_overflow_mode = 'throw',
    timeout_overflow_mode = 'throw', result_overflow_mode = 'throw',
    output_format_json_quote_64bit_integers = 0,
    output_format_json_named_tuples_as_objects = 1
FORMAT JSONEachRow
