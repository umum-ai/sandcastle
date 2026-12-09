//! Criteria 19 and 20 on the local stand's roots example: from the start of
//! [`super::stand_opens_the_roots_example`], the approver walks PR #2 with
//! what the start printed, each set id taken from the reply as an approver
//! takes it: the approval and `app`'s apply by the printed CLI commands
//! (`sandcastle::cli::run`), `network`'s apply by the printed comment posted
//! to the fake GitHub, each pass of `sandcastle reconcile` run here with
//! the `IaC` runner doubled; then the start's step once more. On a base the
//! printed `base-move` moved first, the roots read `applied_unmerged`.

use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
};

use axum::{body::Body, extract::Request};
use sandcastle::cli::{Context, TOKEN_DIR, run};
use sandcastle_local::fake_github::USERS;
use serde_json::{Value, json};

use super::stand_opens_the_roots_example::{Example, REPO, get, printed_in};
use crate::common::{KEY, root_plans::FakePlans, send};

/// An access token of the instance at `url` for the approver.
fn approver_token(url: &str) -> String {
    let claims = json!({"iss": url, "aud": url, "sub": USERS[APPROVER].0, "iat": 0, "exp": 4_000_000_000_u64, "jti": "walk"});
    let key = jsonwebtoken::EncodingKey::from_secret(KEY).unwrap();
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), &claims, &key).unwrap()
}

/// The approver's demo account.
const APPROVER: usize = 2;

/// A writer the test reads back.
#[derive(Clone, Default)]
struct Text(Arc<Mutex<Vec<u8>>>);

impl Write for Text {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The example started, the approver walking PR #2 with what it printed.
pub(super) struct Walk {
    pub(super) e: Example,
    pub(super) plans: Arc<FakePlans>,
    tokens: tempfile::TempDir,
    /// The root runs and apply runs this test ran.
    planned: usize,
    applied: usize,
}

impl Walk {
    pub(super) async fn started() -> Self {
        Self {
            e: Example::started().await,
            plans: FakePlans::new(),
            tokens: tempfile::tempdir().unwrap(),
            planned: 0,
            applied: 0,
        }
    }

    /// The printed command `key` (the approver's CLI, then its arguments),
    /// `<plan-set-id>` replaced by `set`, run with `sandcastle::cli::run` as
    /// the approver: its exit code and standard output; a failure's
    /// standard error fails the test.
    pub(super) async fn cli(&self, key: &str, set: &str) -> (i32, String) {
        let printed = self.e.printed(key);
        let mut words = printed.split(' ');
        let script = words.next().unwrap();
        assert!(script.ends_with("approver-cli"), "{printed}");
        let args: Vec<&str> = words
            .map(|w| if w == "<plan-set-id>" { set } else { w })
            .collect();
        self.run_cli(&args).await
    }

    /// `sandcastle <args>` as [`Self::cli`] runs a printed command.
    pub(super) async fn run_cli(&self, args: &[&str]) -> (i32, String) {
        let url = self.e.url.trim_end_matches('/');
        let vars = BTreeMap::from([
            ("SANDCASTLE_URL".to_owned(), self.e.url.clone()),
            (
                TOKEN_DIR.to_owned(),
                self.tokens.path().display().to_string(),
            ),
            ("SANDCASTLE_TOKEN".to_owned(), approver_token(url)),
        ]);
        let (out, err) = (Text::default(), Text::default());
        let cx = Context {
            vars,
            stdin: Box::new(std::io::empty()),
            stdout: Box::new(out.clone()),
            stderr: Box::new(err.clone()),
            clock: self.e.h.clock.clone(),
        };
        let code = run(args.to_vec(), cx).await;
        let err = String::from_utf8(err.0.lock().unwrap().clone()).unwrap();
        assert_eq!(err, "", "{args:?}");
        (
            code,
            String::from_utf8(out.0.lock().unwrap().clone()).unwrap(),
        )
    }

    /// The printed status command of PR #2 run: its answer.
    pub(super) async fn status(&self) -> Value {
        let (code, out) = self.cli("SANDCASTLE_ROOTS_BOTH_STATUS", "").await;
        assert_eq!(code, 0, "{out}");
        serde_yaml::from_str(&out).unwrap()
    }

