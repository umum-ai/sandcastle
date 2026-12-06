//! The stand's refs on the real handler and converge (no tofu, no stand):
//! the harness of sandcastle-server on the stand's config, its GitHub
//! double serving every ref of `demo/repos` as the fake GitHub does. Used
//! by the test files that declare `common` and `stand` beside it.

#![allow(dead_code)] // each test file uses part of it

use std::{
    path::Path,
    sync::{Arc, LazyLock},
};

use crate::{
    common::{self, Harness, Tree},
    stand::{self, Fake},
};
use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::Value;

pub static FAKE: LazyLock<Fake> = LazyLock::new(Fake::load);

/// The tree of the ref `r` of `repo` as the fake serves it, in the form of
/// the harness's GitHub double.
pub fn tree(repo: &str, r: &str) -> Tree {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    let files = FAKE.files(repo, r).into_iter();
    files.map(|(p, b)| (p, (text(b), false))).collect()
}

/// The harness on the config `stack_config` writes (its address and
/// accounts the harness's, the rest the stand's: `repos`, the stack, the
/// services, GitHub's web address), its GitHub double serving every ref of
/// `demo/repos` at the fake's own SHA, and `web`'s module at `main`
/// trusted. `yaml` is the stand's config, or a copy of it changed.
pub fn stand_harness(yaml: &str) -> Harness {
    let mut replaced = 0;
    let lines = yaml.lines().map(|line| {
        if line.starts_with("public_url:") {
            replaced += 1;
            format!("public_url: \"{}/\"", common::BASE)
        } else if line.starts_with("allow:") {
            replaced += 1;
            format!("allow: [demo-agent, {}]", common::APPROVER)
        } else {
            line.to_owned()
        }
    });
    let yaml = lines.collect::<Vec<_>>().join("\n");
    assert_eq!(replaced, 2, "{yaml}");
    let h = Harness::with_config("test", Arc::default(), &yaml);
    let owners = Path::new(stand::ROOT).join("demo/repos/demo");
    for entry in std::fs::read_dir(owners).unwrap() {
        let repo = format!("demo/{}", entry.unwrap().file_name().to_str().unwrap());
        for r in stand::refs(&repo) {
            let sha = FAKE.sha(&repo, &r);
            h.github.set_commit(&repo, &r, &sha, tree(&repo, &r));
        }
    }
    h.trust_service("web", &FAKE.sha("demo/web", "main"));
    h
}

/// The default branch of the stack's repository moved to its ref `r`, as
/// `SANDCASTLE_STACK_CHANGE` moves it on the stand.
pub fn stack_change(h: &Harness, r: &str) {
    let sha = FAKE.sha("demo/infra", r);
    h.github
        .set_commit("demo/infra", "main", &sha, tree("demo/infra", r));
}

/// A create (or update) of the staging `walk` over MCP, its execution run
/// to its end.
pub async fn create(h: &Harness, overrides: Value) -> ResultBlock {
    let created = h.create("walk", overrides).await.unwrap();
    h.run("walk", created["seq"].as_u64().unwrap()).await
}

pub async fn refused(h: &Harness, overrides: Value) -> String {
    let result = create(h, overrides).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "trust", "{}", error.message);
    error.message
}
