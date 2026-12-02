use super::{
    Facts, component_id, edge, evidence, git::blob, node, registry_version_id, repository_id,
};
use anyhow::{Context, Result, ensure};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use graph_domain::{EdgeKind, Method, Node, NodeKind, id};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};
use toml::Value;

#[derive(Deserialize)]
struct Lock {
    version: Option<u32>,
    #[serde(default)]
    package: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    #[serde(default)]
    dependencies: Vec<String>,
}

impl Package {
    fn id(&self, scope: &str) -> String {
        let origin = match self.source.as_deref() {
            Some(
                "registry+https://github.com/rust-lang/crates.io-index"
                | "sparse+https://index.crates.io/",
            ) => return registry_version_id(scope, &self.name, &self.version),
            None => "local".to_owned(),
            Some(other) => format!("{:x}", Sha256::digest(other.as_bytes())),
        };
        id(
            scope,
            NodeKind::PackageVersion,
            &format!("cargo:{origin}:{}@{}", self.name, self.version),
        )
    }
}

pub(super) fn file(scope: &str, path: &str, blob: &str) -> Node {
    node(
        id(scope, NodeKind::File, &format!("{blob}:{path}")),
        NodeKind::File,
        path,
        &[("blob", blob), ("path", path)],
    )
}

fn patterns(value: Option<&Value>) -> Result<GlobSet> {
    let mut result = GlobSetBuilder::new();
    if let Some(patterns) = value {
        for pattern in patterns
            .as_array()
            .context("invalid Cargo workspace member list")?
        {
            let pattern = pattern
                .as_str()
                .context("invalid Cargo workspace glob")?
                .trim_start_matches("./")
                .trim_end_matches('/');
            result.add(GlobBuilder::new(pattern).literal_separator(true).build()?);
        }
    }
    Ok(result.build()?)
}

struct Resolution<'a> {
    lock: &'a Lock,
    names: HashMap<&'a str, Vec<&'a Package>>,
    blob: &'a str,
}

impl<'a> Resolution<'a> {
    fn new(lock: &'a Lock, blob: &'a str) -> Self {
        let mut names: HashMap<&str, Vec<&Package>> = HashMap::new();
        for pkg in &lock.package {
            names.entry(&pkg.name).or_default().push(pkg);
        }
        Self { lock, names, blob }
    }

    fn resolve(&self, spec: &str) -> Result<&Package> {
        // Cargo shortens an edge to just the package name when that name is unique.
        let mut fields = spec.splitn(3, ' ');
        let name = fields.next().context("empty Cargo.lock dependency")?;
        let version = fields.next();
        let source = fields
            .next()
            .map(|s| {
                s.strip_prefix('(')
                    .and_then(|s| s.strip_suffix(')'))
                    .context("invalid source qualifier")
            })
            .transpose()?;
        let mut matches = self
            .names
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|p| {
                version.is_none_or(|v| p.version == v)
                    && source.is_none_or(|qualifier| {
                        p.source.as_deref().is_some_and(|locked| {
                            locked == qualifier
                                || (locked.starts_with("git+")
                                    && locked
                                        .rsplit_once('#')
                                        .is_some_and(|(url, _)| url == qualifier))
                        })
                    })
            });
        let found = matches.next().context("unresolved Cargo.lock dependency")?;
        if let Some(second) = matches.next() {
            // Cargo emits a source-free "name version" for the path package when its
            // peers use explicit source qualifiers. The precise Git SHA is recorded
            // on the package row, outside the source qualifier on the dependency.
            ensure!(
                source.is_none() && version.is_some(),
                "ambiguous Cargo.lock dependency"
            );
            let mut locals = [found, second]
                .into_iter()
                .chain(matches)
                .filter(|p| p.source.is_none());
            let local = locals.next().context("ambiguous Cargo.lock dependency")?;
            ensure!(locals.next().is_none(), "ambiguous Cargo.lock dependency");
            Ok(local)
        } else {
            Ok(found)
        }
    }

    fn add_packages(&self, scope: &str, facts: &mut Facts) -> Result<()> {
        ensure!(
            self.lock.package.len() <= 10_000,
            "too many resolved Cargo packages"
        );
        for pkg in &self.lock.package {
            let pkg_id = pkg.id(scope);
            ensure!(
                !facts.nodes.contains_key(&pkg_id),
                "duplicate resolved Cargo package"
            );
            facts.add(node(
                pkg_id.clone(),
                NodeKind::PackageVersion,
                &format!("{} {}", pkg.name, pkg.version),
                &[
                    ("name", &pkg.name),
                    ("version", &pkg.version),
                    ("ecosystem", "cargo"),
                    (
                        "source",
                        match pkg.source.as_deref() {
                            None => "local",
                            Some(
                                "registry+https://github.com/rust-lang/crates.io-index"
                                | "sparse+https://index.crates.io/",
                            ) => "crates.io",
                            Some(s) if s.starts_with("git+") => "git",
                            Some(_) => "alternate",
                        },
                    ),
                    ("state", "locked"),
                ],
            ));
            self.dependencies(scope, &pkg_id, pkg, facts, Method::Observed)?;
        }
        Ok(())
    }

    fn dependencies(
        &self,
        scope: &str,
        from: &str,
        pkg: &Package,
        facts: &mut Facts,
        method: Method,
    ) -> Result<()> {
        let locator = format!("Cargo.lock: {} {} dependencies", pkg.name, pkg.version);
        ensure!(
            facts.edges.len().saturating_add(pkg.dependencies.len()) <= 30_000,
            "too many Cargo dependency edges"
        );
        let proof = evidence("cargo-lock", self.blob, &locator, method);
        for dep in &pkg.dependencies {
            let target = self.resolve(dep)?.id(scope);
            facts
                .edges
                .push(edge(from, EdgeKind::DependsOn, &target, &proof));
        }
        Ok(())
    }
}

