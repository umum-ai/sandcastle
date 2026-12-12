//! A trusted workflow consumes pinned sources and publishes to GHCR.
//! Neither the service checkout nor the workflow receives dispatch credentials.

mod packages;

use std::{
    path::{Component, Path},
    sync::Arc,
};

use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use reqwest::{Method, RequestBuilder};
use sandcastle_core::{
    again,
    answer::whole,
    builds::{self, Unread},
    clock::Clock,
    config::{Output, builder::Actions},
    ops::POLL,
    providers::{Attempt, BuildLog, BuildRequest, Builder, Dispatch, Images, Passing, Result},
};
use serde_json::{Value, json};

pub use packages::Packages;

const WORKFLOW: &str = "sandcastle-image.yml";

/// Separate files for dispatch and package management, read on demand.
pub type Credential = Arc<dyn Fn(&str) -> Result<String> + Send + Sync>;

pub struct Workflow {
    pub config: Actions,
    pub instance: String,
    pub api: String,
    pub clock: Arc<dyn Clock>,
    pub credential: Credential,
}

fn name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(['.', '-'])
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn repository(repo: &str) -> bool {
    repo.split_once('/')
        .is_some_and(|(org, project)| name(org) && name(project))
}

fn commit(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit())
}

fn request(api: &str, method: Method, path: &str, token: &str) -> Result<RequestBuilder> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let request = client
        .request(method, format!("{}{path}", api.trim_end_matches('/')))
        .header("User-Agent", "sandcastle")
        .header("X-GitHub-Api-Version", "2026-03-10")
        .header("Accept", "application/vnd.github+json");
    Ok(if token.is_empty() {
        request
    } else {
        request.bearer_auth(token)
    })
}

async fn get(api: &str, path: &str, token: &str) -> Result<Value> {
    again::read("reading GitHub image build metadata", || async {
        let call = request(api, Method::GET, path, token)?;
        let answer = whole(call).await.map_err(|e| {
            if e.is::<Passing>() {
                anyhow::Error::from(Passing("GitHub read interrupted".into()))
            } else {
                anyhow::anyhow!("GitHub read failed")
            }
        })?;
        ensure!(
            answer.status.is_success(),
            "GitHub image build metadata: {}",
            answer.status
        );
        Ok(serde_json::from_slice(&answer.body)?)
    })
    .await
}

impl Workflow {
    /// # Errors
    ///
    /// When workflow or publication coordinates are invalid.
    pub fn validate(&self) -> Result<()> {
        let c = &self.config;
        let endpoint = reqwest::Url::parse(&self.api)?;
        ensure!(
            endpoint.scheme() == "https"
                || matches!(endpoint.host_str(), Some("127.0.0.1" | "localhost")),
            "GitHub Actions needs HTTPS"
        );
        ensure!(
            repository(&c.repository) && name(&c.tag) && commit(&c.commit),
            "builder.github_actions needs a trusted repository, protected tag and full commit"
        );
        ensure!(
            name(&c.package) && c.package == c.package.to_ascii_lowercase(),
            "builder.github_actions.package must be a lowercase GHCR package"
        );
        ensure!(
            Path::new(&c.credentials).is_absolute(),
            "builder.github_actions.credentials must be an absolute directory"
        );
        ensure!(
            c.build_secrets
                .iter()
                .all(|s| sandcastle_core::config::secret_name(s) && s != "builder-access-token"),
            "invalid builder.github_actions.build_secrets"
        );
        Ok(())
    }

    /// The dedicated package is in the workflow organization's namespace.
    #[must_use]
    pub fn packages(&self) -> Packages {
        let org = self
            .config
            .repository
            .split('/')
            .next()
            .unwrap_or_default()
            .to_lowercase();
        Packages {
            api: self.api.clone(),
            org,
            package: self.config.package.clone(),
            credential: self.credential.clone(),
        }
    }

    fn repo(&self) -> String {
        format!("/repos/{}", self.config.repository)
    }

