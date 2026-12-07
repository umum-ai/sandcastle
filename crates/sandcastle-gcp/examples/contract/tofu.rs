//! `tofu`'s two points on the `gcs` backend, in the shape `sandcastle-iac`'s
//! `gcs.rs` writes and runs: `init -lock=false` (the backend still creates
//! a missing state), and the backend of an override file standing where the
//! stack declares none (the state is the bucket's object, no local file).

use std::path::Path;

use anyhow::Context;
use reqwest::Method;
use serde_json::json;
use tokio::process::Command;

use super::{Verdict, cleanup::Scope};

/// The backend file the adapter writes into the root module.
const BACKEND_FILE: &str = "sandcastle_backend_override.tf.json";

/// Runs `tofu` in `dir` with `args`: whether it succeeded, and its output.
async fn tofu(dir: &Path, token: &str, args: &[&str]) -> anyhow::Result<(bool, String)> {
    let chdir = format!("-chdir={}", dir.display());
    let out = Command::new("tofu")
        .arg(&chdir)
        .args(args)
        .env("TF_IN_AUTOMATION", "1")
        .env("GOOGLE_OAUTH_ACCESS_TOKEN", token)
        .output()
        .await
        .context("running tofu (on PATH: run the suite through `mise run contract`)")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), text))
}

/// Makes the suite's bucket; `init` and `apply` a stack that declares no
/// backend, with the adapter's override file and flags.
pub async fn check(scope: &Scope<'_>) -> anyhow::Result<Vec<(&'static str, Verdict)>> {
    let Scope {
        api,
        bases,
        project,
        region,
        prefix,
    } = scope;
    let bucket = format!("{prefix}-{project}");
    let body = json!({
        "name": bucket,
        "location": region,
        "labels": {"sandcastle-contract": "true"},
        "iamConfiguration": {"uniformBucketLevelAccess": {"enabled": true}},
        "softDeletePolicy": {"retentionDurationSeconds": "0"},
    });
    let url = format!("{}/storage/v1/b?project={project}", bases.storage);
    api.ok(Method::POST, &url, Some(&body)).await?;

    let dir = tempfile::tempdir()?;
    let stack = "resource \"terraform_data\" \"contract\" {\n  input = \"contract\"\n}\n";
    std::fs::write(dir.path().join("main.tf"), stack)?;
    let backend =
        json!({"terraform": {"backend": {"gcs": {"bucket": bucket, "prefix": "contract"}}}});
    std::fs::write(dir.path().join(BACKEND_FILE), backend.to_string())?;
    let token = api.credentials.token().await?;
    let init = ["init", "-input=false", "-no-color", "-lock=false"];
    let (inited, init_out) = tofu(dir.path(), &token, &init).await?;
    let apply = [
        "apply",
        "-auto-approve",
        "-input=false",
        "-no-color",
        "-lock=false",
    ];
    let (applied, apply_out) = if inited {
        tofu(dir.path(), &token, &apply).await?
    } else {
        (false, String::new())
    };
    let object = format!(
        "{}/storage/v1/b/{bucket}/o/contract%2Fdefault.tfstate",
        bases.storage
    );
    let (status, _) = api.send(Method::GET, &object, None).await?;
    let local = dir.path().join("terraform.tfstate").exists();
    let first = Verdict {
        holds: inited,
        seen: format!(
            "init -lock=false {}:\n{}",
            if inited { "succeeded" } else { "failed" },
            init_out.trim()
        ),
    };
    let second = Verdict {
        holds: applied && status.is_success() && !local,
        seen: format!(
            "apply {}; contract/default.tfstate in the bucket: {status}; a local terraform.tfstate: {local}\n{}",
            if applied { "succeeded" } else { "failed" },
            apply_out.trim()
        ),
    };
    Ok(vec![
        ("init-lock-false", first),
        ("override-backend", second),
    ])
}
