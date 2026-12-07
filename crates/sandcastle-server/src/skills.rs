//! The skills extension of the MCP server (`io.modelcontextprotocol/skills`,
//! PRD §6.3): the skills of the repository's `skills/` served through `rmcp`'s
//! [`SkillCatalog`], and the server's instructions, which condense the same
//! guidance for clients that do not read skills yet.

use std::{env, path::PathBuf, sync::Arc};

use rmcp::{
    ErrorData,
    handler::server::skill_catalog::SkillCatalog,
    model::{
        GetSkillResult, Implementation, ListSkillsResult, ReadResourceDirectoryResult,
        ReadResourceResponse, Resource, ServerCapabilities, ServerConfig,
    },
};

/// The environment variable naming the directory of the skills.
pub const SKILLS_DIR_VAR: &str = "SANDCASTLE_SKILLS_DIR";

/// What the server tells a client in `initialize` and `server/discover`.
pub const INSTRUCTIONS: &str = "\
Sandcastle builds throwaway staging environments from chosen refs of several repositories. \
This server also serves two skills (extension io.modelcontextprotocol/skills; skills/list, \
skills/get, resources skill://<skill>/SKILL.md): use-sandcastle and adopt-sandcastle. \
Read them when you can; what follows is their short form.

use-sandcastle. Request a staging with create_staging: a name (optional with a basis), \
overrides service=ref where a ref is a branch, a commit SHA or #N (a pull request of that \
service's repository), and optionally a basis owner/repo#N (an issue or PR; Sandcastle then \
comments on it). It answers a handle (name, seq). Keep the seq and call wait_staging with it \
(at most 900 seconds; call again at the timeout). The answer is a sandcastle-result/v1 block: \
status, composition (each service's requested ref and its sha), urls, and on failure error \
with the step (trust, build, migrate, apply, probe), an excerpt of the failing tool and links \
to its full output; get_staging_logs gives the events of a run. Statuses: ready (use the \
urls); failed (read error.step and the excerpt, fix the code or the ref, create again with \
the same name, which updates it); awaiting_approval (a human approver must approve the stack \
or module code; MCP cannot approve and you never approve yourself: tell the human what \
approval names, then wait_staging on the same seq again); needs_attention (a lock or \
containers outside the IaC state: a human approver must inspect, you cannot clear it); \
superseded (a newer command took the name; wait on the newer seq). A refusal comes as a tool \
error `<code>: <message>`: fork_pr (a fork's PR is never deployed), unresolved_ref, \
bound_elsewhere (the name is bound to another basis), no_config (no config is approved yet: \
ask a human), staging_limit (destroy one you own), not_found, approver_required. \
destroy_staging when you are done, then wait_staging on the seq it returns; a staging also \
expires by its TTL, and a new create or update starts the TTL again.

adopt-sandcastle. Connecting a project. You do: write the stack and its output contract, add \
asset stages to the Dockerfiles, label resources, write the config, run `sandcastle validate`, \
open the pull requests. Only a human can: the cloud account and billing, applying the \
bootstrap, creating and installing the GitHub App, choosing approvers, approving the first \
config and the first IaC. Ask the human for exactly those, in that order, and never approve \
anything yourself.";

/// The skills the router serves: loaded once, from the directory named by
/// `SANDCASTLE_SKILLS_DIR` or else the repository's `skills/` at its
/// compile-time path.
///
/// A directory that cannot be read does not stop the server: it then lists
/// no skills.
pub fn load() -> Option<Arc<SkillCatalog>> {
    let dir = env::var_os(SKILLS_DIR_VAR).map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../skills")),
        PathBuf::from,
    );
    SkillCatalog::from_dir(dir).ok().map(Arc::new)
}

/// The capabilities and instructions of the server: tools, and resources
/// with the skills extension.
pub fn info() -> ServerConfig {
    ServerConfig::new(
        ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .enable_skills_with_directory_read()
            .build(),
    )
    .with_server_info(Implementation::from_build_env())
    .with_instructions(INSTRUCTIONS)
}

pub fn list(skills: Option<&SkillCatalog>) -> ListSkillsResult {
    skills.map_or_else(
        || ListSkillsResult::with_all_items(Vec::new()),
        SkillCatalog::list_skills,
    )
}

pub fn get(skills: Option<&SkillCatalog>, uri: &str) -> Result<GetSkillResult, ErrorData> {
    skills.map_or_else(
        || {
            Err(ErrorData::invalid_params(
                format!("unknown skill {uri}"),
                None,
            ))
        },
        |catalog| catalog.get_skill(uri),
    )
}

pub fn directory(
    skills: Option<&SkillCatalog>,
    uri: &str,
) -> Result<ReadResourceDirectoryResult, ErrorData> {
    skills.map_or_else(
        || {
            Err(ErrorData::invalid_params(
                format!("not a directory: {uri}"),
                None,
            ))
        },
        |catalog| catalog.read_resource_directory(uri),
    )
}

pub fn resources(skills: Option<&SkillCatalog>) -> Vec<Resource> {
    skills.map_or_else(Vec::new, SkillCatalog::resources)
}

pub fn read(skills: Option<&SkillCatalog>, uri: &str) -> Result<ReadResourceResponse, ErrorData> {
    skills
        .and_then(|catalog| catalog.read_resource(uri))
        .map(Into::into)
        .ok_or_else(|| ErrorData::resource_not_found(uri.to_owned(), None))
}