    fn workflow(&self) -> String {
        format!("{}/actions/workflows/{WORKFLOW}", self.repo())
    }

    async fn read(&self, path: &str) -> Result<Value> {
        get(&self.api, path, &(self.credential)("dispatch")?).await
    }

    async fn dispatch(
        &self,
        r: &BuildRequest,
        repo: &str,
        sha: &str,
        record: &mut Dispatch<'_>,
    ) -> Result<Option<u64>> {
        let c = &self.config;
        ensure!(
            r.output == Output::Image && repository(repo) && commit(sha),
            "Actions needs a pinned GitHub image source"
        );
        ensure!(
            !repo.eq_ignore_ascii_case(&c.repository),
            "the workflow repository cannot be a service"
        );
        ensure!(
            !r.dockerfile.is_empty()
                && Path::new(&r.dockerfile)
                    .components()
                    .all(|p| matches!(p, Component::Normal(_) | Component::CurDir)),
            "invalid Dockerfile path"
        );
        ensure!(
            r.secrets
                .values()
                .all(|source| c.build_secrets.contains(source)),
            "service requests a build secret outside builder.github_actions.build_secrets"
        );
        if !c.private {
            let public = get(&self.api, &format!("/repos/{repo}"), "")
                .await
                .context("a public workflow needs an anonymously readable service repository")?;
            ensure!(
                public["private"] == false,
                "refusing private source in a public workflow"
            );
        }
        let meta = self.read(&self.repo()).await?;
        ensure!(
            meta["private"] == c.private,
            "workflow visibility differs from builder.github_actions.private"
        );
        let visibility = if c.private { "private" } else { "public" };
        ensure!(
            self.packages().metadata().await?["visibility"] == visibility,
            "GHCR package must be {visibility}"
        );
        let pin = self
            .read(&format!("{}/commits/{}", self.repo(), c.tag))
            .await?;
        ensure!(
            pin["sha"] == c.commit,
            "workflow tag differs from builder.github_actions.commit"
        );
        let spec = json!({
            "repo":repo, "sha":sha, "tree":builds::context_digest(&r.context)?,
            "dockerfile":r.dockerfile, "target":r.target, "args":r.args,
            "secrets":r.secrets, "instance":self.instance, "private":c.private,
            "image":self.packages().repository(),
        })
        .to_string();
        ensure!(
            spec.len() < 65_000,
            "Actions build inputs exceed the workflow limit"
        );
        let body = json!({"ref":c.tag, "inputs":{"attempt":r.attempt,"spec":spec}});
        let path = format!("{}/dispatches", self.workflow());
        let send = request(
            &self.api,
            Method::POST,
            &path,
            &(self.credential)("dispatch")?,
        )?
        .header("Content-Type", "application/json")
        .body(body.to_string());
        // A lost response is recovered by the unique run-name, never another POST.
        record(None)?;
        let Ok(response) = send.send().await else {
            return Ok(None);
        };
        let status = response.status();
        if status.is_client_error() && status.as_u16() != 408 {
            bail!("GitHub refused image workflow dispatch: {status}");
        }
        let bytes = response.bytes().await.unwrap_or_default();
        Ok(serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v["workflow_run_id"].as_u64()))
    }

    async fn run(&self, attempt: &str, id: Option<u64>) -> Result<Value> {
        match id {
            Some(id) => {
                self.read(&format!("{}/actions/runs/{id}", self.repo()))
                    .await
            }
            None => again::read("locating dispatched workflow", || self.lookup(attempt)).await,
        }
    }

    async fn lookup(&self, attempt: &str) -> Result<Value> {
        let title = format!("sandcastle-{attempt}");
        for page in 1..=10 {
            let path = format!(
                "{}/runs?event=workflow_dispatch&head_sha={}&per_page=100&page={page}",
                self.workflow(),
                self.config.commit
            );
            let response = self.read(&path).await?;
            let runs = response["workflow_runs"]
                .as_array()
                .context("invalid workflow list")?;
            if let Some(run) = runs.iter().find(|v| v["display_title"] == title) {
                return Ok(run.clone());
            }
            if runs.len() < 100 {
                break;
            }
        }
        Err(Passing(format!(
            "dispatch of {attempt} remains unconfirmed, retaining the claim"
        ))
        .into())
    }

    async fn result(&self, attempt: &str, run: &Value) -> Result<Attempt> {
        ensure!(
            run["display_title"] == format!("sandcastle-{attempt}")
                && run["head_sha"] == self.config.commit
                && run["event"] == "workflow_dispatch"
                && run["run_attempt"] == 1,
            "unexpected workflow run for {attempt}"
        );
        match run["status"].as_str() {
            Some("completed") => {}
            Some("in_progress" | "queued" | "requested" | "waiting" | "pending") => {
                return Ok(Attempt::Running);
            }
            _ => bail!("unknown Actions run status"),
        }
        let packages = self.packages();
        let conclusion = run["conclusion"]
            .as_str()
            .context("missing workflow conclusion")?;
        if conclusion != "success" {
            packages.untag(&self.tag(attempt)).await?;
            return Ok(Attempt::Absent);
        }
        let Some(digest) = packages.digest(&self.tag(attempt)).await? else {
            // A sweep may have already removed this version after a crash
            // between the image hold and its index write.
            return Ok(Attempt::Absent);
        };
        let id = run["id"].as_u64().context("missing workflow run id")?;
        let link = format!(
            "https://github.com/{}/actions/runs/{id}",
            self.config.repository
        );
        Ok(Attempt::Finished {
            digest,
            log: Some(BuildLog::Link(link)),
        })
    }
}

