//! A build's build secrets on Cloud Build: judged before the build, fetched
//! by steps of their own, mounted into the `docker build` step.
//!
//! Before `builds.create` the execution judges each source as
//! [`Secrets::reach_build`] does, from Secret Manager's metadata alone
//! (the deployer holds `viewer` on them, never their values). The build
//! then fetches each distinct source with a step of its own, keyed by it
//! (`sandcastle-fetch-<source>`), which runs as the build's identity, the
//! builder, and writes the secret's version into a file of a volume local
//! to the build ([`VOLUME`]); the `docker build` step gets the same volume
//! and `--secret id=<id>,src=<file>` per build secret. Sandcastle never
//! reads a build secret's value: the request names secrets and versions.

use std::collections::BTreeSet;

use sandcastle_core::{
    config::BUILDER_ACCESS_TOKEN,
    providers::{BuildRequest, Result, Secrets},
};
use serde_json::{Value, json};

use super::{Build, CloudBuild, GCLOUD};

/// The volume the fetch steps write the secrets into, and its path.
const VOLUME: &str = "sandcastle-secrets";
const MOUNTED: &str = "/sandcastle-secrets";

/// The prefix of a fetch step's `id`, its source following.
const FETCH: &str = "sandcastle-fetch-";

/// The `volumes` of a step holding the fetched secrets.
pub(super) fn volumes() -> Value {
    json!([{"name": VOLUME, "path": MOUNTED}])
}

/// The source of the fetch step that ended `FAILURE` in `build`
/// (`steps[].status`), if one did.
pub(super) fn failed_fetch(build: &Build) -> Option<&str> {
    let mut failed = build.steps.iter().filter(|s| s.status == "FAILURE");
    failed.find_map(|s| s.id.strip_prefix(FETCH))
}

/// The token secret's version the `builder-access-token` fetch step of
/// `build` reads, if it has one.
pub(super) fn token_version(build: &Build) -> Option<&str> {
    let id = format!("{FETCH}{BUILDER_ACCESS_TOKEN}");
    let step = build.steps.iter().find(|s| s.id == id)?;
    // `secrets versions access <version>`
    step.args.get(3).map(String::as_str)
}

impl CloudBuild {
    /// Judges each source of `request`'s build secrets but
    /// `builder-access-token` from its metadata: one refused or missing
    /// fails, naming it.
    pub(super) async fn judge(&self, request: &BuildRequest) -> Result<()> {
        let sources: BTreeSet<&String> = request.secrets.values().collect();
        for source in sources.into_iter().filter(|s| *s != BUILDER_ACCESS_TOKEN) {
            (self.secrets.reach_build(source).await).map_err(|e| {
                anyhow::anyhow!("the build secret source {source} cannot be reached: {e:#}")
            })?;
        }
        Ok(())
    }

    /// The fetch steps of `request`'s build secrets, one per source, and
    /// the `docker build` arguments mounting each: `builder-access-token`
    /// is the token secret's version `token`, any other source its
    /// `latest`.
    pub(super) fn fetches(
        &self,
        request: &BuildRequest,
        token: Option<&str>,
    ) -> (Vec<Value>, Vec<String>) {
        let sources: BTreeSet<&String> = request.secrets.values().collect();
        let steps = sources.into_iter().map(|source| {
            let (secret, version) = if source == BUILDER_ACCESS_TOKEN {
                let secret = self.token_secret.as_deref().unwrap_or_default();
                (secret, token.unwrap_or_default())
            } else {
                (source.as_str(), "latest")
            };
            let args = [
                "secrets".into(),
                "versions".into(),
                "access".into(),
                version.into(),
                format!("--secret={secret}"),
                format!("--project={}", self.secrets.project),
                format!("--out-file={MOUNTED}/{source}"),
            ];
            json!({"id": format!("{FETCH}{source}"), "name": GCLOUD, "entrypoint": "gcloud",
                   "args": args, "volumes": volumes()})
        });
        let mounts = request.secrets.iter().flat_map(|(id, source)| {
            ["--secret".into(), format!("id={id},src={MOUNTED}/{source}")]
        });
        (steps.collect(), mounts.collect())
    }
}