fn add_declarations(
    facts: &mut Facts,
    scope: &str,
    path: &str,
    blob: &str,
    target: &str,
    table: &Value,
    (root, root_blob): (&Value, &str),
) -> Result<()> {
    let component = component_id(scope, path);
    for (section, kind) in [
        ("dependencies", "runtime"),
        ("dev-dependencies", "development"),
        ("build-dependencies", "build"),
    ] {
        let Some(deps) = table.get(section) else {
            continue;
        };
        for (alias, raw) in deps
            .as_table()
            .context("invalid Cargo dependencies table")?
        {
            ensure!(
                facts.nodes.len() < 10_000 && facts.edges.len() < 30_000,
                "Cargo graph exceeds partition limits"
            );
            let inherited = raw.get("workspace").and_then(Value::as_bool) == Some(true);
            let mut spec = if inherited {
                root.get("workspace")
                    .and_then(|w| w.get("dependencies"))
                    .and_then(|d| d.get(alias))
                    .context("missing inherited Cargo dependency")?
                    .clone()
            } else {
                raw.clone()
            };
            if let Some(s) = spec.as_str() {
                spec = Value::Table(
                    [("version".into(), Value::String(s.into()))]
                        .into_iter()
                        .collect(),
                );
            }
            let spec = spec
                .as_table()
                .context("invalid Cargo dependency specification")?;
            let name = spec.get("package").and_then(Value::as_str).unwrap_or(alias);
            let requirement = spec.get("version").and_then(Value::as_str).unwrap_or("*");
            let optional = raw
                .get("optional")
                .or_else(|| spec.get("optional"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let origin = if spec.contains_key("path") {
                "path"
            } else if spec.contains_key("git") {
                "git"
            } else {
                "registry"
            };
            let key = serde_json::to_string(&(path, target, section, alias))?;
            let package = id(scope, NodeKind::Package, &key);
            facts.add(node(
                package.clone(),
                NodeKind::Package,
                name,
                &[
                    ("alias", alias),
                    ("requirement", requirement),
                    ("kind", kind),
                    ("target", target),
                    ("origin", origin),
                    ("optional", if optional { "true" } else { "false" }),
                    (
                        "workspace_inherited",
                        if inherited { "true" } else { "false" },
                    ),
                    ("state", "declared"),
                ],
            ));
            let mut locator = format!("{path}: {target} {section}.{alias}");
            let method = if inherited {
                locator.push_str(&format!(
                    "; Cargo.toml@{root_blob}: workspace.dependencies.{alias}"
                ));
                Method::Derived
            } else {
                Method::Observed
            };
            facts.edges.push(edge(
                &component,
                EdgeKind::DependsOn,
                &package,
                &evidence("cargo-manifest", blob, &locator, method),
            ));
        }
    }
    Ok(())
}

pub(super) fn index(repo: &Path, scope: &str, tree: &BTreeMap<String, String>) -> Result<Facts> {
    let mut facts = Facts::default();
    let Some(root_hash) = tree.get("Cargo.toml") else {
        return Ok(facts);
    };
    let mut remaining = 16 * 1024 * 1024usize;
    let mut read = |hash: &str| -> Result<String> {
        let contents = blob(repo, hash)?;
        remaining = remaining
            .checked_sub(contents.len())
            .context("Cargo input exceeds aggregate byte limit")?;
        Ok(contents)
    };
    let root: Value = toml::from_str(&read(root_hash)?).context("invalid root Cargo.toml")?;
    let workspace = root.get("workspace");
    let members = patterns(workspace.and_then(|w| w.get("members")))?;
    let excludes = patterns(workspace.and_then(|w| w.get("exclude")))?;
    let lock = tree
        .get("Cargo.lock")
        .map(|hash| -> Result<Lock> {
            let lock: Lock = toml::from_str(&read(hash)?).context("invalid Cargo.lock")?;
            ensure!(
                matches!(lock.version, Some(3 | 4)),
                "expected Cargo.lock format 3 or 4"
            );
            Ok(lock)
        })
        .transpose()?;
    let resolved = lock
        .as_ref()
        .map(|l| Resolution::new(l, &tree["Cargo.lock"]));
    if let Some(r) = &resolved {
        r.add_packages(scope, &mut facts)?;
    }
    for (path, hash) in tree {
        let manifest = if path == "Cargo.toml" {
            root.clone()
        } else {
            let Some(directory) = path.strip_suffix("/Cargo.toml") else {
                continue;
            };
            if !members.is_match(directory) || excludes.is_match(directory) {
                continue;
            }
            toml::from_str(&read(hash)?).context("invalid workspace member manifest")?
        };
        let Some(package) = manifest.get("package") else {
            continue;
        };
        let name = package
            .get("name")
            .and_then(Value::as_str)
            .context("missing Cargo package name")?;
        let version = match package.get("version") {
            Some(v) if v.get("workspace").and_then(Value::as_bool) == Some(true) => root
                .get("workspace")
                .and_then(|v| v.get("package"))
                .and_then(|v| v.get("version"))
                .and_then(Value::as_str)
                .context("missing workspace package version")?,
            Some(v) => v.as_str().context("invalid Cargo version")?,
            None => "0.0.0",
        };
        let component = component_id(scope, path);
        facts.add(node(
            component.clone(),
            NodeKind::Component,
            name,
            &[
                ("version", version),
                ("manifest", path),
                ("ecosystem", "cargo"),
            ],
        ));
        let manifest_file = file(scope, path, hash);
        let proof = evidence("cargo-manifest", hash, path, Method::Observed);
        facts.edges.push(edge(
            &repository_id(scope),
            EdgeKind::Contains,
            &component,
            &proof,
        ));
        facts.edges.push(edge(
            &component,
            EdgeKind::References,
            &manifest_file.id,
            &proof,
        ));
        facts.add(manifest_file);
        add_declarations(
            &mut facts,
            scope,
            path,
            hash,
            "all",
            &manifest,
            (&root, root_hash),
        )?;
        if let Some(targets) = manifest.get("target") {
            for (predicate, table) in targets.as_table().context("invalid target dependencies")? {
                add_declarations(
                    &mut facts,
                    scope,
                    path,
                    hash,
                    predicate,
                    table,
                    (&root, root_hash),
                )?;
            }
        }
        if let Some(r) = &resolved {
            let mut candidates = r
                .names
                .get(name)
                .into_iter()
                .flatten()
                .filter(|p| p.version == version && p.source.is_none());
            if let Some(local) = candidates.next() {
                ensure!(candidates.next().is_none(), "ambiguous local Cargo package");
                let proof = evidence(
                    "cargo-lock",
                    r.blob,
                    &format!("Cargo.lock: local {name} {version}"),
                    Method::Derived,
                );
                facts.edges.push(edge(
                    &component,
                    EdgeKind::References,
                    &local.id(scope),
                    &proof,
                ));
                r.dependencies(scope, &component, local, &mut facts, Method::Derived)?;
            }
        }
    }
    Ok(facts)
}
