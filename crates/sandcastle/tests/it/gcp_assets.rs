//! Asset services on `gcp` settings: the Cloud Build build of a service
//! whose output is `assets` publishes the asset bundle itself, at the
//! attempt's tag in the incarnation's package of the images repository; the
//! stack is given its files as a directory, pulled by digest.

use std::collections::BTreeSet;

use sandcastle_core::{faults::Faults, ops::POLL, staging::Status};
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, IMAGES, REGION, Stand,
    assets::{SITE, TARGET, files},
    exchange, rest,
    tofu::Applied,
    walk::{create, destroyed, events, last_execution, pass, restarted},
};

const NAME: &str = "first";
/// The incarnation of `first`'s first create.
const INC: &str = "first-1";
const NONE: [String; 0] = [];
const NONE_SAID: [&String; 0] = [];

/// The asset build submitted to Cloud Build: its attempt (its first tag),
/// after checking that it exports the target stage and publishes at that
/// attempt's tag in the incarnation's package.
fn published_at_its_attempt(build: &Value) -> String {
    let attempt = build["tags"][0].as_str().unwrap().to_owned();
    assert_eq!(build["tags"][1], format!("assets-{INC}"), "{build:#}");
    let args = build["steps"][0]["args"].as_array().unwrap();
    let target = args.iter().skip_while(|a| *a != "--target").nth(1);
    assert_eq!(target, Some(&Value::from(TARGET)), "{build:#}");
    let publish = build["steps"][1]["args"].as_array().unwrap();
    let destination = format!("{IMAGES}/assets-{INC}:{attempt}");
    assert_eq!(publish.last(), Some(&Value::from(destination)), "{build:#}");
    attempt
}

/// The stack's one apply.
fn the_one_apply(stand: &Stand) -> Applied {
    let seen = stand.tofu.applies.lock().unwrap().clone();
    let [one] = seen.as_slice() else {
        panic!("{seen:#?}")
    };
    one.clone()
}

/// A create over MCP of a staging whose one service builds an asset bundle
/// is ready: the build published the bundle at the attempt's tag, the
/// result names its reference by digest in the incarnation's package, and
/// the stack's apply got the stage's files, byte for byte, as a directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_asset_build_reaches_the_stack() {
    let stand = Stand::new(SITE).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let result = stand.create_over_mcp(&serve, NAME).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let said = format!("{result:?}");
    assert!(!said.contains("Registry"), "{said}");

    let builds = stand.google.build.builds();
    let [build] = builds.as_slice() else {
        panic!("{builds:#?}")
    };
    published_at_its_attempt(build);
    let site = &result.builds["site"];
    assert!(site.built, "{site:?}");
    let project_repo = IMAGES.split_once('/').unwrap().1;
    let reference = format!(
        "{REGION}-docker.pkg.dev/{project_repo}/assets-{INC}@{}",
        site.digest
    );
    assert!(site.digest.starts_with("sha256:"), "{site:?}");
    assert_eq!(site.reference.as_deref(), Some(reference.as_str()));

    let applied = the_one_apply(&stand);
    assert!(applied.images.is_empty(), "{applied:?}");
    assert_eq!(applied.assets["site"], files());
}

/// Where the asset build's execution is stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stopped {
    /// While its build runs on Cloud Build.
    WhileRunning,
    /// Once its build ended `SUCCESS`, before it recorded the asset.
    AfterSuccess,
}

/// The approved create's execution stopped as `stopped` says while its
/// asset build is held on Cloud Build; the pass's start takes the claim
/// over, resolves the build's bundle by the attempt's tag (waiting for the
/// build while it runs) and is ready with the stage's files, nothing
/// submitted again.
async fn recovered(stopped: Stopped) {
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
    // its build's poll, and its lease's renewal
    stand.clock.until_sleeping(2).await;
    let builds = stand.google.build.builds();
    let [build] = builds.as_slice() else {
        panic!("{builds:#?}")
    };
    assert_eq!(build["status"], "WORKING", "{build:#}");
    published_at_its_attempt(build);
    let id = build["id"].as_str().unwrap().to_owned();
    let stopped_one = last_execution(&stand);
    stand.freeze(&stopped_one).await;
    if stopped == Stopped::AfterSuccess {
        stand.google.build.finish(&id, "SUCCESS");
    }
    stand.cancel(&stopped_one).await;

    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &stopped_one, 2), "{lines:#?}");
    if stopped == Stopped::WhileRunning {
        // the start polls the build it took over, and renews its lease
        stand.clock.until_sleeping(2).await;
        stand.google.build.finish(&id, "SUCCESS");
        stand.clock.advance(POLL);
    }
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{stopped:?}: {result:?}");

    let builds = stand.google.build.builds();
    assert_eq!(builds.len(), 1, "{stopped:?}: submitted again: {builds:#?}");
    assert_eq!(builds[0]["results"]["images"], json!([]), "{:#}", builds[0]);
    let tags = stand.google.artifacts.tags();
    let attempt = builds[0]["tags"][0].as_str().unwrap();
    let tag = format!("{IMAGES}/assets-{INC}:{attempt}");
    assert_eq!(
        tags.get(&tag),
        Some(&result.builds["site"].digest),
        "{tags:#?}"
    );
    let taken = (events(&serve, NAME, 1).await.into_iter())
        .find(|e| e["event"] == "claim_taken")
        .expect("the claim was taken over");
    assert_eq!(taken["holder"], json!(stopped_one), "{taken:#}");
    let applied = the_one_apply(&stand);
    assert_eq!(applied.assets["site"], files(), "{stopped:?}");
}

