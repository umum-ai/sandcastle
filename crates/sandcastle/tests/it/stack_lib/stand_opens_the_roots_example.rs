//! The local stand's roots example (docs/roots.md, demo/README.md): the
//! start's own step of `scripts/stack-lib`, `roots_example`, run against the
//! real fake GitHub and `serve` listening on 127.0.0.1 in the test's
//! process, on the example's repository and the config as the stand writes
//! them (`platform_repo`, `control_repo`): criterion 10, and the start
//! criterion 11 approves from.

use super::*;
use crate::common::{Extra, Harness, OnFake, roots_world::settings};
use axum::{body::Body, extract::Request, http::StatusCode};
use sandcastle_core::{
    basis::Basis,
    replies::marker,
    roots::{RootPr, reply_id},
};
use sandcastle_local::fake_github::BOT_LOGIN;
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
        let mut e = Self {
            s,
            h,
            f,
            url,
            out: String::new(),
        };
        e.out = e.step().await;
        e
    }

    /// `roots_example` of the fake GitHub, as the start runs it: its output.
    async fn step(&mut self) -> String {
        let s = std::mem::replace(&mut self.s, Stand::new());
        let base = self.f.base.clone();
        let (s, (code, out, err)) = tokio::task::spawn_blocking(move || {
            let ran = s.up(&format!("roots_example {base}"));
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
        let line = self
            .out
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{key}=")));
        let value = line.unwrap_or_else(|| panic!("{key} in {}", self.out));
        value.trim_matches('\'').to_owned()
    }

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
    e.out = e.step().await;
    assert_eq!(e.out, first);
    let (status, open) = e.f.read(&format!("/repos/{REPO}/pulls?state=all")).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    assert_eq!(open.as_array().unwrap().len(), 2, "{open:#}");
}

/// A GET of `path`.
pub(super) fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}
