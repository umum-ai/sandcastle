//! The scenario on the local adapter: `serve` and the executions of one
//! instance on the fake GitHub, its Store the adapter's own over a data
//! directory. Beside it, the instance that comes after an upgrade, on that
//! directory as it was recorded.

use std::{path::Path, sync::Arc};

use sandcastle_core::{
    providers::Registry,
    roots::{Run, drift_read},
    staging::{ResultBlock, Status, incarnation},
};
use sandcastle_local::store::FsStore;
use serde_json::json;

use super::{
    KEPT,
    tree::{Files, digest_of, file_of, files, stored_locally, write},
};
use crate::{
    common::{
        GatedStore, Harness, exe,
        root_plans::{FakePlans, RootStart},
        roots_world::{Branch, PLATFORM, RootsWorld},
    },
    stand::ROOT,
};

/// The demo account that is the approver.
const APPROVER: usize = 2;

/// What an instance on the recorded data directory ships, no `tofu` of the
/// recorded bundles.
const NEWER: &str = "9.9.9";

/// The harness's config's `limits.ttl`, in seconds.
const TTL: u64 = 120;

/// The branches of the PRs, each changing one or two roots.
const BRANCHES: [Branch; 3] = [
    Branch {
        name: "network-dns",
        base: "main",
        files: &[
            ("roots/network/main.tf", "# network, changed\n"),
            ("roots/dns/main.tf", "# dns, changed\n"),
        ],
    },
    Branch {
        name: "network",
        base: "main",
        files: &[("roots/network/main.tf", "# network, another change\n")],
    },
    Branch {
        name: "app",
        base: "main",
        files: &[("roots/app/main.tf", "# app, changed\n")],
    },
];

/// A harness whose Store is the local adapter's under its data directory.
fn harness() -> Harness {
    let mut h = Harness::with_buildx("test", crate::common::CONFIG);
    over_its_files(&mut h);
    h
}

fn over_its_files(h: &mut Harness) {
    let store = FsStore::open(&h.data.path().join("store")).unwrap();
    h.store = Arc::new(GatedStore::over(Box::new(store)));
}

/// Runs the scenario: what the adapter stored.
pub async fn scenario() -> Files {
    let dir = tempfile::tempdir().unwrap();
    for repo in ["demo/infra", "demo/web", "demo/site", "demo/hello"] {
        let from = Path::new(ROOT).join("demo/repos").join(repo).join("main");
        write(&dir.path().join(repo).join("main"), &files(&from));
    }
    let config = Box::new(|text: String| {
        let site = "  site: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, output: assets}}\n";
        text.replace("limits:", &format!("{site}limits:"))
    });
    let mut w = RootsWorld::over(harness(), dir, &BRANCHES, config).await;
    let now = w.h.now().as_secs();
    sandcastle_core::refresh::issue(&*w.h.store, now, "demo-client", "demo-agent").unwrap();
    stagings(&mut w).await;
    roots(&mut w).await;
    super::unfinished(&*w.h.store, &*w.h.build_with);
    let mut stored = stored_locally(w.h.data.path());
    for (digest, layer) in &*w.h.registry.layers.lock().unwrap() {
        stored.insert(format!("registry/{}", file_of(digest)), layer.clone());
    }
    stored
}

/// Runs the execution of `name`'s latest start to its end.
async fn run(w: &RootsWorld, name: &str, seq: u64, status: Status) -> ResultBlock {
    let result = w.f.run(&w.h, name, seq).await;
    assert_eq!(result.status, status, "{result:?}");
    result
}

/// [`KEPT`] created by comment, its components approved, ready; `gone`
/// created and destroyed, swept and its blobs reclaimed; `failed` by its
/// apply.
async fn stagings(w: &mut RootsWorld) {
    let create = format!("sandcastle create {KEPT}");
    w.comment(0, PLATFORM, 1, &create).await;
    let waits = run(w, KEPT, 1, Status::AwaitingApproval).await;
    let approve = format!("sandcastle approve {}", waits.approval.unwrap().id);
    w.comment(APPROVER, PLATFORM, 1, &approve).await;
    run(w, KEPT, 1, Status::Ready).await;

    w.comment(0, PLATFORM, 2, "sandcastle create gone").await;
    run(w, "gone", 1, Status::Ready).await;
    w.comment(0, PLATFORM, 2, "sandcastle destroy gone").await;
    run(w, "gone", 2, Status::Destroyed).await;
    w.pass().await;

    *w.h.iac.fail.lock().unwrap() = Some("Error: no quota".into());
    w.comment(0, PLATFORM, 2, "sandcastle create failed").await;
    run(w, "failed", 1, Status::Failed).await;
    *w.h.iac.fail.lock().unwrap() = None;
    w.pass().await;
}

