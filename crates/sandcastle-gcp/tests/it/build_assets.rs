//! An asset build on Cloud Build against the double: the build step exports
//! the target stage, the asset publishing step publishes it at the
//! attempt's tag of the incarnation's package, and its digest is found by
//! that tag, whatever `results.images` holds; nothing is pushed as an image.

use sandcastle_core::{
    assets,
    config::Output,
    providers::{Attempt, Builder},
};
use sandcastle_gcp::build::PUBLISH;
use serde_json::json;

use super::build::stand;

const DESTINATION: &str = "europe-west1-docker.pkg.dev/p/images/assets-demo-1:a1";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_asset_build_publishes_at_its_destination() {
    let s = stand().await;
    assert!(s.builder.publishes());
    s.google
        .build
        .export("app", &[("index.html", "<p>site</p>")], &[]);
    let mut request = s.request("a1");
    request.output = Output::Assets;
    request.inc = "demo-1".into();
    request.destination = Some(DESTINATION.into());
    let (digest, log) = s.builder.build(&request).await.unwrap();
    assert_eq!(s.google.artifacts.tags()[DESTINATION], digest);
    assert!(s.google.build.pushed().is_empty());

    let build = &s.google.build.builds()[0];
    assert_eq!(build["tags"], json!(["a1", "assets-demo-1"]));
    assert_eq!(build["images"], serde_json::Value::Null);
    assert!(
        build["results"]["images"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    let args = build["steps"][0]["args"].as_array().unwrap();
    let at = args.iter().position(|a| a == "--output").unwrap();
    assert_eq!(
        args[at + 1],
        "type=local,dest=/workspace/.sandcastle-assets"
    );
    assert!(args.windows(2).any(|w| w[0] == "--target" && w[1] == "app"));
    let publish = &build["steps"][1];
    assert_eq!(publish["id"], PUBLISH);
    let publish_args = publish["args"].as_array().unwrap();
    assert_eq!(publish_args.last().unwrap(), DESTINATION);
    assert_eq!(
        publish_args[publish_args.len() - 2],
        "/workspace/.sandcastle-assets"
    );

    // found again by the attempt's tag, its files those of the stage
    let found = s.builder.find("a1").await.unwrap();
    let Attempt::Finished {
        digest: found,
        log: found_log,
    } = found
    else {
        panic!("{found:?}");
    };
    assert_eq!((found, found_log), (digest.clone(), Some(log)));
    let dest = tempfile::tempdir().unwrap();
    assets::pull_into(&*s.builder.assets, "demo-1", &digest, dest.path())
        .await
        .unwrap();
    let page = std::fs::read_to_string(dest.path().join("index.html")).unwrap();
    assert_eq!(page, "<p>site</p>");
    assert!(matches!(
        s.builder.assets.find("demo-1", "a1").await.unwrap(),
        Some(d) if d == digest
    ));
}

/// A successful build whose tag is gone (its bundle deleted since) is
/// absent; an asset build without a destination is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_published_bundle_deleted_since_is_an_absent_attempt() {
    let s = stand().await;
    let mut request = s.request("a1");
    request.output = Output::Assets;
    request.inc = "demo-1".into();
    let refused = s.builder.build(&request).await.unwrap_err();
    assert!(refused.to_string().contains("destination"), "{refused}");
    request.destination = Some(DESTINATION.into());
    let (digest, _) = s.builder.build(&request).await.unwrap();
    s.builder.assets.delete("demo-1", &digest).await.unwrap();
    assert_eq!(s.builder.find("a1").await.unwrap(), Attempt::Absent);
}
