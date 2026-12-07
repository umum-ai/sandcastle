//! A replay and a destroy run exactly their bundle's version: downloaded
//! again, or nothing run when it is removed or altered.

use super::*;

/// A dead apply replayed after the approved config names another version,
/// the kept executable removed: its version is downloaded again and the
/// runner gets an executable of the bundle's checksum; a release whose
/// executable is another ends the replay at `iac` with nothing run.
#[tokio::test]
async fn a_replay_runs_its_bundles_version_downloaded_again_or_nothing() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    h.reconfigure(&config("tofu", OLDER));
    for name in ["one", "two"] {
        h.create(name, json!({})).await.unwrap();
        h.crash_at("after-pending", name, 1).await;
    }
    let bytes = exe(OLDER, "release");
    let digest = journal(&h, "one")["pending"]["bundle"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(recorded(&h, "one-1", &digest).checksum, sha256(&bytes));
    h.reconfigure(&config("tofu", OTHER));
    std::fs::remove_file(kept(&h, OLDER, &bytes)).unwrap();
    invoked(&h);

    sandcastle_server::reconcile(&h.ops).await;
    let result = h.run("one", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let events = iac_events(&h, "one", 1).await;
    assert_eq!(events.last().unwrap()["event"], "iac_downloaded");
    assert_eq!(events.last().unwrap()["version"], OLDER);
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        sha256(&std::fs::read(&applied.request.binary).unwrap()),
        sha256(&bytes)
    );

    std::fs::remove_file(kept(&h, OLDER, &bytes)).unwrap();
    publish(&h, OLDER, "rebuilt", None);
    invoked(&h);
    let applied_count = h.iac.applies.lock().unwrap().len();
    let result = h.run("two", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "iac");
    assert!(error.message.contains(&sha256(&bytes)), "{}", error.message);
    assert!(
        error.message.contains(&sha256(&exe(OLDER, "rebuilt"))),
        "{}",
        error.message
    );
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.iac.applies.lock().unwrap().len(), applied_count);
}

/// Stagings created under one version are destroyed with it after the
/// approved config names another: the kept executable removed, it is
/// downloaded again; with its bytes changed, it is downloaded again and not
/// reused.
#[tokio::test]
async fn a_destroy_runs_its_bundles_version_removed_or_altered() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    h.reconfigure(&config("tofu", OLDER));
    h.ready("one", json!({})).await;
    h.ready("two", json!({})).await;
    h.reconfigure(&config("tofu", OTHER));
    let bytes = exe(OLDER, "release");
    let path = kept(&h, OLDER, &bytes);

    std::fs::remove_file(&path).unwrap();
    let result = h.destroyed("one").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "one", 2).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "iac_downloaded");
    let destroyed = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(destroyed.request.binary, path.display().to_string());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    std::fs::write(&path, exe(OLDER, "altered")).unwrap();
    let result = h.destroyed("two").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    let events = iac_events(&h, "two", 2).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "iac_downloaded");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}
