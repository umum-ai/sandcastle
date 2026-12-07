//! The reconciler's redelivery of failed GitHub deliveries (PRD §7.5),
//! against the fake GitHub served in this process on the test's clock:
//! `serve`'s router on a loopback port the test opens and closes, the fake
//! delivering to it and logging each attempt, and the product reading that
//! log as the App. A `guid` with a failed attempt and none delivered is
//! redelivered once per pass, by `serve`'s loop and by `sandcastle
//! reconcile`, across the log's pages and within its three days; the
//! receipts and replies admit a redelivered create once, with its
//! composition, and an old one after a newer is answered superseded.

use crate::{
    app_tokens::{ops_on, repos},
    comments_fake::{as_app, installation},
    common,
};

use std::{net::SocketAddr, sync::Arc};

use axum::{
    body::Body,
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
};
use common::{CONFIG, Harness, KEY, WEBHOOK_SECRET};
use http_body_util::BodyExt;
use sandcastle_core::{ops::Ops, staging::ResultBlock};
use sandcastle_local::fake_github::{BOT_LOGIN, USERS, router_with_app};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;

mod pages;
mod passes;

/// The fake GitHub, delivering to `serve`'s port, and `serve`'s Ops (as
/// the App: its bot and its delivery log), which the test starts and stops.
struct Stand {
    h: Harness,
    fake: axum::Router,
    ops: Arc<Ops>,
    serve: SocketAddr,
    /// The status of each delivery `serve` answered, as it answers.
    answers: mpsc::UnboundedReceiver<StatusCode>,
    answered: mpsc::UnboundedSender<StatusCode>,
    _control: tempfile::TempDir,
}

impl Stand {
    /// The stand with `serve` not started: its port closed, so a delivery
    /// finds nobody.
    async fn new() -> Self {
        let h = Harness::new();
        let control = tempfile::tempdir().unwrap();
        let file = control.path().join("demo/control/main/sandcastle.yaml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, CONFIG.replace("{instance}", &h.instance)).unwrap();
        let serve = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let serve = serve.local_addr().unwrap();
        let webhook_url = format!("http://{serve}/github/webhook");
        let fake = router_with_app(
            repos(Some(control.path())),
            None,
            Some(installation(webhook_url)),
            h.clock.clone(),
        );
        let github = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", github.local_addr().unwrap());
        tokio::spawn({
            let fake = fake.clone();
            async move { axum::serve(github, fake).await.unwrap() }
        });
        let github = Arc::new(as_app(&base, h.clock.clone()));
        let ops = Arc::new(ops_on(&h, &github).with_hooks(github));
        let (answered, answers) = mpsc::unbounded_channel();
        Self {
            h,
            fake,
            ops,
            serve,
            answers,
            answered,
            _control: control,
        }
    }

    /// Starts `serve`'s router on its port.
    async fn up(&self) {
        let listener = tokio::net::TcpListener::bind(self.serve).await.unwrap();
        let answered = self.answered.clone();
        let router = sandcastle_server::router(self.ops.clone(), KEY, None, Some(WEBHOOK_SECRET))
            .layer(from_fn(move |request: Request, next: Next| {
                let answered = answered.clone();
                async move {
                    let response = next.run(request).await;
                    answered.send(response.status()).unwrap();
                    response
                }
            }));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    }

    /// The next `n` statuses `serve` answered, sorted.
    async fn answered(&mut self, n: usize) -> Vec<StatusCode> {
        let mut statuses = Vec::new();
        for _ in 0..n {
            statuses.push(self.answers.recv().await.unwrap());
        }
        statuses.sort();
        statuses
    }

    /// `body` posted on issue 1 as demo-agent: the comment's id.
    async fn comment(&self, body: &str) -> u64 {
        let request = Request::post("/repos/demo/hello/issues/1/comments")
            .header("authorization", format!("Bearer {}", USERS[0].1))
            .body(Body::from(json!({ "body": body }).to_string()))
            .unwrap();
        let created = self.fake.clone().oneshot(request).await.unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        json_of(created).await["id"].as_u64().unwrap()
    }

    /// The fake's log, newest first, once `done` holds of it (the fake
    /// delivers in the background).
    async fn log_when(&self, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        for _ in 0..100_000 {
            let request = Request::get("/_stand/hook-deliveries")
                .header("accept", "application/json")
                .body(Body::empty())
                .unwrap();
            let answer = self.fake.clone().oneshot(request).await.unwrap();
            let log: Vec<Value> = serde_json::from_value(json_of(answer).await).unwrap();
            if done(&log) {
                return log;
            }
            tokio::task::yield_now().await;
        }
        panic!("the fake's log never got there")
    }

    /// The log once it holds `n` entries.
    async fn log(&self, n: usize) -> Vec<Value> {
        self.log_when(|log| log.len() >= n).await
    }

    /// Switches the fake's API reads.
    async fn refuse_reads(&self, refused: bool) {
        let request = Request::post("/_stand/api-reads")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(format!("refused={refused}")))
            .unwrap();
        let switched = self.fake.clone().oneshot(request).await.unwrap();
        assert_eq!(switched.status(), StatusCode::OK);
    }

    /// A pass of `sandcastle reconcile`: the redeliveries it asked for.
    async fn reconcile(&self) -> Vec<String> {
        let lines = sandcastle_server::reconcile(&self.ops).await;
        lines
            .into_iter()
            .filter(|l| l.starts_with("redelivered"))
            .collect()
    }

    /// The bot's reply to comment `id` on issue 1: its body.
    async fn reply(&self, id: u64) -> String {
        let request = Request::get("/repos/demo/hello/issues/1/comments?per_page=100")
            .body(Body::empty())
            .unwrap();
        let listed = json_of(self.fake.clone().oneshot(request).await.unwrap()).await;
        let marker = sandcastle_core::replies::marker(&id.to_string());
        let replies: Vec<&Value> = listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["user"]["login"] == BOT_LOGIN)
            .filter(|c| c["body"].as_str().unwrap().ends_with(&marker))
            .collect();
        let [reply] = replies.as_slice() else {
            panic!("one reply to {id}: {listed:#}")
        };
        reply["body"].as_str().unwrap().to_owned()
    }

    /// Staging `name`: its block.
    fn staging(&self, name: &str) -> ResultBlock {
        self.ops.get(name).unwrap()
    }
}

async fn json_of(response: axum::response::Response) -> Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

/// The entries of `guid` in `log`.
fn of<'a>(log: &'a [Value], guid: &Value) -> Vec<&'a Value> {
    log.iter().filter(|e| e["guid"] == *guid).collect()
}

/// Asserts that `block` is seq 1 of a create composed of `hello` at the
/// requested ref `hello`, admitted once by comment `id`.
fn admitted_once(s: &Stand, name: &str, hello: &str, id: u64) {
    let block = s.staging(name);
    assert_eq!(block.seq, 1, "{block:?}");
    assert_eq!(block.composition["hello"].requested, hello);
    let receipt = s.h.receipt(&id.to_string());
    assert_eq!(receipt["surface"], "comment", "{receipt}");
}
