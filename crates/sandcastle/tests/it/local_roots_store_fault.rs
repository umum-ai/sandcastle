//! `sandcastle root-run` and `root-apply` on the local adapter: a fault of
//! the Store that the very first read meets, the run's record, before the
//! run knows which repository its token reads, is a fault as every later
//! one: an apply run waits it out (docs/root-applies.md), a plan run ends on
//! it and notes it (docs/root-runs.md).

use std::{path::PathBuf, sync::Arc};

use sandcastle::local::root_run::{Own, root_apply, root_plan};
use sandcastle_core::roots::run_read;

use crate::{
    common::{
        SETTINGS, Watched,
        root_plans::{FakePlans, RootStart},
        roots_world::{Branch, PLATFORM, RootsWorld},
    },
    local_import::Recorder,
};

/// The demo account that is the approver.
const APPROVER: usize = 2;

const NETWORK: Branch = Branch {
    name: "network",
    base: "main",
    files: &[("roots/network/main.tf", "# network, changed\n")],
};

/// The world with a PR of [`NETWORK`] approved: its number and the start of
/// its root run.
async fn approved() -> (RootsWorld, u64, RootStart) {
    let mut w = RootsWorld::new(&[NETWORK]).await;
    let n = w.open(NETWORK.name).await;
    let approve = format!("sandcastle approve {}", w.id(n));
    w.comment(APPROVER, PLATFORM, n, &approve).await;
    w.pass().await;
    let start = w.h.executor.roots.lock().unwrap()[0].clone();
    (w, n, start)
}

/// The instance settings of `w`, on its data directory, and what a command
/// opens on them: `w`'s Store, whose next call fails, and its clock.
fn opened(w: &RootsWorld, tofu: &Arc<Recorder>) -> (PathBuf, Own) {
    let data = w.h.data.path();
    let settings = SETTINGS
        .replace("{instance}", &w.h.instance)
        .replace("/nonexistent", &data.display().to_string())
        .replace("http://127.0.0.1:1", &w.f.base);
    let path = data.join("settings.yaml");
    std::fs::write(&path, settings).unwrap();
    let (calls, fault) = (Vec::new(), Some((0, false)));
    *w.h.store.watched.lock().unwrap() = Some(Watched { calls, fault });
    let own = Own {
        store: w.h.store.clone(),
        clock: w.h.clock.clone(),
        launcher: tofu.clone(),
    };
    (path, own)
}

#[tokio::test]
async fn a_fault_of_the_store_at_the_first_read_of_root_apply_is_waited_out() {
    let (mut w, n, start) = approved().await;
    let run = w.f.root_run(&w.h, &start, PLATFORM, &FakePlans::new());
    let set = Box::pin(run.run(&start.run)).await.unwrap().unwrap();
    w.pass().await;
    (w.comment(APPROVER, PLATFORM, n, &format!("sandcastle apply {set}"))).await;
    w.pass().await;
    let start = w.h.executor.applies.lock().unwrap()[0].clone();
    // the binary of the plans, kept in the instance's data directory
    let binary = std::fs::read(w.h.shipped()).unwrap();
    let kept = w.h.data.path().join("iac/tofu/1.13.11");
    std::fs::create_dir_all(&kept).unwrap();
    let checksum = sandcastle_core::binaries::sha256(&binary);
    std::fs::write(kept.join(checksum), &binary).unwrap();

    let tofu = Arc::new(Recorder::default());
    let (path, own) = opened(&w, &tofu);
    let apply = root_apply(&path, &own, &set, start.key, &start.token);
    assert!(Box::pin(w.h.driven(apply)).await.unwrap());

    let calls = w.h.store.watched.lock().unwrap().take().unwrap().calls;
    let record = format!("get roots/run/runs/{set}");
    assert_eq!(calls[..2], [record.clone(), record], "asked again");
    let ran = tofu.0.lock().unwrap().clone();
    let verbs: Vec<_> = ran.iter().map(|c| &*c.args[1]).collect();
    assert_eq!(verbs, ["init", "apply"]);
    w.pass().await;
    let body = w.reply(n).await;
    assert!(
        body.contains("`network` (`roots/network`): applied"),
        "{body}"
    );
}

#[tokio::test]
async fn a_fault_of_the_store_at_the_first_read_of_root_run_is_noted() {
    let (w, _, start) = approved().await;
    let tofu = Arc::new(Recorder::default());
    let (path, own) = opened(&w, &tofu);
    let plan = root_plan(&path, &own, &start.run, start.key, &start.token);
    let ended = Box::pin(plan).await.unwrap_err().to_string();
    let (_, record) = run_read(&*w.h.store, &start.run).unwrap().unwrap();
    let fault = format!("get roots/run/runs/{}: connection reset", start.run);
    assert!(ended.contains(&fault), "{ended}");
    assert!(record.fault.is_some_and(|f| f.contains(&fault)));
    assert!(tofu.0.lock().unwrap().is_empty());
}
