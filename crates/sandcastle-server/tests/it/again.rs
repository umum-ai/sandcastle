//! The reads of GitHub a staging's run asks again (`docs/builds.md`, "The
//! reads of a run"), in whole stagings: the run on the real client, as the
//! App, against the fake GitHub over HTTP. A short fault of any of them
//! changes nothing of the run but that one request; one that goes on fails
//! the step, and no address GitHub redirected to is shown.

use crate::common;

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    extract::Request,
    http::header,
    middleware::{Next, from_fn},
    response::Response,
};
use common::{
    Extra, Harness, OnFake, as_app, call,
    meets::{Instead, Meets, elsewhere, shows_no_address},
};
use sandcastle_core::{
    ops::Converge,
    staging::{ResultBlock, StagingError, Status},
};
use sandcastle_github::HttpGitHub;
use serde_json::json;
use tower::ServiceExt;

/// How a read that went on failing ends.
const USED_UP: &str = "asked 6 times, the last time: ";

/// The way from the run to the fake.
#[derive(Default)]
struct Way {
    /// Each request of the API that came (not the downloads it redirected
    /// to): its method and path.
    asked: Mutex<Vec<String>>,
    /// What a request meets instead of its answer.
    meets: Meets,
}

impl Way {
    async fn pass(self: Arc<Self>, request: Request, next: Next) -> Response {
        if let Some(answer) = elsewhere(request.uri()) {
            return answer;
        }
        if request.uri().path().starts_with("/codeload/") {
            return next.run(request).await;
        }
        let line = format!("{} {}", request.method(), request.uri().path());
        self.asked.lock().unwrap().push(line.clone());
        match self.meets.met(&line) {
            None => next.run(request).await,
            Some(met) => met,
        }
    }
}

/// The create of `aa`, admitted on the fake, its execution not run yet.
struct World {
    h: Harness,
    f: OnFake,
    way: Arc<Way>,
}

impl World {
    /// With the branch `stack` of `demo/infra` as its default: its `main` is
    /// trusted, and `remote-pinned` calls a module of `demo/modules`.
    async fn new(stack: &str) -> Self {
        let (h, way) = (Harness::new(), Arc::<Way>::default());
        let layer = way.clone();
        let extra = Extra {
            config: Some(Box::new(|text| {
                text.replace("repos: [", "repos: [demo/modules, ")
            })),
            gateway: Some(Box::new(move |fake: Router| {
                fake.layer(from_fn(move |r: Request, next: Next| {
                    layer.clone().pass(r, next)
                }))
            })),
            ..Extra::default()
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let f = OnFake::serve_with(&h, h.settings.clone(), listener, extra).await;
        let default = Request::post("/_stand/repos/demo/infra/default-branch")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(format!("branch={stack}")))
            .unwrap();
        assert_eq!(f.fake.clone().oneshot(default).await.unwrap().status(), 200);
        let create = call(f.router.clone(), "create_staging", json!({"name": "aa"}));
        create.await.unwrap();
        way.asked.lock().unwrap().clear();
        Self { h, f, way }
    }

    /// The execution on `github`, to its end.
    async fn run_on(&self, github: HttpGitHub) -> anyhow::Result<ResultBlock> {
        let id = self.h.executor.last("aa");
        let converge = Converge {
            github: Arc::new(github),
            ..self.h.converge_as(&id)
        };
        Box::pin(self.h.driven(converge.run("aa", 1))).await
    }

    /// The execution on a client of its own, as its process has: no
    /// installation found yet and no token minted.
    async fn run(&self) -> ResultBlock {
        let github = as_app(&self.f.base, self.h.clock.clone());
        self.run_on(github).await.unwrap()
    }

    fn asked(&self) -> Vec<String> {
        self.way.asked.lock().unwrap().clone()
    }

    /// How many executions were started, builds submitted and applies run.
    fn made(&self) -> [usize; 3] {
        let builds = self.h.builder.builds.lock().unwrap().len();
        let applies = self.h.iac.applies.lock().unwrap().len();
        [self.h.executor.starts().len(), builds, applies]
    }
}

/// Whether the run only reads with `request`: all but the mint of a token.
fn reads(request: &str) -> bool {
    request.starts_with("GET ")
}

