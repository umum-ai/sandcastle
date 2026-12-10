//! A running stand as its start describes it: the variables it wrote
//! (`SANDCASTLE_STACK_ENV`, `SANDCASTLE_GCP_ENV`, which
//! `scripts/stack-e2e.sh` puts in the environment), its doors and its logins.

use std::time::Duration;

use anyhow::{Context, bail, ensure};
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{Value, json};

use super::shell::{command, output, until};

/// Who a call is made as.
#[derive(Clone, Copy)]
pub enum Who {
    Agent,
    Approver,
}

/// An answer as it came.
pub struct Answer {
    pub status: u16,
    pub text: String,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_default()
    }
}

pub struct Stand {
    /// The prefix of its variables.
    vars: &'static str,
    /// Whether it is the Google Cloud one.
    pub gcp: bool,
    http: Client,
    url: String,
    github: String,
    /// The password of the fake GitHub's pages and controls (Google Cloud's).
    credential: Option<String>,
    agent: String,
    approver: String,
}

/// The variable `name` of the environment.
pub fn env(name: &str) -> anyhow::Result<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("{name} is not set: is the stand up?"))
}

impl Stand {
    pub async fn local() -> anyhow::Result<Self> {
        Self::open("SANDCASTLE_", false).await
    }

    pub async fn gcp() -> anyhow::Result<Self> {
        Self::open("SANDCASTLE_GCP_", true).await
    }

    /// Its doors, each account logged in anew: the tokens the start printed
    /// live an hour.
    async fn open(vars: &'static str, gcp: bool) -> anyhow::Result<Self> {
        let var = |name: &str| env(&format!("{vars}{name}"));
        let mut stand = Self {
            vars,
            gcp,
            http: Client::builder().timeout(Duration::from_mins(2)).build()?,
            url: var("URL")?,
            github: var("GITHUB_URL")?,
            credential: gcp.then(|| var("GITHUB_CREDENTIAL")).transpose()?,
            agent: String::new(),
            approver: String::new(),
        };
        stand.agent = stand.exchange(&var("GITHUB_TOKEN")?).await?;
        stand.approver = stand.exchange(&var("APPROVER_GITHUB_TOKEN")?).await?;
        Ok(stand)
    }

    /// The demo agent's Sandcastle token, for a script that takes one.
    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// The stand's variable `name`, without its prefix.
    pub fn var(&self, name: &str) -> anyhow::Result<String> {
        env(&format!("{}{name}", self.vars))
    }