    /// A pass of `sandcastle reconcile`.
    pub(super) async fn pass(&self) {
        sandcastle_server::reconcile(&self.e.f.ops).await;
    }

    /// Runs the root run started last, with the doubled `IaC` runner.
    async fn plan(&mut self) {
        let starts = self.e.h.executor.roots.lock().unwrap().clone();
        assert_eq!(starts.len(), self.planned + 1, "{starts:#?}");
        let start = &starts[self.planned];
        let run = self.e.f.root_run(&self.e.h, start, REPO, &self.plans);
        run.run(&start.run).await.unwrap().expect("its plan set");
        self.planned += 1;
    }

    /// Runs the apply run started last, to its end.
    async fn apply(&mut self) {
        let starts = self.e.h.executor.applies.lock().unwrap().clone();
        assert_eq!(starts.len(), self.applied + 1, "{starts:#?}");
        let start = &starts[self.applied];
        let run = self.e.f.root_run(&self.e.h, start, REPO, &self.plans);
        assert!(run.apply(&start.run).await.unwrap());
        self.applied += 1;
    }

    /// The one plan set PR #2's reply offers to apply, as an approver reads it.
    pub(super) async fn offered(&self) -> String {
        const OFFER: &str = "an approver applies them with `sandcastle apply ";
        let body = self.e.reply(2).await;
        let offered: Vec<&str> = (body.match_indices(OFFER))
            .map(|(i, _)| body[i + OFFER.len()..].split('`').next().unwrap())
            .collect();
        let [one] = offered.as_slice() else {
            panic!("{body}")
        };
        (*one).to_owned()
    }

    /// PR #2 approved by the printed command, `network`'s plan applied by
    /// the printed comment, `app`'s planned: the two sets.
    pub(super) async fn app_offered(&mut self) -> (String, String) {
        let (code, out) = self.cli("SANDCASTLE_ROOTS_BOTH_APPROVE", "").await;
        assert_eq!(code, 0, "{out}");
        self.pass().await;
        self.plan().await;
        self.pass().await;
        let network = self.offered().await;
        let comment = self.e.printed("SANDCASTLE_ROOTS_BOTH_APPLY_COMMENT");
        let comment = comment.replace("<plan-set-id>", &network);
        let posted = Request::post(format!("/repos/{REPO}/issues/2/comments"))
            .header("authorization", format!("Bearer {}", USERS[APPROVER].1))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "body": comment }).to_string()))
            .unwrap();
        let (status, answer) = send(self.e.f.fake.clone(), posted).await;
        assert_eq!(status, 201, "{answer}");
        let store = self.e.h.store.clone();
        while (sandcastle_core::roots::apply_read(&*store, &network).unwrap()).is_none() {
            self.e.f.answers.recv().await.unwrap();
        }
        self.pass().await;
        self.apply().await;
        self.pass().await;
        self.plan().await;
        self.pass().await;
        let app = self.offered().await;
        assert_ne!(app, network);
        (network, app)
    }

    /// `app`'s set applied by the printed CLI command, its run ended, and
    /// the pass that publishes it (and advances the base) run.
    pub(super) async fn app_applied(&mut self, app: &str) {
        let (code, out) = self.cli("SANDCASTLE_ROOTS_BOTH_APPLY", app).await;
        assert_eq!(code, 0, "{out}");
        self.pass().await;
        self.apply().await;
        self.pass().await;
    }

    /// `demo/platform`'s `main` on the fake GitHub.
    pub(super) async fn main(&self) -> String {
        let (_, branch) = self.e.f.read(&format!("/repos/{REPO}/branches/main")).await;
        branch["commit"]["sha"].as_str().unwrap().to_owned()
    }

    /// Whether Sandcastle's status on the commit `sha` is failing.
    pub(super) async fn red(&self, sha: &str) -> bool {
        let path = format!("/repos/{REPO}/commits/{sha}/status");
        let (_, read) = self.e.f.read(&path).await;
        let statuses = read["statuses"].as_array().unwrap();
        (statuses.iter()).any(|s| s["context"] == "sandcastle/roots" && s["state"] == "failure")
    }

    /// PR #2's head on the fake GitHub.
    pub(super) async fn head(&self) -> String {
        let (_, pull) = self.e.f.read(&format!("/repos/{REPO}/pulls/2")).await;
        pull["head"]["sha"].as_str().unwrap().to_owned()
    }
}

