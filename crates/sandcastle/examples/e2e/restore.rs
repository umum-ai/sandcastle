//! The stand's example of long-lived roots as a test of them finds it, and put
//! back after it: the text of its branches, the roots' states, and an open
//! pull request of both roots where it had one. A merged pull request stays
//! merged: another from the same branch takes its place.
//!
//! What was found is kept in a file beside the stand's variables until it is
//! put back, so that a run killed midway leaves it to the next one. While it
//! is kept, a hold of a pull request from [`BRANCH`] is the tests' own; any
//! other hold is someone's at work on the stand, and is left as it is.

use std::{collections::BTreeMap, future::Future, io::ErrorKind, path::PathBuf};

use anyhow::{Context, anyhow, bail};
use reqwest::Method;
use sandcastle_core::store::Store;
use sandcastle_gcp::storage::GcsStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

/// What the example asks of Sandcastle: of the stand's, or of a double.
pub trait Sandcastle: Sync {
    /// The roots' status of the pull request `number`; `None`: it has no
    /// record of one.
    fn status(&self, number: u64) -> impl Future<Output = anyhow::Result<Option<Value>>> + Send;

    /// Ends the hold of `root`, an apply that runs interrupted first.
    fn release(&self, root: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

pub struct Example<'a, S> {
    pub github: &'a GitHub,
    pub sandcastle: &'a S,
    pub states: States,
    /// The file that arms the slow apply, where the stand has one.
    pub armed: Option<PathBuf>,
    /// The file that keeps what was found.
    pub kept: PathBuf,
}

impl<S: Sandcastle> Example<'_, S> {
    /// Begins a test: puts back what an earlier run left and keeps the
    /// example as it is then. Refused, changing nothing more, while someone
    /// else is at work on the roots: the test would end what they do.
    pub async fn begin(&self) -> anyhow::Result<()> {
        let left = self.put_back().await;
        left.context("what an earlier run left")?;
        self.free().await?;
        if let Some(armed) = self.armed.as_ref().filter(|file| file.exists()) {
            bail!(
                "someone armed the slow apply: apply a set and let it end, or remove {}, and run \
                 the test again",
                armed.display()
            );
        }
        self.keep().await
    }

    /// Fails while any pull request holds a root.
    pub async fn free(&self) -> anyhow::Result<()> {
        let first = self.holds().await?.pop_first();
        first.map_or(Ok(()), |(root, (holder, _))| Err(busy(&root, &holder)))
    }

    /// The roots held, each with the pull request that holds it
    /// (`owner/repo#N`) and whether that one is from [`BRANCH`]. The status
    /// of any that selects a root names its holder.
    async fn holds(&self) -> anyhow::Result<BTreeMap<String, (String, bool)>> {
        let path = format!("/repos/{REPO}/pulls?state=all&per_page=100");
        let pulls = self.github.call(Method::GET, &path, None).await?.json();
        let pulls: Vec<(u64, bool)> = (pulls.as_array().into_iter().flatten())
            .filter_map(|p| Some((p["number"].as_u64()?, p["head"]["ref"] == BRANCH)))
            .collect();
        let mut holds = BTreeMap::new();
        for (number, _) in &pulls {
            let status = self.sandcastle.status(*number).await?.unwrap_or_default();
            for root in status["roots"].as_array().into_iter().flatten() {
                if let (Some(name), Some(holder)) = (root["root"].as_str(), root["holder"].as_str())
                {
                    let own =
                        (pulls.iter()).any(|(n, own)| *own && holder == format!("{REPO}#{n}"));
                    holds.insert(name.to_owned(), (holder.to_owned(), own));
                }
            }
        }
        Ok(holds)
    }

    /// The roots the tests' own pull requests hold; fails on anyone else's.
    async fn own_holds(&self) -> anyhow::Result<Vec<String>> {
        let holds = self.holds().await?.into_iter();
        holds
            .map(|(root, (holder, own))| {
                if own {
                    Ok(root)
                } else {
                    Err(busy(&root, &holder))
                }
            })
            .collect()
    }

    /// Keeps the example as it is now, before a test changes it.
    async fn keep(&self) -> anyhow::Result<()> {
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

    /// Puts back what was kept, if anything is, once the tests' own applies
    /// and holds have ended. While someone else holds a root it changes
    /// nothing and keeps the file for the next run: they work on the states
    /// it would write.
    pub async fn put_back(&self) -> anyhow::Result<()> {
        let kept = match std::fs::read(&self.kept) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            read => read?,
        };
        let found: Found = serde_json::from_slice(&kept)
            .with_context(|| format!("what {} keeps", self.kept.display()))?;
        self.own_holds().await?;
        let used = open_pull(self.github).await?;
        if let Some(number) = used {
            // delivered, it voids what was approved: no apply starts after it
            let path = format!("/_stand/repos/{REPO}/pulls/{number}/push");
            self.github.call(Method::POST, &path, None).await?;
        }
        if let Some(Err(e)) = self.armed.as_ref().map(std::fs::remove_file)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e.into());
        }
        for root in self.own_holds().await? {
            self.sandcastle.release(&root).await?;
        }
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

/// Why a test leaves the roots alone.
fn busy(root: &str, holder: &str) -> anyhow::Error {
    anyhow!(
        "{holder} holds {root}, and no test put that hold there: let its applies end in its \
         merge, or unlock it (sandcastle unlock-root {REPO} {root}), and run the test again"
    )
}

/// What `reply` says of a pull request approved under the id of its `status`
/// that GitHub cannot merge onto its base: nothing of it is planned until a
/// push. A reply not edited since the last push names another id.
pub fn unmergeable<'a>(reply: &'a str, status: &Value) -> Option<&'a str> {
    let id = status["approval"].as_str()?;
    (reply.lines()).find(|l| l.contains(id) && l.contains("cannot be merged onto"))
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
