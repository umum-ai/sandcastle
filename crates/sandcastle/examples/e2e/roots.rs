//! The pull request that changes the roots `network` and `app`, from its
//! approval to its merge: `local_roots_interrupted_apply`, whose first apply
//! is interrupted midway, and `gcp_roots_to_merge`.

use std::{path::Path, time::Duration};

use anyhow::{Context, ensure};
use reqwest::Method;
use serde_json::{Value, json};

use super::{
    both,
    shell::{command, output, run, until},
    stand::{Stand, Who},
    step,
};

const REPO: &str = "demo/platform";
/// The pull request's head branch: the stand opens it as `BOTH`.
const BRANCH: &str = "network-app-change";
const ROOTS: [&str; 2] = ["network", "app"];

/// The pull request as a test works on it.
struct Pull<'a> {
    stand: &'a Stand,
    number: u64,
    /// The text each root shows once this run's change of it is applied.
    texts: [String; 2],
}

pub async fn interrupted() -> anyhow::Result<()> {
    let stand = Stand::local().await?;
    freed(&stand).await;
    let ran = async {
        let pull = Pull::renewed(&stand).await?;
        pull.interrupted().await
    }
    .await;
    // what a failure left running or armed goes with what it holds
    if ran.is_err() {
        let interrupt = stand.var("ROOTS_INTERRUPT")?;
        // it refuses when no apply runs, which is as good
        let _ = run(Duration::from_mins(1), &mut command(&interrupt, &[])).await;
        freed(&stand).await;
    }
    both(ran, disarm(&stand))
}

pub async fn merged_on_gcp() -> anyhow::Result<()> {
    let stand = Stand::gcp().await?;
    freed(&stand).await;
    let ran = async {
        let pull = Pull::renewed(&stand).await?;
        pull.planned("network", "").await?;
        pull.applied_to_merge().await
    }
    .await;
    if ran.is_err() {
        freed(&stand).await;
    }
    ran
}

