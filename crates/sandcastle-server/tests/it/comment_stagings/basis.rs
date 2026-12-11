//! The basis: shown on every surface, kept by updates from its issue or
//! over REST; it binds its staging against another issue until destroyed.

use super::*;

#[tokio::test]
async fn the_basis_shows_in_get_wait_and_status_by_comment_and_is_null_without_one() {
    let h = Harness::new();
    assert_eq!(comment(&h, 1201, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let get = h.get("hello-1").await.unwrap();
    assert_eq!(get["basis"], "demo/hello#1");
    assert_eq!(h.wait("hello-1", 1, 0).await.unwrap(), get);
    let rest_get = rest(&h, "demo-agent", "GET", "/stagings/hello-1", None).await;
    assert_eq!(rest_get, (200, get.clone()));
    let path = "/stagings/hello-1/wait?seq=1&timeout_seconds=0";
    assert_eq!(
        rest(&h, "demo-agent", "GET", path, None).await,
        (200, get.clone())
    );
    assert_eq!(comment(&h, 1202, 1, "sandcastle status").await, 202);
    assert_eq!(yaml(&reply(&h, 1, 1202)), get);

    h.ready("plain", json!({})).await;
    let get = h.get("plain").await.unwrap();
    assert_eq!(get["basis"], Value::Null);
    let rest_get = rest(&h, "demo-agent", "GET", "/stagings/plain", None).await;
    assert_eq!(rest_get.1["basis"], Value::Null);
}

#[tokio::test]
async fn an_update_from_its_issue_or_over_rest_keeps_the_basis_and_rest_destroys_a_bound_staging() {
    let h = Harness::new();
    assert_eq!(comment(&h, 1301, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let update = "sandcastle create hello-1 web=feature";
    assert_eq!(comment(&h, 1302, 1, update).await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Ready);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1302));
    assert_eq!(
        (&shown["seq"], &shown["status"]),
        (&json!(2), &json!("ready"))
    );
    assert_eq!(shown["composition"]["web"]["requested"], "feature");
    assert_eq!(shown["basis"], "demo/hello#1");

    let body = json!({"name": "hello-1", "overrides": {"web": "main"}});
    let (status, handle) = rest(&h, "demo-agent", "POST", "/stagings", Some(body)).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(3)), "{handle}");
    assert_eq!(h.run("hello-1", 3).await.status, Status::Ready);
    assert_eq!(h.get("hello-1").await.unwrap()["basis"], "demo/hello#1");

    let (status, handle) = rest(&h, "demo-agent", "DELETE", "/stagings/hello-1", None).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(4)), "{handle}");
    assert_eq!(h.run("hello-1", 4).await.status, Status::Destroyed);
}

#[tokio::test]
async fn a_comment_updates_and_destroys_a_live_unbound_staging_which_stays_unbound() {
    let h = Harness::new();
    h.ready("plain", json!({})).await;
    let update = "sandcastle create plain web=feature";
    assert_eq!(comment(&h, 1351, 1, update).await, 202);
    assert_eq!(h.run("plain", 2).await.status, Status::Ready);
    publish(&h).await;
    let shown = yaml(&reply(&h, 1, 1351));
    assert_eq!(
        (&shown["status"], &shown["basis"]),
        (&json!("ready"), &Value::Null)
    );
    assert_eq!(h.get("plain").await.unwrap()["basis"], Value::Null);

    // another issue may too: nothing binds it
    assert_eq!(comment(&h, 1352, 2, "sandcastle destroy plain").await, 202);
    assert_eq!(h.run("plain", 3).await.status, Status::Destroyed);
    publish(&h).await;
    let shown = yaml(&reply(&h, 2, 1352));
    assert_eq!(
        (&shown["status"], &shown["basis"]),
        (&json!("destroyed"), &Value::Null)
    );
    assert_eq!(h.get("plain").await.unwrap()["basis"], Value::Null);
}

#[tokio::test]
async fn another_issue_naming_a_bound_staging_is_refused_and_the_name_is_free_once_destroyed_or_expired()
 {
    let h = Harness::new();
    let _serve = h.serve_background();
    h.clock.until_sleeping(1).await;
    assert_eq!(comment(&h, 1401, 1, "sandcastle create").await, 202);
    h.run("hello-1", 1).await;
    let before = h.store.dump()["journal/hello-1"].clone();
    let starts = h.executor.starts();
    for (id, body) in [
        (1402, "sandcastle create hello-1 web=feature"),
        (1403, "sandcastle destroy hello-1"),
    ] {
        assert_eq!(comment(&h, id, 2, body).await, 202);
        let refused = reply(&h, 2, id);
        assert!(
            refused.body.contains("is bound to demo/hello#1")
                && refused.body.contains("bound_elsewhere"),
            "{}",
            refused.body
        );
        assert!(!refused.body.contains("```yaml"), "{}", refused.body);
        assert!(record(&h, id).ended);
        assert_eq!(h.receipt(&id.to_string())["state"], "rejected");
    }
    assert_eq!(
        h.store.dump()["journal/hello-1"],
        before,
        "the journal unchanged"
    );
    assert_eq!(h.executor.starts(), starts);

    // destroyed from its issue: the name is free for another
    assert_eq!(comment(&h, 1404, 1, "sandcastle destroy").await, 202);
    assert_eq!(h.run("hello-1", 2).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1405, 2, "sandcastle create hello-1").await, 202);
    let created = h.get("hello-1").await.unwrap();
    assert_eq!(
        (&created["seq"], &created["basis"]),
        (&json!(3), &json!("demo/hello#2"))
    );
    let expires = h.now().as_secs() + TTL;
    h.run("hello-1", 3).await;

    // expired: refused from #1 while its down runs, free once it ended
    common::ticks_until(&h, expires, "hello-1", 3).await;
    assert_eq!(h.seq("hello-1").await, 4);
    assert_eq!(comment(&h, 1406, 1, "sandcastle create hello-1").await, 202);
    assert!(reply(&h, 1, 1406).body.contains("is bound to demo/hello#2"));
    assert_eq!(h.run("hello-1", 4).await.status, Status::Destroyed);
    assert_eq!(comment(&h, 1407, 1, "sandcastle create hello-1").await, 202);
    let created = h.get("hello-1").await.unwrap();
    assert_eq!(
        (&created["seq"], &created["basis"]),
        (&json!(5), &json!("demo/hello#1"))
    );
}
