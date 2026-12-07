//! Containers outside the state (`attention.cause` `outside_state`): before
//! an apply, a container labelled with the staging and the instance that no
//! managed container resource of its state is (by id) ends the seq in
//! `needs_attention`, nothing applied.

use super::*;

/// web's container in the harness's stack.
const WEB: &str = "sandcastle_test_demo_web";

/// The names and ids of a block's `attention.resources`.
fn outside(result: &ResultBlock) -> Vec<(String, String)> {
    let attention = result.attention.as_ref().expect("attention");
    assert_eq!(
        attention.cause,
        sandcastle_core::staging::Cause::OutsideState
    );
    let resources = attention.resources.iter();
    resources.map(|r| (r.name.clone(), r.id.clone())).collect()
}

/// A ready `demo` whose web container was then taken out of its state by
/// hand (`state rm`), and an update (web at `feature`) run to its end: the
/// seq 2 block.
async fn outside_update(h: &Harness) -> ResultBlock {
    h.ready("demo", json!({})).await;
    h.iac.state_rm("demo", "docker_container.web");
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    result
}

/// What the directory `-chdir=` of an import command names.
fn chdir(import: &str) -> std::path::PathBuf {
    let word = import
        .split(' ')
        .find_map(|w| w.trim_matches('\'').strip_prefix("-chdir="));
    word.expect("a -chdir").into()
}

#[tokio::test]
async fn an_update_meeting_a_container_outside_the_state_needs_attention_on_every_surface_and_applies_nothing()
 {
    let h = Harness::new();
    let result = outside_update(&h).await;
    let id = h.docker.id_of(WEB);
    assert_eq!(outside(&result), [(WEB.to_owned(), id.clone())]);
    let attention = result.attention.clone().unwrap();
    assert!(attention.message.unwrap().contains("<address>"));
    let import = &attention.resources[0].import;
    assert!(import.contains(&format!(" '<address>' {id}")), "{import}");
    assert!(
        import.contains(&h.shipped().display().to_string()),
        "{import}"
    );
    assert!(
        import.contains("-state=")
            && import.contains("init")
            && import.contains("TF_VAR_instance=test"),
        "{import}"
    );
    // the directory it names is there while the seq is the latest
    assert!(chdir(import).join("main.tf").is_file(), "{import}");
    // nothing applied: the first apply only; the lock taken is released
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(lock(&h, "demo"), None);
    assert_eq!(journal(&h, "demo").1["locker"], Value::Null);
    let get = h.get("demo").await.unwrap();
    assert_eq!(get["status"], "needs_attention");
    assert_eq!(get["attention"]["cause"], "outside_state");
    assert_eq!(h.wait("demo", 2, 0).await.unwrap(), get);
    let (status, rest_get) = rest(&h, "demo-agent", "GET", "/stagings/demo", None).await;
    assert_eq!((status, &rest_get), (200, &get));
    let path = "/stagings/demo/wait?seq=2&timeout_seconds=0";
    assert_eq!(
        rest(&h, "demo-agent", "GET", path, None).await,
        (200, get.clone())
    );
    let list = h.list().await.unwrap();
    assert_eq!(list["stagings"][0]["attention"], get["attention"]);
    assert_eq!(
        rest(&h, "demo-agent", "GET", "/stagings", None).await,
        (200, list)
    );
    // the event carries the same resources
    let logs = h.logs("demo", 2).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    let event = events
        .iter()
        .find(|e| e["event"] == "needs_attention")
        .unwrap();
    assert_eq!(event["resources"], get["attention"]["resources"]);
    assert_eq!(events.last().unwrap()["event"], "finished");
    assert!(!events.iter().any(|e| e["event"] == "apply_bundle"));
}

#[tokio::test]
async fn a_create_meeting_two_labelled_containers_names_both_and_applies_nothing() {
    let h = Harness::new();
    h.docker.create("left-by-hand", "demo", "test");
    h.docker.create("another", "demo", "test");
    h.create("demo", json!({})).await.unwrap();
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let ids = [h.docker.id_of("left-by-hand"), h.docker.id_of("another")];
    assert_eq!(
        outside(&result),
        [
            ("left-by-hand".to_owned(), ids[0].clone()),
            ("another".into(), ids[1].clone())
        ]
    );
    assert!(h.iac.applies.lock().unwrap().is_empty());
    assert_eq!(lock(&h, "demo"), None);
}

#[tokio::test]
async fn a_held_container_is_matched_by_id_not_by_name() {
    // renamed, it is still the container the state holds: the update goes on
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.rename(WEB, "renamed-by-hand");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert!(!h.docker.has("renamed-by-hand", "demo", "test"));
    // another container under its name: outside
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.remove(WEB);
    h.docker.create(WEB, "demo", "test");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(outside(&result), [(WEB.to_owned(), h.docker.id_of(WEB))]);
}