/// The day's drift plan; a PR applied but for one root, which an approver
/// unlocks; one that waits for the first's hold; one merged by hand.
async fn roots(w: &mut RootsWorld) {
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/dns".into());
    let drift = w.h.executor.drifts.lock().unwrap().last().unwrap().clone();
    let run = w.f.drift_run(&w.h, &drift, &plans);
    assert!(run.run(&drift.run).await.unwrap());
    w.h.executor.kill(&drift.id);
    w.pass().await;

    let one = approved(w, "network-dns").await;
    let start = w.h.executor.roots.lock().unwrap().last().unwrap().clone();
    finish(w, Run::Plan, &start, &plans).await;
    plans.apply_fails.lock().unwrap().push("roots/dns".into());
    let set = w.record(one).approved.unwrap().sets[0].id.clone();
    let apply = format!("sandcastle apply {set}");
    w.comment(APPROVER, PLATFORM, one, &apply).await;
    w.pass().await;
    let start = w.h.executor.applies.lock().unwrap().last().unwrap().clone();
    finish(w, Run::Apply, &start, &plans).await;

    approved(w, "network").await;
    let unlock = format!("sandcastle unlock-root {PLATFORM} dns");
    w.comment(APPROVER, PLATFORM, one, &unlock).await;
    w.pass().await;

    let three = w.open("app").await;
    let merge = format!("/_stand/repos/{PLATFORM}/pulls/{three}/merge");
    let (status, merged) = w.post(0, &merge, &json!({"merge_method": "squash"})).await;
    assert_eq!(status, 200, "{merged}");
    // the bot's own comments are delivered too: until this one is handled
    while drift_read(&*w.h.store, PLATFORM)
        .unwrap()
        .1
        .merges
        .is_empty()
    {
        w.f.answers.recv().await.unwrap();
    }
    w.pass().await;
}

/// A PR of `branch`, approved, and a pass after it: its number.
async fn approved(w: &mut RootsWorld, branch: &str) -> u64 {
    let n = w.open(branch).await;
    let approve = format!("sandcastle approve {}", w.id(n));
    w.comment(APPROVER, PLATFORM, n, &approve).await;
    w.pass().await;
    n
}

/// Runs the root run or the apply of `start` to its end, and a pass that
/// publishes it.
async fn finish(w: &RootsWorld, kind: Run, start: &RootStart, plans: &Arc<FakePlans>) {
    let run = w.f.root_run(&w.h, start, PLATFORM, plans);
    if kind == Run::Apply {
        assert!(run.apply(&start.run).await.unwrap());
    } else {
        assert!(run.run(&start.run).await.unwrap().is_some());
    }
    w.h.executor.kill(&start.id);
    w.pass().await;
}

/// Puts the recorded layers back in the registry, each an asset bundle of
/// [`KEPT`]'s incarnation: its digest is the double's, of the files the layer
/// holds, its bytes those recorded.
async fn publish(h: &Harness, dir: &Path) {
    for (file, layer) in files(&dir.join("registry")) {
        let unpacked = tempfile::tempdir().unwrap();
        sandcastle_core::assets::unpack(&layer, unpacked.path()).unwrap();
        let (inc, files) = (incarnation(KEPT, 1), unpacked.path());
        let pushed = (h.registry).push(&inc, files, "recorded", &|_, _| Ok(()));
        pushed.await.unwrap();
        let replaced = (h.registry.layers.lock().unwrap()).insert(digest_of(&file), layer);
        assert!(replaced.is_some());
    }
}

/// The staging of the recording in `dir` on an instance that starts on
/// its files and ships another `tofu`: past its TTL a pass destroys it with
/// the binary its bundle names, downloaded.
pub async fn outlives(dir: &Path) {
    let mut h = Harness::new();
    write(h.data.path(), &files(dir));
    over_its_files(&mut h);
    publish(&h, dir).await;
    let state = h.data.path().join(format!("state/{KEPT}.tfstate"));
    assert!(state.exists());
    std::fs::write(h.shipped(), exe(NEWER, "shipped")).unwrap();
    let bundled = exe("1.13.11", "shipped");
    let releases = h.settings.iac_releases.clone();
    h.releases.publish(&releases, "1.13.11", &bundled, None);
    h.restart();
    let before = h.get(KEPT).await.unwrap();
    assert_eq!(before["status"], "ready", "{before:#}");

    h.advance(TTL + 1);
    let lines = sandcastle_server::reconcile(&h.ops).await;
    let seq = before["seq"].as_u64().unwrap() + 1;
    let starts = h.executor.starts();
    assert!(starts.contains(&(KEPT.into(), seq)), "{lines:#?}");
    let result = h.run(KEPT, seq).await;
    assert_eq!(result.status, Status::Destroyed, "{result:?}");
    let ran = h.iac.destroys.lock().unwrap().last().unwrap().clone();
    assert_eq!(std::fs::read(&ran.request.binary).unwrap(), bundled);
    assert_eq!(
        h.iac.resources(KEPT).unwrap(),
        [] as [(std::string::String, std::string::String); 0]
    );
}
