use super::{Facts, commit_id, edge, evidence, node, repository_id};
use anyhow::{Context, Result, bail, ensure};
use graph_domain::{EdgeKind, Event, Method, NodeKind, id};
use reqwest::{
    Client, StatusCode, Url,
    header::{HeaderMap, HeaderValue},
    redirect::Policy,
};
use serde::{Deserialize, de::DeserializeOwned};
use std::time::Duration;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const PER_PAGE: usize = 100;
const MAX_PAGES: u32 = 50;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const MAX_COLLECTION_BYTES: usize = 16 * 1024 * 1024;

// The event ID hashes the timestamp bytes. Keep the original numeric UTC offset and
// millisecond/microsecond/nanosecond precision on replay of an existing generation.
fn event_timestamp(timestamp: OffsetDateTime) -> Result<String> {
    let mut formatted = timestamp.format(&Rfc3339)?;
    if formatted.ends_with('Z') {
        formatted.pop();
        formatted.push_str("+00:00");
    }
    if let Some(dot) = formatted.find('.') {
        let offset_at = formatted.len() - 6;
        let digits = offset_at - dot - 1;
        let zeros = ["", "00", "0"][digits % 3];
        formatted.insert_str(offset_at, zeros);
    }
    Ok(formatted)
}

struct Api {
    client: Client,
    project: Url,
}

impl Api {
    fn new(base_url: &str, project_id: u64, token: Option<&str>) -> Result<Self> {
        let mut project = Url::parse(base_url)?;
        ensure!(
            project.has_host()
                && project.username().is_empty()
                && project.password().is_none()
                && project.query().is_none()
                && project.fragment().is_none(),
            "expected a GitLab instance URL"
        );
        let local = project
            .host_str()
            .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"));
        ensure!(
            project.scheme() == "https" || (project.scheme() == "http" && local),
            "GitLab requires HTTPS outside loopback"
        );
        project
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid GitLab instance URL"))?
            .pop_if_empty()
            .extend(["api", "v4", "projects", &project_id.to_string()]);
        let mut headers = HeaderMap::new();
        if let Some(value) = token {
            ensure!(!value.is_empty(), "GitLab token is empty");
            let mut header = HeaderValue::from_str(value).context("invalid GitLab token")?;
            header.set_sensitive(true);
            headers.insert("private-token", header);
        }
        let client = Client::builder()
            .default_headers(headers)
            .redirect(Policy::none())
            .user_agent("software-knowledge-graph/0.1")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client, project })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        url: Url,
        byte_limit: usize,
    ) -> Result<(T, HeaderMap, usize)> {
        for attempt in 0..3u32 {
            let response = self.client.get(url.clone()).send().await;
            let mut response = match response {
                Ok(resp) => resp,
                Err(err) if (err.is_timeout() || err.is_connect()) && attempt < 2 => {
                    tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
                    continue;
                }
                Err(err) => return Err(err.without_url().into()),
            };
            let status = response.status();
            if (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) && attempt < 2
            {
                let retry = response
                    .headers()
                    .get("retry-after")
                    .map(|h| {
                        h.to_str()?
                            .parse::<u64>()
                            .context("invalid GitLab retry interval")
                    })
                    .transpose()?;
                let delay = retry
                    .map(Duration::from_secs)
                    .unwrap_or(Duration::from_millis(250 << attempt));
                ensure!(
                    delay <= Duration::from_secs(10),
                    "GitLab rate limited; retry synchronization later"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            ensure!(
                status.is_success(),
                "GitLab request failed with HTTP {}",
                status.as_u16()
            );
            let headers = response.headers().clone();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                ensure!(
                    bytes.len().saturating_add(chunk.len()) <= byte_limit,
                    "GitLab response exceeds connector limit"
                );
                bytes.extend_from_slice(&chunk);
            }
            return Ok((
                serde_json::from_slice(&bytes).context("invalid GitLab response")?,
                headers,
                bytes.len(),
            ));
        }
        bail!("GitLab retry limit exceeded")
    }

    async fn list<T: DeserializeOwned>(&self, route: &str) -> Result<Vec<T>> {
        let mut result = Vec::new();
        let mut remaining = MAX_COLLECTION_BYTES;
        let mut expected_total = None;
        for page in 1..=MAX_PAGES {
            let mut url = self.project.clone();
            url.path_segments_mut().unwrap().push(route);
            url.query_pairs_mut()
                .append_pair("per_page", &PER_PAGE.to_string())
                .append_pair("page", &page.to_string())
                .append_pair(
                    "order_by",
                    if route == "merge_requests" {
                        "created_at"
                    } else {
                        "id"
                    },
                )
                .append_pair("sort", "asc");
            if route == "merge_requests" {
                url.query_pairs_mut()
                    .append_pair("scope", "all")
                    .append_pair("state", "all");
            }
            let (rows, headers, used): (Vec<T>, _, _) =
                self.get(url, remaining.min(MAX_RESPONSE)).await?;
            remaining -= used;
            let length = rows.len();
            ensure!(length <= PER_PAGE, "GitLab page exceeds requested size");
            result.extend(rows);
            if let Some(total) = headers.get("x-total") {
                let total: usize = total.to_str()?.parse()?;
                ensure!(
                    expected_total.is_none_or(|previous| previous == total),
                    "GitLab collection changed during pagination; retry"
                );
                ensure!(
                    total <= PER_PAGE * MAX_PAGES as usize && result.len() <= total,
                    "GitLab collection exceeds bounds or reported total"
                );
                expected_total = Some(total);
            }
            let next = headers
                .get("x-next-page")
                .map(HeaderValue::to_str)
                .transpose()?;
            // GitLab may provide a Link header without X-Next-Page. Construct the next
            // request on the configured project URL so pagination cannot redirect credentials.
            let mut linked_next = false;
            for link in headers.get_all("link") {
                linked_next |= link.to_str()?.split(',').any(|part| {
                    part.split(';')
                        .skip(1)
                        .filter_map(|attr| attr.trim().split_once('='))
                        .any(|(key, val)| {
                            key.eq_ignore_ascii_case("rel")
                                && val
                                    .trim_matches('"')
                                    .split_ascii_whitespace()
                                    .any(|rel| rel == "next")
                        })
                });
            }
            let more = match next {
                Some("") => {
                    ensure!(!linked_next, "contradictory GitLab pagination headers");
                    false
                }
                Some(value) => {
                    ensure!(
                        value.parse::<u32>()? == page + 1,
                        "unexpected GitLab pagination cursor"
                    );
                    true
                }
                None => linked_next || length == PER_PAGE,
            };
            if !more {
                ensure!(
                    expected_total.is_none_or(|total| total == result.len()),
                    "GitLab collection incomplete; retry"
                );
                return Ok(result);
            }
        }
        bail!("GitLab collection exceeds bounded synchronization window")
    }
}

