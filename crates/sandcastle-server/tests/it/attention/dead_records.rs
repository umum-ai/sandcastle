//! A dead execution's record of the lock is released by the next start,
//! which goes on.

use super::*;

#[tokio::test]
async fn a_dead_execution_s_record_in_a_destroy_is_released_by_the_next_start_and_the_staging_destroyed()
 {
    for point in ["after-lock", "mid-destroy"] {
        let h = Harness::new();
        h.ready("demo", json!({})).await;
        h.destroy("demo").await.unwrap();
        let dead = h.crash_at(point, "demo", 2).await;
        let held = lock(&h, "demo").unwrap();
        assert_eq!(held.holder, dead, "{point}");
        assert_eq!(journal(&h, "demo").1["locker"], json!(dead));
        pass(&h).await;
        let result = h.run("demo", 2).await;
        assert_eq!(
            result.status,
            Status::Destroyed,
            "{point}: {:?}",
            result.error
        );
        assert_eq!(lock(&h, "demo"), None, "{point}");
        assert_eq!(journal(&h, "demo").1["locker"], Value::Null);
        assert!(
            events(&h, "demo", 2)
                .await
                .contains(&"lock_released".into())
        );
        assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    }
}

#[tokio::test]
async fn a_dead_execution_stopped_right_after_taking_the_record_is_released_and_the_seq_ends_ready()
{
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let dead = h.crash_at("after-lock", "demo", 1).await;
    assert_eq!(lock(&h, "demo").unwrap().holder, dead);
    assert!(h.iac.applies.lock().unwrap().is_empty());
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(lock(&h, "demo"), None);
    assert!(
        events(&h, "demo", 1)
            .await
            .contains(&"lock_released".into())
    );
}

#[tokio::test]
async fn a_dead_execution_stopped_mid_apply_is_released_and_its_pending_bundle_replayed() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("mid-apply", "demo", 1).await;
    let pending = journal(&h, "demo").1["pending"]["bundle"].clone();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let logs = h.logs("demo", 1).await.unwrap();
    let replay = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["event"] == "apply_bundle")
        .unwrap()
        .clone();
    assert_eq!(
        (&replay["bundle"], &replay["replay"]),
        (&pending, &json!(true))
    );
    assert_eq!(lock(&h, "demo"), None);
}
