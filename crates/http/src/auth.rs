use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, header::AUTHORIZATION};
use graph_domain::valid_scope;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::Path};
use subtle::ConstantTimeEq;
use tokio::io::AsyncReadExt;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Principal {
    pub(crate) tenant: String,
    pub(crate) scopes: Vec<String>,
    token_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    principals: Vec<Principal>,
}

impl Policy {
    pub(crate) async fn read(path: &Path) -> Result<Self> {
        const LIMIT: u64 = 1024 * 1024;
        let mut bytes = vec![];
        tokio::fs::File::open(path)
            .await?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(bytes.len() as u64 <= LIMIT, "policy exceeds size limit");
        let policy: Self = serde_json::from_slice(&bytes).context("invalid policy encoding")?;
        let mut known = HashSet::new();
        ensure!(policy.principals.len() <= 2048, "too many principals");
        for principal in &policy.principals {
            ensure!(
                valid_scope(&principal.tenant)
                    && principal.scopes.len() <= 256
                    && principal.scopes.iter().all(|s| valid_scope(s)),
                "invalid tenant or scope in policy"
            );
            ensure!(
                valid_digest(&principal.token_sha256) && known.insert(&principal.token_sha256),
                "invalid or duplicate principal digest"
            );
        }
        Ok(policy)
    }
    pub(crate) fn find(&self, digest: &str) -> Option<Principal> {
        self.principals
            .iter()
            .find(|p| same_digest(&p.token_sha256, digest))
            .cloned()
    }
}
pub(crate) fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
pub(crate) fn same_digest(left: &str, right: &str) -> bool {
    left.as_bytes().ct_eq(right.as_bytes()).into()
}
pub(crate) fn credential(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || token.len() > 512
        || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(hex::encode(Sha256::digest(token.as_bytes())))
}
