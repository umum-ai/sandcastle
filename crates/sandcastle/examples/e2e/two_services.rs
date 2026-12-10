//! `local_mcp_two_services`, `gcp_mcp_two_services`: an agent creates a
//! staging of two services over MCP, waits, opens both and destroys it;
//! nothing of it is left but its history.

use std::time::Duration;

use anyhow::{Context, ensure};
use serde_json::{Value, json};

use super::{
    both,
    shell::{command, output, run, until},
    staging::{self, approved, clear, create, is},
    stand::Stand,
    step,
};

const NAME: &str = "e2e-two";

pub async fn local() -> anyhow::Result<()> {
    let stand = Stand::local().await?;
    clear(&stand, NAME).await?;
    let ran = on_docker(&stand).await;
    both(ran, clear(&stand, NAME).await)
}

pub async fn gcp() -> anyhow::Result<()> {
    let stand = Stand::gcp().await?;
    clear(&stand, NAME).await?;
    let ran = on_google(&stand).await;
    both(ran, clear(&stand, NAME).await)
}

async fn on_docker(stand: &Stand) -> anyhow::Result<()> {
    let (seq, block) = up(stand, &json!({"hello": "feature", "web": "feature"})).await?;
    shows(stand, &block, "hello", &["hello from feature"]).await?;
    shows(stand, &block, "web", &["web from feature"]).await?;

    staging::destroy(stand, NAME).await?;
    let data = stand.var("DATA_DIR")?;
    let mine = format!("label=sandcastle={NAME}");
    let instance = format!("label=sandcastle-instance={}", stand.var("EPIC_ID")?);
    for kind in [&["ps", "-a"][..], &["network", "ls"], &["volume", "ls"]] {
        let mut docker = command(&format!("{data}/bin/tools"), &["docker"]);
        docker.args(kind).args(["-q", "--filter", &mine]);
        docker.args(["--filter", &instance]);
        let left = output(Duration::from_mins(1), &mut docker).await?;
        ensure!(
            left.trim().is_empty(),
            "docker {}: expected nothing labelled with {NAME}, got {left}",
            kind.join(" ")
        );
    }
    let state = format!("{data}/data/state/{NAME}.tfstate");
    match std::fs::read_to_string(&state) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).context(state),
        Ok(text) => {
            let held: Value = serde_json::from_str(&text).context(state)?;
            let resources = held["resources"].as_array().map_or(0, Vec::len);
            ensure!(resources == 0, "expected an empty state, got {text}");
        }
    }
    step("no container, network or volume is left, and its state holds nothing");
    history(stand, seq).await
}

async fn on_google(stand: &Stand) -> anyhow::Result<()> {
    let (seq, block) = up(stand, &json!({"hello": "feature", "site": "second"})).await?;
    let assets = format!("Assets of {NAME}");
    shows(stand, &block, "hello", &["hello from feature"]).await?;
    shows(stand, &block, "site", &["site from second", &assets]).await?;

    let built = |service: &str| {
        let build = &block["builds"][service];
        build["built"] == true
            && (build["link"].as_str()).is_some_and(|l| l.contains("cloud-build/builds"))
    };
    ensure!(
        built("hello") && built("site") && block["builds"]["site"]["reference"].is_string(),
        "expected an image and an asset bundle built by Cloud Build, got {:#}",
        block["builds"]
    );
    let job = format!("{}-{NAME}-hello-migrate", stand.var("PREFIX")?);
    let mut executions = gcloud(stand, &["run", "jobs", "executions", "list"], "--region")?;
    executions.args(["--job", &job, "--format=value(status.succeededCount)"]);
    let succeeded = output(Duration::from_mins(2), &mut executions).await?;
    ensure!(
        succeeded.trim() == "1",
        "expected one succeeded execution of the migration {job}, got {succeeded:?}"
    );
    step("Cloud Build built both, and the migration ran once as a Cloud Run job");

    staging::destroy(stand, NAME).await?;
    let digests: Vec<String> = ["hello", "site"]
        .into_iter()
        .filter_map(|s| block["builds"][s]["digest"].as_str().map(String::from))
        .collect();
    let mut passes = 0;
    until(
        "nothing of the staging left after its destroy and the passes",
        Duration::from_mins(20),
        Duration::from_secs(5),
        || {
            passes += 1;
            let digests = &digests;
            async move {
                // the first look is at what the destroy alone left
                if passes > 1 {
                    stand.pass().await?;
                }
                let left = left(stand, digests).await?;
                Ok(if left.is_empty() { Ok(()) } else { Err(left) })
            }
        },
    )
    .await?;
    step("no service, job, image, asset bundle or state is left");
    history(stand, seq).await
}

