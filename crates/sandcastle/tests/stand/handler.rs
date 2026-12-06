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

/// The harness on the instance settings `stack_settings` writes (its
/// address the harness's) and the config `yaml` (its `allow` the harness's
/// accounts, `TF_VAR_instance` the harness's instance, the rest the
/// stand's: `repos`, the stack, the services), its
/// GitHub double serving every ref of `demo/repos` at the fake's own SHA,
/// and `web`'s module at `main` trusted. `yaml` is the stand's config, or a
/// copy of it changed.
pub fn stand_harness(yaml: &str) -> Harness {
    let replace = |text: &str, key: &str, line: String| {
        let mut replaced = 0;
        let lines = text.lines().map(|l| match l.starts_with(key) {
            true => {
                replaced += 1;
                line.clone()
            }
            false => l.to_owned(),
        });
        let text = lines.collect::<Vec<_>>().join("\n");
        assert_eq!(replaced, 1, "{text}");
        text
    };
    let settings = stand::settings();
    let settings = replace(
        &settings,
        "public_url:",
        format!("public_url: \"{}/\"", common::BASE),
    );
    let allow = format!("allow: [demo-agent, {}]", common::APPROVER);
    let config = replace(yaml, "allow:", allow);
    // the stack's containers are the harness instance's, as its doubles look them up
    let instance = format!("TF_VAR_instance: {:?}", "epic-a");
    assert!(config.contains(&instance), "{config}");
    let config = config.replace(&instance, "TF_VAR_instance: {instance}");
    let h = Harness::with_sources("test", Arc::default(), &settings, &config);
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
