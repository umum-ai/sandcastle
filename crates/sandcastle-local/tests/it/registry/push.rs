//! Push and pull: an artifact by its attempt tag and by digest, each call in
//! its incarnation's repository, the record's order, a refused manifest and
//! a lost answer found by its tag.

use super::*;

/// The requests since the last call, each checked to go to `repo` (the
/// version check aside); none at all fails.
fn took(double: &Shared, repo: &str) -> Vec<(String, String)> {
    let requests = std::mem::take(&mut double.lock().unwrap().requests);
    assert_ne!(requests, Vec::<(String, String)>::new());
    for (method, path) in &requests {
        assert!(
            path == "/v2/" || path.starts_with(&format!("/v2/{repo}/")),
            "{method} {path} is not in {repo}"
        );
    }
    requests
}

#[tokio::test]
async fn an_artifact_pushed_under_its_attempt_tag_is_found_by_it_and_pulled_by_digest() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();

    let digest = registry
        .push(INC, dir.path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(
        registry.reference(INC, &digest),
        format!("{address}/{REPO}@{digest}")
    );
    {
        let double = double.lock().unwrap();
        // an OCI artifact: its manifest stored under its digest, typed as an asset bundle
        let (kind, manifest) = &double.repos[REPO].manifests[&digest];
        assert_eq!(kind, "application/vnd.oci.image.manifest.v1+json");
        let manifest: serde_json::Value = serde_json::from_slice(manifest).unwrap();
        assert_eq!(manifest["artifactType"], ARTIFACT_TYPE);
        assert_eq!(
            manifest["config"]["mediaType"],
            "application/vnd.oci.empty.v1+json"
        );
        assert_eq!(double.repos[REPO].tags[ATTEMPT], digest);
    }

    // found by the attempt's tag, with the digest the push gave
    assert_eq!(
        registry.find(INC, ATTEMPT).await.unwrap(),
        Some(digest.clone())
    );
    assert_eq!(registry.find(INC, OTHER_ATTEMPT).await.unwrap(), None);

    // pulled by digest: the same files
    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, INC, &digest, dest.path())
        .await
        .unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
}

#[tokio::test]
async fn every_call_goes_to_the_repository_of_its_incarnation() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let has = |requests: &[(String, String)], method: &str, what: &str| {
        let path = format!("/v2/{REPO}/{what}");
        assert!(
            requests.iter().any(|(m, p)| m == method && *p == path),
            "no {method} {path} in {requests:?}"
        );
    };

    let digest = registry
        .push(INC, dir.path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let requests = took(&double, REPO);
    has(&requests, "POST", "blobs/uploads/");
    has(&requests, "PUT", &format!("manifests/{ATTEMPT}"));

    registry.find(INC, ATTEMPT).await.unwrap().unwrap();
    has(&took(&double, REPO), "GET", &format!("manifests/{ATTEMPT}"));

    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, INC, &digest, dest.path())
        .await
        .unwrap();
    let requests = took(&double, REPO);
    has(&requests, "GET", &format!("manifests/{digest}"));
    assert!(
        requests
            .iter()
            .any(|(m, p)| m == "GET" && p.contains("/blobs/"))
    );

    assert!(registry.contains(INC, &digest).await.unwrap());
    let requests = took(&double, REPO);
    assert!(requests.iter().any(|(_, p)| p.ends_with(&digest)));

    let dest = tempfile::tempdir().unwrap();
    assert_eq!(registry.find("demo-2", ATTEMPT).await.unwrap(), None);
    assert!(!registry.contains("demo-2", &digest).await.unwrap());
    sandcastle_core::assets::pull_into(&registry, "demo-2", &digest, dest.path())
        .await
        .unwrap_err();
    took(&double, "sandcastle/epic-a-i/demo-2");

    registry.delete(INC, &digest).await.unwrap();
    has(
        &took(&double, REPO),
        "DELETE",
        &format!("manifests/{digest}"),
    );
    registry.delete_blob(INC, &digest).await.unwrap();
    has(&took(&double, REPO), "DELETE", &format!("blobs/{digest}"));

    assert_eq!(
        registry.reference(INC, &digest),
        format!("{address}/sandcastle/epic-a-i/demo-1@{digest}")
    );
}

#[tokio::test]
async fn the_record_gets_the_layer_and_config_and_apart_the_manifest_before_the_first_upload() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let seen = Mutex::new(Vec::new());
    let record = |digests: &[String], manifest: &str| {
        let requests = double.lock().unwrap().requests.len();
        seen.lock()
            .unwrap()
            .push((digests.to_vec(), manifest.to_owned(), requests));
        anyhow::Ok(())
    };
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &record)
        .await
        .unwrap();

    let manifest = double.lock().unwrap().repos[REPO].manifests[&digest]
        .1
        .clone();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    let layer = manifest["layers"][0]["digest"].as_str().unwrap().to_owned();
    let config = manifest["config"]["digest"].as_str().unwrap().to_owned();
    assert_eq!(config, sha256(b"{}"));
    // once, with exactly these two, and before any request
    assert_eq!(
        seen.into_inner().unwrap(),
        [(vec![layer, config], digest, 0)]
    );
}

#[tokio::test]
async fn a_blobs_callback_error_fails_the_push_with_no_request_at_all() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let refuse = |_: &[String], _: &str| anyhow::bail!("the blob record could not be written");
    let e = registry
        .push(INC, assets().path(), ATTEMPT, &refuse)
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("could not be written"), "{e:#}");
    let double = double.lock().unwrap();
    assert!(double.requests.is_empty(), "{:?}", double.requests);
    let stores_nothing = double.repos.is_empty() && double.store.is_empty();
    drop(double);
    assert!(stores_nothing);
}

#[tokio::test]
async fn a_manifest_naming_a_blob_not_linked_in_its_repository_is_refused() {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = registry
        .push(INC, assets().path(), ATTEMPT, &no_record())
        .await
        .unwrap();
    let manifest = double.lock().unwrap().repos[REPO].manifests[&digest]
        .1
        .clone();
    // its blobs are linked in demo-1 only
    let (status, body) =
        put_manifest(&address, "sandcastle/epic-a-i/demo-2", ATTEMPT, manifest).await;
    assert_eq!(status, 400);
    assert!(body.contains("MANIFEST_BLOB_UNKNOWN"), "{body}");
    assert!(!registry.contains("demo-2", &digest).await.unwrap());
}

/// Distribution commits the manifest and its tag before it answers: a push
/// whose answer is lost fails, and its attempt's tag finds the artifact by
/// the digest the failure names.
#[tokio::test]
async fn a_push_whose_answer_is_lost_is_found_by_its_tag_with_the_digest_it_named() {
    let (address, double) = registry().await;
    double.lock().unwrap().lose_manifest_answer = true;
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let dir = assets();
    let e = format!(
        "{:#}",
        registry
            .push(INC, dir.path(), ATTEMPT, &no_record())
            .await
            .unwrap_err()
    );
    assert!(e.contains(&format!("the registry {address}")), "{e}");

    let digest = registry.find(INC, ATTEMPT).await.unwrap().expect("the tag");
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    let dest = tempfile::tempdir().unwrap();
    sandcastle_core::assets::pull_into(&registry, INC, &digest, dest.path())
        .await
        .unwrap();
    assert_eq!(files(dest.path()), files(dir.path()));
}
