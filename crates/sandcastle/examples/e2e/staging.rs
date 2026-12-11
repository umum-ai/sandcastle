//! A test's own staging: from its create over any door to its end, and its
//! removal, whatever the test gave.

use std::time::Duration;

use anyhow::ensure;
use reqwest::Method;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{
    stand::{Stand, Who},
    step,
};

/// The longest a staging may take to the next end of its run: an image built
/// from nothing, an apply, a migration and the probes.
const fn limit(stand: &Stand) -> Duration {
    Duration::from_mins(if stand.gcp { 20 } else { 6 })
}

/// Creates (or updates) the staging over MCP: its seq.
pub async fn create(stand: &Stand, name: &str, overrides: &Value) -> anyhow::Result<u64> {
    let arguments = json!({"name": name, "overrides": overrides});
    let handle = stand.tool("create_staging", arguments).await?;
    step(&format!("created {name} {overrides} over MCP: {handle}"));
    seq(&handle)
}

/// Destroys the staging over MCP and waits until it is `destroyed`.
pub async fn destroy(stand: &Stand, name: &str) -> anyhow::Result<()> {
    let handle = stand.tool("destroy_staging", json!({"name": name})).await?;
    let block = settled(stand, name, seq(&handle)?).await?;
    step(&format!("destroyed {name}: {}", block["status"]));
    is(&block, "destroyed")
}

fn seq(handle: &Value) -> anyhow::Result<u64> {
    let seq = handle["seq"].as_u64();
    seq.ok_or_else(|| anyhow::anyhow!("a handle with no seq: {handle}"))
}

/// The result block of `seq` over MCP once it converges no more.
pub async fn settled(stand: &Stand, name: &str, seq: u64) -> anyhow::Result<Value> {
    let deadline = Instant::now() + limit(stand);
    loop {
        let arguments = json!({"name": name, "seq": seq, "timeout_seconds": 60});
        let block = stand.tool("wait_staging", arguments).await?;
        if block["status"] != "converging" {
            return Ok(block);
        }
        ensure!(
            Instant::now() < deadline,
            "{name} seq {seq} still converges after {}s: {block}",
            limit(stand).as_secs()
        );
    }
}

/// The result block of `seq` past its approval: where its infrastructure
/// code was never approved on this stand, the approver approves it.
pub async fn approved(stand: &Stand, name: &str, seq: u64) -> anyhow::Result<Value> {
    let block = settled(stand, name, seq).await?;
    let Some(id) = block["approval"]["id"].as_str() else {
        return Ok(block);
    };
    approve(stand, id).await?;
    settled(stand, name, seq).await
}

/// The approver approves the pending `id`.
pub async fn approve(stand: &Stand, id: &str) -> anyhow::Result<()> {
    let path = format!("/approvals/{id}");
    stand.ok(Who::Approver, Method::POST, &path, None).await?;
    step(&format!("the approver approved {id}"));
    Ok(())
}

/// Fails unless the block's status is `status`.
pub fn is(block: &Value, status: &str) -> anyhow::Result<()> {
    ensure!(
        block["status"] == status,
        "expected the status {status}, got {}",
        ended(block)
    );
    Ok(())
}

/// How a block's seq ended: its status and error first, which the one line of
/// cause at the end of a run has room for, then all of it.
pub fn ended(block: &Value) -> String {
    let error = &block["error"];
    format!(
        "{}, its error at the step {}: {}; the block: {block:#}",
        block["status"], error["step"], error["message"]
    )
}

/// The events of a seq over MCP.
pub async fn events(stand: &Stand, name: &str, seq: u64) -> anyhow::Result<Vec<Value>> {
    let arguments = json!({"name": name, "seq": seq});
    let logs = stand.tool("get_staging_logs", arguments).await?;
    Ok(logs["events"].as_array().cloned().unwrap_or_default())
}

/// Removes the staging if it lives, as the approver, who may remove one in
/// `needs_attention` too: before a test, what a killed run left; after it,
/// what a failed one did.
pub async fn clear(stand: &Stand, name: &str) -> anyhow::Result<()> {
    let path = format!("/stagings/{name}");
    let read = stand.rest(Who::Approver, Method::GET, &path, None).await?;
    if read.status == 404 || read.json()["status"] == "destroyed" {
        return Ok(());
    }
    step(&format!("removing {name}, left {}", read.json()["status"]));
    let handle = stand.ok(Who::Approver, Method::DELETE, &path, None).await?;
    is(&settled(stand, name, seq(&handle)?).await?, "destroyed")
}
