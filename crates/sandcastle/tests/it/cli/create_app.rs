//! `create-app` (docs/app.md) against the fake GitHub, served in the test's
//! process on the test's clock: the command as a stand prints it, its page
//! and GitHub's followed as the person's browser follows them, the code
//! carried back by GitHub's redirect alone.

use std::time::Duration;

use axum::{Form, Json, extract::Query, http::StatusCode, response::Redirect, routing::post};
use sandcastle_core::clock::{Clock, ManualClock, SystemClock};
use sandcastle_local::fake_github::{Stand as StandMode, USERS, router_with_stand};
use tokio::task::JoinHandle;

use super::*;
use crate::{
    common::app::{APP_KEY, demo_repos, installation},
    stack_lib::create_app::{CREDENTIAL, GCP_URL, Printed},
};

mod beside;
mod browser;
mod flow;
mod refusals;
mod written;

use browser::Web;

/// A GitHub served on a loopback listener.
struct Fake {
    base: String,
    clock: Arc<ManualClock>,
    /// Each request it was sent, `<method> <path>`.
    asked: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    /// `router` as GitHub, the command's clock at the time now: the local
    /// adapter signs on the system's.
    async fn of(router: impl FnOnce(Arc<ManualClock>) -> Router + Send) -> Self {
        let clock = Arc::new(ManualClock::new(SystemClock.now()));
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let record = asked.clone();
        let router = router(clock.clone()).layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let asked = format!("{} {}", request.method(), request.uri().path());
                record.lock().unwrap().push(asked);
                next.run(request)
            },
        ));
        let (listener, base) = listen().await;
        serve(listener, router);
        Self { base, clock, asked }
    }

    /// The fake GitHub with the stand's own App, in the Google Cloud stand's
    /// mode if `gcp`.
    async fn new(gcp: bool) -> Self {
        let hook = "http://127.0.0.1:9/github/webhook";
        Self::of(|clock| on_fake(demo_repos(None), gcp, hook, clock)).await
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// The fake GitHub of `repos` with the stand's own App, installed, delivering
/// to `hook` and signing users in.
fn on_fake(repos: Repos, gcp: bool, hook: &str, clock: Arc<ManualClock>) -> Router {
    let app = App {
        client_id: FAKE_CLIENT.into(),
        client_secret: FAKE_SECRET.into(),
    };
    let tokens = USERS.map(|(login, token)| format!("{login} {token}"));
    let stand = gcp.then(|| StandMode::new(CREDENTIAL.into(), &tokens.join("\n")).unwrap());
    let installed = installation(hook.into());
    router_with_stand(repos, Some(app), Some(installed), clock, stand)
}

/// Sends the browser back at once, as GitHub does after its creation page.
async fn sent_back(
    Query(query): Query<BTreeMap<String, String>>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Redirect {
    let manifest: Value = serde_json::from_str(&form["manifest"]).unwrap();
    let back = manifest["redirect_url"].as_str().unwrap();
    Redirect::to(&format!("{back}?code=the-code&state={}", query["state"]))
}

/// A GitHub that sends the browser back at once with the code `the-code`,
/// and answers its exchange with `status` and `app`.
async fn answering(status: u16, app: Value) -> Fake {
    let exchange = move || async move { (StatusCode::from_u16(status).unwrap(), Json(app)) };
    let router = Router::new()
        .route("/settings/apps/new", post(sent_back))
        .route("/app-manifests/the-code/conversions", post(exchange));
    Fake::of(|_| router).await
}

/// The App GitHub answers with, its key PKCS#8.
fn an_app() -> Value {
    json!({
        "id": 77,
        "slug": "an-app",
        "client_id": "Iv23.an-app",
        "client_secret": "the client secret",
        "webhook_secret": "the webhook secret",
        "pem": APP_KEY.0,
    })
}

/// A `create-app` running.
struct Running {
    out: Pipe,
    err: Pipe,
    wrote: tokio::sync::mpsc::UnboundedReceiver<()>,
    ended: JoinHandle<i32>,
}

impl Running {
    fn start(args: &[String], clock: &Arc<ManualClock>) -> Self {
        let ((out, wrote), (err, _)) = (Pipe::new(), Pipe::new());
        let cx = Context {
            vars: BTreeMap::new(),
            stdin: Box::new(std::io::empty()),
            stdout: Box::new(out.clone()),
            stderr: Box::new(err.clone()),
            clock: clock.clone(),
        };
        let ended = tokio::spawn(run(args.to_vec(), cx));
        Self {
            out,
            err,
            wrote,
            ended,
        }
    }

    /// The address of its page, once it printed it.
    async fn address(&mut self) -> String {
        loop {
            let text = self.out.text();
            let mut lines = text.split_inclusive('\n');
            let line = lines.find(|l| l.starts_with("http://127.0.0.1:") && l.ends_with('\n'));
            if let Some(line) = line {
                return line.trim_end().to_owned();
            }
            tokio::select! {
                _ = self.wrote.recv() => {}
                code = &mut self.ended => panic!("ended with {code:?}: {}", self.err.text()),
            }
        }
    }

    async fn end(self) -> Out {
        let code = self.ended.await.unwrap();
        Out {
            code,
            stdout: self.out.text(),
            stderr: self.err.text(),
        }
    }
}

/// The value of the argument `name` of `args`.
fn arg<'a>(args: &'a [String], name: &str) -> &'a str {
    let at = args.iter().position(|a| a == name).unwrap();
    &args[at + 1]
}

