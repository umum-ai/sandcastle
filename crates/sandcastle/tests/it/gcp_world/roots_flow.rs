//! [`Roots`] going on by themselves: every execution of the roots job and of
//! the reconcile job runs at once, so one command goes as far as the
//! product takes it and no test calls a pass. [`Roots::settled`] waits for
//! that; [`Roots::tick`] is the scheduler's. The commands come by comment,
//! REST and the CLI; a person merges a PR by [`Roots::merge_by_hand`].

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use sandcastle_core::{clock::Clock, roots::DRIFT_CONTEXT, staging::rfc3339, webhook::signature};
use sandcastle_gcp::double::run::{End, Pause, Ran};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::gcp_installations::cli;

use super::{
    AGENT, APPROVER, RECONCILE_JOB, Runs, exchange, rest,
    roots::{PLATFORM, ROOTS_JOB, Roots},
};

/// A lost answer of `jobs.run`, nothing created.
const LOST: Pause = Pause::Lost {
    created: false,
    then: 0,
};

impl Roots {
    /// [`Roots::quiet`], its executions run from now on.
    pub async fn flowing() -> Self {
        let roots = Self::quiet().await;
        // the passes launched so far stand idle for ever
        for ran in roots.passes() {
            roots.stand.google.run.end(&ran.name, End::Succeeded);
        }
        roots.stand.runs(Runs::Converge);
        roots
    }

    /// The executions of the reconcile job, in order.
    pub fn passes(&self) -> Vec<Ran> {
        let all = self.stand.google.run.executions().into_iter();
        all.filter(|e| e.job == RECONCILE_JOB).collect()
    }

    /// Returns once everything the flow started by itself is over.
    pub async fn settled(&self) {
        self.stand.settled(&[ROOTS_JOB, RECONCILE_JOB]).await;
    }

    /// Returns once no pass runs, whatever run of the roots still does.
    pub async fn passed(&self) {
        self.stand.settled(&[RECONCILE_JOB]).await;
    }

    /// The scheduler's execution of the reconcile job: what it printed.
    pub async fn tick(&self) -> Vec<String> {
        let (lines, passed) = self.stand.reconcile_container().await;
        assert_eq!(passed, Ok(()), "{lines:#?}");
        lines
    }

    /// Two ticks at once, each a process of its own, and what they start:
    /// the run whose tool is `starts`, if any, ends after both, so that
    /// neither finds its end.
    pub async fn two_ticks(&self, starts: Option<&str>) {
        let held = starts.map(|verb| self.tofu().hold(verb));
        let tick = || {
            let stand = self.stand.clone();
            tokio::spawn(async move { stand.reconcile_container().await.1 })
        };
        let (one, two) = (tick(), tick());
        assert_eq!((one.await.unwrap(), two.await.unwrap()), (Ok(()), Ok(())));
        if let Some(held) = held {
            held.reached.await.unwrap();
            held.release.send(()).unwrap();
        }
        self.settled().await;
    }

    /// Loses the next launch of a pass.
    pub fn lose_the_next_pass(&self) {
        (self.stand.google.run).pause_runs_of(RECONCILE_JOB, LOST);
    }

    /// `event` of GitHub delivered to `serve`, which took it or left it.
    pub async fn deliver(&self, event: &str, body: &Value) {
        let body = serde_json::to_vec(body).unwrap();
        let request = Request::post(sandcastle_server::WEBHOOK_PATH)
            .header("content-type", "application/json")
            .header("x-github-event", event)
            .header("x-hub-signature-256", signature(b"hook", &body))
            .body(Body::from(body))
            .unwrap();
        let answer = self.serve.router.clone().oneshot(request).await.unwrap();
        assert!(answer.status().is_success(), "{}", answer.status());
    }

    /// The approver's comment `line` on PR `n`.
    pub async fn comment(&self, n: u64, line: &str) {
        self.comment_by(("demo-approver", 3), n, line).await;
    }

    /// The comment `line` on PR `n` of the account of that login and id.
    pub async fn comment_by(&self, (login, id): (&str, u64), n: u64, line: &str) {
        let user = json!({"login": login, "id": id, "type": "User"});
        let body = json!({
            "action": "created",
            "issue": {"number": n, "title": "a PR", "state": "open", "user": user,
                      "pull_request": {}},
            "comment": {"id": 9000 + line.len(), "body": line, "user": user,
                        "created_at": rfc3339(self.stand.clock.now())},
            "repository": {"full_name": PLATFORM, "name": "platform"},
            "sender": user,
            "installation": {"id": 1},
        });
        self.deliver("issue_comment", &body).await;
    }

    /// `method path` of `serve` over REST as `user`: its status and JSON.
    pub async fn asked(&self, method: &str, path: &str, user: &str) -> (u16, Value) {
        let token = exchange(&self.serve.router, user).await;
        rest(&self.serve.router, method, path, &token, Value::Null).await
    }

