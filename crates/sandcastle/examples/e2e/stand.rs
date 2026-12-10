//! A running stand as its start describes it: the variables it wrote
//! (`SANDCASTLE_STACK_ENV`, `SANDCASTLE_GCP_ENV`, which
//! `scripts/stack-e2e.sh` puts in the environment), its doors and its logins.

use std::time::Duration;

use anyhow::{Context, bail, ensure};
use reqwest::{Client, Method, header::WWW_AUTHENTICATE};
use serde_json::{Value, json};

use super::{
    github::{Answer, GitHub, filled, sent, told},
    shell::{command, output, until},
};

/// Who a call is made as.
#[derive(Clone, Copy)]
pub enum Who {
    Agent,
    Approver,
}

pub struct Stand {
    /// The prefix of its variables.
    vars: &'static str,
    /// Whether it is the Google Cloud one.
    pub gcp: bool,
    http: Client,
    url: String,
    pub github: GitHub,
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
        let http = Client::builder().timeout(Duration::from_mins(2)).build()?;
        let mut stand = Self {
            vars,
            gcp,
            url: var("URL")?,
            github: GitHub {
                http: http.clone(),
                url: var("GITHUB_URL")?,
                token: var("GITHUB_TOKEN")?,
                credential: gcp.then(|| var("GITHUB_CREDENTIAL")).transpose()?,
            },
            http,
            agent: String::new(),
            approver: String::new(),
        };
        stand.agent = stand.exchange(&stand.github.token).await?;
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

    /// Calls the fake GitHub ([`GitHub::call`]).
    pub async fn github(
        &self,
        method: Method,
        path: &str,
        body: Option<(&str, String)>,
    ) -> anyhow::Result<Answer> {
        self.github.call(method, path, body).await
    }

    /// Runs one reconciler pass now, by the script the start prints.
    pub async fn pass(&self) -> anyhow::Result<()> {
        let script = self.var("RECONCILE")?;
        output(Duration::from_mins(10), &mut command(&script, &[]))
            .await
            .context("a reconciler pass")?;
        Ok(())
    }

    /// The status of a link to full output and its `WWW-Authenticate` (empty:
    /// none), asked with HTTP Basic's user name and password when `login`
    /// gives them.
    pub async fn link(
        &self,
        url: &str,
        login: Option<(&str, &str)>,
    ) -> anyhow::Result<(u16, String)> {
        let mut request = self.http.get(url);
        if let Some((user, password)) = login {
            request = request.basic_auth(user, Some(password));
        }
        let answer = sent(request).await.with_context(|| format!("GET {url}"))?;
        let challenge = answer.headers().get(WWW_AUTHENTICATE);
        let challenge = challenge.map(|c| String::from_utf8_lossy(c.as_bytes()).into_owned());
        Ok((answer.status().as_u16(), challenge.unwrap_or_default()))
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
