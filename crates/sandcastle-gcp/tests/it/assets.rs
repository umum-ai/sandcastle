//! The asset bundles on Artifact Registry against the double: found by tag,
//! checked and pulled by digest through the OCI API with a registry token,
//! deleted with their tags through the REST API; nothing pushed, nothing
//! eligible for a reclamation.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{assets, clock::ManualClock, providers::Registry};
use sandcastle_gcp::{
    Endpoints,
    assets::{ArtifactAssets, Tokens},
    credentials::Credentials,
    double::Google,
};

const IMAGES: &str = "europe-west1-docker.pkg.dev/p/images";

async fn stand() -> (Arc<Google>, ArtifactAssets) {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let apis = Endpoints::all(&base);
    let registry = ArtifactAssets {
        base: apis.artifacts,
        docker: apis.docker,
        images: IMAGES.into(),
        credentials: Arc::new(Credentials::metadata(&base, clock.clone())),
        clock,
        tokens: Tokens::default(),
    };
    (google, registry)
}

/// Publishes the files `files` (path, text) as `<inc>:<tag>`: its digest.
fn publish(google: &Google, inc: &str, tag: &str, files: &[(&str, &str)]) -> String {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        std::fs::write(dir.path().join(path), text).unwrap();
    }
    let made = assets::artifact(assets::pack(dir.path()).unwrap());
    let blobs = vec![
        (made.layer_digest, made.layer),
        (made.config_digest, assets::EMPTY.to_vec()),
    ];
    let image = format!("{IMAGES}/assets-{inc}:{tag}");
    google.artifacts.publish(&image, made.manifest, blobs)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_asset_bundle_is_found_pulled_and_deleted_with_its_tag() {
    let (google, registry) = stand().await;
    let digest = publish(&google, "demo-1", "a1", &[("index.html", "<p>one</p>")]);
    // the same files in another incarnation's package
    let other = publish(&google, "demo-3", "a9", &[("index.html", "<p>one</p>")]);
    assert_eq!(digest, other);

    assert_eq!(
        registry.find("demo-1", "a1").await.unwrap(),
        Some(digest.clone())
    );
    assert_eq!(registry.find("demo-1", "a2").await.unwrap(), None);
    assert!(registry.contains("demo-1", &digest).await.unwrap());
    assert!(!registry.contains("demo-2", &digest).await.unwrap());
    let dest = tempfile::tempdir().unwrap();
    assets::pull_into(&registry, "demo-1", &digest, dest.path())
        .await
        .unwrap();
    let page = std::fs::read_to_string(dest.path().join("index.html")).unwrap();
    assert_eq!(page, "<p>one</p>");
    assert_eq!(
        registry.reference("demo-1", &digest),
        format!("{IMAGES}/assets-demo-1@{digest}")
    );
    assert_eq!(
        registry.destination("demo-1", "a1"),
        format!("{IMAGES}/assets-demo-1:a1")
    );

    registry.delete("demo-1", &digest).await.unwrap();
    // once gone, again: done
    registry.delete("demo-1", &digest).await.unwrap();
    assert!(!registry.contains("demo-1", &digest).await.unwrap());
    assert_eq!(registry.find("demo-1", "a1").await.unwrap(), None);
    let e = registry.pull("demo-1", &digest).await.unwrap_err();
    assert!(format!("{e:#}").contains("MANIFEST_UNKNOWN"), "{e:#}");
    assert!(
        !google
            .artifacts
            .tags()
            .keys()
            .any(|t| t.contains("assets-demo-1"))
    );
    // the other incarnation's stays
    assert!(registry.contains("demo-3", &digest).await.unwrap());

    // converge never pushes; nothing is ever eligible
    let record = |_: &[String], _: &str| Ok(());
    let e = registry
        .push("demo-1", dest.path(), "a3", &record)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("converge never pushes"), "{e}");
    assert_eq!(
        registry.eligible(&[digest]).await.unwrap(),
        sandcastle_core::providers::Scan::default()
    );
}

/// Without a registry token the OCI API answers 401 with the challenge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_oci_api_wants_a_registry_token() {
    let (google, _) = stand().await;
    let base = google.clone().serve().await;
    let url = format!("{base}/europe-west1-docker.pkg.dev/v2/p/images/assets-x/manifests/a");
    let answer = reqwest::get(&url).await.unwrap();
    assert_eq!(answer.status(), 401);
    let challenge = answer.headers()["www-authenticate"].to_str().unwrap();
    assert!(
        challenge.contains("/europe-west1-docker.pkg.dev/v2/token\""),
        "{challenge}"
    );
    assert!(
        challenge.contains("service=\"europe-west1-docker.pkg.dev\""),
        "{challenge}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_token_pulls_only_the_repository_its_scope_names() {
    let (google, registry) = stand().await;
    let digest = publish(&google, "demo-1", "a1", &[("index.html", "<p>one</p>")]);
    publish(&google, "demo-2", "a1", &[("index.html", "<p>one</p>")]);
    let host = "europe-west1-docker.pkg.dev";
    let base = registry.docker.replace("<host>", host);
    let http = reqwest::Client::new();
    let scope = "repository:p/images/assets-demo-1:pull";
    let answer = http
        .get(format!("{base}/v2/token?service={host}&scope={scope}"))
        .basic_auth(
            "oauth2accesstoken",
            Some(registry.credentials.token().await.unwrap()),
        )
        .send()
        .await
        .unwrap();
    let answer: serde_json::Value = answer.json().await.unwrap();
    let token = answer["token"].as_str().unwrap();
    for (package, status) in [("assets-demo-1", 200), ("assets-demo-2", 401)] {
        let url = format!("{base}/v2/p/images/{package}/manifests/{digest}");
        let got = http.get(url).bearer_auth(token).send().await.unwrap();
        assert_eq!(got.status(), status, "{package}");
    }
}
