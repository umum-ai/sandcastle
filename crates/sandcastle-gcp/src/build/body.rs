//! The `builds.create` body of a request: its steps, its source, its
//! identity and its tags. It holds names and steps, never a secret's value.

use std::collections::BTreeMap;

use sandcastle_core::providers::{BuildRequest, Builder as _};
use serde_json::{Value, json};

use super::{
    CloudBuild, DOCKER, EXPORTED, GCLOUD, PACKAGE_TAG, PUBLISH, context_key, secrets::volumes,
};

impl CloudBuild {
    /// The `builds.create` body of `request`, its context at `generation`,
    /// its `builder-access-token` in the token secret's version `token`.
    pub(super) fn create_body(
        &self,
        request: &BuildRequest,
        generation: u64,
        token: Option<&str>,
    ) -> Value {
        let tag = self.tag(&request.attempt);
        let mut args: Vec<String> = ["build", "--platform", "linux/amd64", "-f"]
            .map(String::from)
            .into();
        args.push(request.dockerfile.clone());
        if let Some(target) = &request.target {
            args.extend(["--target".into(), target.clone()]);
        }
        for (key, value) in &request.args {
            args.extend(["--build-arg".into(), format!("{key}={value}")]);
        }
        let (mut steps, mounts) = self.fetches(request, token);
        args.extend(mounts);
        let source = json!({"storageSource": {
            "bucket": self.source_bucket,
            "object": context_key(&request.attempt),
            // an int64, a string in JSON
            "generation": generation.to_string(),
        }});
        // a build run as a given identity must say where its logs go
        let options = json!({"logging": "CLOUD_LOGGING_ONLY"});
        if let Some(destination) = &request.destination {
            args.extend(["--output".into(), format!("type=local,dest={EXPORTED}")]);
            args.push(".".into());
            let script = include_str!("../publish.sh");
            steps.push(docker(&args, &request.secrets));
            steps.push(json!({"id": PUBLISH, "name": GCLOUD, "entrypoint": "bash",
                     "args": ["-c", script, "publish", EXPORTED, destination]}));
            return json!({
                "source": source,
                "steps": steps,
                "serviceAccount": self.builder,
                "options": options,
                "tags": [request.attempt, format!("{PACKAGE_TAG}{}", request.inc)],
            });
        }
        let label = format!("sandcastle-instance={}", self.instance);
        args.extend([
            "--label".into(),
            label,
            "--label".into(),
            format!("sandcastle-attempt={}", request.attempt),
            "-t".into(),
            tag.clone(),
            ".".into(),
        ]);
        steps.push(docker(&args, &request.secrets));
        json!({
            "source": source,
            "steps": steps,
            "images": [tag],
            "serviceAccount": self.builder,
            "options": options,
            "tags": [request.attempt],
        })
    }
}

/// The `docker build` step of `args`, sharing the fetch steps' volume when
/// the build has `secrets`.
fn docker(args: &[String], secrets: &BTreeMap<String, String>) -> Value {
    let mut step = json!({"name": DOCKER, "env": ["DOCKER_BUILDKIT=1"], "args": args});
    if !secrets.is_empty() {
        step["volumes"] = volumes();
    }
    step
}
