//! A change to the stack's local module alone on `gcp` settings: the stack
//! is fetched whole at its new commit, its closure reaches the module, so
//! the next seq waits for an approval listing the module alone, linked from
//! the commit approved first, which restarts it to `ready`.

use axum::body::Body;
use http_body_util::BodyExt;
use sandcastle_core::{faults::Faults, staging::Status};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::gcp_world::{
    CONFIG, Stand,
    walk::{approve, create, ready},
};

const NAME: &str = "first";

/// Moves `demo/infra-gcp`'s default branch to `module-change`, whose tree
/// differs from `main`'s in `modules/run` alone: its new SHA.
async fn move_to_module_change(stand: &Stand) -> String {
    let request = axum::http::Request::post("/_stand/repos/demo/infra-gcp/default-branch")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("branch=module-change"))
        .unwrap();
    let answer = stand.fake.clone().oneshot(request).await.unwrap();
    assert_eq!(answer.status(), 200);
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    let moved: Value = serde_json::from_slice(&body).unwrap();
    moved["sha"].as_str().unwrap().to_owned()
}

/// Ready; the stack repository's default branch moves to a commit changing
/// its local module alone; the next seq waits for an approval of the stack
/// at that commit, `modules/run` among its directories; the approval
/// restarts that same seq, which is `ready` with no new build.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_to_the_stacks_local_module_alone_waits_for_approval() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let sha = move_to_module_change(&stand).await;

    let waiting = create(&stand, &serve, NAME, json!({})).await;
    assert_eq!(
        (waiting.seq, waiting.status),
        (2, Status::AwaitingApproval),
        "{waiting:?}"
    );
    let approval = waiting.approval.unwrap();
    let [stack] = approval.components.as_slice() else {
        panic!("{approval:?}")
    };
    assert_eq!(stack.repo, "demo/infra-gcp");
    // the module alone, from the commit its first seq approved
    let [run] = stack.directories.as_slice() else {
        panic!("{stack:?}")
    };
    assert_eq!(run.path, "modules/run");
    let store = &*serve.ops.store;
    let approved = sandcastle_core::trust::last(store, "demo/infra-gcp", "modules/run");
    let approved = approved.unwrap().expect("modules/run approved").commit;
    let compare = format!("/demo/infra-gcp/compare/{approved}...{sha}");
    assert!(run.diff_url.ends_with(&compare), "{run:?}");
    assert!(stack.remote_modules.is_empty(), "{stack:?}");
    // the fake GitHub answers the link with the module's change
    let path = run.diff_url.split_once("://").unwrap().1;
    let path = &path[path.find('/').unwrap()..];
    let request = axum::http::Request::get(path).body(Body::empty()).unwrap();
    let page = stand.fake.clone().oneshot(request).await.unwrap();
    assert_eq!(page.status(), 200);
    let page = page.into_body().collect().await.unwrap().to_bytes();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("1 changed file of"), "{page}");
    assert!(page.contains("<h2>modules/run/main.tf</h2>"), "{page}");
    assert!(
        page.contains("<pre class=\"diff\">+ # module-change"),
        "{page}"
    );

    let (answer, restarted) = approve(&stand, &serve, &approval.id).await;
    assert_eq!(
        answer["restarted"],
        json!([{"name": NAME, "seq": 2}]),
        "{answer:#}"
    );
    assert_eq!(
        (restarted.seq, restarted.status),
        (2, Status::Ready),
        "{restarted:?}"
    );
    assert!(!restarted.builds["hello"].built, "{restarted:?}");
    assert_eq!(stand.google.build.builds().len(), 1);
}
