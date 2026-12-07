//! The registry's presence check after a hit: down or never answering, it
//! fails the build, naming the reference.

use super::*;

#[tokio::test]
async fn with_the_registry_down_a_hits_presence_check_fails_its_build_naming_the_reference() {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let builds = h.builder.builds.lock().unwrap().len();
    *h.registry.down.lock().unwrap() = true;
    // an update with the same inputs: every build a hit
    let (result, _) = update(&h, json!({})).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains(&reference(&h, INC, &digest)),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    // nothing built, the entry stays a hit
    assert_eq!(h.builder.builds.lock().unwrap().len(), builds);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    assert_eq!(entries_naming(&h, &digest).len(), 1);
}

#[tokio::test]
async fn a_presence_check_the_registry_never_answers_fails_its_build_naming_the_reference() {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let builds = h.builder.builds.lock().unwrap().len();
    let _silent = h.registry.pause(Call::Contains);
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.registry.trapped.notified().await;
    h.clock.until_sleeping(1).await;
    h.advance(ANSWER);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    let expected = format!("checking {}: ", reference(&h, INC, &digest));
    assert!(error.message.contains(&expected), "{}", error.message);
    assert!(error.message.contains("no answer"), "{}", error.message);
    assert_eq!(h.builder.builds.lock().unwrap().len(), builds);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    assert_eq!(entries_naming(&h, &digest).len(), 1);
}
