//! Two installations at `approve-config` on `gcp`: the control repository's
//! default branch moved to a config whose repositories span the App's two
//! installations, a pass pends it with no problems (the pass asks GitHub
//! nothing of installations); `approve-config` asks GitHub as the App and
//! refuses it `config_problems`, naming each installation, over REST, the
//! CLI and a comment alike: the current config stays, nothing starts.

use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Arc, Mutex},
};

use axum::{body::Body, extract::Request};
use http_body_util::BodyExt;
use sandcastle::cli::{Context, TOKEN_DIR, run};
use sandcastle_core::{clock::Clock, config::config_id, faults::Faults, staging::rfc3339};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::gcp_world::{
    APPROVER, CONFIG, Serve, Stand, TWO_INSTALLATIONS, exchange, rest, two_installations,
};

/// What the refusal says of the installations.
const SPAN: &str = "its repositories span 2 installations of the GitHub App, and an \
                    execution's token reads one: installation 1 holds demo/infra-gcp, \
                    demo/hello; installation 2 holds demo-second/hello";

/// `serve` with the two-installation config pending after a pass: its id.
async fn pending(stand: &Stand) -> (Serve, String) {
    let serve = stand.serve(Faults::default());
    let path = "/_stand/repos/demo/control/default-branch";
    let moved = stand
        .on_fake(path, &format!("branch={TWO_INSTALLATIONS}"))
        .await;
    assert_eq!(moved["default_branch"], TWO_INSTALLATIONS, "{moved}");
    sandcastle_server::reconcile(&serve.ops).await;
    (serve, config_id(two_installations().as_bytes()))
}

/// The current config is still [`CONFIG`], the pending one still pending,
/// and no execution was started.
async fn unchanged(stand: &Stand, serve: &Serve, token: &str, id: &str) {
    let (_, configs) = rest(&serve.router, "GET", "/v1/config", token, Value::Null).await;
    assert_eq!(configs["current"]["id"], config_id(CONFIG.as_bytes()));
    assert_eq!(configs["pending"]["id"], id, "{configs:#}");
    assert_eq!(stand.google.run.executions().len(), 0, "nothing started");
}

/// `GET /v1/config` shows the pending config without problems; `POST
/// /v1/config/{id}` refuses it 422 `config_problems`, naming both
/// installations and their repositories.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approve_config_over_rest_refuses_a_config_spanning_two_installations() {
    let stand = Stand::new(CONFIG).await;
    let (serve, id) = pending(&stand).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let router = &serve.router;
    let (status, configs) = rest(router, "GET", "/v1/config", &approver, Value::Null).await;
    assert_eq!(status, 200, "{configs}");
    assert_eq!(configs["pending"]["id"], id, "{configs:#}");
    assert_eq!(configs["pending"]["problems"], json!([]), "{configs:#}");

    let path = format!("/v1/config/{id}");
    let (status, refused) = rest(router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["code"], "config_problems");
    let expected = format!("the config {id} has problems, and is not approved: {SPAN}");
    assert_eq!(refused["message"], expected);
    unchanged(&stand, &serve, &approver, &id).await;
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The CLI against `url` with the token directory `tokens` and `stdin`:
/// its exit code, standard output and standard error.
pub async fn cli(
    stand: &Stand,
    url: &str,
    tokens: &str,
    stdin: &str,
    args: &[&str],
) -> [String; 3] {
    let (stdout, stderr) = (Buffer::default(), Buffer::default());
    let cx = Context {
        vars: BTreeMap::from([
            ("SANDCASTLE_URL".into(), url.into()),
            (TOKEN_DIR.into(), tokens.into()),
        ]),
        stdin: Box::new(std::io::Cursor::new(stdin.as_bytes().to_vec())),
        stdout: Box::new(stdout.clone()),
        stderr: Box::new(stderr.clone()),
        clock: stand.clock.clone(),
    };
    let code = run(args.to_vec(), cx).await;
    let text = |b: &Buffer| String::from_utf8(b.0.lock().unwrap().clone()).unwrap();
    [code.to_string(), text(&stdout), text(&stderr)]
}

/// `sandcastle approve-config <id>` of the approver prints the refusal REST
/// answers, `config_problems: …`, and exits 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approve_config_from_the_cli_refuses_a_config_spanning_two_installations() {
    let stand = Stand::new(CONFIG).await;
    let (serve, id) = pending(&stand).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(axum::serve(listener, serve.router.clone()).into_future());
    let dir = tempfile::tempdir().unwrap();
    let tokens = dir.path().to_str().unwrap();
    let login = ["login", "--github-token"];
    let [code, _, err] = cli(&stand, &url, tokens, &format!("{APPROVER}\n"), &login).await;
    assert_eq!(code, "0", "{err}");

    let out = cli(&stand, &url, tokens, "", &["approve-config", &id]).await;
    let message = format!("the config {id} has problems, and is not approved: {SPAN}");
    let expected = [
        "1".into(),
        String::new(),
        format!("config_problems: {message}\n"),
    ];
    assert_eq!(out, expected);
    let approver = exchange(&serve.router, APPROVER).await;
    unchanged(&stand, &serve, &approver, &id).await;
}

/// `sandcastle approve-config <id>` in a comment of the approver is
/// answered, in the bot's reply, with the same refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approve_config_by_comment_refuses_a_config_spanning_two_installations() {
    let stand = Stand::new(CONFIG).await;
    let (serve, id) = pending(&stand).await;
    let user = json!({"login": "demo-approver", "id": 3, "type": "User"});
    let at = rfc3339(std::time::Duration::from_secs(stand.clock.now().as_secs()));
    let line = format!("sandcastle approve-config {id}");
    let event = json!({
        "action": "created",
        "issue": {"number": 1, "title": "Try Sandcastle", "state": "open", "user": user},
        "comment": {"id": 9001, "body": line, "user": user, "created_at": at},
        "repository": {"full_name": "demo/hello", "name": "hello"},
        "sender": user,
        "installation": {"id": 1},
    });
    let body = serde_json::to_vec(&event).unwrap();
    let request = Request::post(sandcastle_server::WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header(
            "x-hub-signature-256",
            sandcastle_core::webhook::signature(b"hook", &body),
        )
        .body(Body::from(body))
        .unwrap();
    let answer = serve.router.clone().oneshot(request).await.unwrap();
    assert_eq!(answer.status(), 202);

    let read = Request::get("/repos/demo/hello/issues/1/comments")
        .body(Body::empty())
        .unwrap();
    let comments = stand.fake.clone().oneshot(read).await.unwrap();
    let comments = comments.into_body().collect().await.unwrap().to_bytes();
    let comments: Value = serde_json::from_slice(&comments).unwrap();
    let reply = comments.as_array().unwrap().last().unwrap();
    assert_eq!(reply["user"]["type"], "Bot", "{comments:#}");
    let reply = reply["body"].as_str().unwrap();
    assert!(reply.contains("(`config_problems`)"), "{reply}");
    assert!(reply.contains(SPAN), "{reply}");
    let approver = exchange(&serve.router, APPROVER).await;
    unchanged(&stand, &serve, &approver, &id).await;
}