/// Creates the staging and has it `ready`: its seq and its result block.
async fn up(stand: &Stand, overrides: &Value) -> anyhow::Result<(u64, Value)> {
    let seq = create(stand, NAME, overrides).await?;
    let block = approved(stand, NAME, seq).await?;
    is(&block, "ready")?;
    step(&format!("{NAME} seq {seq} is ready: {}", block["urls"]));
    Ok((seq, block))
}

/// The service's URL answers with each of `texts`.
async fn shows(stand: &Stand, block: &Value, service: &str, texts: &[&str]) -> anyhow::Result<()> {
    let url = block["urls"][service].as_str().context("no such url")?;
    let page = stand.page(url).await?;
    for text in texts {
        ensure!(
            page.contains(text),
            "{service} at {url}: expected {text:?}, got {page}"
        );
    }
    step(&format!("{service} at {url} answers {texts:?}"));
    Ok(())
}

/// The destroyed staging's history still reads over MCP.
async fn history(stand: &Stand, seq: u64) -> anyhow::Result<()> {
    let block = stand.tool("get_staging", json!({"name": NAME})).await?;
    is(&block, "destroyed")?;
    let events = staging::events(stand, NAME, seq).await?;
    ensure!(
        events.iter().any(|e| e["step"] == "apply"),
        "expected the apply of seq {seq} in its history, got {events:?}"
    );
    step(&format!(
        "the history of seq {seq} holds {} events",
        events.len()
    ));
    Ok(())
}

/// `gcloud` with `args` on the stand's project, its region under `region`
/// (`--region` or `--location`, as the command names it).
fn gcloud(stand: &Stand, args: &[&str], region: &str) -> anyhow::Result<tokio::process::Command> {
    let mut gcloud = command("gcloud", args);
    gcloud
        .arg(format!("--project={}", stand.var("PROJECT")?))
        .arg(format!("{region}={}", stand.var("REGION")?));
    Ok(gcloud)
}

/// What Google still holds of the staging, a line each.
async fn left(stand: &Stand, digests: &[String]) -> anyhow::Result<String> {
    let limit = Duration::from_mins(2);
    let mut left = String::new();
    let label = format!("--filter=metadata.labels.sandcastle={NAME}");
    for kind in ["services", "jobs"] {
        let mut list = gcloud(stand, &["run", kind, "list"], "--region")?;
        list.args([label.as_str(), "--format=value(metadata.name)"]);
        left += &output(limit, &mut list).await?;
    }
    let images = stand.var("IMAGES_REPOSITORY")?;
    let mut list = command(
        "gcloud",
        &["artifacts", "docker", "images", "list", &images],
    );
    list.arg("--format=value(package,version)");
    let images = output(limit, &mut list).await?;
    let of_staging = |line: &&str| digests.iter().any(|d| line.contains(d.as_str()));
    for line in images.lines().filter(of_staging) {
        left += line;
        left.push('\n');
    }
    let state = format!("gs://{}/{NAME}/**", stand.var("STATE_BUCKET")?);
    let listed = run(limit, &mut command("gcloud", &["storage", "ls", &state])).await?;
    if listed.ok {
        left += &listed.stdout;
    } else if !listed.told.contains("matched no objects") {
        anyhow::bail!("{}", listed.told);
    }
    Ok(left)
}