/// The App created by `args`, the person confirming GitHub's creation page
/// with `changed` in its form: the run, and the code GitHub sent back.
async fn created(
    fake: &Fake,
    web: &mut Web,
    args: &[String],
    changed: &[(&str, &str)],
) -> (Out, String) {
    let mut command = Running::start(args, &fake.clock);
    let local = web.open(&command.address().await).await;
    assert_eq!(local.status, 200, "{local:?}");
    let creation = web.submit(&local, &[]).await;
    assert_eq!(creation.status, 200, "{creation:?}");
    let told = web.submit(&creation, changed).await;
    assert_eq!(told.status, 200, "{told:?}");
    assert!(told.body.contains("this window can be closed"), "{told:?}");
    let code = query_of(told.url.as_str())["code"].clone();
    (command.end().await, code)
}

/// GitHub's answer to `GET /app` with a JWT of the App `id` signed by `key`,
/// as the client signs it.
async fn app_of(fake: &Fake, id: &str, key: &str) -> (u16, Value) {
    let now = fake.clock.now().as_secs();
    let claims = json!({"iss": id, "iat": now - 60, "exp": now + 540});
    let header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(key.as_bytes()).unwrap();
    let jwt = jsonwebtoken::encode(&header, &claims, &key).unwrap();
    let request = http().get(format!("{}/app", fake.base)).bearer_auth(jwt);
    let answer = request.send().await.unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

/// The command for the instance at [`GCP_URL`] on `fake`, its files going to
/// `dir` by the option `target`.
fn target(fake: &Fake, target: &str, dir: &Path) -> Vec<String> {
    let dir = dir.to_str().unwrap();
    let args = [
        "create-app",
        "--url",
        GCP_URL,
        "--name",
        "an App",
        target,
        dir,
        "--github-api",
        &fake.base,
        "--github-web",
        &fake.base,
    ];
    args.map(str::to_owned).to_vec()
}

/// Asserts that `out` shows none of `secrets`, nor a line of a key.
fn hides(out: &Out, secrets: &[&str]) {
    for secret in secrets.iter().flat_map(|secret| secret.lines()) {
        assert!(!secret.is_empty());
        assert!(!out.stdout.contains(secret), "{secret} in {out:?}");
        assert!(!out.stderr.contains(secret), "{secret} in {out:?}");
    }
}
