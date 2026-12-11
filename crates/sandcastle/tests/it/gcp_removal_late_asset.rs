//! A late asset on `gcp` settings: an asset bundle Cloud Build publishes
//! after its staging was destroyed, a removal pass having run while its
//! tag was still absent, leaves no artifact, no `builds/` entry and no tag
//! once the passes after the publication ran.

use sandcastle_core::{faults::Faults, staging::Status};
use sandcastle_gcp::double::faults::{Asked, Fault};
use serde_json::{Value, json};

use crate::gcp_removal::{launched, launches, left};
use crate::gcp_world::{
    APPROVER, IMAGES, PROJECT, SOURCE, Stand,
    assets::SITE,
    exchange, rest,
    secrets::{TOKEN_SECRET, built_with},
    walk::{approve, create, destroyed, last_execution, pass, repeating},
};

const NAME: &str = "first";
/// The package of `first`'s first incarnation.
const PACKAGE: &str = "assets-first-1";
const NONE: [String; 0] = [];

/// The versions and tags of [`PACKAGE`].
fn of_package(stand: &Stand) -> (Vec<String>, Vec<String>) {
    let ours = |t: &String| t.starts_with(&format!("{IMAGES}/{PACKAGE}"));
    let versions = stand.google.artifacts.versions().into_iter();
    let tags = stand.google.artifacts.tags().into_keys();
    (versions.filter(ours).collect(), tags.filter(ours).collect())
}

/// The staged contexts and the token secret's enabled versions.
fn kept(stand: &Stand) -> (usize, usize) {
    let versions = stand.google.secrets.versions(PROJECT, TOKEN_SECRET);
    let enabled = versions.iter().filter(|(s, _)| s == "ENABLED").count();
    (stand.google.names(SOURCE).len(), enabled)
}

/// The approved create's asset build held on Cloud Build, its execution
/// cancelled and the staging destroyed; a pass while the bundle is not
/// published launches the remover, which keeps the claim; Cloud Build then
/// publishes it, and the remover the next pass launches deletes it with
/// its claim.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_removal_late_asset_leaves_no_artifact_entry_or_tag() {
    let stand = Stand::new(SITE).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    stand.google.build.hold_builds();
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{}", waiting.approval.unwrap().id);
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    // its build's poll, and its lease's renewal; then it is cancelled
    stand.clock.until_sleeping(2).await;
    stand.cancel(&last_execution(&stand)).await;
    destroyed(&stand, &serve, NAME).await;
    let build = stand.google.build.builds()[0].clone();
    assert_eq!(build["status"], "WORKING", "{build:#}");
    let tag = format!("{IMAGES}/{PACKAGE}:{}", build["tags"][0].as_str().unwrap());

    let lines = pass(&stand).await;
    launched(&lines);
    stand.removed().await.lines.unwrap();
    let keys = left(&stand);
    assert!(
        matches!(&keys[..], [k] if k.starts_with("builds/")),
        "{keys:?}"
    );
    assert_eq!(of_package(&stand), (vec![], vec![]));

    stand
        .google
        .build
        .finish(build["id"].as_str().unwrap(), "SUCCESS");
    let (versions, tags) = of_package(&stand);
    assert_eq!((versions.len(), tags), (1, vec![tag]));
    launched(&pass(&stand).await);
    let said = stand.removed().await.lines.unwrap();
    assert_eq!(of_package(&stand), (vec![], vec![]), "{said:#?}");
    assert_eq!(left(&stand), NONE, "{said:#?}");
    let lines = pass(&stand).await;
    assert!(!launches(&lines), "{lines:#?}");
}

/// The approved create's asset build, with `builder-access-token`, held on
/// Cloud Build, its polls answered `503` until none is made any more: its
/// end unknown, the execution fails `build` and keeps the claim, the staged context and the
/// token's version for the queued build. Destroyed, a pass keeps them while
/// the build is queued; once Cloud Build publishes the bundle, the remover
/// the next pass launches deletes the context, the version, the artifact,
/// its tag and the claim.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_removal_late_asset_whose_poll_failed_leaves_nothing() {
    let config = built_with(SITE, "site", "access", "access: builder-access-token");
    let stand = Stand::new(&config).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    stand.google.build.hold_builds();
    let faults = &stand.google.faults;
    faults.meet(Asked::Build, Fault::Status(503), usize::MAX);
    let approval = waiting.approval.unwrap();
    let approved = approve(&stand, &serve, &approval.id);
    let failed = repeating(&stand, approved).await.1;
    assert_eq!(failed.status, Status::Failed, "{failed:?}");
    let error = failed.error.unwrap();
    assert_eq!(error.step, "build", "{error:?}");
    let build = stand.google.build.builds()[0]["id"].clone();
    let polled = format!(
        "reading the Cloud Build build {}: asked ",
        build.as_str().unwrap()
    );
    assert!(error.message.contains(&polled), "{}", error.message);
    assert!(
        error.message.contains("the last time: answered 503"),
        "{}",
        error.message
    );
    let polls = faults
        .asked()
        .iter()
        .filter(|a| **a == Asked::Build)
        .count();
    assert!(polls > 2, "{polls}");
    faults.meet(Asked::Build, Fault::Status(503), 0);
    assert_eq!(kept(&stand), (1, 1), "the queued build keeps its inputs");
    destroyed(&stand, &serve, NAME).await;
    let build = stand.google.build.builds()[0].clone();
    assert_eq!(build["status"], "QUEUED", "{build:#}");

    launched(&pass(&stand).await);
    stand.removed().await.lines.unwrap();
    assert!(
        matches!(&left(&stand)[..], [k] if k.starts_with("builds/")),
        "the claim stays"
    );
    assert_eq!(kept(&stand), (1, 1));

    stand
        .google
        .build
        .finish(build["id"].as_str().unwrap(), "SUCCESS");
    assert_eq!(of_package(&stand).0.len(), 1);
    launched(&pass(&stand).await);
    let said = stand.removed().await.lines.unwrap();
    assert_eq!(of_package(&stand), (vec![], vec![]), "{said:#?}");
    assert_eq!(left(&stand), NONE, "{said:#?}");
    assert_eq!(kept(&stand), (0, 0), "{said:#?}");
}

/// The approved create's asset build, with `builder-access-token`, refused
/// by Cloud Build (`403`): no build exists, so the execution fails `build`
/// and removes at once the staged context and the version it minted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_refused_build_keeps_no_context_or_token_version() {
    let config = built_with(SITE, "site", "access", "access: builder-access-token");
    let stand = Stand::new(&config).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    stand.google.build.deny();
    let failed = approve(&stand, &serve, &waiting.approval.unwrap().id)
        .await
        .1;
    assert_eq!(failed.status, Status::Failed, "{failed:?}");
    assert_eq!(stand.google.build.builds(), [] as [Value; 0]);
    let versions = stand.google.secrets.versions(PROJECT, TOKEN_SECRET);
    assert_eq!(versions.len(), 1, "one version was minted: {versions:?}");
    assert_eq!(kept(&stand), (0, 0));
}
