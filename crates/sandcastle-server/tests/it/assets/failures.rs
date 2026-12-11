//! Failures: a failing asset build, a push the registry refused or never
//! answered, a lost push answer and a failed pull, each named.

use super::*;

#[tokio::test]
async fn a_failing_asset_build_fails_the_staging_at_build_with_an_excerpt_and_a_link() {
    let h = harness(STAGED);
    h.create("aa", json!({"site": "broken"})).await.unwrap();
    h.run("aa", 1).await;
    let result = block(h.get("aa").await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.excerpt.contains("\"/public\": not found"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.links.len(), 1);
    let (status, _, body) = h.open(&error.links[0]).await;
    assert_eq!(status, 200);
    assert!(body.contains("COPY public/ /"), "{body}");
    assert!(h.registry.pushes.lock().unwrap().is_empty());
    // the key is free: a fixed ref builds on
    let fixed = h.ready("aa", json!({})).await;
    assert!(fixed.builds["site"].built);
}

#[tokio::test]
async fn a_push_to_a_registry_that_is_down_fails_the_build_naming_the_digest_and_the_registry_and_keeps_the_claim()
 {
    let h = harness(STAGED);
    *h.registry.down.lock().unwrap() = true;
    h.create("aa", json!({})).await.unwrap();
    let result = Box::pin(h.driven(h.run("aa", 1))).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains("pushing the asset bundle of site"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    // whether the push reached the registry is unknown: the claim stays
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Claimed { attempt: a, .. } if *a == attempt))
    );
    // the next execution takes it over, finds no artifact by its tag and builds again
    *h.registry.down.lock().unwrap() = false;
    let update = h.ready("aa", json!({})).await;
    let taken = of_kind(&h, "aa", 2, "claim_taken").await;
    assert_eq!(
        (&taken[0]["attempt"], &taken[0]["found"]),
        (&json!(attempt), &json!("absent"))
    );
    // the digest the push would have given
    let digest = &update.builds["site"].digest;
    assert!(error.message.contains(digest.as_str()), "{}", error.message);
    assert_eq!(asset_builds(&h).len(), 2);
}

#[tokio::test]
async fn a_push_the_registry_refused_fails_the_build_and_frees_the_key() {
    let h = harness(STAGED);
    *h.registry.push_error.lock().unwrap() = Some(PushError::Refused);
    h.create("aa", json!({})).await.unwrap();
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Failed { attempt: a, .. } if *a == attempt))
    );
    let repo = h.registry.repo("aa-1");
    assert!(repo.tags.is_empty() && repo.manifests.is_empty());
}

/// A registry commits the manifest and its tag before it answers: a push
/// whose answer is lost is found by the attempt's tag, in the same execution.
#[tokio::test]
async fn a_push_whose_answer_is_lost_is_found_by_its_tag_with_no_second_build() {
    let h = harness(STAGED);
    *h.registry.push_error.lock().unwrap() = Some(PushError::Lost);
    h.create("aa", json!({})).await.unwrap();
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    let digest = h.registry.tagged("aa-1", &attempt).unwrap();
    let site = site(&h, "aa").await;
    assert_eq!((&site.digest, site.built), (&digest, true));
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Built { digest: d, .. } if *d == digest))
    );
    let pushed = of_kind(&h, "aa", 1, "asset_pushed").await;
    assert_eq!(
        pushed[0]["reference"],
        json!(reference(&h, "aa-1", &digest))
    );
    assert_eq!(asset_builds(&h).len(), 1);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_pull_fails_its_run_before_the_apply_or_its_destroy_naming_the_digest_and_the_registry()
 {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    // the registry refuses the pull alone: the build's presence check is answered
    let pull_fails = || h.registry.downloads.meet(&[Fault::Status(403)]);
    let named = |message: &str| {
        assert!(
            message.contains(&reference(&h, "aa-1", &digest)),
            "{message}"
        );
        assert!(
            message.contains(&format!("the registry {REGISTRY}")),
            "{message}"
        );
    };
    // an update reusing the asset fails at `iac`, which pulls it before the
    // binary is resolved
    pull_fails();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let update = h.run("aa", 2).await;
    let error = update.error.unwrap();
    assert_eq!(
        (update.status, error.step.as_str()),
        (Status::Failed, "iac")
    );
    named(&error.message);
    // the destroy fails at its pull, and the staging stays
    pull_fails();
    h.destroy("aa").await.unwrap();
    let down = h.run("aa", 3).await;
    let error = down.error.unwrap();
    assert_eq!(
        (down.status, error.step.as_str()),
        (Status::Failed, "destroy")
    );
    named(&error.message);
    assert_ne!(h.docker.labelled("aa", "test"), [] as [String; 0]);
    // with the registry answering, the destroy goes through
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
}
