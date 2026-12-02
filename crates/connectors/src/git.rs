use super::{Facts, cargo, commit_id, edge, evidence, node, repository_id};
use anyhow::{Context, Result, bail, ensure};
use graph_domain::{EdgeKind, Event, Method, NodeKind};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    process::{Command, Stdio},
};

const MAX_COMMAND_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CARGO_BLOB: u64 = 4 * 1024 * 1024;
type Tree = BTreeMap<String, String>;

fn git(repo: &Path, args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let root = repo
        .canonicalize()
        .context("resolve selected Git checkout")?;
    ensure!(
        root.join(".git").exists()
            || (root.join("HEAD").is_file() && root.join("objects").is_dir()),
        "select a checkout or bare Git repository root"
    );
    let safe = root
        .to_str()
        .context("selected checkout requires a UTF-8 path")?;
    #[cfg(windows)]
    let safe = {
        let path = safe.replace('\\', "/");
        if let Some(unc) = path.strip_prefix("//?/UNC/") {
            format!("//{unc}")
        } else {
            path.trim_start_matches("//?/").to_owned()
        }
    };
    ensure!(
        !safe.ends_with("/*"),
        "select a checkout with an explicit directory name"
    );
    let mut child = Command::new("git")
        .arg("--no-replace-objects")
        // A read-only bind mount can be owned by a different UID. Reset inherited exceptions
        // and trust only the selected repository for the lifetime of this Git command.
        .args(["-c", "safe.directory=", "-c"])
        .arg(format!("safe.directory={safe}"))
        .arg("-C")
        .arg(&root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("start Git object reader")?;
    let mut result = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut result);
    if result.len() as u64 > limit || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    ensure!(
        result.len() as u64 <= limit,
        "Git object or metadata exceeds connector byte limit"
    );
    ensure!(status.success(), "Git {} failed", args[0]);
    Ok(result)
}

/// Resolve the operator-configured ref once so polling and extraction share an immutable target.
pub fn resolve_commit(repo: &Path, revision: &str) -> Result<String> {
    ensure!(
        !revision.is_empty() && revision.len() <= 1024,
        "invalid Git revision"
    );
    let expr = format!("{revision}^{{commit}}");
    let value = String::from_utf8(git(
        repo,
        &["rev-parse", "--verify", "--end-of-options", &expr],
        128,
    )?)?;
    let sha = value.trim();
    ensure!(
        (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid Git object ID"
    );
    Ok(sha.into())
}

fn tree(repo: &Path, revision: &str) -> Result<Tree> {
    let bytes = git(
        repo,
        &["ls-tree", "-rz", "--full-tree", revision],
        MAX_COMMAND_BYTES,
    )?;
    let mut files = Tree::new();
    for record in bytes.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let separator = record
            .iter()
            .position(|b| *b == b'\t')
            .context("invalid Git tree entry")?;
        let path = &record[separator + 1..];
        if !(path == b"Cargo.toml" || path.ends_with(b"/Cargo.toml") || path == b"Cargo.lock") {
            continue;
        }
        let header = std::str::from_utf8(&record[..separator])?;
        let mut fields = header.split_whitespace();
        let mode = fields.next().context("missing file mode")?;
        if !matches!(mode, "100644" | "100755") {
            continue;
        } // Exclude symlinks and submodules.
        ensure!(fields.next() == Some("blob"), "expected regular Git blob");
        let sha = fields.next().context("missing Git blob ID")?;
        ensure!(files.len() < 2048, "too many Cargo manifests");
        files.insert(std::str::from_utf8(path)?.to_owned(), sha.into());
    }
    Ok(files)
}

pub(super) fn blob(repo: &Path, sha: &str) -> Result<String> {
    String::from_utf8(git(repo, &["cat-file", "blob", sha], MAX_CARGO_BLOB)?)
        .context("Cargo input must be UTF-8")
}

/// The caller supplies a monotonically increasing source generation. Git commit SHAs have no
/// intrinsic ordering, especially across forced ref updates. Commit the cursor only after the
/// entire returned batch has been durably accepted by the publisher.
pub fn git_events(
    repo: &Path,
    tenant: &str,
    scope: &str,
    revision: &str,
    previous: Option<&str>,
    version: u64,
) -> Result<Vec<Event>> {
    let sha = resolve_commit(repo, revision)?;
    let previous_sha = previous.map(|r| resolve_commit(repo, r)).transpose()?;
    if previous_sha.as_deref() == Some(&sha) {
        return Ok(Vec::new());
    }

    let tree_now = tree(repo, &sha)?;
    let history = String::from_utf8(git(
        repo,
        &[
            "log",
            "--no-decorate",
            "--no-show-signature",
            "-n128",
            "--format=%H%x09%cI%x09%P",
            &sha,
            "--",
        ],
        MAX_COMMAND_BYTES,
    )?)?;
    let entries: Vec<_> = history
        .lines()
        .map(|line| {
            let mut fields = line.splitn(3, '\t');
            Ok((
                fields.next().context("missing commit ID")?,
                fields.next().context("missing commit date")?,
                fields.next().context("missing commit parents")?,
            ))
        })
        .collect::<Result<_>>()?;
    let Some(&(_, timestamp, parents)) = entries.first() else {
        bail!("empty Git history");
    };
    let member: BTreeSet<_> = entries.iter().map(|e| e.0).collect();
    let mut history_facts = Facts::default();
    let repo_id = repository_id(scope);
    history_facts.add(node(repo_id.clone(), NodeKind::Repository, scope, &[]));
    for (commit, date, parents) in &entries {
        let commit_node = commit_id(scope, commit);
        history_facts.add(node(
            commit_node.clone(),
            NodeKind::Commit,
            commit,
            &[("committed_at", date)],
        ));
        let proof = evidence("git", commit, "commit object", Method::Observed);
        history_facts
            .edges
            .push(edge(&repo_id, EdgeKind::Contains, &commit_node, &proof));
        for parent in parents.split_whitespace().filter(|p| member.contains(p)) {
            history_facts.edges.push(edge(
                &commit_id(scope, parent),
                EdgeKind::ParentOf,
                &commit_node,
                &proof,
            ));
        }
    }
    let proof = evidence("git", &sha, "indexed revision", Method::Observed);
    history_facts.edges.push(edge(
        &repo_id,
        EdgeKind::References,
        &commit_id(scope, &sha),
        &proof,
    ));

    // Connect the head change to its exact new manifest blobs, including a root commit.
    let parent_tree = parents
        .split_whitespace()
        .next()
        .map(|p| tree(repo, p))
        .transpose()?
        .unwrap_or_default();
    for (path, object) in &tree_now {
        if parent_tree.get(path) != Some(object) {
            let file = cargo::file(scope, path, object);
            history_facts.edges.push(edge(
                &commit_id(scope, &sha),
                EdgeKind::Modifies,
                &file.id,
                &proof,
            ));
            history_facts.add(file);
        }
    }

    let mut events =
        vec![history_facts.finish(tenant, scope, "git:history", version, timestamp)?];
    let changed = match previous_sha {
        Some(old) => tree(repo, &old)? != tree_now,
        None => true,
    };
    if changed {
        events.push(cargo::index(repo, scope, &tree_now)?.finish(
            tenant,
            scope,
            "git:cargo",
            version,
            timestamp,
        )?);
    }
    Ok(events)
}
