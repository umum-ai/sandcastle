//! The control repository's config at the head of its default branch, its
//! id, and the current and pending configs.

use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{bundles::hex, providers};

use super::{Control, GitHub};

/// The id of a config: the first 16 hex of the SHA-256 of the file's bytes,
/// in the manner of trust's approval id.
#[must_use]
pub fn config_id(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes))[..16].to_owned()
}

/// The config file at the head of the control repository's default branch:
/// the commit it was read at and the file's bytes as they are there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub commit: String,
    pub bytes: Vec<u8>,
}

impl Head {
    /// The config id of these bytes ([`config_id`]).
    #[must_use]
    pub fn id(&self) -> String {
        config_id(&self.bytes)
    }
}

/// Reads the config file of `control` at the head of the control
/// repository's default branch through `github`.
///
/// It reads its default branch, the commit that branch points at, the file
/// at that commit. An error names the repository and, when it is missing,
/// the file.
///
/// # Errors
///
/// When GitHub fails, the default branch names no commit or the repository
/// has no such file at that commit.
pub async fn head(github: &dyn providers::GitHub, control: &Control) -> anyhow::Result<Head> {
    let repo = &control.repo;
    let branch = github.default_branch(repo).await?;
    let commit = github
        .resolve(repo, &branch)
        .await?
        .with_context(|| format!("the default branch {branch} of {repo} names no commit"))?;
    let bytes = github
        .file(repo, &commit, &control.path)
        .await?
        .with_context(|| format!("{repo} has no file {} at {commit}", control.path))?;
    Ok(Head { commit, bytes })
}

/// The current config, as the views show it: its id and the control
/// repository's commit it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CurrentConfig {
    pub id: String,
    pub commit: String,
}

/// The pending config: the control repository's file when it differs from
/// the current config.
///
/// Its id, its commit, a link to the file's content at
/// that commit on GitHub's web, and every problem `sandcastle validate`
/// reports on it as a config (none: it can be approved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PendingConfig {
    pub id: String,
    pub commit: String,
    pub link: String,
    pub problems: Vec<String>,
}

/// The views of the configs (`GET /v1/config`, `sandcastle config`): the
/// current one (`None` while nothing is approved) and the pending one
/// (`None` when the file is the current config's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Configs {
    pub current: Option<CurrentConfig>,
    pub pending: Option<PendingConfig>,
}

/// The link to the file `path` of `repo` at `commit` on GitHub's web
/// (`github.web`, else `github.url`), each segment percent-encoded.
#[must_use]
pub fn file_link(github: &GitHub, repo: &str, commit: &str, path: &str) -> String {
    let web = github.web.as_deref().unwrap_or(&github.url);
    let segments = crate::staging::encode_path(path);
    format!(
        "{}/{repo}/blob/{commit}{segments}",
        web.trim_end_matches('/')
    )
}
