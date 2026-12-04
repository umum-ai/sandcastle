//! The MCP tools. Errors a caller can fix come back as a tool result with
//! `isError: true` and the text `<code>: <message>`; codes: `invalid_name`,
//! `already_exists`, `unknown_service`, `unresolved_ref`, `not_found`, `busy`,
//! `invalid_timeout`, `github`, `internal`.

use std::{collections::BTreeMap, sync::Arc};

use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    schemars, tool, tool_router,
};
use sandcastle_core::{
    ops::Ops,
    staging::{DestroyHandle, Handle, Live, MAX_WAIT_SECONDS, ResultBlock},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateStaging {
    /// Lowercase `[a-z][a-z0-9-]*`, 2–29 characters.
    pub name: String,
    /// Service → ref (a branch or a commit SHA); a service not named here
    /// takes its repository's default branch.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetStaging {
    pub name: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DestroyStaging {
    pub name: String,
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
}

impl Tools {
    pub fn new(ops: Arc<Ops>) -> Self {
        Self { ops }
    }
}

#[tool_router(server_handler)]
impl Tools {
    #[tool(
        description = "Create a staging from the default branch of every service, or from the refs given in overrides. Returns its handle (name, seq)."
    )]
    async fn create_staging(
        &self,
        Parameters(CreateStaging { name, overrides }): Parameters<CreateStaging>,
    ) -> Result<Json<Handle>, String> {
        self.ops
            .create(&name, &overrides)
            .await
            .map(Json)
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "Destroy a ready or failed staging: returns its handle with the next seq (status converging); wait_staging on that seq ends at destroyed or failed. A converging staging is refused with busy; a destroyed one is answered with its current seq and status destroyed, and nothing starts."
    )]
    async fn destroy_staging(
        &self,
        Parameters(DestroyStaging { name }): Parameters<DestroyStaging>,
    ) -> Result<Json<DestroyHandle>, String> {
        self.ops
            .destroy(&name)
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

    #[tool(description = "The result block of the staging's latest seq.")]
    async fn get_staging(
        &self,
        Parameters(GetStaging { name }): Parameters<GetStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        self.ops.get(&name).map(Json).map_err(|e| e.to_string())
    }

    #[tool(
        description = "Wait until the staging's seq is terminal (ready, failed or destroyed) and return its result block; at the timeout, return the current one."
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
            .map(Json)
            .map_err(|e| e.to_string())
    }
}
