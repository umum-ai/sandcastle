//! The MCP tools. Errors a caller can fix come back as a tool result with
//! `isError: true` and the text `<code>: <message>`; codes: `invalid_name`,
//! `already_exists`, `unknown_service`, `unresolved_ref`, `not_found`,
//! `invalid_timeout`.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use rmcp::{
    handler::server::wrapper::{Json, Parameters},
    schemars, tool, tool_router,
};
use sandcastle_core::{
    config::Config,
    staging::{Handle, MAX_WAIT_SECONDS, Pinned, RESULT_VERSION, ResultBlock, Status, valid_name},
};
use serde::Deserialize;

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
    config: Arc<Config>,
    // stub: stagings live in memory and never leave `converging`; the core on
    // the Store replaces this in the skeleton milestone.
    stagings: Arc<Mutex<BTreeMap<String, ResultBlock>>>,
}

impl Tools {
    pub fn new(config: Arc<Config>) -> Self {
        Self {
            config,
            stagings: Default::default(),
        }
    }

    fn find(&self, name: &str, seq: Option<u64>) -> Result<ResultBlock, String> {
        self.stagings
            .lock()
            .unwrap()
            .get(name)
            .filter(|block| seq.is_none_or(|seq| block.seq == seq))
            .cloned()
            .ok_or_else(|| match seq {
                Some(seq) => format!("not_found: no staging {name} with seq {seq}"),
                None => format!("not_found: no staging {name}"),
            })
    }
}

#[tool_router(server_handler)]
impl Tools {
    #[tool(
        description = "Create a staging from the default branch of every service, or from the refs given in overrides. Returns its handle (name, seq)."
    )]
    fn create_staging(
        &self,
        Parameters(CreateStaging { name, overrides }): Parameters<CreateStaging>,
    ) -> Result<Json<Handle>, String> {
        if !valid_name(&name) {
            return Err(format!(
                "invalid_name: {name:?} is not [a-z][a-z0-9-]*, 2-29 characters"
            ));
        }
        if let Some(svc) = overrides
            .keys()
            .find(|svc| !self.config.services.contains_key(*svc))
        {
            return Err(format!("unknown_service: no service {svc} in the config"));
        }
        let mut stagings = self.stagings.lock().unwrap();
        if stagings.contains_key(&name) {
            return Err(format!("already_exists: staging {name} exists"));
        }
        let composition = overrides
            .into_iter()
            .map(|(svc, requested)| {
                let pinned = Pinned {
                    requested,
                    sha: String::new(),
                };
                (svc, pinned)
            })
            .collect();
        let block = ResultBlock {
            version: RESULT_VERSION.into(),
            name: name.clone(),
            seq: 1,
            status: Status::Converging,
            composition,
            urls: BTreeMap::new(),
            phases: BTreeMap::new(),
            error: None,
        };
        stagings.insert(name.clone(), block);
        Ok(Json(Handle { name, seq: 1 }))
    }

    #[tool(description = "The result block of the staging's latest seq.")]
    fn get_staging(
        &self,
        Parameters(GetStaging { name }): Parameters<GetStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        self.find(&name, None).map(Json)
    }

    #[tool(
        description = "Wait until the staging's seq is terminal (ready or failed) and return its result block; at the timeout, return the current one."
    )]
    fn wait_staging(
        &self,
        Parameters(WaitStaging {
            name,
            seq,
            timeout_seconds,
        }): Parameters<WaitStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        if timeout_seconds > MAX_WAIT_SECONDS {
            return Err(format!(
                "invalid_timeout: {timeout_seconds}s is above {MAX_WAIT_SECONDS}s"
            ));
        }
        self.find(&name, Some(seq)).map(Json)
    }
}