/// The run of a create on the stack `stack`, then again with each of its
/// reads met by one 503: it ends as without, asks GitHub for the same and
/// that read once more.
async fn each_read_met_once(stack: &str, status: Status, named: &[&str]) {
    let w = World::new(stack).await;
    let (plain, made, all) = (w.run().await, w.made(), w.asked());
    assert_eq!(plain.status, status, "{:?}", plain.error);
    for name in named {
        assert!(all.iter().any(|r| r.starts_with(name)), "{name}: {all:#?}");
    }
    for (at, read) in all.iter().enumerate().filter(|(_, r)| reads(r)) {
        if all[..at].contains(read) {
            continue;
        }
        let w = World::new(stack).await;
        w.way.meets.set(read, 1, Instead::Status(503));
        let met = w.run().await;
        assert_eq!(met.status, status, "{read}: {:?}", met.error);
        assert_eq!(met.composition, plain.composition, "{read}");
        assert_eq!(met.approval, plain.approval, "{read}");
        assert_eq!(w.made(), made, "{read}");
        let mut want = all.clone();
        want.insert(at, read.clone());
        assert_eq!(w.asked(), want, "{read}");
    }
}

#[tokio::test]
async fn one_fault_of_any_read_of_github_leaves_the_create_ready_with_one_start_build_and_apply() {
    let named = [
        "GET /repos/demo/infra/installation",
        "POST /app/installations/",
        "GET /repos/demo/infra/tarball/",
        "GET /repos/demo/web/tarball/",
        "GET /repos/demo/hello/tarball/",
    ];
    each_read_met_once("main", Status::Ready, &named).await;
}

#[tokio::test]
async fn one_fault_of_any_read_of_github_leaves_the_approval_as_it_is() {
    let named = [
        "GET /repos/demo/modules/commits/",
        "GET /repos/demo/modules/tarball/",
        "GET /repos/demo/infra",
        "GET /repos/demo/modules",
    ];
    each_read_met_once("remote-pinned", Status::AwaitingApproval, &named).await;
}

#[tokio::test]
async fn an_archive_that_goes_on_failing_fails_its_step_and_shows_no_address_it_was_sent_to() {
    for (repo, step, instead, said, times) in [
        ("demo/infra", "trust", Instead::Breaks, USED_UP, 6),
        ("demo/hello", "build", Instead::Answers(503), USED_UP, 6),
        // refused, it is not asked again
        (
            "demo/hello",
            "build",
            Instead::Answers(403),
            "403 Forbidden",
            1,
        ),
    ] {
        let w = World::new("main").await;
        let archive = format!("GET /repos/{repo}/tarball/");
        w.way.meets.set(&archive, usize::MAX, instead);
        assert_eq!(w.run().await.status, Status::Failed, "{repo}");
        let result = w.h.get("aa").await.unwrap();
        let error: StagingError = serde_json::from_value(result["error"].clone()).unwrap();
        assert_eq!(error.step, step);
        assert!(error.message.contains(said), "{}", error.message);
        assert!(error.message.contains(repo), "{}", error.message);
        let asked = w.asked().iter().filter(|r| r.starts_with(&archive)).count();
        assert_eq!(asked, times);
        let (status, _, output) = w.h.open(&error.links[0]).await;
        assert_eq!(status, 200);
        for text in [result.to_string(), output] {
            shows_no_address(&text);
        }
    }
}

/// The App's token revoked midway: one more is minted, and the archive asked
/// once more with it.
#[tokio::test]
async fn an_archive_refused_the_apps_token_is_asked_once_more_with_a_fresh_one() {
    let w = World::new("main").await;
    let archive = "GET /repos/demo/infra/tarball/";
    w.way.meets.set(archive, 1, Instead::Status(401));
    let result = w.run().await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let asked = w.asked();
    let mint = "POST /app/installations/1/access_tokens";
    assert_eq!(
        (asked[1].as_str(), asked[3].as_str()),
        (mint, mint),
        "{asked:#?}"
    );
    assert!(
        asked[2].starts_with(archive) && asked[4] == asked[2],
        "{asked:#?}"
    );
    assert_eq!(asked.iter().filter(|r| *r == mint).count(), 2);
}

/// An execution that holds one token of its own, refused by GitHub: the run
/// ends as a crash, so that the next start comes with another token.
#[tokio::test]
async fn a_refused_token_ends_the_execution_at_once_and_fails_nothing() {
    let w = World::new("main").await;
    let repos = w.h.executor.repos.lock().unwrap()[0].clone();
    let github = HttpGitHub::new(&w.f.base).with_token(Some("revoked".into()), repos);
    let e = format!("{:#}", w.run_on(github).await.unwrap_err());
    assert!(e.contains("401"), "{e}");
    assert_eq!(w.asked().len(), 1, "{:?}", w.asked());
    let now = w.h.get("aa").await.unwrap();
    assert_eq!(now["status"], "converging", "{now}");
}
