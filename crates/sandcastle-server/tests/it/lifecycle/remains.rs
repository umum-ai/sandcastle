//! A destroy that fails while something remains (a resource left in the
//! state, a labelled container outside it), naming what remains.

use super::*;

#[tokio::test]
async fn a_resource_left_in_the_state_fails_the_destroy_until_it_is_gone() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.iac.leave.lock().unwrap() = Some("docker_volume.data".into());
    let result = h.destroyed("demo").await;
    assert_eq!(result.seq, 2);
    failed_at_destroy(&result, "docker_volume.data");
    // No labelled container remains; the state and the sources are kept.
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert!(h.data.path().join("state/demo.tfstate").exists());
    assert!(h.work().join("demo").exists());
    // a destroy that did not end destroyed removes nothing, even after a
    // pass: its bundles, build entries and image tags stay
    let (kept, tags) = (made(&h), h.docker.tags.lock().unwrap().clone());
    assert!(
        kept.iter().any(|k| k.starts_with("bundles/demo-1/")),
        "{kept:?}"
    );
    assert!(
        kept.iter().any(|k| k.starts_with("builds/demo-1/")),
        "{kept:?}"
    );
    assert_eq!(tags.len(), 2);
    pass(&h).await;
    assert_eq!(made(&h), kept);
    assert_eq!(*h.docker.tags.lock().unwrap(), tags);

    *h.iac.leave.lock().unwrap() = None;
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert!(!h.data.path().join("state/demo.tfstate").exists());
    assert!(!h.work().join("demo").exists());
    pass(&h).await;
    assert_eq!(made(&h), Vec::<String>::new());
    assert!(h.docker.tags.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_labelled_container_outside_the_state_fails_the_destroy_until_it_is_gone() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "demo", "test", "sidecar", "x", "sidecar");
    let result = h.destroyed("demo").await;
    failed_at_destroy(&result, "stray-sidecar");
    assert!(h.iac.state_dir.join("demo.tfstate").exists());

    h.docker.remove("stray-sidecar");
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}

#[tokio::test]
async fn a_failed_iac_destroy_names_what_remains_and_keeps_the_files() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.iac.init.lock().unwrap() = Some("Error: Failed to install provider".into());
    let result = h.destroyed("demo").await;
    let excerpt = &result.error.as_ref().unwrap().excerpt;
    assert!(excerpt.ends_with("Failed to install provider"), "{excerpt}");
    for remnant in [
        "tofu init failed",
        "docker_container.hello",
        "docker_container.web",
        "sandcastle_test_demo_hello",
        "sandcastle_test_demo_web",
    ] {
        failed_at_destroy(&result, remnant);
    }
    assert!(h.data.path().join("state/demo.tfstate").exists());
    assert!(h.work().join("demo/1").exists());

    *h.iac.init.lock().unwrap() = None;
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}
