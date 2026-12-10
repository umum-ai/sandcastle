//! `local_stack_change_approved`: a changed stack runs nothing until an
//! approver approves it, and the agent's door offers no way to.

use std::time::Duration;

use anyhow::{Context, ensure};
use reqwest::Method;
use serde_json::json;

use super::{
    both,
    shell::{command, output},
    staging::{clear, create, destroy, events, is, settled},
    stand::Stand,
    step,
};

const NAME: &str = "e2e-change";
const REPO: &str = "demo/infra";
const REF: &str = "module-change";
/// The file the ref changes.
const FILE: &str = "modules/notice/main.tf";

pub async fn local() -> anyhow::Result<()> {
    let stand = Stand::local().await?;
    clear(&stand, NAME).await?;
    let path = format!("/repos/{REPO}/contents/{FILE}?ref={REF}");
    let text = stand.github(Method::GET, &path, None).await?.text;
    let path = format!("/repos/{REPO}");
    let repo = stand.github(Method::GET, &path, None).await?.json();
    let before = repo["default_branch"].as_str().context("no branch")?;

    let ran = scenario(&stand, &text).await;
    let cleaned = clear(&stand, NAME).await;
    let cleaned = both(cleaned, serve(&stand, before).await);
    both(ran, both(cleaned, push(&stand, &text).await))
}

async fn scenario(stand: &Stand, text: &str) -> anyhow::Result<()> {
    // an approval holds as long as the stand: a comment of this run's makes
    // the ref's code one nobody has approved, also on a second run
    let run = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    push(stand, &format!("{text}\n# e2e run {run}\n")).await?;
    serve(stand, REF).await?;

    let seq = create(stand, NAME, &json!({})).await?;
    let block = settled(stand, NAME, seq).await?;
    is(&block, "awaiting_approval")?;
    let changed = block["approval"]["components"].to_string();
    ensure!(
        changed.contains(REPO),
        "expected {REPO} among what waits, got {changed}"
    );
    let events = events(stand, NAME, seq).await?;
    let ran = |e: &&serde_json::Value| {
        ["build", "apply", "migrate", "probe"]
            .iter()
            .any(|s| e["step"] == *s)
    };
    ensure!(
        events.iter().find(ran).is_none() && block["builds"] == json!({}),
        "expected nothing run before the approval, got {events:?}"
    );
    step("it waits for approval, and nothing was built or applied");

    let listed = stand.mcp("tools/list", json!({})).await?;
    let tools: Vec<&str> = (listed["tools"].as_array().into_iter().flatten())
        .filter_map(|t| t["name"].as_str())
        .collect();
    ensure!(
        tools.contains(&"create_staging") && !tools.iter().any(|t| t.contains("approv")),
        "expected MCP to offer no approval, got {tools:?}"
    );
    step(&format!("MCP offers {tools:?}: no approval"));

    let id = block["approval"]["id"].as_str().context("no approval id")?;
    let said = format!("sandcastle approve {id}");
    let mut comment = command(&stand.var("COMMENT")?, &["demo-approver", "2", &said]);
    output(Duration::from_mins(1), &mut comment).await?;
    step(&format!("the approver commented {said:?}"));
    // the wait answers at once while the comment is on its way
    let block = super::shell::until(
        "the approval by comment to take effect",
        Duration::from_mins(2),
        Duration::from_secs(1),
        || async {
            let block = settled(stand, NAME, seq).await?;
            let waits = block["status"] == "awaiting_approval";
            Ok(if waits {
                Err(format!("{block:#}"))
            } else {
                Ok(block)
            })
        },
    )
    .await?;
    is(&block, "ready")?;
    step("the same seq went on to ready");
    destroy(stand, NAME).await
}

/// Makes `branch` the default one of the stack's repository, by the script
/// the start prints.
async fn serve(stand: &Stand, branch: &str) -> anyhow::Result<()> {
    let mut script = command(&stand.var("STACK_CHANGE")?, &[REPO, branch]);
    output(Duration::from_mins(1), &mut script).await?;
    step(&format!("the default branch of {REPO} is {branch}"));
    Ok(())
}

/// Pushes `text` as the ref's changed file.
async fn push(stand: &Stand, text: &str) -> anyhow::Result<()> {
    let path = format!("/_stand/repos/{REPO}/branches/{REF}/push");
    let body = json!({"files": {FILE: text}}).to_string();
    stand
        .github(Method::POST, &path, Some(("application/json", body)))
        .await?;
    Ok(())
}
