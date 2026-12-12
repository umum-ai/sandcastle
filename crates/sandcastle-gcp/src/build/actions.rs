//! GitHub Actions for GCP images. Only the attempt and the generation of
//! its instructions cross the dispatch boundary. The workflow reads those
//! instructions and the pinned archive as the builder, using OIDC.

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, ensure};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use sandcastle_core::{
    again::{heard, read},
    answer::whole,
    config::{Actions, BUILDER_ACCESS_TOKEN, ImageBuilder},
    process::ToolFailed,
    providers::{Attempt, BuildLog, BuildRequest, Builder, Images, Result},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{CloudBuild, context_key, unknown};

pub(super) const PREFIX: &str = "gha-";
const WORKFLOW: &str = "workflows/sandcastle.yml";
const INTERVAL: Duration = Duration::from_secs(5);

fn instructions(attempt: &str) -> String {
    format!("contexts/{attempt}.json")
}

#[derive(Deserialize)]
struct Dispatch {
    workflow_run_id: u64,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    display_title: String,
    html_url: String,
    status: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    total_count: usize,
    workflow_runs: Vec<Run>,
}

struct Github<'a> {
    http: Client,
    base: String,
    token: String,
    branch: &'a str,
}

impl Github<'_> {
    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{}/{path}", self.base))
            .bearer_auth(self.token.trim())
            .header("User-Agent", "sandcastle")
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2026-03-10")
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        read(&format!("reading GitHub Actions {path}"), || async {
            let answer = whole(self.request(Method::GET, path)).await?;
            ensure!(
                answer.status.is_success(),
                "GitHub Actions answered {}",
                answer.status
            );
            Ok(serde_json::from_slice(&answer.body)?)
        })
        .await
    }

    /// Never repeat a dispatch, even when the response is lost.
    async fn dispatch(&self, attempt: &str, generation: u64) -> Result<u64> {
        let body = json!({
            "ref": self.branch,
            "inputs": {"attempt": attempt, "generation": generation.to_string()}
        });
        let request = self
            .request(Method::POST, &format!("{WORKFLOW}/dispatches"))
            .header("Content-Type", "application/json")
            .body(body.to_string());
        let response = heard(request.send())
            .await
            .map_err(|e| unknown(attempt, e.into()))?
            .map_err(|e| unknown(attempt, e.into()))?;
        let status = response.status();
        if !status.is_success() {
            let error = anyhow::anyhow!("dispatching sandcastle.yml on GitHub Actions: {status}");
            if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT {
                return Err(error);
            }
            return Err(unknown(attempt, error));
        }
        let bytes = heard(response.bytes())
            .await
            .map_err(|e| unknown(attempt, e.into()))?
            .map_err(|e| unknown(attempt, e.into()))?;
        let dispatch: Dispatch =
            serde_json::from_slice(&bytes).map_err(|e| unknown(attempt, e.into()))?;
        Ok(dispatch.workflow_run_id)
    }

    /// Recovery after a lost dispatch response or process death. The run
    /// name is unique to the persisted claim, even for concurrent builds.
    async fn locate(&self, attempt: &str) -> Result<Option<Run>> {
        let title = format!("sandcastle-{attempt}");
        for page in 1_usize.. {
            let path = format!("{WORKFLOW}/runs?per_page=100&page={page}");
            let listed: Page = self.get(&path).await?;
            if let Some(run) = listed
                .workflow_runs
                .into_iter()
                .find(|r| r.display_title == title)
            {
                return Ok(Some(run));
            }
            if page * 100 >= listed.total_count {
                break;
            }
        }
        Ok(None)
    }
}

