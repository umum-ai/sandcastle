//! The local stand's roots example (docs/roots.md, demo/README.md): the
//! start's own step of `scripts/stack-lib`, `roots_example`, run against the
//! real fake GitHub and `serve` listening on 127.0.0.1 in the test's
//! process, on the example's repository and the config as the stand writes
//! them (`platform_repo`, `control_repo`): criterion 10, and the start
//! criterion 11 approves from.

use super::*;
use crate::common::{Extra, Harness, OnFake, roots_world::settings, send};
use axum::{body::Body, extract::Request, http::StatusCode};
use sandcastle_core::{
    basis::Basis,
    control::CURRENT,
    replies::marker,
    roots::{RootPr, reply_id},
    store::Store as _,
};
use sandcastle_local::fake_github::{BOT_LOGIN, USERS};
use serde_json::Value;

/// The example's repository.
pub(super) const REPO: &str = "demo/platform";

/// A stand of the example whose start ran: its directory, `serve` and the
/// fake GitHub on it, and what `roots_example` printed.
pub(super) struct Example {
    s: Stand,
    pub(super) h: Harness,
    pub(super) f: OnFake,
    pub(super) url: String,
    out: String,
}

impl Example {
    /// The stand's files as its start writes them, `serve` on its config
    /// (current, as once approved) and the fake GitHub serving the demo
    /// repositories and the example's; then the start's step.
    pub(super) async fn started() -> Self {
        let mut e = Self::serving().await;
        e.out = e.step("").await;
        e
    }

    /// [`Self::started`] before its step.
    async fn serving() -> Self {
        let s = Stand::new();
        let (code, _, err) =
            s.lib("platform_repo && control_repo host http://host:4250/package.txt");
        assert_eq!(code, 0, "{err}");
        let config =
            std::fs::read_to_string(s.dir().join("control/demo/control/main/sandcastle.yaml"))
                .unwrap();
        let h = Harness::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let extra = Extra {
            config: Some(Box::new(move |_| config)),
            also: Some(s.dir().join("platform")),
            ..Extra::default()
        };
        let f = OnFake::serve_with(&h, settings(&h, &url, false), listener, extra).await;
        Self {
            s,
            h,
            f,
            url,
            out: String::new(),
        }
    }

    /// `roots_example` of the fake GitHub, as the start runs it, after the
    /// shell's assignments `vars`: its output.
    pub(super) async fn step(&mut self, vars: &str) -> String {
        let s = std::mem::replace(&mut self.s, Stand::new());
        let base = self.f.base.clone();
        let vars = vars.to_owned();
        let (s, (code, out, err)) = tokio::task::spawn_blocking(move || {
            let ran = s.up(&format!("{vars} roots_example {base}"));
            (s, ran)
        })
        .await
        .unwrap();
        self.s = s;
        assert_eq!(code, 0, "{err}");
        out
    }

    /// The value of `key` in the step's output.
    pub(super) fn printed(&self, key: &str) -> String {
        printed_in(&self.out, key).unwrap_or_else(|| panic!("{key} in {}", self.out))
    }

    /// Runs `script` after stack-lib.sh in the stand's directory: its code,
    /// stdout and stderr.
    pub(super) fn lib(&self, script: &str) -> (i32, String, String) {
        self.s.lib(script)
    }
}

/// The value of `key` in the output `out` of the start's step, if printed.
pub(super) fn printed_in(out: &str, key: &str) -> Option<String> {
    let line = out.lines().find_map(|l| l.strip_prefix(&format!("{key}=")));
    line.map(|value| value.trim_matches('\'').to_owned())
}

impl Example {
    /// PR `n`'s record.
    pub(super) fn record(&self, n: u64) -> RootPr {
        let basis = basis(n);
        let read = sandcastle_core::roots::read(&*self.h.store, &basis);
        read.unwrap().expect("the PR's record").1
    }

    /// The comments on `repo#n`.
    pub(super) async fn comments(&self, repo: &str, n: u64) -> Vec<Value> {
        let path = format!("/repos/{repo}/issues/{n}/comments?per_page=100");
        let (status, listed) = self.f.read(&path).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        listed.as_array().unwrap().clone()
    }

    /// PR `n`'s roots reply: the bot's one comment carrying its marker.
    pub(super) async fn reply(&self, n: u64) -> String {
        let roots = marker(&reply_id(&basis(n)));
        let all = self.comments(REPO, n).await;
        let replies: Vec<&str> = (all.iter())
            .filter(|c| c["user"]["login"] == BOT_LOGIN)
            .filter_map(|c| c["body"].as_str())
            .filter(|b| b.ends_with(&roots))
            .collect();
        let [one] = replies.as_slice() else {
            panic!("{all:#?}")
        };
        (*one).to_owned()
    }
}

