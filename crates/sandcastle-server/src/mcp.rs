//! The MCP tools. Errors a caller can fix come back as a tool result with
//! `isError: true` and the text `<code>: <message>`. Links to full outputs
//! are recorded as paths and answered under the server's base URL. Codes: `invalid_name`,
//! `unknown_service`, `unresolved_ref`, `staging_limit`, `not_found`,
//! `invalid_request_id`, `request_id_reused`, `invalid_timeout`, `github`,
//! `internal`.

use std::{collections::BTreeMap, sync::Arc};

use axum::http::request::Parts;
use rmcp::{
    handler::server::{
        tool::Extension,
        wrapper::{Json, Parameters},
    },
    schemars, tool, tool_router,
};
use sandcastle_core::{
    events::{StagingLogs, What},
    ops::{Ops, Sender},
    staging::{DestroyHandle, Handle, Live, MAX_WAIT_SECONDS, ResultBlock, StagingError},
};
use serde::{Deserialize, Serialize};

use crate::Account;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateStaging {
    /// Lowercase `[a-z][a-z0-9-]*`, 2–29 characters.
    pub name: String,
    /// Service → ref (a branch or a commit SHA); a service not named here
    /// takes its repository's default branch.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
    /// Optional, `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`. Sent again with the
    /// same command, it answers the first answer; without it the server
    /// makes one.
    pub request_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetStaging {
    pub name: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DestroyStaging {
    pub name: String,
    /// Optional, `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`. Sent again with the
    /// same command, it answers the first answer; without it the server
    /// makes one.
    pub request_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetStagingLogs {
    pub name: String,
    /// The seq whose run to read: a create's or a destroy's.
    pub seq: u64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Stagings {
    /// Every staging that is not destroyed.
    pub stagings: Vec<Live>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitStaging {
    pub name: String,
    pub seq: u64,
    /// Seconds to wait for a terminal status, at most 900; default 900.
    #[serde(default = "max_wait")]
    pub timeout_seconds: u64,
}

fn max_wait() -> u64 {
    MAX_WAIT_SECONDS
}

#[derive(Clone)]
pub struct Tools {
    ops: Arc<Ops>,
    base: Arc<str>,
}

impl Tools {
    pub fn new(ops: Arc<Ops>, base: &str) -> Self {
        Self {
            ops,
            base: base.into(),
        }
    }

    fn links(&self, links: &mut [String]) {
        for link in links {
            link.insert_str(0, &self.base);
        }
    }

    fn error(&self, error: &mut Option<StagingError>) {
        if let Some(error) = error {
            self.links(&mut error.links);
        }
    }

    /// The sender of a command over MCP: the account the bearer check put
    /// on the request.
    fn sender<'a>(parts: &'a Parts, request_id: Option<&'a str>) -> Result<Sender<'a>, String> {
        let Account(actor) = parts
            .extensions
            .get::<Account>()
            .ok_or("internal: the request has no account")?;
        Ok(Sender {
            actor,
            surface: "mcp",
            request_id,
        })
    }

    fn result(&self, mut result: ResultBlock) -> Json<ResultBlock> {
        self.error(&mut result.error);
        for image in result.builds.values_mut() {
            image.link.insert_str(0, &self.base);
        }
        Json(result)
    }
}

#[tool_router(server_handler)]
impl Tools {
    #[tool(
        description = "Create a staging from the default branch of every service, or from the refs given in overrides. Returns its handle (name, seq). On a name that exists and is not destroyed it is an update, also while it converges: the refs are resolved again, the staging moves to the next seq, its TTL starts again, and the latest command wins (a converging older seq ends superseded after its current step). A new or destroyed name is refused with staging_limit while limits.stagings stagings are live (not destroyed; failed counts). Request ids: request_id is optional, [A-Za-z0-9][A-Za-z0-9._-]{0,127} (else invalid_request_id); without one the server makes one. The handle answers the request id the command was recorded under. A retry with the same request id and the same command (name, overrides) answers the first answer again, the handle or the refusal, whatever happened to the staging since: nothing new is admitted, no new seq, the TTL does not restart. The same request id with another command (another name, overrides, or a destroy) is refused with request_id_reused and changes nothing."
    )]
    async fn create_staging(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(CreateStaging {
            name,
            overrides,
            request_id,
        }): Parameters<CreateStaging>,
    ) -> Result<Json<Handle>, String> {
        let sender = Self::sender(&parts, request_id.as_deref())?;
        self.ops
            .create(&sender, &name, &overrides)
            .await
            .map(Json)
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "Destroy a staging: returns its handle with the next seq (status converging); wait_staging on that seq ends at destroyed or failed. A converging staging is destroyed too: its seq ends superseded after its current step, and everything it deployed is destroyed. A destroyed one is answered with its current seq and status destroyed, and nothing starts. An unknown name is refused with not_found. Request ids: request_id is optional, [A-Za-z0-9][A-Za-z0-9._-]{0,127} (else invalid_request_id); without one the server makes one. The handle answers the request id the command was recorded under. A retry with the same request id and the same name answers the first answer again, the handle or the refusal, whatever happened since (also after the name was created again): nothing new is admitted. The same request id with another command (another name, or a create) is refused with request_id_reused and changes nothing."
    )]
    async fn destroy_staging(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(DestroyStaging { name, request_id }): Parameters<DestroyStaging>,
    ) -> Result<Json<DestroyHandle>, String> {
        let sender = Self::sender(&parts, request_id.as_deref())?;
        self.ops
            .destroy(&sender, &name)
            .await
            .map(Json)
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "The live stagings (converging, ready or failed; never destroyed), each with name, seq, status and expires_at."
    )]
    async fn list_stagings(&self) -> Result<Json<Stagings>, String> {
        self.ops
            .list()
            .map(|stagings| Json(Stagings { stagings }))
            .map_err(|e| e.to_string())
    }

    #[tool(description = "The result block of the staging's latest seq, by name.")]
    async fn get_staging(
        &self,
        Parameters(GetStaging { name }): Parameters<GetStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        self.ops
            .get(&name)
            .map(|r| self.result(r))
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "The events log of one run of a staging, for any seq from 1 to the latest (the seq of a create or a destroy): each step's start and end with its duration and links to its tools' full output, the failure with its excerpt and links, and the end of the run, or its supersession naming the newer seq. A run still converging shows the steps so far."
    )]
    async fn get_staging_logs(
        &self,
        Parameters(GetStagingLogs { name, seq }): Parameters<GetStagingLogs>,
    ) -> Result<Json<StagingLogs>, String> {
        let mut logs = self.ops.logs(&name, seq).map_err(|e| e.to_string())?;
        for event in &mut logs.events {
            match &mut event.what {
                What::Ended { links, .. } => self.links(links),
                What::Failed(error) => self.links(&mut error.links),
                What::Image { image, .. } | What::Asset { image, .. } => {
                    image.link.insert_str(0, &self.base)
                }
                _ => {}
            }
        }
        Ok(Json(logs))
    }

    #[tool(
        description = "Wait until the staging's seq is terminal (ready, failed or destroyed) and return its result block; at the timeout, return the current one. A seq superseded by a newer command is answered at once as a normal result, not an error: a result block with that seq, status superseded and superseded_by, the seq that superseded it (the next admitted seq); its other fields are empty. get_staging and list_stagings never answer superseded."
    )]
    async fn wait_staging(
        &self,
        Parameters(WaitStaging {
            name,
            seq,
            timeout_seconds,
        }): Parameters<WaitStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        self.ops
            .wait(&name, seq, timeout_seconds)
            .await
            .map(|r| self.result(r))
            .map_err(|e| e.to_string())
    }
}
