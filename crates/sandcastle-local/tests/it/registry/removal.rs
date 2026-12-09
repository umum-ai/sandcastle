//! Removal and deletes: an incarnation's removal leaves none of its
//! artifacts, whole when repeated; a sweep's delete of a manifest or a blob
//! leaves the rest; an artifact's delete by digest, done again when absent.

use super::*;

/// Other files: another layer, the same empty config.
fn other_assets() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<h1>another build</h1>\n").unwrap();
    dir
}

/// An image pushed by hand, as another tool would, under `tag` in `repo`:
/// its manifest's digest and its blobs' (layer, config).
async fn hand_push(address: &str, repo: &str, tag: &str, layer: &[u8]) -> (String, [String; 2]) {
    let http = &*HTTP;
    let config = br#"{"architecture":"amd64","os":"linux"}"#;
    for blob in [layer, &config[..]] {
        let r = http
            .post(format!("http://{address}/v2/{repo}/blobs/uploads/"))
            .send()
            .await
            .unwrap();
        let location = r.headers()["location"].to_str().unwrap().to_owned();
        let r = http
            .put(format!(
                "http://{address}{location}?digest={}",
                sha256(blob)
            ))
            .body(blob.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
    }
    let manifest = serde_json::json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": sha256(config),
            "size": config.len(),
        },
        "layers": [{
            "mediaType": "application/vnd.oci.image.layer.v1.tar",
            "digest": sha256(layer),
            "size": layer.len(),
        }],
    });
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let digest = sha256(&bytes);
    assert_eq!(put_manifest(address, repo, tag, bytes).await.0, 201);
    (digest, [sha256(layer), sha256(config)])
}

#[tokio::test]
async fn an_incarnation_removal_leaves_none_of_its_artifacts_and_nothing_else() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let (dir, other) = (assets(), other_assets());
    let blobs = Mutex::default();
    let a = push(&registry, INC, dir.path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other.path(), OTHER_ATTEMPT, &blobs).await;
    let blobs = blobs.into_inner().unwrap();
    // two layers and the one empty config they share
    assert_eq!(blobs.len(), 3, "{blobs:?}");
    // another incarnation's artifact of the same files: the same digests
    let twin_blobs = Mutex::default();
    let twin = push(&registry, "demo-2", dir.path(), ATTEMPT, &twin_blobs).await;
    assert_eq!(twin, a);
    // content Sandcastle did not push: another repository, and another tag of this one
    let library = "library/site";
    let (hand, hand_blobs) = hand_push(&address, library, "latest", b"by hand").await;
    let (mine, mine_blobs) = hand_push(&address, REPO, "latest", b"by hand, here").await;

    remove(&registry, INC, &[&a, &b], &blobs).await.unwrap();

    for digest in [&a, &b] {
        assert_eq!(
            get(&address, REPO, &format!("manifests/{digest}")).await,
            404
        );
        assert!(!registry.contains(INC, digest).await.unwrap());
    }
    for tag in [ATTEMPT, OTHER_ATTEMPT] {
        assert_eq!(registry.find(INC, tag).await.unwrap(), None);
    }
    for digest in &blobs {
        assert_eq!(get(&address, REPO, &format!("blobs/{digest}")).await, 404);
    }

    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, "demo-2", &a, dest.path())
        .await
        .unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
    let repo = "sandcastle/epic-a-i/demo-2";
    assert_eq!(get(&address, repo, &format!("manifests/{a}")).await, 200);
    for digest in twin_blobs.into_inner().unwrap() {
        assert!(blobs.contains(&digest));
        assert_eq!(get(&address, repo, &format!("blobs/{digest}")).await, 200);
    }
    for (repo, tag, digest, blobs) in [
        (library, "latest", &hand, &hand_blobs),
        (REPO, "latest", &mine, &mine_blobs),
    ] {
        assert_eq!(get(&address, repo, &format!("manifests/{tag}")).await, 200);
        assert_eq!(
            get(&address, repo, &format!("manifests/{digest}")).await,
            200
        );
        for blob in blobs {
            assert_eq!(get(&address, repo, &format!("blobs/{blob}")).await, 200);
        }
    }
}

#[tokio::test]
async fn a_live_sweep_manifest_delete_leaves_another_artifact_of_the_repository_fully_pullable() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let (dir, other) = (assets(), other_assets());
    let blobs = Mutex::default();
    let a = push(&registry, INC, dir.path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other.path(), OTHER_ATTEMPT, &blobs).await;

    registry.delete(INC, &a).await.unwrap();
    assert!(!registry.contains(INC, &a).await.unwrap());
    assert_eq!(registry.find(INC, ATTEMPT).await.unwrap(), None);
    // a manifest delete deletes no blob: every one stays linked and fetchable
    for digest in blobs.into_inner().unwrap() {
        assert_eq!(get(&address, REPO, &format!("blobs/{digest}")).await, 200);
    }

    assert_eq!(
        registry.find(INC, OTHER_ATTEMPT).await.unwrap(),
        Some(b.clone())
    );
    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, INC, &b, dest.path())
        .await
        .unwrap();
    assert_eq!(files(dest.path()), files(other.path()));
    let config = double.lock().unwrap().repos[REPO].manifests[&b].1.clone();
    let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
    let config = config["config"]["digest"].as_str().unwrap().to_owned();
    assert_eq!(config, sha256(b"{}"));
    assert_eq!(get(&address, REPO, &format!("blobs/{config}")).await, 200);
}

