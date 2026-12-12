//! Removal on `gcp` settings: a pass, as the service identity, only judges
//! and launches the remover, an execution of the converge job as the
//! deployer with no GitHub token, which removes what is owed. An image goes
//! by its tags Sandcastle issued, then its version, never forced: one still
//! tagged by another stays. A remover stopped between the last untag and
//! the version's delete leaves the delete to the next remover a later pass
//! launches.

use std::sync::{Arc, atomic::Ordering};

use sandcastle_core::{faults::Faults, staging::Status};
use sandcastle_gcp::double::run::End;
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, CONFIG, IMAGES, Serve, Stand, exchange, rest,
    walk::{create, destroyed, pass, ready},
};

const NAME: &str = "first";
const NONE: [String; 0] = [];

/// A stand where `first` was ready and is destroyed, with `serve`: and the
/// digest of its one image.
async fn after_destroy() -> (Arc<Stand>, Serve, String) {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, NAME, json!({})).await;
    destroyed(&stand, &serve, NAME).await;
    let digest = result.builds["hello"].digest.clone();
    assert_eq!(stand.google.artifacts.versions(), [version(&digest)]);
    (stand, serve, digest)
}

/// The version of `digest` in the images repository, as the double names it.
fn version(digest: &str) -> String {
    format!("{IMAGES}/build@{digest}")
}

/// The execution a pass's `lines` say it launched as the remover.
pub fn launched(lines: &[String]) -> String {
    let prefix = "removal is owed: launched the remover as execution ";
    let id = lines.iter().find_map(|l| l.strip_prefix(prefix));
    id.unwrap_or_else(|| panic!("no remover launched: {lines:#?}"))
        .to_owned()
}

/// Whether `lines` launched a remover.
pub fn launches(lines: &[String]) -> bool {
    lines.iter().any(|l| l.starts_with("removal is owed"))
}

/// The Store's keys of what the sweep removes.
pub fn left(stand: &Stand) -> Vec<String> {
    let names = stand.google.names("store");
    let swept = ["sweep/", "builds/", "bundles/"];
    (names.into_iter())
        .filter(|n| swept.iter().any(|p| n.starts_with(p)))
        .collect()
}

/// The one sweep record of an image, as JSON.
fn image_record(stand: &Stand) -> Value {
    let keys: Vec<_> = (left(stand).into_iter())
        .filter(|k| k.starts_with("sweep/") && k.contains("/images/"))
        .collect();
    let [key] = keys.as_slice() else {
        panic!("{keys:?}")
    };
    serde_json::from_slice(&stand.google.object("store", key).unwrap().1).unwrap()
}

/// After the destroy, a pass launches the remover with no token and no
/// environment; it untags the image and deletes its version, removes every
/// record of the incarnation, and the next pass owes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_remover_launched_by_a_pass_removes_a_destroyed_stagings_image_with_no_token() {
    let (stand, _serve, digest) = after_destroy().await;
    stand.mint_down.store(true, Ordering::SeqCst);
    let minted = stand.tokens().await["tokens"].as_array().unwrap().len();

    let lines = pass(&stand).await;
    let id = launched(&lines);
    let removed = stand.removed().await;
    assert_eq!(removed.execution, id);
    let lines = removed.lines.unwrap();
    let image = format!("removed image {digest} (untagged {IMAGES}/build:");
    assert!(lines.iter().any(|l| l.starts_with(&image)), "{lines:#?}");
    assert!(stand.google.artifacts.tags().is_empty());
    assert_eq!(stand.google.artifacts.versions(), NONE);
    assert!(!stand.google.artifacts.forced());
    assert_eq!(left(&stand), NONE);

    let runs = stand.google.run.executions();
    let ran = runs.last().unwrap();
    assert_eq!(ran.name, id);
    assert_eq!(ran.args[..2], ["remove", "--settings"], "{ran:?}");
    assert_eq!(ran.args[3], "--launch", "{ran:?}");
    assert!(ran.env.is_empty(), "{ran:?}");
    let now = stand.tokens().await["tokens"].as_array().unwrap().len();
    assert_eq!(now, minted, "a token was minted");

    let lines = pass(&stand).await;
    assert!(!launches(&lines), "{lines:#?}");
}

