//! The MCP tools. Errors a caller can fix come back as a tool result with
//! `isError: true` and the text `<code>: <message>`. Links to full outputs
//! are recorded as paths and answered under the server's base URL. Codes: `invalid_name`,
//! `unknown_service`, `unresolved_ref`, `fork_pr`, `invalid_basis`, `unknown_basis`,
//! `bound_elsewhere`, `staging_limit`, `superseded`, `not_found`,
//! `invalid_request_id`, `request_id_reused`, `invalid_timeout`, `github`,
//! `internal`.

use std::{collections::BTreeMap, sync::Arc};

use axum::http::request::Parts;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::{
        skill_catalog::SkillCatalog,
        tool::Extension,
        wrapper::{Json, Parameters},
    },
    model::{
        GetSkillRequestParams, GetSkillResult, ListResourcesResult, ListSkillsResult,
        PaginatedRequestParams, ReadResourceDirectoryRequestParams, ReadResourceDirectoryResult,
        ReadResourceRequestParams, ReadResourceResponse, ServerConfig,
    },
    schemars,
    service::{MaybeSendFuture, RequestContext},
    tool, tool_handler, tool_router,
};
use sandcastle_core::{
    events::StagingLogs,
    ops::{Ops, Sender},
    staging::{DestroyHandle, Handle, Live, MAX_WAIT_SECONDS, ResultBlock},
};
use serde::{Deserialize, Serialize};

use crate::{Account, links, skills};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateStaging {
    /// Lowercase `[a-z][a-z0-9-]*`, 2–29 characters; optional with a basis,
    /// whose `<repo>-<N>` it then is.
    pub name: Option<String>,
    /// Service → ref (a branch, a commit SHA or `#<PR>`, a pull request of
    /// the service's repository, deployed at its head); an override wins.
    /// With a basis, a service not named here takes the newest open pull
    /// request of its repository linked to the basis (its body names it
    /// after a closing keyword; not a fork's), else its branch named like a
    /// pull request basis's head branch; else its repository's default
    /// branch.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
    /// Optional, `[A-Za-z0-9][A-Za-z0-9._-]{0,127}`. Sent again with the
    /// same command, it answers the first answer; without it the server
    /// makes one.
    pub request_id: Option<String>,
    /// Optional, the issue or pull request `owner/repo#N` the command names,
    /// as a command by comment on it, with a comment of its own there.
    pub basis: Option<String>,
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
    /// Optional, the issue or pull request `owner/repo#N` the command names,
    /// with a comment of its own there.
    pub basis: Option<String>,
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

const fn max_wait() -> u64 {
    MAX_WAIT_SECONDS
}

#[derive(Clone)]
pub struct Tools {
    ops: Arc<Ops>,
    base: Arc<str>,
    skills: Option<Arc<SkillCatalog>>,
}

impl Tools {
    pub fn new(ops: Arc<Ops>, base: &str, skills: Option<Arc<SkillCatalog>>) -> Self {
        Self {
            ops,
            base: base.into(),
            skills,
        }
    }

    /// The sender of a command over MCP: the account the bearer check put
    /// on the request.
    fn sender<'a>(
        parts: &'a Parts,
        request_id: Option<&'a str>,
        basis: Option<&'a str>,
    ) -> Result<Sender<'a>, String> {
        let Account(actor) = parts
            .extensions
            .get::<Account>()
            .ok_or("internal: the request has no account")?;
        Ok(Sender {
            actor,
            surface: "mcp",
            request_id,
            basis,
        })
    }

    fn result(&self, result: ResultBlock) -> Json<ResultBlock> {
        Json(links::result(&self.base, result))
    }
}

