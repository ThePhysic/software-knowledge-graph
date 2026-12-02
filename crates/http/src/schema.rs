use graph_domain::{EdgeKind, NodeKind};
use graph_query::{MAX_DEPTH, MAX_RESULTS, Operation};
use serde_json::{Value, json};

pub(super) fn query(op: Option<Operation>) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,"properties":{
        "op":{"enum":["search","lookup","status","neighbors","traverse","dependencies","impact","exposure","lineage","ownership","aggregate","paths"]},
        "start":{"type":"string","maxLength":4096,"description":"Canonical entity ID in the authenticated tenant"},
        "target":{"type":"string","maxLength":4096,"description":"Destination for path discovery"},
        "text":{"type":"string","maxLength":256,"description":"Case-insensitive search text"},
        "direction":{"enum":["in","out","both"],"description":"Relationship direction relative to each expansion"},
        "edge_types":{"type":"array","maxItems":32,"items":{"enum":EdgeKind::ALL}},
        "node_types":{"type":"array","maxItems":32,"items":{"enum":NodeKind::ALL}},
        "depth":{"type":"integer","minimum":1,"maximum":MAX_DEPTH},
        "limit":{"type":"integer","minimum":1,"maximum":MAX_RESULTS},
        "properties":{"type":"object","maxProperties":8,"additionalProperties":{"type":"string","maxLength":1024}},
        "after":{"type":"string","maxLength":4096,"description":"Exclusive ID cursor for search"}
    }});
    let mut required = vec![];
    match op {
        None => required.push("op"),
        Some(operation) => {
            schema["properties"]
                .as_object_mut()
                .expect("object")
                .remove("op");
            if !matches!(operation, Operation::Status | Operation::Search) {
                required.push("start");
            }
            if operation == Operation::Paths {
                required.push("target");
            }
        }
    }
    schema["required"] = json!(required);
    schema
}
pub(super) fn openapi() -> Value {
    json!({"openapi":"3.1.0","info":{"title":"Software Knowledge Graph","version":"1.0"},
    "components":{"securitySchemes":{"bearer":{"type":"http","scheme":"bearer"}},
    "schemas":{"GraphQuery":query(None),"QueryResult":{
        "type":"object","required":["matches","counts","truncated","output_limited","freshness_truncated","freshness","source_text_policy","expanded_edges"],
        "properties":{
            "matches":{"type":"array","items":{"type":"object","required":["node","path"],"properties":{
                "node":{"$ref":"#/components/schemas/Node"},"path":{"type":"array","items":{"$ref":"#/components/schemas/Edge"}}}}},
            "counts":{"type":"object","additionalProperties":{"type":"integer"}},
            "truncated":{"type":"boolean"},"output_limited":{"type":"boolean"},"freshness_truncated":{"type":"boolean"},"next_after":{"type":["string","null"]},
            "expanded_edges":{"type":"integer"},"source_text_policy":{"type":"string"},
            "freshness":{"type":"array","items":{"type":"object","required":["scope","partition","version","occurred_at"],
                "properties":{"scope":{"type":"string"},"partition":{"type":"string"},"version":{"type":"integer"},"occurred_at":{"type":"string","format":"date-time"}}}}
        }},
        "Node":{"type":"object","properties":{"id":{"type":"string"},"kind":{"enum":NodeKind::ALL},
            "label":{"type":"string"},"properties":{"type":"object","additionalProperties":{"type":"string"}}}},
        "Edge":{"type":"object","properties":{"from":{"type":"string"},"to":{"type":"string"},"kind":{"enum":EdgeKind::ALL},
            "evidence":{"type":"object","properties":{"source":{"type":"string"},"revision":{"type":"string"},"locator":{"type":"string"},
                "method":{"enum":["observed","derived","inferred"]},"simulated":{"type":"boolean"}}}}}
    }},
    "paths":{"/v1/graph/query":{"post":{"operationId":"graphQuery","security":[{"bearer":[]}],
        "requestBody":{"required":true,"content":{"application/json":{"schema":{"$ref":"#/components/schemas/GraphQuery"}}}},
        "responses":{"200":{"description":"Permitted results and published source watermarks","content":{"application/json":{"schema":{"$ref":"#/components/schemas/QueryResult"}}}},
            "400":{"description":"Invalid request"},"401":{"description":"Authentication required"},"403":{"description":"Origin rejected"},
            "404":{"description":"Entity unavailable"},"413":{"description":"Payload too large"},"415":{"description":"Unsupported media type"},
            "429":{"description":"Query concurrency limit"},"503":{"description":"Graph or policy unavailable"}}}},
        "/mcp":{"post":{"operationId":"mcp","security":[{"bearer":[]}],"responses":{"200":{"description":"JSON-RPC response"},"202":{"description":"Accepted notification"}}}},
        "/health":{"get":{"operationId":"health","responses":{"200":{"description":"Process alive"}}}},
        "/ready":{"get":{"operationId":"ready","responses":{"200":{"description":"Graph and access policy available"},"503":{"description":"Dependencies unavailable"}}}},
        "/metrics":{"get":{"operationId":"metrics","security":[{"bearer":[]}],"responses":{"200":{"description":"Prometheus service-wide metrics for operators"}}}}
    }})
}
