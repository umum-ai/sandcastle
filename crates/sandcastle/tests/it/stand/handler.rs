//! The stand's refs on the real handler and converge (no tofu, no stand):
//! the harness of sandcastle-server on the stand's config, its GitHub
//! double serving every ref of `demo/repos` as the fake GitHub does. Used
//! by the test files that declare `common` and `stand` beside it.

use std::{
    fmt::Write as _,
    path::Path,
    sync::{Arc, LazyLock},
};

use crate::{
    common::{self, Harness, Tree},
    stand::{self, Fake},
};
use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::Value;

/// The fake's refs and files, shared by the tests of a process; a tree on
/// disk comes from a test's own [`Fake::load`], whose directory goes with
/// it (a static is never dropped: this one's would outlive the process).
pub static FAKE: LazyLock<Fake> = LazyLock::new(Fake::load);

/// The tree of the ref `r` of `repo` as the fake serves it, in the form of
/// the harness's GitHub double.
pub fn tree(repo: &str, r: &str) -> Tree {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    let files = FAKE.files(repo, r).into_iter();
    files.map(|(p, b)| (p, (text(b), false))).collect()
}

/// `text` with its one line starting with `key` given to `edit`.
fn edit_line(text: &str, key: &str, edit: impl Fn(&str) -> String) -> String {
    let mut replaced = 0;
    let lines = text.lines().map(|l| {
        if l.starts_with(key) {
            replaced += 1;
            edit(l)
        } else {
            l.to_owned()
        }
    });
    let text = lines.collect::<Vec<_>>().join("\n");
    assert_eq!(replaced, 1, "{text}");
    text
}

/// The stand's config `yaml` (or a copy of it changed) in the harness's
/// names: in its `allow`, the stand's approver (demo-approver) is the
/// harness's ([`common::APPROVER`]), demo-agent stays; `TF_VAR_instance` is
/// the harness's instance (`{instance}`); the rest is the stand's.
pub fn harness_config(yaml: &str) -> String {
    let config = edit_line(yaml, "allow:", |l| {
        l.replace("demo-approver", common::APPROVER)
    });
    // the stack's containers are the harness instance's, as its doubles look them up
    let instance = format!("TF_VAR_instance: {:?}", "epic-a");
    assert!(config.contains(&instance), "{config}");
    // `{instance}` is the harness's placeholder, kept out of one literal so it reads as no format argument
    config.replace(&instance, &["TF_VAR_instance: {", "instance}"].concat())
}

/// The harness on the instance settings `stack_settings` writes (its
/// address the harness's) and the config `yaml` in the harness's names
/// ([`harness_config`]), approved, its
/// GitHub double serving every ref of `demo/repos` at the fake's own SHA,
/// and `web`'s module at `main` trusted. `yaml` is the stand's config, or a
/// copy of it changed.
pub fn stand_harness(yaml: &str) -> Harness {
    let settings = edit_line(&stand::settings(), "public_url:", |_| {
        format!("public_url: \"{}/\"", common::BASE)
    });
    let config = harness_config(yaml);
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
    h.write_env_file(&env_file(yaml));
    h
}

/// The value of the stand's env secret in the harness's env file.
pub const DEMO_SECRET_VALUE: &str = "the-demo-secret-0123456789abcdef";

/// The value of the stand's package token in the harness's env file.
pub const PKG_TOKEN_VALUE: &str = "the-pkg-token-0123456789abcdef";

/// The instance's env file for the config `yaml`: a line for each secret
/// its `env_secrets` and `build_secrets` name, as `stack-up` makes the
/// stand's.
fn env_file(yaml: &str) -> String {
    let config = sandcastle_core::config::Config::from_yaml(yaml).unwrap();
    let mut text = String::new();
    for secret in config.env_secrets.values() {
        writeln!(text, "{secret}={DEMO_SECRET_VALUE}").unwrap();
    }
    for secret in config.build_secrets.values() {
        writeln!(text, "{secret}={PKG_TOKEN_VALUE}").unwrap();
    }
    text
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

/// A REST call on the harness's router as its approver: the status and the
/// JSON answer.
pub async fn as_approver(h: &Harness, method: &str, path: &str) -> (u16, Value) {
    let token = common::token_for(common::KEY, common::APPROVER, common::BASE, 4_000_000_000);
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, body) = h.send(request).await;
    (status, serde_json::from_str(&body).unwrap())
}

/// The control repository's config `variant`, as the stand writes it
/// ([`stand::variant`]) in the harness's names, committed at the head of
/// the harness's control repository (as `SANDCASTLE_CONFIG_CHANGE` switches
/// it): a reconciler pass shows it pending with no problems, and the
/// approver approves it through `POST /v1/config/{id}`, as `approve-config`
/// does. It is in effect from the next call, without a restart.
pub async fn approve_variant(h: &Harness, variant: &str) {
    let text = harness_config(&stand::variant(variant)).replace("{instance}", &h.instance);
    let commit = common::push_config(&h.github, &h.settings, &text);
    h.ops.reconcile("sandcastle reconcile").await;
    let id = sandcastle_core::config::config_id(text.as_bytes());
    let (status, configs) = as_approver(h, "GET", "/v1/config").await;
    assert_eq!(status, 200, "{configs}");
    let pending = &configs["pending"];
    assert_eq!(pending["id"], id.as_str(), "{variant}: {configs}");
    assert_eq!(pending["commit"], commit.as_str(), "{configs}");
    assert_eq!(pending["problems"], serde_json::json!([]), "{configs}");
    let (status, approved) = as_approver(h, "POST", &format!("/v1/config/{id}")).await;
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved, serde_json::json!({"id": id, "commit": commit}));
}
