//! Asset services on the stand: a config whose `site` (`demo/site`) builds
//! an asset bundle, the files its `assets` stage exports, a create over MCP,
//! and the test's reads of the bundles and the owed reclamation.

use std::collections::BTreeSet;

use sandcastle_core::{
    reclaim::{self, Owed},
    staging::{ResultBlock, Status},
};
use sandcastle_gcp::assets::ArtifactAssets;
use serde_json::json;

use super::{AGENT, Serve, Stand, exchange, walk::approve};
use crate::common::router::call_as;

/// `site`, an asset service: its `assets` stage's files are its output.
pub const SITE: &str = "version: 1
iac: {binary: tofu, version: 1.13.11}
allow: [demo-agent, demo-approver]
repos: [demo/infra-gcp, demo/site]
stack: {repo: demo/infra-gcp, path: stack}
services:
  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets}}
limits: {ttl: 1h, stagings: 2}
";

/// The stage `site` builds.
pub const TARGET: &str = "assets";

/// The files the stage exports: path and contents.
pub const FILES: [(&str, &str); 2] = [
    ("index.html", "<h1>the site</h1>\n"),
    ("css/site.css", "body { margin: 0 }\n"),
];

/// [`FILES`] as a directory's files read: by path, their bytes.
pub fn files() -> super::tofu::Files {
    (FILES.iter())
        .map(|(p, t)| ((*p).to_owned(), Ok(t.as_bytes().to_vec())))
        .collect()
}

impl Stand {
    /// The stage [`TARGET`] exports [`FILES`] from now on.
    pub fn export_site(&self) {
        self.google.build.export(TARGET, &FILES, &[]);
    }

    /// The create of `name` over MCP as `demo-agent`, approved when it waits
    /// for it: the result its execution ended with.
    pub async fn create_over_mcp(&self, serve: &Serve, name: &str) -> ResultBlock {
        let agent = exchange(&serve.router, AGENT).await;
        let created = call_as(
            serve.router.clone(),
            &agent,
            "create_staging",
            json!({"name": name}),
        )
        .await;
        created.unwrap();
        let mut result = self.finished().await.result.unwrap();
        if result.status == Status::AwaitingApproval {
            let id = result.approval.clone().unwrap().id;
            result = approve(self, serve, &id).await.1;
        }
        result
    }

    /// The asset bundles on Artifact Registry, as the instance reads them.
    pub fn assets(&self) -> ArtifactAssets {
        self.world().assets(self.settings.gcp().unwrap())
    }

    /// The digests owed to the reclamation.
    pub fn owed(&self) -> BTreeSet<Owed> {
        reclaim::read(&*self.bucket("store")).unwrap().1.owed
    }
}
