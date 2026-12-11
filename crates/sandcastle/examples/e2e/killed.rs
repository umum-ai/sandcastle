//! `gcp_killed_apply_recovers`: an execution cancelled while its apply holds
//! the state's lock is recovered by the passes alone, up to `ready`.

use std::time::Duration;

use anyhow::{Context, bail, ensure};
use reqwest::Method;
use serde_json::{Value, json};

use super::{
    both,
    shell::{command, root, until},
    staging::{approve, clear, create, destroy, ended, events, is, settled},
    stand::Stand,
    step,
};

const NAME: &str = "e2e-killed";
const REPO: &str = "demo/infra-gcp";
/// The ref whose stack holds an apply open for 90 seconds.
const REF: &str = "slow";

pub async fn gcp() -> anyhow::Result<()> {
    let stand = Stand::gcp().await?;
    clear(&stand, NAME).await?;
    let path = format!("/repos/{REPO}");
    let repo = stand.github(Method::GET, &path, None).await?.json();
    let before = repo["default_branch"].as_str().context("no branch")?;
    let ran = scenario(&stand).await;
    let cleaned = clear(&stand, NAME).await;
    both(ran, both(cleaned, serve(&stand, before).await))
}

async fn scenario(stand: &Stand) -> anyhow::Result<()> {
    serve(stand, REF).await?;
    let seq = create(stand, NAME, &json!({})).await?;

    // it waits for the lock's record and the apply's start, then cancels the
    // execution the record names
    let script = root().join("scripts/gcp-cancel.sh");
    let script = script.to_str().context("a path that is no text")?;
    let seq_text = seq.to_string();
    let applying = r#"event:.event == "started" and .step == "apply""#;
    let mut cancel = command(script, &["cancel", NAME, &seq_text, "lock", applying]);
    cancel.env("SANDCASTLE_GCP_TOKEN", stand.agent());
    let cancel = cancel.spawn().context("gcp-cancel.sh")?;
    let said = tokio::select! {
        said = cancel.wait_with_output() => said?,
        // the script, dropped, is killed
        early = ended_first(stand, seq) => return early,
    };
    let stdout = String::from_utf8_lossy(&said.stdout);
    let execution = (stdout.lines())
        .find_map(|l| l.strip_prefix("cancelled "))
        .with_context(|| format!("gcp-cancel.sh: {}", String::from_utf8_lossy(&said.stderr)))?;
    step(&format!(
        "cancelled {execution} while its apply held the lock"
    ));

    let released = until(
        "a pass to start another execution, which releases the lock",
        Duration::from_mins(15),
        Duration::from_secs(5),
        || async {
            stand.pass().await?;
            let events = events(stand, NAME, seq).await?;
            let released = events.iter().find(|e| e["event"] == "lock_released");
            Ok(released.cloned().ok_or_else(|| last(&events)))
        },
    )
    .await?;
    ensure!(
        released["holder"] == execution,
        "expected the lock of {execution} released, got {released}"
    );
    step(&format!(
        "the next execution released that lock by itself: {released}"
    ));

    let block = settled(stand, NAME, seq).await?;
    is(&block, "ready")?;
    let events = events(stand, NAME, seq).await?;
    let starts = (events.iter())
        .filter(|e| e["event"] == "execution_started")
        .count();
    ensure!(
        starts >= 2 && !events.iter().any(|e| e["event"] == "needs_attention"),
        "expected a second start and no person's action, got {events:?}"
    );
    step("ready, with no person's action after the cancel");
    destroy(stand, NAME).await
}

/// Follows the seq while nothing of it is cancelled: the approver approves
/// what it waits for, as it does on a fresh stand, and it goes on. Any other
/// end of it comes too early and is the error, at once.
async fn ended_first(stand: &Stand, seq: u64) -> anyhow::Result<()> {
    loop {
        let block = settled(stand, NAME, seq).await?;
        match (block["status"].as_str(), block["approval"]["id"].as_str()) {
            (Some("awaiting_approval"), Some(id)) => approve(stand, id).await?,
            _ => bail!(
                "expected an execution cancelled while its apply holds the lock; {NAME} seq {seq} \
                 came before that to {}",
                ended(&block)
            ),
        }
    }
}

/// The last event of a run, for what was seen instead of one expected.
fn last(events: &[Value]) -> String {
    format!("the last event {}", events.last().unwrap_or(&Value::Null))
}

/// Makes `branch` the default one of the stack's repository.
async fn serve(stand: &Stand, branch: &str) -> anyhow::Result<()> {
    let path = format!("/_stand/repos/{REPO}/default-branch");
    let form = (
        "application/x-www-form-urlencoded",
        format!("branch={branch}"),
    );
    stand.github(Method::POST, &path, Some(form)).await?;
    step(&format!("the default branch of {REPO} is {branch}"));
    Ok(())
}