impl CloudBuild {
    async fn github<'a>(&self, actions: &'a Actions) -> Result<Github<'a>> {
        let token = self.secrets.dispatch_token(actions).await?;
        ensure!(!token.trim().is_empty(), "empty GitHub Actions credential");
        Ok(Github {
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base: format!(
                "{}/repos/{}/actions",
                self.github.trim_end_matches('/'),
                actions.repo
            ),
            token,
            branch: &actions.branch,
        })
    }

    fn spec(&self, request: &BuildRequest, generation: u64, token: Option<&str>) -> Result<Value> {
        let mut secrets = BTreeMap::new();
        for (id, source) in &request.secrets {
            let (name, version) = if source == BUILDER_ACCESS_TOKEN {
                (
                    self.token_secret
                        .as_deref()
                        .context("missing token secret")?,
                    token.context("missing token version")?,
                )
            } else {
                (source.as_str(), "latest")
            };
            secrets.insert(id, json!({"name":name,"version":version}));
        }
        Ok(json!({
            "generation": generation.to_string(),
            "tag": self.tag(&request.attempt),
            "dockerfile": request.dockerfile,
            "target": request.target,
            "args": request.args,
            "instance": self.instance,
            "project": self.secrets.project,
            "secrets": secrets,
            "token_version": token,
        }))
    }

    pub(super) async fn workflow(
        &self,
        actions: &Actions,
        request: &BuildRequest,
        generation: u64,
        token: Option<&str>,
    ) -> Result<(String, BuildLog)> {
        let github = self.github(actions).await?;
        let attempt = &request.attempt;
        let mut spec = self.spec(request, generation, token)?;
        spec["repo"] = json!(actions.repo);
        let key = instructions(attempt);
        let revision = self.source.put(&key, &serde_json::to_vec(&spec)?, 0)?;
        let result = async {
            let id = github.dispatch(attempt, revision).await?;
            loop {
                let run: Run = github
                    .get(&format!("runs/{id}"))
                    .await
                    .map_err(|e| unknown(attempt, e))?;
                if run.id != id || run.display_title != format!("sandcastle-{attempt}") {
                    return Err(unknown(
                        attempt,
                        anyhow::anyhow!("unexpected workflow run {id}"),
                    ));
                }
                if run.status == "completed" {
                    return self.workflow_result(attempt, run).await;
                }
                self.clock.sleep(INTERVAL).await;
            }
        }
        .await;
        if !matches!(&result, Err(e) if e.is::<super::Unread>()) {
            let _ = self.source.delete(&key, revision);
        }
        result
    }

    async fn workflow_result(&self, attempt: &str, run: Run) -> Result<(String, BuildLog)> {
        let conclusion = run.conclusion.as_deref().unwrap_or("unknown");
        if conclusion != "success" {
            self.discard(attempt)
                .await
                .map_err(|e| unknown(attempt, e))?;
            return Err(ToolFailed {
                message: format!("GitHub Actions run {} ended {conclusion}", run.id),
                output: run.html_url,
            }
            .into());
        }
        let digest = self
            .registry
            .digest(attempt)
            .await
            .map_err(|e| unknown(attempt, e))?
            .with_context(|| {
                format!(
                    "GitHub Actions run {} published no image at {}",
                    run.html_url,
                    self.tag(attempt)
                )
            })?;
        Ok((digest, BuildLog::Link(run.html_url)))
    }

    // A workflow can fail during a post step, after pushing. Remove only
    // this attempt's tag. Artifact Registry keeps a version still tagged.
    async fn discard(&self, attempt: &str) -> Result<()> {
        if let Some(digest) = self.registry.digest(attempt).await? {
            self.registry.untag(&self.tag(attempt)).await?;
            self.registry.delete(&digest).await?;
        }
        Ok(())
    }

    pub(super) async fn find_workflow(&self, attempt: &str) -> Result<Attempt> {
        let key = instructions(attempt);
        let Some(spec) = self.source.get(&key)? else {
            // Before submission or after cleanup, only a completed build
            // can hold this tag. No workflow needs the archive now.
            let digest = self.registry.digest(attempt).await?;
            self.unstage(attempt)?;
            return Ok(digest.map_or(Attempt::Absent, |digest| Attempt::Finished {
                digest,
                log: None,
            }));
        };
        let ImageBuilder::GithubActions(actions) = &self.image_builder else {
            anyhow::bail!("restore the GitHub Actions settings to recover {attempt}");
        };
        let details: Value = serde_json::from_slice(&spec.value)?;
        ensure!(
            details["repo"] == actions.repo,
            "restore the original workflow repository to recover {attempt}"
        );
        let github = self.github(actions).await?;
        let mut found = github.locate(attempt).await?;
        if found.is_none() {
            self.clock.sleep(INTERVAL).await;
            found = github.locate(attempt).await?;
        }
        let outcome = match found {
            Some(run) if run.status != "completed" => return Ok(Attempt::Running),
            Some(run) if run.conclusion.as_deref() == Some("success") => self
                .registry
                .digest(attempt)
                .await?
                .map_or(Attempt::Absent, |digest| Attempt::Finished {
                    digest,
                    log: Some(BuildLog::Link(run.html_url)),
                }),
            Some(_) => {
                self.discard(attempt).await?;
                Attempt::Absent
            }
            None => {
                ensure!(
                    self.registry.digest(attempt).await?.is_none(),
                    "no workflow result for published image {attempt}"
                );
                Attempt::Absent
            }
        };
        if let Some(version) = details["token_version"].as_str() {
            let _ = self.destroy(version).await;
        }
        self.unstage(attempt)?;
        self.source.delete(&key, spec.generation)?;
        Ok(outcome)
    }
}
