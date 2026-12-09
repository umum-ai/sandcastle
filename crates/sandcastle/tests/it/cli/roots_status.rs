//! A PR's roots with the CLI: `sandcastle roots <owner/repo#N>` reads them
//! as REST does, refused to a stranger as REST refuses it, and `sandcastle
//! apply <id>` of a set a newer set voided is refused `void_plan_set`.

use super::*;

use common::{
    root_plans::{FakePlans, RootStart},
    roots_world::{Branch, PLATFORM, RootsWorld},
};

/// A branch changing `network` and `app`, which follows it.
const NET_APP: Branch = Branch {
    name: "change-network-app",
    base: "main",
    files: &[
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
    ],
};

/// The demo accounts: in `allow`, a stranger, the approver.
const AGENT: usize = 0;
const STRANGER: usize = 1;
const APPROVER: usize = 2;

/// The CLI's variables for the demo account `user` of `w`.
fn as_user(w: &RootsWorld, dir: &tempfile::TempDir, user: usize) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("SANDCASTLE_URL".to_owned(), w.url.clone()),
        (TOKEN_DIR.to_owned(), dir.path().display().to_string()),
        ("SANDCASTLE_TOKEN".to_owned(), w.token(user)),
    ])
}

/// `GET /v1/roots/demo/hello/{n}` as `user`: its status and JSON.
async fn rest_status(w: &RootsWorld, user: usize, n: u64) -> (u16, Value) {
    let request = axum::http::Request::get(format!("/v1/roots/{PLATFORM}/{n}"))
        .header("authorization", format!("Bearer {}", w.token(user)))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, body) = common::send(w.f.router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// The one root run started that was not before.
fn new_start(w: &RootsWorld, before: usize) -> RootStart {
    let all = w.h.executor.roots.lock().unwrap().clone();
    assert_eq!(all.len(), before + 1, "{all:#?}");
    all[before].clone()
}

/// The set the reply of PR `n` offers to apply.
async fn offered(w: &RootsWorld, n: u64) -> String {
    let body = w.reply(n).await;
    let offer = "an approver applies them with `sandcastle apply ";
    let (_, rest) = body.split_once(offer).expect(&body);
    rest.split('`').next().unwrap().to_owned()
}

/// Opens a PR of [`NET_APP`], approves it and publishes `network`'s plan:
/// the PR and the set's id.
async fn network_planned(w: &mut RootsWorld, plans: &std::sync::Arc<FakePlans>) -> (u64, String) {
    let n = w.open(NET_APP.name).await;
    let id = w.id(n);
    w.comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    w.pass().await;
    let start = new_start(w, 0);
    let run = w.f.root_run(&w.h, &start, PLATFORM, plans);
    run.run(&start.run).await.unwrap().expect("its plan set");
    w.pass().await;
    (n, offered(w, n).await)
}

/// `sandcastle roots demo/hello#N` prints what REST answers, to an account
/// of `allow` and to the approver, between the approval and the first
/// plan's publication and after it.
#[tokio::test]
async fn roots_status_by_cli() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let dir = tempfile::tempdir().unwrap();
    let n = w.open(NET_APP.name).await;
    let id = w.id(n);
    w.comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    w.pass().await;
    let pr = format!("{PLATFORM}#{n}");
    for user in [AGENT, APPROVER] {
        let printed = cli(&w.h, as_user(&w, &dir, user), "", &["roots", &pr]).await;
        let printed = printed.yaml();
        assert_eq!(printed, rest_status(&w, user, n).await.1);
        assert_eq!(printed["approval"].as_str(), Some(id.as_str()));
        assert_eq!(printed["approved"], true);
        let states: Vec<&str> = (printed["roots"].as_array().unwrap().iter())
            .map(|r| r["state"].as_str().unwrap())
            .collect();
        assert_eq!(states, ["waiting_for_plan", "waiting_for_upstream"]);
    }
    let plans = FakePlans::new();
    let start = new_start(&w, 0);
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    let set = run.run(&start.run).await.unwrap().unwrap();
    w.pass().await;
    let printed = cli(&w.h, as_user(&w, &dir, AGENT), "", &["roots", &pr]).await;
    let printed = printed.yaml();
    assert_eq!(printed["roots"][0]["state"], "planned");
    assert_eq!(
        printed["sets"],
        json!([{"id": set, "state": "to_apply", "roots": ["network"]}])
    );
}

/// An account neither in `allow` nor an approver is refused the roots of a
/// PR over REST and by the CLI, as for the other reads, and learns nothing
/// of them.
#[tokio::test]
async fn roots_status_refused_to_a_stranger() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let dir = tempfile::tempdir().unwrap();
    let n = w.open(NET_APP.name).await;
    let refused = rest_status(&w, STRANGER, n).await;
    assert_eq!(refused.0, 401, "{refused:?}");
    let other = axum::http::Request::get("/v1/stagings")
        .header("authorization", format!("Bearer {}", w.token(STRANGER)))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, other) = common::send(w.f.router.clone(), other).await;
    assert_eq!(
        (status, serde_json::from_str::<Value>(&other).unwrap()),
        refused
    );
    let text = refused.1.to_string();
    assert!(
        !text.contains("network") && !text.contains(&w.id(n)),
        "{text}"
    );
    let pr = format!("{PLATFORM}#{n}");
    let out = cli(&w.h, as_user(&w, &dir, STRANGER), "", &["roots", &pr]).await;
    out.refused(&refused);
}

/// Once `app`'s set is published after `network`'s was applied, `sandcastle
/// apply` of `network`'s set is refused `void_plan_set` as REST refuses it,
/// and nothing more is applied; the command that applied it, retried,
/// answers its own admission.
#[tokio::test]
async fn roots_newer_plan_voids_older_sets_by_cli() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let dir = tempfile::tempdir().unwrap();
    let plans = FakePlans::new();
    let (n, first) = network_planned(&mut w, &plans).await;
    let args = ["apply", &first, "--request-id", "cli-apply-network"];
    let applied = cli(&w.h, as_user(&w, &dir, APPROVER), "", &args)
        .await
        .yaml();
    w.pass().await;
    let start = w.h.executor.applies.lock().unwrap()[0].clone();
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    assert!(run.apply(&start.run).await.unwrap());
    w.pass().await;
    let app = new_start(&w, 1);
    let run = w.f.root_run(&w.h, &app, PLATFORM, &plans);
    run.run(&app.run).await.unwrap().expect("app's plan set");
    w.pass().await;
    assert_eq!(offered(&w, n).await, app.run);

    let request = axum::http::Request::post(format!("/v1/plan-sets/{first}/apply"))
        .header("authorization", format!("Bearer {}", w.token(APPROVER)))
        .body(axum::body::Body::empty())
        .unwrap();
    let (status, rest) = common::send(w.f.router.clone(), request).await;
    let rest = (status, serde_json::from_str::<Value>(&rest).unwrap());
    assert_eq!(rest.1["code"], "void_plan_set", "{rest:?}");
    let out = cli(&w.h, as_user(&w, &dir, APPROVER), "", &["apply", &first]).await;
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.starts_with("void_plan_set: "), "{out:?}");
    let again = cli(&w.h, as_user(&w, &dir, APPROVER), "", &args)
        .await
        .yaml();
    assert_eq!(again, applied);
    w.pass().await;
    assert_eq!(w.h.executor.applies.lock().unwrap().len(), 1);
    assert_eq!(plans.applies().len(), 1);
}