    /// `sandcastle <args>` of the approver: its exit code, standard output
    /// and standard error.
    pub async fn cli(&self, args: &[&str]) -> [String; 3] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = axum::serve(listener, self.serve.router.clone());
        let served = tokio::spawn(served.into_future());
        let dir = tempfile::tempdir().unwrap();
        let tokens = dir.path().to_str().unwrap();
        let (login, token) = (["login", "--github-token"], format!("{APPROVER}\n"));
        let [code, _, err] = cli(&self.stand, &url, tokens, &token, &login).await;
        assert_eq!(code, "0", "{err}");
        let out = cli(&self.stand, &url, tokens, "", args).await;
        served.abort();
        out
    }

    /// `method path` of the fake GitHub, with the JSON `body`: its answer.
    pub async fn github(&self, method: &str, path: &str, body: Value) -> String {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {AGENT}"))
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let answer = self.stand.fake.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = answer.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(status, StatusCode::OK, "{method} {path}: {body}");
        body
    }

    /// `GET path` of the fake GitHub, as JSON.
    pub async fn read(&self, path: &str) -> Value {
        serde_json::from_str(&self.github("GET", path, Value::Null).await).unwrap()
    }

    /// The commit of [`PLATFORM`]'s `main`.
    pub async fn main(&self) -> String {
        let branch = self.read(&format!("/repos/{PLATFORM}/branches/main")).await;
        branch["commit"]["sha"].as_str().unwrap().to_owned()
    }

    /// The SHAs the creates of a commit returned, in order.
    pub async fn created(&self) -> Vec<String> {
        let made = self.read("/_stand/git-commits").await;
        let made = made["created"].as_array().unwrap().iter();
        made.map(|c| c["sha"].as_str().unwrap().to_owned())
            .collect()
    }

    /// PR `n`, which selects `names` in that order, went from its approval
    /// to the merge as the product promises it however its passes overlapped
    /// (`engineering/gcp-recovery.md#what-runs-the-next-pass`), so not how many merge commits were made: the
    /// one recorded is one of them, `tofu` planned and applied each root once,
    /// every run on that commit, and `main` was moved to it by one update.
    pub async fn merged(&self, n: u64, names: &[&str]) {
        let record = self.record(n);
        let approved = record.approved.unwrap();
        let merge = approved.merge.unwrap();
        assert!(approved.merged);
        let created = self.created().await;
        assert!(created.contains(&merge), "{merge}: {created:?}");

        let mut ran = self.tofu().ran();
        // the day's drift plan, which saves none
        ran.retain(|r| !r.args.iter().any(|a| a == "-detailed-exitcode"));
        for verb in ["plan", "apply"] {
            let of = ran.iter().filter(|r| r.verb == verb);
            let of: Vec<&str> = of.map(super::roots_tofu::Ran::root).collect();
            assert_eq!(of, names, "{verb}");
        }
        let tokens = self.stand.tokens().await;
        let tokens = tokens["tokens"].as_array().unwrap().iter();
        let reads = tokens.flat_map(|t| t["reads"].as_array().unwrap());
        let tarballs = format!("GET /repos/{PLATFORM}/tarball/");
        let mut checkouts: Vec<&str> = reads
            .filter_map(|r| r["request"].as_str()?.strip_prefix(&tarballs))
            .collect();
        // the drift plan's
        checkouts.retain(|sha| *sha != record.base_sha);
        let runs = self.executions("root-run").len() + self.executions("root-apply").len();
        assert_eq!(checkouts, vec![merge.as_str(); runs]);

        assert_eq!(self.main().await, merge);
        let moved = self.read("/_stand/update-refs").await;
        assert_eq!(moved["calls"], 1, "{moved:#}");
        let pull = self.read(&format!("/repos/{PLATFORM}/pulls/{n}")).await;
        assert_eq!(pull["merged"], true, "{pull:#}");
        assert_eq!(pull["merge_commit_sha"], json!(merge));
        assert!(self.reply(n).await.contains(&merge));
    }

    /// The last plan set PR `n`'s reply offers.
    pub fn set(&self, n: u64) -> String {
        let sets = self.record(n).approved.expect("approved").sets;
        sets.last().expect("a plan set").id.clone()
    }

    /// Holds the test merge of PR `n` as GitHub does while it computes it
    /// (`pending`), or no more (`none`).
    pub async fn hold(&self, n: u64, hold: &str) {
        let path = format!("/_stand/repos/{PLATFORM}/pulls/{n}/test-merge");
        self.stand.on_fake(&path, &format!("hold={hold}")).await;
    }

    /// Merges PR `n` as a person does, by a squash, its event delivered: the
    /// commit that merge put on `main`.
    pub async fn merge_by_hand(&self, n: u64) -> String {
        let path = format!("/_stand/repos/{PLATFORM}/pulls/{n}/merge");
        self.github("POST", &path, json!({"merge_method": "squash"}))
            .await;
        let pull = self.read(&format!("/repos/{PLATFORM}/pulls/{n}")).await;
        self.deliver_pull("closed", &pull).await;
        pull["merge_commit_sha"].as_str().unwrap().to_owned()
    }

    /// [`PLATFORM`]'s one drift issue.
    pub async fn issue(&self) -> Value {
        let all = self.read(&format!("/repos/{PLATFORM}/issues")).await;
        let mut all = all.as_array().unwrap().clone();
        all.retain(|i| i["title"].as_str().unwrap().contains("drift"));
        let [issue] = all.try_into().expect("one drift issue");
        issue
    }

    /// Sandcastle's status on the commit `sha`, and its description.
    pub async fn status_on(&self, sha: &str) -> (String, String) {
        let path = format!("/repos/{PLATFORM}/commits/{sha}/status");
        let combined = self.read(&path).await;
        let all = combined["statuses"].as_array().unwrap();
        let ours = all.iter().find(|s| s["context"] == DRIFT_CONTEXT);
        let word = |key: &str| ours.expect("a status")[key].as_str().unwrap().to_owned();
        (word("state"), word("description"))
    }
}
