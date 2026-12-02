use graph_connectors::gitlab_events;
use graph_domain::{EdgeKind, NodeKind};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};

fn server(
    replies: Vec<(&'static str, &'static str, &'static str)>,
) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, extra, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                headers.push_str(&line);
            }
            assert!(
                headers
                    .to_lowercase()
                    .contains("private-token: test-fixture")
            );
            requests.push(request);
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",body.len()).unwrap();
        }
        requests
    });
    (base, handle)
}

const PROJECT: &str =
    r#"{"id":17,"path_with_namespace":"demo/wallet","last_activity_at":"2025-04-12T00:00:00Z"}"#;
const OPEN: &str = r#"[{"iid":1,"state":"opened","sha":"abc","merge_commit_sha":"wrong","updated_at":"2025-04-11T00:00:00Z"}]"#;
const MERGED: &str = r#"[{"iid":2,"state":"merged","sha":"abc","merge_commit_sha":"def","updated_at":"2025-04-12T03:00:00+04:00"}]"#;
const PIPELINES: &str =
    r#"[{"id":7,"sha":"def","status":"success","updated_at":"2025-04-12T01:00:00.1Z"}]"#;

#[tokio::test]
async fn paginates_retries_and_distinguishes_proposals_from_merges() {
    let (base, server) = server(vec![
        ("200 OK", "", PROJECT),
        ("429 Too Many Requests", "Retry-After: 0\r\n", ""),
        ("200 OK", "X-Next-Page: 2\r\n", OPEN),
        ("200 OK", "X-Next-Page: \r\n", MERGED),
        ("200 OK", "", PIPELINES),
    ]);
    let events = gitlab_events(&base, 17, "org", "repo", Some("test-fixture"), 3)
        .await
        .unwrap();
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("GET /api/v4/projects/17 "));
    assert!(requests[3].contains("/merge_requests?") && requests[3].contains("page=2"));
    let event = &events[0];
    assert_eq!(
        event
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::MergeRequest)
            .count(),
        2
    );
    assert_eq!(
        event
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::LinkedTo)
            .count(),
        1
    );
    assert_eq!(event.partition, "gitlab:activity");
    assert_eq!(event.occurred_at, "2025-04-12T01:00:00.100+00:00");
    assert!(event.edges.iter().all(|e| !e.to.ends_with("/wrong")));
    assert!(
        !serde_json::to_string(event)
            .unwrap()
            .contains("test-fixture")
    );
}

#[tokio::test]
async fn pagination_failure_keeps_partial_results_unpublished() {
    let (base, server) = server(vec![
        ("200 OK", "", PROJECT),
        ("200 OK", "X-Next-Page: 2\r\n", OPEN),
        ("401 Unauthorized", "", ""),
    ]);
    assert!(
        gitlab_events(&base, 17, "org", "repo", Some("test-fixture"), 3)
            .await
            .is_err()
    );
    assert_eq!(server.join().unwrap().len(), 3);
}

#[tokio::test]
async fn link_only_short_page_uses_configured_origin() {
    let (base, server) = server(vec![
        ("200 OK", "", PROJECT),
        (
            "200 OK",
            "Link: <https://unused.invalid/page=2>; rel=\"next\"\r\nX-Total: 2\r\n",
            OPEN,
        ),
        ("200 OK", "X-Total: 2\r\n", MERGED),
        ("200 OK", "", PIPELINES),
    ]);
    let event = gitlab_events(&base, 17, "org", "repo", Some("test-fixture"), 1)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        event
            .nodes
            .iter()
            .filter(|n| n.kind == NodeKind::MergeRequest)
            .count(),
        2
    );
    assert!(server.join().unwrap()[2].contains("page=2"));
}

#[tokio::test]
async fn reported_pagination_drift_aborts_the_replacement() {
    let (base, server) = server(vec![
        ("200 OK", "", PROJECT),
        ("200 OK", "X-Next-Page: 2\r\nX-Total: 2\r\n", OPEN),
        ("200 OK", "X-Total: 3\r\n", MERGED),
    ]);
    let error = gitlab_events(&base, 17, "org", "repo", Some("test-fixture"), 1)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("changed during pagination"));
    assert_eq!(server.join().unwrap().len(), 3);
}

#[tokio::test]
#[ignore = "contacts a public GitLab project"]
async fn public_gitlab_pages_project() {
    let events = gitlab_events(
        "https://gitlab.com",
        694920,
        "public",
        "plain-html",
        None,
        1,
    )
    .await
    .unwrap();
    let event = &events[0];
    let count = |kind| event.nodes.iter().filter(|n| n.kind == kind).count();
    println!(
        "pages/plain-html: {} merge requests, {} pipelines, {} observed edges, source activity through {}",
        count(NodeKind::MergeRequest),
        count(NodeKind::Pipeline),
        event.edges.len(),
        event.occurred_at
    );
    assert!(count(NodeKind::MergeRequest) > 0 && count(NodeKind::Pipeline) > 0);
}
