SELECT
    tenant, scope, partition, version,
    any(schema_version) AS schema_version,
    any(event_id) AS event_id,
    any(occurred_at) AS occurred_at,
    any(nodes) AS nodes, any(edges) AS edges,
    min(digest) != max(digest) AS conflict
FROM graph_observations_v1
PREWHERE tenant = {tenant:String}
    AND scope IN (SELECT arrayJoin(JSONExtract({scopes:String}, 'Array(String)')))
GROUP BY tenant, scope, partition, version
ORDER BY scope, partition, version DESC
LIMIT 1 BY scope, partition
LIMIT 4097
SETTINGS max_rows_to_read = 2000000,
    max_result_bytes = 16777216, max_memory_usage = 268435456,
    max_execution_time = 8, result_overflow_mode = 'throw',
    output_format_json_quote_64bit_integers = 0,
    output_format_json_named_tuples_as_objects = 1
FORMAT JSONEachRow