/// Takes back a slow apply that was armed and never ran.
fn disarm(stand: &Stand) -> anyhow::Result<()> {
    match std::fs::remove_file(armed(stand)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// The file of an armed slow apply, which the apply takes as it begins to
/// wait (`scripts/stack-lib/roots.sh`, `ROOTS_SLOW`).
fn armed(stand: &Stand) -> anyhow::Result<std::path::PathBuf> {
    Ok(Path::new(&stand.var("DATA_DIR")?).join("roots-slow-armed"))
}

/// Ends the holds an earlier run that failed left on the roots; a root
/// nobody holds refuses it, which is as good.
async fn freed(stand: &Stand) {
    for root in ROOTS {
        let path = format!("/root-locks/{REPO}/{root}/unlock");
        let _ = stand.rest(Who::Approver, Method::POST, &path, None).await;
    }
}

impl<'a> Pull<'a> {
    /// The open pull request from [`BRANCH`] with a change of this run's of
    /// both roots, and its approval given. A root shows no change of a text
    /// an earlier run applied, and a merged pull request is used up: so the
    /// text is new in every run, and the pull request too once it is merged.
    async fn renewed(stand: &'a Stand) -> anyhow::Result<Self> {
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let mut texts = [String::new(), String::new()];
        let mut files = json!({});
        for (root, text) in ROOTS.iter().zip(&mut texts) {
            let file = format!("roots/{root}/main.tf");
            let path = format!("/repos/{REPO}/contents/{file}?ref={BRANCH}");
            let code = stand.github(Method::GET, &path, None).await?.text;
            let old = (code.lines())
                .find_map(|l| l.trim().strip_prefix("input")?.split('"').nth(1))
                .with_context(|| format!("no input in {file}: {code}"))?;
            let plain = old.split(", changed").next().unwrap_or(old);
            *text = format!("{plain}, changed by e2e run {run}");
            files[file] = json!(code.replace(old, text));
        }
        let path = format!("/_stand/repos/{REPO}/branches/{BRANCH}/push");
        let body = ("application/json", json!({"files": files}).to_string());
        stand.github(Method::POST, &path, Some(body)).await?;

        let path = format!("/repos/{REPO}/pulls?state=open&per_page=100");
        let open = stand.github(Method::GET, &path, None).await?.json();
        let number = (open.as_array().into_iter().flatten())
            .find(|p| p["head"]["ref"] == BRANCH)
            .and_then(|p| p["number"].as_u64());
        let number = if let Some(number) = number {
            // a push to it, which the fake GitHub tells Sandcastle of
            let path = format!("/_stand/repos/{REPO}/pulls/{number}/push");
            stand.github(Method::POST, &path, None).await?;
            number
        } else {
            let path = format!("/repos/{REPO}/pulls");
            let body = json!({"title": BRANCH, "head": BRANCH, "base": "main"}).to_string();
            let body = Some(("application/json", body));
            let opened = stand.github(Method::POST, &path, body).await?.json();
            opened["number"]
                .as_u64()
                .context("no pull request opened")?
        };
        let pull = Self {
            stand,
            number,
            texts,
        };
        step(&format!("{REPO}#{number} changes {ROOTS:?}"));
        pull.approved().await?;
        Ok(pull)
    }

    /// The pull request as the fake GitHub shows it.
    async fn github(&self) -> anyhow::Result<Value> {
        let path = format!("/repos/{REPO}/pulls/{}", self.number);
        Ok(self.stand.github(Method::GET, &path, None).await?.json())
    }

    /// Its roots' status over REST.
    async fn status(&self) -> anyhow::Result<Value> {
        let path = format!("/roots/{REPO}/{}", self.number);
        let read = self
            .stand
            .rest(Who::Approver, Method::GET, &path, None)
            .await?;
        ensure!(
            read.status == 200 || read.status == 404,
            "GET {path}: {} {}",
            read.status,
            read.text
        );
        Ok(read.json())
    }

    /// Its roots' status once `met` finds in it what is awaited; a pass runs
    /// between two reads.
    async fn until<T: Send>(
        &self,
        what: &str,
        met: impl Fn(&Value) -> Option<T> + Send + Sync,
    ) -> anyhow::Result<T> {
        let met = &met;
        until(
            what,
            Duration::from_mins(if self.stand.gcp { 15 } else { 3 }),
            Duration::from_secs(1),
            || async move {
                let status = self.status().await?;
                if let Some(found) = met(&status) {
                    return Ok(Ok(found));
                }
                self.stand.pass().await?;
                Ok(Err(format!("{status:#}")))
            },
        )
        .await
    }

    /// Approves the id of its head as it is now.
    async fn approved(&self) -> anyhow::Result<()> {
        let head = self.github().await?["head"]["sha"].clone();
        let id = self
            .until("an approval id of the pushed head", |s| {
                let id = s["approval"].as_str().filter(|_| s["head"] == head);
                id.map(String::from)
            })
            .await?;
        let path = format!("/approvals/{id}");
        let answer = self
            .stand
            .ok(Who::Approver, Method::POST, &path, None)
            .await?;
        step(&format!("approved {id}: {}", answer["roots"]));
        Ok(())
    }

    /// The plan set to apply, other than `old`, once it plans `root` alone.
    async fn planned(&self, root: &str, old: &str) -> anyhow::Result<String> {
        let set = self
            .until(&format!("a plan set of {root}"), |s| {
                let sets = s["sets"].as_array()?.iter();
                let ready = |set: &&Value| {
                    set["state"] == "to_apply" && set["roots"] == json!([root]) && set["id"] != old
                };
                sets.filter(|_| state(s, root) == "planned")
                    .find(ready)
                    .and_then(|set| set["id"].as_str().map(String::from))
            })
            .await?;
        step(&format!("{root} is planned: the plan set {set}"));
        Ok(set)
    }

    async fn apply(&self, set: &str) -> anyhow::Result<()> {
        let path = format!("/plan-sets/{set}/apply");
        let answer = self
            .stand
            .ok(Who::Approver, Method::POST, &path, None)
            .await?;
        step(&format!("applying {set}: {}", answer["roots"]));
        Ok(())
    }

    /// Applies `network`'s set, then `app`'s, to the merge.
    async fn applied_to_merge(&self) -> anyhow::Result<()> {
        let mut sets = Vec::new();
        for root in ROOTS {
            let set = self.planned(root, "").await?;
            self.apply(&set).await?;
            self.until(&format!("{root} applied"), |s| {
                (state(s, root) == "applied").then_some(())
            })
            .await?;
            sets.push(set);
        }
        let status = self
            .until("the pull request merged", |s| {
                (s["merged"] == true && s["github"]["merged"] == true).then(|| s.clone())
            })
            .await?;
        for (root, set) in ROOTS.iter().zip(&sets) {
            let mut roots = status["roots"].as_array().into_iter().flatten();
            let of = roots.find(|r| r["root"] == *root);
            ensure!(
                of.is_some_and(|r| r["state"] == "applied" && r["set"] == set.as_str()),
                "expected {root} applied by the plan set {set}, got {status:#}"
            );
        }
        ensure!(
            status["merge_commit"].is_string()
                && status["github"]["base_tip"] == status["merge_commit"],
            "expected main at the merge commit, got {status:#}"
        );
        let page = format!("/{REPO}/pull/{}", self.number);
        let page = self.stand.github(Method::GET, &page, None).await?.text;
        ensure!(
            self.github().await?["merged"] == true && page.contains("merged"),
            "expected the page to read merged, got {page}"
        );
        // tofu's own last line, once per root applied
        self.replied("tofu's end of both applies", |reply| {
            reply.matches("Apply complete!").count() == ROOTS.len()
        })
        .await?;
        step(&format!(
            "both applied from their saved plans; merged, main at {}",
            status["merge_commit"]
        ));
        Ok(())
    }

    /// Sandcastle's one reply on it.
    async fn reply(&self) -> anyhow::Result<String> {
        let path = format!("/repos/{REPO}/issues/{}/comments?per_page=100", self.number);
        let comments = self.stand.github(Method::GET, &path, None).await?.json();
        let reply = (comments.as_array().into_iter().flatten())
            .filter(|c| c["user"]["type"] == "Bot")
            .find_map(|c| c["body"].as_str().filter(|b| b.contains("network")));
        Ok(reply.context("no roots reply")?.to_owned())
    }

    /// Waits until the reply `says` what is awaited: it is edited after the
    /// record the status reads, by a later pass when this one could not.
    async fn replied(&self, what: &str, says: fn(&str) -> bool) -> anyhow::Result<()> {
        until(
            &format!("the reply to show {what}"),
            Duration::from_mins(if self.stand.gcp { 5 } else { 1 }),
            Duration::from_secs(1),
            || async {
                let reply = self.reply().await?;
                if says(&reply) {
                    return Ok(Ok(()));
                }
                self.stand.pass().await?;
                Ok(Err(reply))
            },
        )
        .await
    }

    async fn interrupted(&self) -> anyhow::Result<()> {
        let first = self.planned("network", "").await?;
        let limit = Duration::from_mins(1);
        let slow = self.stand.var("ROOTS_SLOW_APPLY")?;
        output(limit, &mut command(&slow, &[])).await?;
        self.apply(&first).await?;
        let armed = armed(self.stand)?;
        self.until("network's apply under way", |s| {
            (state(s, "network") == "applying" && !armed.exists()).then_some(())
        })
        .await?;
        let interrupt = self.stand.var("ROOTS_INTERRUPT")?;
        output(limit, &mut command(&interrupt, &[])).await?;
        step("interrupted the apply of network midway");
        self.until("network's apply read interrupted", |s| {
            (state(s, "network") == "apply_interrupted").then_some(())
        })
        .await?;
        self.replied("the apply interrupted", |reply| {
            reply.contains("apply interrupted")
        })
        .await?;
        step("the reply says so");

        let head = self.status().await?["head"].clone();
        let on = format!("{REPO}#{}", self.number);
        let said = format!("sandcastle unlock-root {REPO} network");
        let script = self.stand.var("COMMENT")?;
        output(limit, &mut command(&script, &["demo-approver", &on, &said])).await?;
        step(&format!("the approver commented {said:?}"));
        self.planned("network", &first).await?;
        ensure!(
            self.status().await?["head"] == head,
            "expected the same head planned again"
        );
        self.applied_to_merge().await?;

        let states = Path::new(&self.stand.var("DATA_DIR")?).join("roots-state");
        for (root, text) in ROOTS.iter().zip(&self.texts) {
            let file = states.join(format!("{root}.tfstate"));
            let state: Value = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
            ensure!(
                state["outputs"][root]["value"] == text.as_str(),
                "expected {root}'s state to hold {text:?}, got {:#}",
                state["outputs"]
            );
        }
        step("each root's state holds this pull request's text");
        Ok(())
    }
}

/// The state of `root` in a roots' status.
fn state<'a>(status: &'a Value, root: &str) -> &'a str {
    let roots = status["roots"].as_array().into_iter().flatten();
    roots
        .filter(|r| r["root"] == root)
        .find_map(|r| r["state"].as_str())
        .unwrap_or_default()
}