#[async_trait]
impl Builder for Workflow {
    fn owner(&self) -> Option<String> {
        Some(format!(
            "github_actions {} {} {} {}",
            self.config.repository,
            self.config.tag,
            self.config.commit,
            self.packages().repository()
        ))
    }

    fn fence_dispatch(&self) -> bool {
        true
    }

    async fn build(&self, r: &BuildRequest) -> Result<(String, BuildLog)> {
        self.submit(r, &mut |_| Ok(())).await
    }

    async fn submit(
        &self,
        r: &BuildRequest,
        record: &mut Dispatch<'_>,
    ) -> Result<(String, BuildLog)> {
        let source = r
            .source
            .as_ref()
            .context("GitHub Actions needs pinned source coordinates")?;
        let mut id = self
            .dispatch(r, &source.repository, &source.commit, record)
            .await?;
        let unknown = || Unread(format!("unknown GitHub workflow outcome for {}", r.attempt));
        if id.is_some() {
            record(id).with_context(unknown)?;
        }
        loop {
            let run = self.run(&r.attempt, id).await.with_context(unknown)?;
            if id.is_none() {
                id = run["id"].as_u64();
                if id.is_some() {
                    record(id).with_context(unknown)?;
                }
            }
            match self.result(&r.attempt, &run).await.with_context(unknown)? {
                Attempt::Running => self.clock.sleep(POLL).await,
                Attempt::Finished {
                    digest,
                    log: Some(log),
                } => return Ok((digest, log)),
                _ => bail!(
                    "GitHub Actions image workflow failed or produced no image for {} (https://github.com/{}/actions/runs/{})",
                    r.attempt,
                    self.config.repository,
                    run["id"]
                ),
            }
        }
    }

    async fn find(&self, attempt: &str) -> Result<Attempt> {
        self.recover(attempt, None).await
    }

    async fn recover(&self, attempt: &str, run_id: Option<u64>) -> Result<Attempt> {
        self.result(attempt, &self.run(attempt, run_id).await?)
            .await
    }

    async fn version(&self) -> Result<String> {
        Ok("github-actions buildx linux/amd64 1".into())
    }

    fn tag(&self, attempt: &str) -> String {
        format!("{}:{attempt}", self.packages().repository())
    }

    fn reference(&self, digest: &str) -> String {
        format!("{}@{digest}", self.packages().repository())
    }
}