/// Criterion 19: through the printed commands and comment, PR #2's roots are
/// applied and Sandcastle advances `main` to its merge commit: the fake
/// GitHub's page shows the PR merged, the printed status read agrees; the
/// start's step run once more ends 0, pushes nothing to the PR, and prints
/// its page and status command and no approve command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_walks_the_roots_example_to_merge() {
    let mut w = Walk::started().await;
    let base = w.main().await;
    let (_, app) = w.app_offered().await;
    assert_eq!(w.main().await, base);
    w.app_applied(&app).await;

    let merge = w.e.record(2).approved.unwrap().merge.unwrap();
    assert_eq!(w.main().await, merge);
    let (status, page) = send(w.e.f.fake.clone(), get(&format!("/{REPO}/pull/2"))).await;
    assert_eq!(status, 200);
    assert!(page.contains(", merged</p>"), "{page}");
    let read = w.status().await;
    assert_eq!(read["merged"], true, "{read}");
    assert_eq!(read["merge_commit"].as_str(), Some(merge.as_str()));
    assert_eq!(read["github"], json!({"merged": true, "base_tip": merge}));

    let head = w.head().await;
    let out = w.e.step("").await;
    assert_eq!(w.head().await, head);
    let page = printed_in(&out, "SANDCASTLE_ROOTS_BOTH_PAGE").expect(&out);
    assert!(page.ends_with(&format!("/{REPO}/pull/2")), "{out}");
    let status = printed_in(&out, "SANDCASTLE_ROOTS_BOTH_STATUS").expect(&out);
    assert!(status.ends_with(&format!(" roots {REPO}#2")), "{out}");
    for key in ["APPROVE", "APPLY", "APPLY_COMMENT", "PUSH"] {
        let key = format!("SANDCASTLE_ROOTS_BOTH_{key}");
        assert_eq!(printed_in(&out, &key), None, "{out}");
    }
}

/// Criterion 20: the printed base move armed before `app`'s apply leaves
/// the PR unmerged: `main` holds the move, the roots read
/// `applied_unmerged` and a new approval is asked; the start's step run once
/// more ends 0 and prints the new approval id in the approve command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_walks_the_roots_example_on_a_moved_base() {
    let mut w = Walk::started().await;
    let old = w.e.record(2).approval.unwrap();
    let (_, app) = w.app_offered().await;
    let moved = w.e.printed("SANDCASTLE_ROOTS_BOTH_MOVE_BASE");
    let (script, to) = moved.split_once(' ').unwrap();
    assert!(script.ends_with("base-move"), "{moved}");
    let github = w.e.f.base.clone();
    let (code, _, err) = tokio::task::block_in_place(|| {
        w.e.lib(&format!("SANDCASTLE_GITHUB_URL={github} base_move {to}"))
    });
    assert_eq!(code, 0, "{err}");
    w.app_applied(&app).await;

    let merge = w.e.record(2).unmerged[0].merge.clone();
    let main = w.main().await;
    assert_ne!(main, merge);
    let read = w.status().await;
    let states: Vec<&str> = (read["roots"].as_array().unwrap().iter())
        .map(|r| r["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["applied_unmerged", "applied_unmerged"], "{read}");
    assert_eq!(read["merged"], false);
    let new = w.e.record(2).approval.unwrap();
    assert_ne!(new, old);
    assert!(
        w.e.reply(2)
            .await
            .contains(&format!("under the id `{new}`"))
    );

    let out = w.e.step("").await;
    let approve = printed_in(&out, "SANDCASTLE_ROOTS_BOTH_APPROVE").expect(&out);
    assert!(approve.ends_with(&format!(" approve {new}")), "{out}");
    assert_eq!(w.main().await, main);
}