/// A tag of another staging on the same digest: the remover untags
/// Sandcastle's, and the version stays, never deleted by force.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_still_tagged_by_another_stays_and_is_never_forced() {
    let (stand, _serve, digest) = after_destroy().await;
    let other = format!("{IMAGES}/build:other");
    stand.google.artifacts.push(&other, &digest);

    launched(&pass(&stand).await);
    let lines = stand.removed().await.lines.unwrap();
    let stays = format!("; it stays, still tagged {other};");
    assert!(lines.iter().any(|l| l.contains(&stays)), "{lines:#?}");
    let tags = stand.google.artifacts.tags();
    assert_eq!(
        tags.into_iter().collect::<Vec<_>>(),
        [(other, digest.clone())]
    );
    assert_eq!(stand.google.artifacts.versions(), [version(&digest)]);
    assert!(!stand.google.artifacts.forced());
    assert_eq!(left(&stand), NONE);
    assert!(!launches(&pass(&stand).await));
}

/// A remover stopped after the last untag, its version not deleted: its
/// record stays marked, a pass meanwhile launches no second remover, and
/// once it is dead the next pass launches one that deletes the version.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remover_stopped_after_its_last_untag_leaves_the_version_to_the_next() {
    let (stand, _serve, digest) = after_destroy().await;
    let reached = stand.faults.arm("after-untag");
    let first = launched(&pass(&stand).await);
    reached.await.unwrap();
    assert!(stand.google.artifacts.tags().is_empty());
    assert_eq!(stand.google.artifacts.versions(), [version(&digest)]);
    let record = image_record(&stand);
    assert!(!record["removing"].is_null(), "{record:#}");

    let lines = pass(&stand).await;
    assert!(!launches(&lines), "{lines:#?}");
    stand.google.run.end(&first, End::Failed);
    let second = launched(&pass(&stand).await);
    assert_ne!(second, first);
    let removed = stand.removed().await;
    assert_eq!(removed.execution, second);
    removed.lines.unwrap();
    assert_eq!(stand.google.artifacts.versions(), NONE);
    assert_eq!(left(&stand), NONE);
}

/// A destroyed incarnation holding only the claim of a build that ended
/// after its execution died: the remover finds its image by the claim,
/// marks the claim with it before the untag, and once stopped after the
/// untag, the next remover deletes the version and the claim.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claims_image_is_deleted_by_the_next_remover_after_one_stopped_after_its_untag() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    stand.google.build.hold_builds();
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{}", waiting.approval.unwrap().id);
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    // the execution polls its build, held queued, and renews its lease on
    // the clock; then it dies
    stand.clock.until_sleeping(2).await;
    let execution = stand.google.run.executions().last().unwrap().name.clone();
    stand.cancel(&execution).await;
    destroyed(&stand, &serve, NAME).await;
    let build = stand.google.build.builds()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    stand.google.build.finish(&build, "SUCCESS");
    let tags = stand.google.artifacts.tags();
    let [(_, digest)] = tags.iter().collect::<Vec<_>>()[..] else {
        panic!("{tags:?}")
    };
    let keys = left(&stand);
    let [claim] = keys.as_slice() else {
        panic!("{keys:?}")
    };
    assert!(claim.starts_with("builds/"), "{keys:?}");

    let reached = stand.faults.arm("after-untag");
    let first = launched(&pass(&stand).await);
    reached.await.unwrap();
    let entry: Value =
        serde_json::from_slice(&stand.google.object("store", claim).unwrap().1).unwrap();
    assert_eq!(
        (&entry["state"], &entry["image"]),
        (&json!("removing"), &json!(version(digest))),
        "{entry:#}"
    );
    assert!(stand.google.artifacts.tags().is_empty());
    assert_eq!(stand.google.artifacts.versions(), [version(digest)]);

    stand.google.run.end(&first, End::Failed);
    launched(&pass(&stand).await);
    stand.removed().await.lines.unwrap();
    assert_eq!(stand.google.artifacts.versions(), NONE);
    assert_eq!(left(&stand), NONE);
}
