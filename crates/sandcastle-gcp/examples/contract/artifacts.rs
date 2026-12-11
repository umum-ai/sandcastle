//! Check whether a tagged version's delete fails immediately with HTTP 400
//! and whether untagged deletes finish in the first response. Both hypotheses
//! have recorded false verdicts. The adapter polls the accepted operation
//! and handles its final result (see `engineering/contracts.md#the-contract-tests`).

use std::{path::Path, process::Stdio};

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::json;
use tokio::{io::AsyncWriteExt, process::Command};

use super::{Checked, Verdict, cleanup::Scope};

/// How many images are pushed and deleted: the delete's operation is
/// looked at once per image.
const IMAGES: usize = 3;

/// A tar of one file, `contract`, holding `text`: a layer of its own.
fn layer(path: &Path, text: &str) -> anyhow::Result<()> {
    let mut tar = tar::Builder::new(std::fs::File::create(path)?);
    let mut header = tar::Header::new_gnu();
    header.set_size(text.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, "contract", text.as_bytes())?;
    tar.finish()?;
    Ok(())
}

/// Runs `crane` with its credentials in `config`, `input` on its standard
/// input: its standard output.
async fn crane(config: &Path, args: &[&str], input: &str) -> anyhow::Result<String> {
    let mut child = Command::new("crane")
        .args(args)
        .env("DOCKER_CONFIG", config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running crane (on PATH: run the suite through `mise run contract`)")?;
    let mut stdin = child.stdin.take().context("crane's standard input")?;
    stdin.write_all(input.as_bytes()).await?;
    drop(stdin);
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        bail!(
            "crane {args:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Makes the suite's repository, pushes [`IMAGES`] images of one layer each
/// with `crane`, deletes the first while tagged, then untags and deletes
/// each.
pub async fn check(scope: &Scope<'_>, run: &str) -> anyhow::Result<Checked> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let parent = format!("projects/{project}/locations/{region}");
    let id = format!("{prefix}-images");
    let body = json!({"format": "DOCKER", "labels": {"sandcastle-contract": "true"}});
    let url = format!(
        "{}/v1/{parent}/repositories?repositoryId={id}",
        bases.artifacts
    );
    let made = api.ok(Method::POST, &url, Some(&body)).await?;
    api.done(&bases.artifacts, "v1", made).await?;
    let host = format!("{region}-docker.pkg.dev");
    let image = format!("{host}/{project}/{id}/build");
    let package = format!("{parent}/repositories/{id}/packages/build");

    let config = tempfile::tempdir()?;
    let token = api.credentials.token().await?;
    let login = [
        "auth",
        "login",
        &host,
        "-u",
        "oauth2accesstoken",
        "--password-stdin",
    ];
    crane(config.path(), &login, &token).await?;
    let mut digests = Vec::new();
    for n in 0..IMAGES {
        let tar = config.path().join(format!("layer-{n}.tar"));
        layer(&tar, &format!("{run} {n}\n"))?;
        let tag = format!("{image}:{prefix}-{n}");
        let tar = tar.display().to_string();
        crane(config.path(), &["append", "-f", &tar, "-t", &tag], "").await?;
        digests.push(crane(config.path(), &["digest", &tag], "").await?);
    }

    let version = |digest: &str| format!("{}/v1/{package}/versions/{digest}", bases.artifacts);
    let (status, answer) = api
        .send(Method::DELETE, &version(&digests[0]), None)
        .await?;
    // an operation accepted: how it ends, and whether the version stayed
    let ended = match answer["name"].as_str() {
        Some(_) if status.is_success() => {
            let operation = api.done(&bases.artifacts, "v1", answer.clone()).await;
            let (kept, _) = api.send(Method::GET, &version(&digests[0]), None).await?;
            format!("; its operation ended {operation:?}; the version then: {kept}")
        }
        _ => String::new(),
    };
    let tagged = Verdict {
        holds: status.as_u16() == 400 && answer["error"]["status"] == "FAILED_PRECONDITION",
        seen: format!("DELETE of the tagged version: {status} {answer}{ended}"),
    };

    let mut at_once = Vec::new();
    for (n, digest) in digests.iter().enumerate() {
        let tag = format!("{}/v1/{package}/tags/{prefix}-{n}", bases.artifacts);
        api.ok(Method::DELETE, &tag, None).await?;
        let operation = api.ok(Method::DELETE, &version(digest), None).await?;
        at_once.push(operation["done"] == true);
        api.done(&bases.artifacts, "v1", operation).await?;
    }
    let operation = Verdict {
        holds: at_once.iter().all(|d| *d),
        seen: format!("{IMAGES} version deletes, done in their first answer: {at_once:?}"),
    };
    Ok(vec![
        ("tagged-version-delete", Ok(tagged)),
        ("version-delete-operation", Ok(operation)),
    ])
}