#[tool_router]
impl Tools {
    #[tool(
        description = "Create a staging from the default branch of every service, or from the refs given in overrides (an override always wins; with a basis, see below): a branch, a commit SHA or #<PR> (#N, a pull request of the service's repository, open, closed or merged, deployed at its last head commit; a PR whose head is in a fork is refused with fork_pr, a number naming no PR with unresolved_ref). Every ref is resolved to a commit SHA at admission; composition shows it as requested (as given) with its sha. Returns its handle (name, seq). On a name that exists and is not destroyed it is an update, also while it converges: the refs are resolved again, the staging moves to the next seq, its TTL starts again, and the latest command wins (a converging older seq ends superseded after its current step). A new or destroyed name is refused with staging_limit while limits.stagings stagings are live (not destroyed; failed and needs_attention count). Before an apply, containers labelled with the staging that its IaC state does not hold end the seq in needs_attention (cause outside_state), nothing applied. A staging in needs_attention is updated only by an approver: anyone else is refused with approver_required, naming the cause (the lock as recorded, or the containers), and nothing changes; an approver's update checks again. Request ids: request_id is optional, [A-Za-z0-9][A-Za-z0-9._-]{0,127} (else invalid_request_id); without one the server makes one. The handle answers the request id the command was recorded under. A retry with the same request id and the same command (name, overrides) answers the first answer again, the handle or the refusal, whatever happened to the staging since: nothing new is admitted, no new seq, the TTL does not restart. The same request id with another command (another name, overrides, or a destroy) is refused with request_id_reused and changes nothing. Basis: basis is optional, an issue or pull request owner/repo#N (else invalid_basis); with it the command is the one a comment on it gives: name may be left out (then <repo>-<N>), a new or destroyed staging is bound to the basis until it is destroyed, a live staging bound to another basis is refused with bound_elsewhere (naming the bound basis), each service not overridden is composed, in this order, from the newest open pull request of its repository linked to the basis (its body names the basis after a closing keyword such as Closes owner/repo#N, or #N in the basis's own repository; a fork's, closed or merged PR is not linked; shown as requested #N with its head sha), else (a pull request basis) from its branch named like the PR's head branch, else from its default branch; the stack always takes its default branch; a failing open-PRs read is refused with github; a fork's PR is refused with fork_pr, a basis GitHub shows no issue or PR for is refused with unknown_basis; and Sandcastle writes one comment on the basis showing the seq, edited as the seq moves on (awaiting_approval, needs_attention) until it shows its end. An update of a live unbound staging leaves it unbound, its comment still on the basis named. Without a basis no comment is written, and a refusal writes none. The basis is part of the command: the same request id with another basis is refused with request_id_reused."
    )]
    async fn create_staging(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(CreateStaging {
            name,
            overrides,
            request_id,
            basis,
        }): Parameters<CreateStaging>,
    ) -> Result<Json<Handle>, String> {
        let sender = Self::sender(&parts, request_id.as_deref(), basis.as_deref())?;
        self.ops
            .create(&sender, name.as_deref(), &overrides)
            .await
            .map(Json)
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "Destroy a staging: returns its handle with the next seq (status converging); wait_staging on that seq ends at destroyed, failed (naming what remains, such as a labelled container outside its IaC state) or needs_attention (a lock on its IaC state an approver must clear). A converging staging is destroyed too: its seq ends superseded after its current step, and everything it deployed is destroyed. A destroyed one is answered with its current seq and status destroyed, and nothing starts. An unknown name is refused with not_found. A staging in needs_attention is destroyed only by an approver: anyone else is refused with approver_required, naming the cause, and nothing changes. Request ids: request_id is optional, [A-Za-z0-9][A-Za-z0-9._-]{0,127} (else invalid_request_id); without one the server makes one. The handle answers the request id the command was recorded under. A retry with the same request id and the same name answers the first answer again, the handle or the refusal, whatever happened since (also after the name was created again): nothing new is admitted. The same request id with another command (another name or basis, or a create) is refused with request_id_reused and changes nothing. Basis: basis is optional, owner/repo#N (else invalid_basis): a staging bound to another basis is refused with bound_elsewhere, a fork's PR with fork_pr, a basis GitHub shows no issue or PR for with unknown_basis; with it Sandcastle writes one comment on the basis showing the seq until it ends on destroyed. Without a basis no comment is written."
    )]
    async fn destroy_staging(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(DestroyStaging {
            name,
            request_id,
            basis,
        }): Parameters<DestroyStaging>,
    ) -> Result<Json<DestroyHandle>, String> {
        let sender = Self::sender(&parts, request_id.as_deref(), basis.as_deref())?;
        self.ops
            .destroy(&sender, &name)
            .await
            .map(Json)
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "The live stagings (converging, ready, failed, awaiting_approval or needs_attention; never destroyed), each with name, seq, status, approval, attention, expires_at, composition (each service's requested ref and its sha) and basis (the issue or pull request owner/repo#N the staging is bound to, or null)."
    )]
    fn list_stagings(&self) -> Result<Json<Stagings>, String> {
        self.ops
            .list()
            .map(|stagings| Json(Stagings { stagings }))
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "The result block of the staging's latest seq, by name: status converging, ready, failed, destroyed, awaiting_approval (approval names what an approver must approve) or needs_attention (attention names what a human must inspect: for cause lock, the id and holder of the lock on the staging's IaC state; for cause outside_state, resources: each container labelled with the staging that its IaC state does not hold, with its name, full id and import, a command to run on the instance's host with <address> replaced by the stack's resource address of that container, and message saying so; only an approver clears it: by unlock over REST, the CLI or by comment for cause lock, or for either cause by an update or destroy; the same command from anyone else is refused with approver_required)."
    )]
    fn get_staging(
        &self,
        Parameters(GetStaging { name }): Parameters<GetStaging>,
    ) -> Result<Json<ResultBlock>, String> {
        self.ops
            .get(&name)
            .map(|r| self.result(r))
            .map_err(|e| e.to_string())
    }

    #[tool(
        description = "The events log of one run of a staging, for any seq from 1 to the latest (the seq of a create or a destroy): each step's start and end (resolve, trust, build, iac, apply, migrate, probe; destroy, with iac within it) with its duration and links to its tools' full output, the IaC binary's download (iac_downloaded: binary, version, url, the archive's published checksum) or reuse (iac_reused: binary, version, the executable's checksum), the failure with its excerpt and links, and the end of the run, or its supersession naming the newer seq. A run still converging shows the steps so far."
    )]
    fn get_staging_logs(
        &self,
        Parameters(GetStagingLogs { name, seq }): Parameters<GetStagingLogs>,
    ) -> Result<Json<StagingLogs>, String> {
        let logs = self.ops.logs(&name, seq).map_err(|e| e.to_string())?;
        Ok(Json(links::logs(&self.base, logs)))
    }

    #[tool(
        description = "Wait until the staging's seq is terminal (ready, failed, destroyed; awaiting_approval: its stack content waits for a human approver, answered at once, and after the approval the same seq goes on and a new wait follows it; or needs_attention: Sandcastle cannot settle it by itself and attention says what a human must inspect, for cause lock the lock id and holder on its IaC state, for cause outside_state the containers outside its IaC state each with its name, id and import command (<address> to replace with the stack's resource address of that container), answered at once; an approver clears a lock by unlock over REST, the CLI or by comment, after which the same seq goes on, or either cause by a new update or destroy) and return its result block; at the timeout, return the current one. A seq superseded by a newer command is answered at once as a normal result, not an error: a result block with that seq, status superseded and superseded_by, the seq that superseded it (the next admitted seq); its other fields are empty. get_staging and list_stagings never answer superseded."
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

