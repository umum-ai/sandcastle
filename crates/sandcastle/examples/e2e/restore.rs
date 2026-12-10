//! The stand's example of long-lived roots as a test of them finds it, and put
//! back after it: the text of its branches, the roots' states, and an open
//! pull request of both roots where it had one. A merged pull request stays
//! merged: another from the same branch takes its place.
//!
//! What was found is kept in a file beside the stand's variables until it is
//! put back, so that a run killed midway leaves it to the next one.

use std::{collections::BTreeMap, future::Future, io::ErrorKind, path::PathBuf};

use anyhow::Context;
use reqwest::Method;
use sandcastle_core::store::Store;
use sandcastle_gcp::storage::GcsStore;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::github::GitHub;

pub const REPO: &str = "demo/platform";
/// The pull request's head branch: the stand opens it as `BOTH`.
pub const BRANCH: &str = "network-app-change";
pub const ROOTS: [&str; 2] = ["network", "app"];
/// The files a test changes: its own texts, and the one the fake GitHub
/// writes in a push to a pull request.
const FILES: [&str; 3] = ["roots/network/main.tf", "roots/app/main.tf", "greeting.txt"];

/// Texts by name; `None`: there is none of that name.
type Texts = BTreeMap<String, Option<String>>;

/// Where the roots' states are.
pub enum States {
    /// The local stand's directory.
    Files(PathBuf),
    /// The Google Cloud stand's bucket.
    Bucket(GcsStore),
}

impl States {
    /// What an apply of `root` writes here: its state, and beside it tofu's
    /// backup of the one before, or the lock a killed apply leaves. The state
    /// is all there is of a root of the example, which manages nothing.
    fn names(&self, root: &str) -> [String; 2] {
        match self {
            Self::Files(_) => ["tfstate", "tfstate.backup"].map(|n| format!("{root}.{n}")),
            Self::Bucket(_) => ["tfstate", "tflock"].map(|n| format!("{root}/default.{n}")),
        }
    }

    fn get(&self, name: &str) -> anyhow::Result<Option<String>> {
        let bytes = match self {
            Self::Files(dir) => match std::fs::read(dir.join(name)) {
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                read => Some(read?),
            },
            Self::Bucket(bucket) => bucket.read(name)?.map(|object| object.value),
        };
        Ok(bytes.map(String::from_utf8).transpose()?)
    }

    fn set(&self, name: &str, text: Option<&str>) -> anyhow::Result<()> {
        if self.get(name)?.as_deref() == text {
            return Ok(());
        }
        match (self, text) {
            (Self::Files(dir), Some(text)) => std::fs::write(dir.join(name), text)?,
            (Self::Files(dir), None) => std::fs::remove_file(dir.join(name))?,
            (Self::Bucket(bucket), _) => {
                let now = bucket.read(name)?.map_or(0, |object| object.generation);
                if let Some(text) = text {
                    bucket.put(name, text.as_bytes(), now)?;
                } else {
                    bucket.remove(name, now)?;
                }
            }
        }
        Ok(())
    }
}

/// What a test found.
#[derive(Serialize, Deserialize)]
struct Found {
    /// Whether a pull request from [`BRANCH`] was open.
    open: bool,
    /// [`FILES`] of `main` and of [`BRANCH`].
    branches: BTreeMap<String, Texts>,
    states: Texts,
}

pub struct Example<'a> {
    pub github: &'a GitHub,
    pub states: States,
    /// The file that keeps what was found.
    pub kept: PathBuf,
}

impl Example<'_> {
    /// Keeps the example as it is now, before a test changes it.
    pub async fn keep(&self) -> anyhow::Result<()> {
        let mut found = Found {
            open: open_pull(self.github).await?.is_some(),
            branches: BTreeMap::new(),
            states: Texts::new(),
        };
        for branch in ["main", BRANCH] {
            let texts = self.texts(branch).await?;
            found.branches.insert(branch.into(), texts);
        }
        for name in ROOTS.iter().flat_map(|root| self.states.names(root)) {
            // a lock found is a run's that ends without the test: put back, it
            // would be nobody's
            let lock = name.ends_with(".tflock");
            let text = if lock { None } else { self.states.get(&name)? };
            found.states.insert(name, text);
        }
        // whole or not at all: a run may be killed here too
        let new = self.kept.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(&found)?)?;
        Ok(std::fs::rename(&new, &self.kept)?)
    }

    /// Puts back what was kept, if anything is. `ended` ends the applies that
    /// run and the holds: none is started after the push before it, and none
    /// writes a state after it.
    pub async fn put_back(
        &self,
        ended: impl Future<Output = anyhow::Result<()>> + Send,
    ) -> anyhow::Result<()> {
        let kept = match std::fs::read(&self.kept) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            read => read?,
        };
        let found: Found = serde_json::from_slice(&kept)
            .with_context(|| format!("what {} keeps", self.kept.display()))?;
        let used = open_pull(self.github).await?;
        if let Some(number) = used {
            // delivered, it voids what was approved
            let path = format!("/_stand/repos/{REPO}/pulls/{number}/push");
            self.github.call(Method::POST, &path, None).await?;
        }
        ended.await?;
        if let Some(number) = used {
            let path = format!("/_stand/repos/{REPO}/issues/{number}/close");
            self.github.call(Method::POST, &path, None).await?;
        }
        for (branch, texts) in &found.branches {
            // a push of the same texts would still move the branch
            if self.texts(branch).await? != *texts {
                push(self.github, branch, texts).await?;
            }
        }
        for (name, text) in &found.states {
            self.states.set(name, text.as_deref())?;
        }
        if found.open {
            open(self.github).await?;
        }
        Ok(std::fs::remove_file(&self.kept)?)
    }

    /// [`FILES`] at `branch`.
    async fn texts(&self, branch: &str) -> anyhow::Result<Texts> {
        let mut texts = Texts::new();
        for file in FILES {
            let text = self.github.file(REPO, branch, file).await?;
            texts.insert(file.into(), text);
        }
        Ok(texts)
    }
}

/// Pushes `texts` to `branch` as someone else's commit, which nothing
/// delivers.
pub async fn push(github: &GitHub, branch: &str, texts: &Texts) -> anyhow::Result<()> {
    let path = format!("/_stand/repos/{REPO}/branches/{branch}/push");
    let body = json!({"files": texts}).to_string();
    let body = Some(("application/json", body));
    github.call(Method::POST, &path, body).await?;
    Ok(())
}

/// The number of the open pull request from [`BRANCH`], if there is one.
pub async fn open_pull(github: &GitHub) -> anyhow::Result<Option<u64>> {
    let path = format!("/repos/{REPO}/pulls?state=open&per_page=100");
    let open = github.call(Method::GET, &path, None).await?.json();
    Ok((open.as_array().into_iter().flatten())
        .find(|p| p["head"]["ref"] == BRANCH)
        .and_then(|p| p["number"].as_u64()))
}

/// Opens a pull request from [`BRANCH`] into `main`: its number.
pub async fn open(github: &GitHub) -> anyhow::Result<u64> {
    let path = format!("/repos/{REPO}/pulls");
    let body = json!({"title": BRANCH, "head": BRANCH, "base": "main"}).to_string();
    let body = Some(("application/json", body));
    let opened = github.call(Method::POST, &path, body).await?.json();
    let number = opened["number"].as_u64();
    number.context("no pull request opened")
}