/// Each round on its own registry, all at once: the adapter builds an HTTP
/// client per delete, ~10 ms each in a debug build.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_failing_at_any_one_request_and_repeated_whole_leaves_nothing() {
    let mut rounds = tokio::task::JoinSet::new();
    for fault in [Fault::Error, Fault::Silence] {
        // two manifests, then three blobs
        for n in 0..5 {
            rounds.spawn(interrupted_removal(fault, n));
        }
    }
    while let Some(round) = rounds.join_next().await {
        round.unwrap();
    }
}

/// A removal whose `n`-th request fails with `fault`, then repeated whole.
async fn interrupted_removal(fault: Fault, n: usize) {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let a = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    let b = push(&registry, INC, other_assets().path(), OTHER_ATTEMPT, &blobs).await;
    let blobs = blobs.into_inner().unwrap();
    {
        let mut double = double.lock().unwrap();
        let at = double.requests.len() + n;
        double.fail = Some((Trigger::Nth(at), fault));
    }

    remove(&registry, INC, &[&a, &b], &blobs)
        .await
        .expect_err(&format!("{fault:?} at {n}"));
    assert!(double.lock().unwrap().fail.is_none(), "{fault:?} at {n}");
    remove(&registry, INC, &[&a, &b], &blobs).await.unwrap();

    for digest in [&a, &b] {
        let got = get(&address, REPO, &format!("manifests/{digest}")).await;
        assert_eq!(got, 404, "{fault:?} at {n}");
    }
    for digest in &blobs {
        let got = get(&address, REPO, &format!("blobs/{digest}")).await;
        assert_eq!(got, 404, "{fault:?} at {n}");
    }
}

#[tokio::test]
async fn deleting_a_blob_twice_is_done_both_times() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let digest = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    registry.delete(INC, &digest).await.unwrap();
    let config = sha256(b"{}");

    registry.delete_blob(INC, &config).await.unwrap();
    registry.delete_blob(INC, &config).await.unwrap();
    // the registry answers the second one 404, which is done
    let (status, body) = raw(&address, Method::DELETE, REPO, &format!("blobs/{config}")).await;
    assert_eq!(status, 404);
    assert!(body.contains("BLOB_UNKNOWN"), "{body}");
    registry
        .delete_blob(INC, &format!("sha256:{}", "0".repeat(64)))
        .await
        .unwrap();
}

/// A tag deleted by name goes alone, its manifest kept; once absent, done.
#[tokio::test]
async fn deleting_a_tag_by_name_keeps_its_manifest_and_twice_is_done() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let digest = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;

    registry.delete_tag(INC, ATTEMPT).await.unwrap();
    registry.delete_tag(INC, ATTEMPT).await.unwrap();
    assert_eq!(registry.find(INC, ATTEMPT).await.unwrap(), None);
    assert!(registry.contains(INC, &digest).await.unwrap());
    let (status, _) = raw(
        &address,
        Method::DELETE,
        REPO,
        &format!("manifests/{ATTEMPT}"),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_layer_deleted_under_a_live_manifest_leaves_the_manifest_but_fails_its_pull() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let blobs = Mutex::default();
    let digest = push(&registry, INC, assets().path(), ATTEMPT, &blobs).await;
    let layer = blobs
        .into_inner()
        .unwrap()
        .into_iter()
        .find(|d| *d != sha256(b"{}"))
        .unwrap();

    registry.delete_blob(INC, &layer).await.unwrap();
    assert_eq!(
        get(&address, REPO, &format!("manifests/{digest}")).await,
        200
    );
    assert!(registry.contains(INC, &digest).await.unwrap());
    assert_eq!(get(&address, REPO, &format!("blobs/{layer}")).await, 404);
    let dest = tempfile::tempdir().unwrap();
    let e = format!(
        "{:#}",
        sandcastle_core::assets::pull_into(&registry, INC, &digest, dest.path())
            .await
            .unwrap_err()
    );
    assert!(e.contains(&digest), "{e}");
}

#[tokio::test]
async fn a_delete_sends_one_delete_of_the_manifest_by_digest_in_the_incarnation_repository() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    double.lock().unwrap().requests.clear();

    registry.delete(INC, &digest).await.unwrap();
    assert_eq!(
        double.lock().unwrap().requests,
        [(
            "DELETE".to_owned(),
            format!("/v2/{REPO}/manifests/{digest}")
        )]
    );
}

#[tokio::test]
async fn a_deleted_artifact_is_not_found_pulled_or_contained() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    assert!(registry.contains(INC, &digest).await.unwrap());

    registry.delete(INC, &digest).await.unwrap();
    assert_eq!(registry.find(INC, ATTEMPT).await.unwrap(), None);
    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, INC, &digest, dest.path())
        .await
        .unwrap_err();
    assert!(!registry.contains(INC, &digest).await.unwrap());
}

#[tokio::test]
async fn deleting_an_absent_artifact_again_is_done() {
    let (address, _) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    registry.delete(INC, &digest).await.unwrap();
    registry.delete(INC, &digest).await.unwrap();
    registry
        .delete(INC, &format!("sha256:{}", "0".repeat(64)))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refused_delete_fails_naming_the_digest_and_the_registry() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    double.lock().unwrap().refuse_delete = Some(StatusCode::METHOD_NOT_ALLOWED);
    let e = format!("{:#}", registry.delete(INC, &digest).await.unwrap_err());
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(registry.contains(INC, &digest).await.unwrap());
}

#[tokio::test]
async fn a_failed_blob_delete_fails_naming_the_digest_and_the_registry() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let config = sha256(b"{}");
    double.lock().unwrap().fail = Some((Trigger::Matches(Method::DELETE, "/blobs/"), Fault::Error));
    let e = format!(
        "{:#}",
        registry.delete_blob(INC, &config).await.unwrap_err()
    );
    assert!(e.contains(&registry.reference(INC, &config)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert_eq!(get(&address, REPO, &format!("blobs/{config}")).await, 200);
}