// `get_info` and the skills methods are ours too: see `skills.rs`.
// `list_tools` is ours, not `tool_handler`'s: its expansion is an `async fn`
// that never awaits, which the workspace lints refuse; a ready future is not.
#[tool_handler]
impl ServerHandler for Tools {
    fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl Future<Output = Result<rmcp::model::ListToolsResult, rmcp::ErrorData>>
    + rmcp::service::MaybeSendFuture
    + '_ {
        let supports_cache_hints = context
            .protocol_version()
            .is_some_and(|version| version >= rmcp::model::ProtocolVersion::V_2026_07_28);
        std::future::ready(Ok(rmcp::model::ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE),
            tools: Self::tool_router().list_all(),
            meta: None,
            next_cursor: None,
            ttl_ms: supports_cache_hints.then_some(0),
            cache_scope: supports_cache_hints.then_some(rmcp::model::CacheScope::Public),
        }))
    }

    fn get_info(&self) -> ServerConfig {
        skills::info()
    }

    fn list_skills(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListSkillsResult, ErrorData>> + MaybeSendFuture + '_ {
        std::future::ready(Ok(skills::list(self.skills.as_deref())))
    }

    fn get_skill(
        &self,
        request: GetSkillRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<GetSkillResult, ErrorData>> + MaybeSendFuture + '_ {
        std::future::ready(skills::get(self.skills.as_deref(), &request.uri))
    }

    fn read_resource_directory(
        &self,
        request: ReadResourceDirectoryRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ReadResourceDirectoryResult, ErrorData>> + MaybeSendFuture + '_
    {
        std::future::ready(skills::directory(self.skills.as_deref(), &request.uri))
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListResourcesResult, ErrorData>> + MaybeSendFuture + '_ {
        std::future::ready(Ok(ListResourcesResult::with_all_items(skills::resources(
            self.skills.as_deref(),
        ))))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ReadResourceResponse, ErrorData>> + MaybeSendFuture + '_ {
        std::future::ready(skills::read(self.skills.as_deref(), &request.uri))
    }
}
