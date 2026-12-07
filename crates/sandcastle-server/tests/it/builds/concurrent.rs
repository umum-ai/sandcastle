//! Builds at once: two stagings with the same unbuilt contents each build
//! their own; an update admitted meanwhile reuses the build or, failed, builds it.

use super::*;

#[tokio::test]
async fn two_stagings_at_once_with_the_same_unbuilt_contents_each_build_their_own() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    h.create("bb", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    // aa's build of the same key is in flight: bb neither waits for it nor
    // reuses it
    let bb = h.run("bb", 1).await;
    assert_eq!(bb.status, Status::Ready, "{:?}", bb.error);
    assert_eq!(
        events(&h, "bb", 1, "waiting_for_build").await,
        [] as [serde_json::Value; 0]
    );
    release.send(()).unwrap();
    let aa = h.driven(aa).await.unwrap().unwrap();
    assert_eq!(aa.status, Status::Ready, "{:?}", aa.error);
    assert_eq!(h.builder.of("hello from feature\n").len(), 2);
    assert_eq!(h.builder.of("web from main\n").len(), 2);
    for name in ["aa", "bb"] {
        let hello = image(&h, name, "hello").await;
        assert_eq!((hello.built, &hello.from), (true, &from(name, 1)), "{name}");
        let shown = events(&h, name, 1, "image").await;
        assert!(shown.iter().all(|e| e["image"]["built"] == true), "{name}");
        answers(&h, name, "feature").await;
    }
}

/// An update admitted while its older seq builds is converged once that
/// build step ends (a step in flight is never interrupted): it reuses what
/// the older seq built, and submits nothing of its own.
#[tokio::test]
async fn an_update_admitted_while_its_older_seq_builds_reuses_that_build() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    let update = h.create("aa", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(update["seq"], 2);
    // no start of its own: the execution of seq 1 converges it next
    assert_eq!(h.executor.starts().len(), 1);
    release.send(()).unwrap();
    let result = h.driven(aa).await.unwrap().unwrap();
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    assert_eq!(h.builder.of("hello from feature\n").len(), 1);
    assert_eq!(h.builder.of("web from main\n").len(), 1);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, hello.from), (false, from("aa", 1)));
    assert_eq!(build_links(&h, "aa", 2).await, [] as [serde_json::Value; 0]);
    answers(&h, "aa", "feature").await;
}

#[tokio::test]
async fn a_failed_build_frees_its_key_for_the_update_admitted_meanwhile_which_builds_it_after() {
    let h = Harness::new();
    *h.builder.fail.lock().unwrap() =
        Some("#4 ERROR: process \"/bin/sh -c make\" did not complete".into());
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(h.builder.builds.lock().unwrap().len(), 1);
    release.send(()).unwrap();
    let result = h.driven(aa).await.unwrap().unwrap();
    assert_eq!((result.seq, result.status), (2, Status::Failed));
    let error = result.error.as_ref().unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.excerpt.contains("did not complete"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.links.len(), 1);
    let error = block(h.get("aa").await.unwrap()).error.unwrap();
    assert!(
        opened(&h, &error.links[0])
            .await
            .contains("did not complete")
    );
    // seq 1's failure stays in its log, before its supersession
    let ended = events(&h, "aa", 1, "ended").await;
    assert!(ended.iter().any(|e| e["step"] == "build"), "{ended:?}");
    // the update claimed the key again only once seq 1's attempt had
    // failed: two attempts, one after the other
    let attempts = h.builder.of("hello from feature\n");
    assert_eq!(attempts.len(), 2);
    assert_ne!(attempts[0].request.attempt, attempts[1].request.attempt);
    assert!(matches!(
        index(&h).into_values().next(),
        Some(Entry::Failed { .. })
    ));

    // the next command builds the key again
    *h.builder.fail.lock().unwrap() = None;
    let result = h.ready("aa", json!({"hello": "feature"})).await;
    assert_eq!(h.builder.of("hello from feature\n").len(), 3);
    assert_eq!(image(&h, "aa", "hello").await.from, from("aa", result.seq));
    answers(&h, "aa", "feature").await;
}