    /// A Sandcastle token for the GitHub token `github`.
    async fn exchange(&self, github: &str) -> anyhow::Result<String> {
        let form: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair(
                "grant_type",
                "urn:ietf:params:oauth:grant-type:token-exchange",
            )
            .append_pair(
                "subject_token_type",
                "urn:ietf:params:oauth:token-type:access_token",
            )
            .append_pair("subject_token", github)
            .finish();
        let request = self
            .http
            .post(format!("{}/oauth/token", self.url))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form);
        let answer = told(request).await.context("the login by exchange")?;
        let token = answer.json()["access_token"].as_str().map(String::from);
        token.with_context(|| format!("the login by exchange: {} {}", answer.status, answer.text))
    }

    /// Calls `path` of REST's `/v1` as `who`.
    pub async fn rest(
        &self,
        who: Who,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Answer> {
        let token = match who {
            Who::Agent => &self.agent,
            Who::Approver => &self.approver,
        };
        let request = self
            .http
            .request(method.clone(), format!("{}/v1{path}", self.url))
            .bearer_auth(token);
        let text = body.map(|b| b.to_string()).unwrap_or_default();
        told(filled(request, &method, "application/json", text))
            .await
            .with_context(|| format!("{method} /v1{path}"))
    }

    /// The JSON of a REST call that must succeed.
    pub async fn ok(
        &self,
        who: Who,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let answer = self.rest(who, method.clone(), path, body).await?;
        ensure!(
            answer.status == 200,
            "{method} /v1{path}: expected 200, got {} {}",
            answer.status,
            answer.text
        );
        Ok(answer.json())
    }

    /// Calls `method` of MCP as the agent: the answer's `result`.
    pub async fn mcp(&self, method: &str, mut params: Value) -> anyhow::Result<Value> {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "e2e", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut request = self
            .http
            .post(format!("{}/mcp", self.url))
            .bearer_auth(&self.agent)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", method);
        if let Some(name) = params["name"].as_str() {
            request = request.header("Mcp-Name", name);
        }
        let answer = told(request.body(body.to_string())).await?;
        // one JSON object, or the last event of a stream
        let text = (answer.text.lines().rev())
            .find_map(|line| line.strip_prefix("data:"))
            .unwrap_or(&answer.text);
        let json: Value = serde_json::from_str(text).unwrap_or_default();
        ensure!(
            json["result"].is_object(),
            "MCP {method}: expected a result, got {} {}",
            answer.status,
            answer.text
        );
        Ok(json["result"].clone())
    }

    /// Calls an MCP tool as the agent: what it answers.
    pub async fn tool(&self, tool: &str, arguments: Value) -> anyhow::Result<Value> {
        let params = json!({"name": tool, "arguments": arguments});
        let result = self.mcp("tools/call", params).await?;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        if result["isError"] == true {
            bail!("MCP {tool}: {text}");
        }
        if result["structuredContent"].is_object() {
            return Ok(result["structuredContent"].clone());
        }
        serde_json::from_str(text).with_context(|| format!("MCP {tool}: no JSON: {text}"))
    }

    /// Calls the fake GitHub: an API route as the demo agent, a page or a
    /// control of the stand with the stand's credential where it has one.
    /// `body` is its content type and text.
    pub async fn github(
        &self,
        method: Method,
        path: &str,
        body: Option<(&str, String)>,
    ) -> anyhow::Result<Answer> {
        let mut request = self
            .http
            .request(method.clone(), format!("{}{path}", self.github))
            .header("Accept", "application/vnd.github.raw+json");
        if path.starts_with("/repos/") {
            request = request.bearer_auth(self.var("GITHUB_TOKEN")?);
        } else if let Some(credential) = &self.credential {
            request = request.basic_auth("stand", Some(credential));
        }
        let (kind, body) = body.unwrap_or(("application/json", String::new()));
        let answer = told(filled(request, &method, kind, body)).await?;
        ensure!(
            (200..300).contains(&answer.status),
            "{method} {path} of the fake GitHub: {} {}",
            answer.status,
            answer.text
        );
        Ok(answer)
    }

    /// Runs one reconciler pass now, by the script the start prints.
    pub async fn pass(&self) -> anyhow::Result<()> {
        let script = self.var("RECONCILE")?;
        output(Duration::from_mins(10), &mut command(&script, &[]))
            .await
            .context("a reconciler pass")?;
        Ok(())
    }

    /// The text a URL without a login answers with 200.
    pub async fn page(&self, url: &str) -> anyhow::Result<String> {
        let limit = Duration::from_mins(1);
        until(
            &format!("{url} to answer 200"),
            limit,
            Duration::from_secs(2),
            || async {
                let answer = told(self.http.get(url)).await;
                Ok(match answer {
                    Ok(a) if a.status == 200 => Ok(a.text),
                    Ok(a) => Err(format!("{} {}", a.status, a.text)),
                    Err(e) => Err(format!("{e:#}")),
                })
            },
        )
        .await
    }
}

/// `request` with its body; a POST says the length of an empty one too, or
/// Cloud Run's front end answers 411.
fn filled(request: RequestBuilder, method: &Method, kind: &str, body: String) -> RequestBuilder {
    if *method == Method::GET {
        return request;
    }
    request
        .header("Content-Type", kind)
        .header("Content-Length", body.len())
        .body(body)
}

/// Sends `request`: its answer. What cannot connect is tried again twice; the
/// error names no query, which may hold a credential.
async fn told(request: RequestBuilder) -> anyhow::Result<Answer> {
    let mut tries = 0;
    loop {
        let again = request.try_clone().context("a request with a stream")?;
        match again.send().await {
            Ok(answer) => {
                let status = answer.status().as_u16();
                let text = answer.text().await.map_err(reqwest::Error::without_url)?;
                return Ok(Answer { status, text });
            }
            Err(e) if e.is_connect() && tries < 2 => {
                tries += 1;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Err(e) => return Err(e.without_url().into()),
        }
    }
}
