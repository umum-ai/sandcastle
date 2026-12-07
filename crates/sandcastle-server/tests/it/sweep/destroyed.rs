//! A destroyed staging's artifacts go at the next pass, each line naming
//! its incarnation, and leave another staging's or incarnation's alone.

use super::*;

/// Every Store record of the incarnation `inc`.
fn records_of(h: &Harness, inc: &str) -> Vec<String> {
    let of = |k: &String| k.split('/').nth(1) == Some(inc);
    h.store.records().into_keys().filter(of).collect()
}

#[tokio::test]
async fn a_destroyed_or_expired_staging_s_artifacts_go_at_the_next_pass_each_named_with_its_incarnation()
 {
    for expire in [false, true] {
        let h = Harness::new();
        let ready = h.ready("demo", json!({})).await;
        let before = artifacts(&h);
        assert_eq!(before.0, ids(&ready).into_iter().collect::<Vec<_>>());
        assert_eq!((before.1.len(), before.2.len()), (2, 1));
        let tail = "; of staging demo created at seq 1";
        let mut lines = BTreeSet::from([format!("removed bundle {}{tail}", digest(&before.2[0]))]);
        for id in &before.0 {
            let tag = h.docker.tags_of(id).join(", ");
            lines.insert(format!("removed image {id} (untagged {tag}){tail}"));
            for entry in entries_naming(&h, id) {
                lines.insert(format!("removed {entry} (image {id}){tail}"));
            }
        }
        if expire {
            h.advance(TTL);
            let lines = pass(&h).await;
            assert!(lines[0].contains("expired"), "{lines:?}");
            nothing(&lines);
            assert_eq!(h.run("demo", 2).await.status, Status::Destroyed);
        } else {
            h.destroyed("demo").await;
        }
        assert_eq!(artifacts(&h), before);

        assert_eq!(set(&swept(&pass(&h).await)), lines);
        assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
        assert!(!h.store.records().keys().any(|k| k.starts_with("sweep/")));
        assert_eq!(h.images.untagged.lock().unwrap().len(), 2);
        // the removal's lines count as something done; then there is nothing
        let lines = pass(&h).await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("nothing to do"), "{lines:?}");

        // Created again: built again, and ready.
        h.ready("demo", json!({})).await;
        assert_eq!(h.builder.greetings().len(), 4);
        consistent(&h);
    }
}

#[tokio::test]
async fn stagings_with_equal_inputs_each_build_and_a_destroy_removes_only_its_own() {
    let h = Harness::new();
    let demo = h.ready("demo", json!({})).await;
    let other = h.ready("other", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 4, "one build each, not shared");
    for svc in ["hello", "web"] {
        assert!(other.builds[svc].built);
        assert_eq!(other.builds[svc].digest, demo.builds[svc].digest);
        assert_eq!(h.docker.tags_of(&other.builds[svc].digest).len(), 2);
    }
    let theirs = records_of(&h, "other-1");
    h.destroyed("demo").await;

    // demo's go at the next pass; an image ID both built stays with other's tag
    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    for line in &lines {
        assert!(
            line.ends_with("; of staging demo created at seq 1"),
            "{line}"
        );
    }
    let stays = lines
        .iter()
        .filter(|l| l.contains("it stays, still tagged"));
    assert_eq!(stays.count(), 2, "{lines:?}");
    assert_eq!(records_of(&h, "demo-1"), [] as [String; 0]);
    assert_eq!(records_of(&h, "other-1"), theirs);

    // other lives on: updated with the same refs before it expires
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + 3 * INTERVAL, Some("other")).await;
    assert!(lines.is_empty(), "{lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&other).into_iter().collect::<Vec<_>>());
    for id in &now.0 {
        assert_eq!(h.docker.tags_of(id).len(), 1, "{id} keeps other's tag");
    }
    assert_eq!((now.1.len(), now.2.len()), (2, 1));
    assert!(h.seq("other").await > 2);
    consistent(&h);
}

#[tokio::test]
async fn a_recreated_name_builds_afresh_and_the_old_incarnation_s_removal_leaves_the_new_one_s() {
    let h = Harness::new();
    let old = h.ready("demo", json!({})).await;
    let old_tags: Vec<_> = ids(&old).iter().map(|id| h.docker.tags_of(id)).collect();
    h.destroyed("demo").await;
    // created again before any pass: a new incarnation, which builds afresh
    let new = h.ready("demo", json!({})).await;
    assert_eq!(new.seq, 3);
    assert_eq!(h.builder.greetings().len(), 4, "built again");
    for svc in ["hello", "web"] {
        assert!(new.builds[svc].built);
        assert_eq!(new.builds[svc].digest, old.builds[svc].digest);
    }
    assert_eq!(artifacts(&h).2.len(), 2, "a bundle of each incarnation");
    let fresh = records_of(&h, "demo-3");
    let snapshot = |h: &Harness| {
        let records = h.store.records();
        fresh
            .iter()
            .map(|k| records.get(k).cloned())
            .collect::<Vec<_>>()
    };
    let kept = snapshot(&h);

    let lines = swept(&pass(&h).await);
    assert_eq!(lines.len(), 5, "{lines:?}");
    for line in &lines {
        assert!(
            line.ends_with("; of staging demo created at seq 1"),
            "{line}"
        );
    }
    assert_eq!(records_of(&h, "demo-1"), [] as [String; 0]);
    assert_eq!(snapshot(&h), kept);
    for (id, old) in ids(&new).iter().zip(&old_tags) {
        let tags = h.docker.tags_of(id);
        assert_eq!(tags.len(), 1, "{id}");
        assert!(!old.contains(&tags[0]), "{id} keeps the new tag");
    }

    // the new incarnation lives on, updated before it expires
    let start = h.now().as_secs();
    let lines = passes_until(&h, start + GRACE + 3 * INTERVAL, Some("demo")).await;
    assert!(lines.is_empty(), "{lines:?}");
    let now = artifacts(&h);
    assert_eq!(now.0, ids(&new).into_iter().collect::<Vec<_>>());
    assert_eq!((now.1.len(), now.2.len()), (2, 1));
    assert!(now.2[0].starts_with("bundles/demo-3/"));
    consistent(&h);
}