/// An execution stopped while its asset build runs, or once it ended
/// `SUCCESS` before the asset was recorded: its successor takes the claim
/// over and finds the bundle by the attempt's tag, never building again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_asset_build_is_recovered_not_rebuilt() {
    recovered(Stopped::WhileRunning).await;
    recovered(Stopped::AfterSuccess).await;
}

/// [`SITE`] with `hello`, an image, beside `site`.
fn with_hello() -> String {
    let site = SITE.replace(
        "repos: [demo/infra-gcp, demo/site]",
        "repos: [demo/infra-gcp, demo/hello, demo/site]",
    );
    site.replace(
        "services:\n",
        "services:\n  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}\n",
    )
}

/// The versions of the images repository's package `package`.
fn versions_of(stand: &Stand, package: &str) -> Vec<String> {
    let prefix = format!("{IMAGES}/{package}@");
    let all = stand.google.artifacts.versions().into_iter();
    all.filter(|v| v.starts_with(&prefix)).collect()
}

/// Whether the asset bundle `digest` of `inc` pulls.
async fn pulls(stand: &Stand, inc: &str, digest: &str) -> bool {
    let assets = stand.assets();
    sandcastle_core::providers::Registry::pull(&assets, inc, digest)
        .await
        .is_ok()
}

/// Two stagings with the same files; the first destroyed, nothing owed
/// yet. The remover the next pass launches deletes the first's asset
/// artifact with its image and owes the asset's digest; the pass after that
/// retires the batch, naming no failure. The second's artifact of the same
/// digest pulls throughout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destroyed_stagings_assets_leave_artifact_registry() {
    let stand = Stand::new(&with_hello()).await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let first = stand.create_over_mcp(&serve, NAME).await;
    assert_eq!(first.status, Status::Ready, "{first:?}");
    let second = stand.create_over_mcp(&serve, "second").await;
    assert_eq!(second.status, Status::Ready, "{second:?}");
    let digest = first.builds["site"].digest.clone();
    assert_eq!(second.builds["site"].digest, digest, "the same files");
    let image = format!("{IMAGES}/build@{}", first.builds["hello"].digest);
    destroyed(&stand, &serve, NAME).await;
    assert_eq!(
        versions_of(&stand, &format!("assets-{INC}")),
        [format!("{IMAGES}/assets-{INC}@{digest}")]
    );
    assert!(stand.google.artifacts.versions().contains(&image));
    assert_eq!(stand.owed(), BTreeSet::new());
    assert!(pulls(&stand, "second-1", &digest).await);

    // the remover held (at its image's untag, before it owes anything) until
    // the pass that launched it ended, its reclamation step included
    let (reached, release) = stand.faults.hold("after-untag");
    let lines = pass(&stand).await;
    reached.await.unwrap();
    drop(release);
    let prefix = "removal is owed: launched the remover as execution ";
    let id = lines.iter().find_map(|l| l.strip_prefix(prefix));
    let id = id.unwrap_or_else(|| panic!("no remover launched: {lines:#?}"));
    let removed = stand.removed().await;
    assert_eq!(removed.execution, id);
    let said = removed.lines.unwrap();
    assert_eq!(
        versions_of(&stand, &format!("assets-{INC}")),
        NONE,
        "{said:#?}"
    );
    assert!(
        !stand.google.artifacts.versions().contains(&image),
        "{said:#?}"
    );
    let tags = stand.google.artifacts.tags();
    assert!(
        !tags.keys().any(|t| t.contains(&format!("assets-{INC}:"))),
        "{tags:#?}"
    );
    let owed = stand.owed();
    assert!(owed.contains(&(INC.into(), digest.clone())), "{owed:#?}");
    assert!(pulls(&stand, "second-1", &digest).await);

    let lines = pass(&stand).await;
    let failing = lines
        .iter()
        .filter(|l| l.contains("Registry") || l.contains("fail"));
    assert_eq!(failing.collect::<Vec<_>>(), NONE_SAID, "{lines:#?}");
    assert_eq!(stand.owed(), BTreeSet::new(), "{lines:#?}");
    assert!(pulls(&stand, "second-1", &digest).await);
}
