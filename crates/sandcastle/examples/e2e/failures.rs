//! `local_failures_told`: three stagings at once, each broken at a step of
//! its own; each end tells its step, the real tool's error and a link to the
//! full output.

use anyhow::{Context, ensure};
use serde_json::{Value, json};

use super::{
    both,
    staging::{approved, clear, create, destroy, is},
    stand::Stand,
    step,
};

/// Each broken ref of `demo/hello`: its staging, the step it fails at and
/// what the tool that failed says (the build's and the migration's own lines,
/// `tofu`'s error).
const BROKEN: [(&str, &str, &str, &str); 3] = [
    (
        "e2e-build",
        "broken-build",
        "build",
        "error: greeting.txt: unexpected end of file",
    ),
    (
        "e2e-migrate",
        "broken-migrate",
        "migrate",
        "ERROR: 002_add_language",
    ),
    ("e2e-apply", "broken-apply", "apply", "Error: "),
];

pub async fn local() -> anyhow::Result<()> {
    let stand = Stand::local().await?;
    cleared(&stand).await?;
    let ran = scenario(&stand).await;
    both(ran, cleared(&stand).await)
}

/// Removes all three, whatever the removal of one gives.
async fn cleared(stand: &Stand) -> anyhow::Result<()> {
    let mut end = Ok(());
    for (name, ..) in BROKEN {
        end = both(end, clear(stand, name).await);
    }
    end
}

async fn scenario(stand: &Stand) -> anyhow::Result<()> {
    let mut seqs = Vec::new();
    for (name, git_ref, ..) in BROKEN {
        seqs.push(create(stand, name, &json!({"hello": git_ref})).await?);
    }
    for ((name, _, at, says), seq) in BROKEN.into_iter().zip(seqs) {
        let block = approved(stand, name, seq).await?;
        is(&block, "failed")?;
        told(stand, &block, at, says)
            .await
            .with_context(|| format!("{name}: {:#}", block["error"]))?;
        step(&format!("{name} failed at {at}, saying {says:?}"));
    }
    for (name, ..) in BROKEN {
        destroy(stand, name).await?;
    }
    Ok(())
}

async fn told(stand: &Stand, block: &Value, at: &str, says: &str) -> anyhow::Result<()> {
    let error = &block["error"];
    ensure!(error["step"] == at, "expected the step {at}");
    let excerpt = error["excerpt"].as_str().unwrap_or_default();
    ensure!(
        excerpt.contains(says),
        "expected {says:?} in the excerpt, got {excerpt}"
    );
    let link = error["links"][0].as_str().context("no link")?;
    let full = stand.page(link).await?;
    ensure!(
        full.contains(says),
        "expected {says:?} in the full output at {link}, got {full}"
    );
    Ok(())
}