/// `demo/platform#n` as a basis.
fn basis(n: u64) -> Basis {
    Basis {
        repo: REPO.into(),
        number: n,
    }
}

/// Criterion 10: the start opens the example's PRs on the fake GitHub, as
/// opened deliveries to `serve`; each carries its roots reply with a current
/// approval id, the first selecting `network` alone, the second `network`
/// and `app`; the step prints each PR's page, the approver's command with
/// that id and the request that pushes to it. A later start opens nothing
/// twice and reads the same ids again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_opens_the_roots_example() {
    let mut e = Example::started().await;
    let cli = e.s.dir().join("approver-cli").display().to_string();
    let base = e.f.base.clone();
    for (n, stem, roots) in [
        (1, "NETWORK", &["network"][..]),
        (2, "BOTH", &["network", "app"][..]),
    ] {
        let pr = e.record(n);
        assert_eq!(pr.roots, roots, "{pr:?}");
        let id = pr.approval.clone().expect("an approval id");
        let reply = e.reply(n).await;
        assert!(
            reply.contains(&format!(
                "Waiting for an approver's approval under the id `{id}`"
            )),
            "{reply}"
        );
        let printed = |what: &str| e.printed(&format!("SANDCASTLE_ROOTS_{stem}_{what}"));
        assert_eq!(printed("APPROVE"), format!("{cli} approve {id}"));
        assert_eq!(printed("PAGE"), format!("{base}/{REPO}/pull/{n}"));
        assert_eq!(
            printed("PUSH"),
            format!("curl -sS -X POST {base}/_stand/repos/{REPO}/pulls/{n}/push")
        );
    }

    // a later start: nothing opened twice, the same ids read again
    let first = e.out.clone();
    e.out = e.step("").await;
    assert_eq!(e.out, first);
    let (status, open) = e.f.read(&format!("/repos/{REPO}/pulls?state=all")).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    assert_eq!(open.as_array().unwrap().len(), 2, "{open:#}");
}

/// The start's step with no config approved (`SANDCASTLE_UNAPPROVED=1`)
/// opens nothing and prints nothing. A PR open since a start that ran while
/// no config was approved (its opened delivery selected nothing) is pushed
/// to by the first start after the approval, which opens the other: each
/// then carries its roots reply with a current approval id, and the step
/// prints it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_opens_the_roots_example_once_the_config_is_approved() {
    let mut e = Example::serving().await;
    let current = e.h.store.get(CURRENT).unwrap().unwrap();
    e.h.store.delete(CURRENT, current.generation).unwrap();
    assert_eq!(e.step("UNAPPROVED=1").await, "");
    let pulls = format!("/repos/{REPO}/pulls?state=all");
    assert_eq!(e.f.read(&pulls).await.1, serde_json::json!([]));

    // #1 opened while no config is approved: serve selects nothing
    let open = Request::post(format!("/repos/{REPO}/pulls"))
        .header("authorization", format!("Bearer {}", USERS[0].1))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"title":"network-change","head":"network-change","base":"main"}"#,
        ))
        .unwrap();
    assert_eq!(send(e.f.fake.clone(), open).await.0, 201);
    assert_eq!(e.f.answers.recv().await, Some(StatusCode::NO_CONTENT));
    assert!(
        sandcastle_core::roots::read(&*e.h.store, &basis(1))
            .unwrap()
            .is_none()
    );

    // the approver approves the config; the next start
    let value = current.value;
    e.h.store.put(CURRENT, &value, 0).unwrap();
    e.out = e.step("").await;
    for (n, roots) in [(1, &["network"][..]), (2, &["network", "app"][..])] {
        let pr = e.record(n);
        assert_eq!(pr.roots, roots, "{pr:?}");
        let id = pr.approval.expect("an approval id");
        assert!(e.reply(n).await.contains(&id));
        let stem = if n == 1 { "NETWORK" } else { "BOTH" };
        let printed = e.printed(&format!("SANDCASTLE_ROOTS_{stem}_APPROVE"));
        assert!(printed.ends_with(&format!(" approve {id}")), "{printed}");
    }
    assert_eq!(e.f.read(&pulls).await.1.as_array().unwrap().len(), 2);
}

/// A GET of `path`.
pub(super) fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}