#[derive(Deserialize)]
struct Project {
    id: u64,
    path_with_namespace: String,
    last_activity_at: String,
}
#[derive(Deserialize)]
struct MergeRequest {
    iid: u64,
    state: String,
    sha: Option<String>,
    merge_commit_sha: Option<String>,
    updated_at: String,
}
#[derive(Deserialize)]
struct Pipeline {
    id: u64,
    status: String,
    sha: String,
    updated_at: String,
}

/// Read current project MR and pipeline observations. Scope-to-project binding and the durable
/// generation are supplied by the connector operator. No raw issue text or credentials are stored.
pub async fn gitlab_events(
    base_url: &str,
    project_id: u64,
    tenant: &str,
    scope: &str,
    token: Option<&str>,
    version: u64,
) -> Result<Vec<Event>> {
    let api = Api::new(base_url, project_id, token)?;
    let (project, _, _): (Project, _, _) = api.get(api.project.clone(), MAX_RESPONSE).await?;
    ensure!(project.id == project_id, "GitLab project identity mismatch");
    let mrs = api.list::<MergeRequest>("merge_requests").await?;
    let pipelines = api.list::<Pipeline>("pipelines").await?;
    let mut facts = Facts::default();
    let mut observed = OffsetDateTime::parse(&project.last_activity_at, &Rfc3339)?;
    let source = api.project.as_str();
    let repository = repository_id(scope);
    facts.add(node(repository.clone(), NodeKind::Repository, scope, &[]));
    for mr in mrs {
        observed = observed.max(OffsetDateTime::parse(&mr.updated_at, &Rfc3339)?);
        let key = format!("{source}/merge_requests/{}", mr.iid);
        let mr_id = id(scope, NodeKind::MergeRequest, &key);
        ensure!(
            !facts.nodes.contains_key(&mr_id),
            "GitLab resource repeated during pagination; retry"
        );
        facts.add(node(
            mr_id.clone(),
            NodeKind::MergeRequest,
            &format!("{}!{}", project.path_with_namespace, mr.iid),
            &[("state", &mr.state)],
        ));
        let proof = evidence("gitlab", &mr.updated_at, &key, Method::Observed);
        facts
            .edges
            .push(edge(&repository, EdgeKind::Contains, &mr_id, &proof));
        if let Some(head) = mr.sha {
            facts.edges.push(edge(
                &mr_id,
                EdgeKind::References,
                &commit_id(scope, &head),
                &evidence(
                    "gitlab",
                    &mr.updated_at,
                    &format!("{key}#sha"),
                    Method::Observed,
                ),
            ));
        }
        if mr.state == "merged"
            && let Some(merge) = mr.merge_commit_sha
        {
            facts.edges.push(edge(
                &mr_id,
                EdgeKind::LinkedTo,
                &commit_id(scope, &merge),
                &evidence(
                    "gitlab",
                    &mr.updated_at,
                    &format!("{key}#merge_commit_sha"),
                    Method::Observed,
                ),
            ));
        }
    }
    for p in pipelines {
        observed = observed.max(OffsetDateTime::parse(&p.updated_at, &Rfc3339)?);
        let key = format!("{source}/pipelines/{}", p.id);
        let pipeline = id(scope, NodeKind::Pipeline, &key);
        ensure!(
            !facts.nodes.contains_key(&pipeline),
            "GitLab resource repeated during pagination; retry"
        );
        facts.add(node(
            pipeline.clone(),
            NodeKind::Pipeline,
            &format!("pipeline {}", p.id),
            &[("status", &p.status)],
        ));
        let proof = evidence("gitlab", &p.updated_at, &key, Method::Observed);
        facts
            .edges
            .push(edge(&repository, EdgeKind::Contains, &pipeline, &proof));
        facts.edges.push(edge(
            &pipeline,
            EdgeKind::References,
            &commit_id(scope, &p.sha),
            &proof,
        ));
    }
    Ok(vec![facts.finish(
        tenant,
        scope,
        "gitlab:activity",
        version,
        &event_timestamp(observed)?,
    )?])
}