#[tokio::test]
async fn containers_of_another_staging_or_instance_are_ignored_and_a_staging_with_none_converges() {
    let h = Harness::new();
    h.docker.create("of-bb", "bb", "test");
    h.docker.create("of-other-instance", "demo", "epic-b");
    h.ready("demo", json!({})).await;
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(result.attention, None);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn expiry_leaves_a_staging_with_a_container_outside_its_state_which_keeps_its_slot() {
    let h = Harness::new();
    outside_update(&h).await;
    h.ready("bb", json!({})).await;
    h.ready("cc", json!({})).await;
    let starts = h.executor.starts().len();
    for _ in 0..3 {
        h.advance(TTL);
        pass(&h).await;
    }
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::NeedsAttention);
    assert!(!journal(&h, "demo").1["expired"].as_bool().unwrap());
    let launched: Vec<_> = h.executor.starts()[starts..]
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    assert!(!launched.contains(&"demo".to_owned()), "{launched:?}");
    let no = h.create("dd", json!({})).await.unwrap_err();
    assert!(no.starts_with("staging_limit: "), "{no}");
}

#[tokio::test]
async fn a_non_approver_is_refused_naming_the_containers_and_unlock_finds_no_lock() {
    let h = Harness::new();
    outside_update(&h).await;
    let id = h.docker.id_of(WEB);
    let before = (journal(&h, "demo"), h.executor.starts().len());
    let unchanged = |h: &Harness| {
        assert_eq!((journal(h, "demo"), h.executor.starts().len()), before);
    };
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    for no in [
        h.create("demo", json!({})).await.unwrap_err(),
        h.destroy("demo").await.unwrap_err(),
    ] {
        assert!(no.starts_with("approver_required: "), "{no}");
        assert!(
            no.contains("outside its IaC state") && no.contains(WEB) && no.contains(&id),
            "{no}"
        );
        unchanged(&h);
    }
    let body = json!({"name": "demo", "overrides": {}});
    let call = rest(&h, "demo-agent", "POST", "/stagings", Some(body)).await;
    refused(&call, 409, "approver_required");
    refused(
        &rest(&h, "demo-agent", "DELETE", "/stagings/demo", None).await,
        409,
        "approver_required",
    );
    unchanged(&h);
    *h.github.down.lock().unwrap() = None;
    refused(
        &unlock(&h, APPROVER, "demo", "0123456789abcdef").await,
        409,
        "not_waiting_on_lock",
    );
    unchanged(&h);
}

#[tokio::test]
async fn an_approver_s_update_checks_again_and_converges_once_each_container_is_imported_or_removed()
 {
    let h = Harness::new();
    outside_update(&h).await;
    let web = h.docker.id_of(WEB);
    // one imported, as its command would: the state holds it again
    let mut resources = h.iac.resources("demo").unwrap();
    resources.push(("docker_container.web".into(), web.clone()));
    h.iac.write_state("demo", &resources).unwrap();
    // a container started by hand with the staging's labels
    h.docker.create("by-hand", "demo", "test");
    let body = json!({"name": "demo", "overrides": {"web": "feature"}});
    let (status, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body.clone())).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(
        outside(&result),
        [("by-hand".to_owned(), h.docker.id_of("by-hand"))]
    );
    // again while it remains: the seq before ends superseded
    let (_, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body.clone())).await;
    assert_eq!(handle["seq"], 4);
    assert_eq!(
        block(h.wait("demo", 3, 0).await.unwrap()).status,
        Status::Superseded
    );
    let result = h.run("demo", 4).await;
    assert_eq!(
        outside(&result),
        [("by-hand".to_owned(), h.docker.id_of("by-hand"))]
    );
    // removed by hand: the next approver's update converges
    h.docker.remove("by-hand");
    let (_, handle) = rest(&h, APPROVER, "POST", "/stagings", Some(body)).await;
    let result = h.run("demo", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 2);
    // every labelled container is held by the state; the imported one replaced
    assert!(!h.docker.listed("demo", "test").iter().any(|c| c.id == web));
    assert_eq!(
        h.docker.listed("demo", "test").len(),
        h.iac.addresses("demo").unwrap().len()
    );
}

#[tokio::test]
async fn an_approver_s_destroy_removes_what_the_state_holds_and_fails_naming_the_stray() {
    let h = Harness::new();
    outside_update(&h).await;
    let (status, handle) = rest(&h, APPROVER, "DELETE", "/stagings/demo", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    let result = h.run("demo", 3).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert!(error.message.contains(WEB), "{}", error.message);
    assert_eq!(h.docker.labelled("demo", "test"), [WEB]);
}

#[tokio::test]
async fn an_approver_s_destroy_after_a_blocked_create_removes_the_imported_container_and_names_the_stray()
 {
    let h = Harness::new();
    h.docker.create("imported", "demo", "test");
    h.docker.create("stray", "demo", "test");
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.status, Status::NeedsAttention);
    // one imported with its command: the state holds it
    let id = h.docker.id_of("imported");
    h.iac
        .write_state("demo", &[("docker_container.imported".into(), id)])
        .unwrap();
    let (status, handle) = rest(&h, APPROVER, "DELETE", "/stagings/demo", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)), "{handle}");
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert!(error.message.contains("stray"), "{}", error.message);
    assert!(!error.message.contains("imported"), "{}", error.message);
    assert_eq!(h.docker.labelled("demo", "test"), ["stray"]);
}
