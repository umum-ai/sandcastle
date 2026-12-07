//! The pending config: a pass makes the head's file pending or withdraws
//! it, a stale approval or slow pass never wins, a malformed one is refused.

use super::*;

/// `config/current` records the approved config's id, commit and content.
/// A pushed change alters nothing until approved: the views and the
/// behaviour stay; after a pass it is pending with its id, commit, link to
/// the file at that commit, and problems.
#[tokio::test]
async fn a_pushed_change_is_pending_after_a_pass_and_in_effect_only_once_approved() {
    let h = Harness::new();
    let first = current(&h);
    let id = config_id(text(CONFIG).as_bytes());
    let commit = sha(&format!("control-{id}"));
    assert_eq!(
        first,
        Current {
            id: id.clone(),
            commit: commit.clone(),
            content: text(CONFIG),
        }
    );
    let before = configs(&h.router).await;
    assert_eq!(
        before,
        json!({"current": view(&text(CONFIG)), "pending": null})
    );

    let limited = changed("stagings: 3", "stagings: 1");
    let pushed = push_config(&h.github, &h.settings, &limited);
    assert_eq!(configs(&h.router).await, before);
    create(&h.router, &TOKEN, "one", json!({})).await.ok();
    create(&h.router, &TOKEN, "two", json!({})).await.ok();

    pass(&h.ops).await;
    let pending = config_id(limited.as_bytes());
    let link = file_link(&h.settings.github, CONTROL_REPO, &pushed, CONTROL_PATH);
    assert!(link.ends_with(&format!("/{CONTROL_REPO}/blob/{pushed}/{CONTROL_PATH}")));
    assert_eq!(
        configs(&h.router).await,
        json!({"current": view(&text(CONFIG)),
               "pending": {"id": pending, "commit": pushed, "link": link, "problems": []}})
    );
    assert_eq!(current(&h), first);
    // still the limit of 3
    create(&h.router, &TOKEN, "three", json!({})).await.ok();
}

/// A separate reconciler (`sandcastle reconcile`) and the serving router
/// share one Store: once its pass supersedes the pending A by B, the router
/// shows B and refuses A as `stale_config`, also once rebuilt.
#[tokio::test]
async fn a_pass_of_another_process_supersedes_the_pending_config_for_the_router() {
    let mut h = Harness::new();
    let reconciler = h.new_ops();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&reconciler).await;
    let (id_a, id_b) = (config_id(a.as_bytes()), config_id(b.as_bytes()));
    assert_eq!(configs(&h.router).await["pending"]["id"], id_a.as_str());
    push_config(&h.github, &h.settings, &b);
    pass(&reconciler).await;
    for restarted in [false, true] {
        if restarted {
            h.restart();
        }
        assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
        let message = approve(&h.router, &id_a).await.error(409, "stale_config");
        assert!(message.contains(&id_a), "{message}");
    }
    assert_eq!(current(&h).content, text(CONFIG));
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// With A current and B pending, the head returning to A's bytes at a later
/// commit withdraws B at the next pass: nothing is pending, B is refused
/// `stale_config`, and A keeps its approved commit.
#[tokio::test]
async fn the_head_back_at_the_current_bytes_withdraws_the_pending_config() {
    let h = Harness::new();
    let a = current(&h);
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());

    let later = sha("control-revert");
    assert_ne!(later, a.commit);
    let tree = Tree::from([(CONTROL_PATH.into(), (a.content.clone(), false))]);
    h.github.set_commit(CONTROL_REPO, "main", &later, tree);
    pass(&h.ops).await;
    assert_eq!(
        configs(&h.router).await,
        json!({"current": {"id": a.id, "commit": a.commit}, "pending": null})
    );
    approve(&h.router, &id_b).await.error(409, "stale_config");
    assert_eq!(current(&h), a);
}

/// An approval held after it judged the pending A, while another reconciler
/// publishes B, is refused `stale_config` once released: the previous
/// config stays current.
#[tokio::test]
async fn an_approval_overtaken_by_a_pass_is_refused_stale() {
    let h = Harness::new();
    let before = current(&h);
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let id_a = config_id(a.as_bytes());
    let (reached, release) = h.faults.hold("config-approval-after-read");
    let approval = tokio::spawn({
        let router = h.router.clone();
        let id = id_a.clone();
        async move { approve(&router, &id).await }
    });
    reached.await.unwrap();
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    approval.await.unwrap().error(409, "stale_config");
    assert_eq!(current(&h), before);
    let seen = configs(&h.router).await;
    assert_eq!(seen["current"], view(&text(CONFIG)));
    assert_eq!(seen["pending"]["id"], config_id(b.as_bytes()).as_str());
}

/// An approval of A held after it judged A, while another reconciler
/// publishes B and B is approved, is refused `stale_config` once released:
/// it never overwrites the newer approval.
#[tokio::test]
async fn an_older_approval_never_overwrites_a_newer_one() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let (reached, release) = h.faults.hold("config-approval-after-read");
    let approval = tokio::spawn({
        let router = h.router.clone();
        let id = config_id(a.as_bytes());
        async move { approve(&router, &id).await }
    });
    reached.await.unwrap();
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    release.send(()).unwrap();
    approval.await.unwrap().error(409, "stale_config");
    assert_eq!(current(&h).content, b);
    assert_eq!(configs(&h.router).await["current"], view(&b));
}

/// A pass whose read of the file at A's commit is slow while another
/// reconciler publishes B never puts A back: B stays pending and A is
/// refused `stale_config`.
#[tokio::test]
async fn a_slow_pass_never_puts_back_a_superseded_config() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    let release = h.github.gates.hold("file", CONTROL_REPO);
    let slow = tokio::spawn({
        let ops = Arc::new(h.new_ops());
        async move { pass(&ops).await }
    });
    h.github.gates.entered.notified().await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    slow.await.unwrap();
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
    let id_a = config_id(a.as_bytes());
    approve(&h.router, &id_a).await.error(409, "stale_config");
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// With A superseded by B, a slow read of the head briefly back at A is
/// fenced by a newer pass that sees B again and changes nothing: B stays
/// pending and A stays stale.
#[tokio::test]
async fn a_newer_pass_that_changes_nothing_still_fences_a_slow_one() {
    let h = Harness::new();
    let a = changed("stagings: 3", "stagings: 2");
    let b = changed("stagings: 3", "stagings: 1");
    push_config(&h.github, &h.settings, &a);
    pass(&h.ops).await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    push_config(&h.github, &h.settings, &a);
    let release = h.github.gates.hold("file", CONTROL_REPO);
    let slow = tokio::spawn({
        let ops = Arc::new(h.new_ops());
        async move { pass(&ops).await }
    });
    h.github.gates.entered.notified().await;
    push_config(&h.github, &h.settings, &b);
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    slow.await.unwrap();
    let id_b = config_id(b.as_bytes());
    assert_eq!(configs(&h.router).await["pending"]["id"], id_b.as_str());
    let id_a = config_id(a.as_bytes());
    approve(&h.router, &id_a).await.error(409, "stale_config");
    assert_eq!(approve(&h.router, &id_b).await.ok()["id"], id_b.as_str());
}

/// A malformed file is pending under the first 16 hex digits of the SHA-256
/// of its bytes, with the schema's diagnostic in the view and in the
/// approval's refusal (`config_problems`); the current config stays in
/// effect. A failed read of the control repository changes nothing pending.
#[tokio::test]
async fn a_malformed_config_is_pending_with_its_diagnostic_and_refused() {
    let h = Harness::new();
    let malformed = changed("stagings: 3", "stagings: lots");
    push_config(&h.github, &h.settings, &malformed);
    pass(&h.ops).await;
    let digest = sha2::Sha256::digest(malformed.as_bytes());
    let id = digest.iter().fold(String::new(), |mut id, b| {
        write!(id, "{b:02x}").unwrap();
        id
    });
    let id = &id[..16];
    let pending = configs(&h.router).await["pending"].clone();
    assert_eq!(pending["id"], id);
    let problems = pending["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let problem = problems[0].as_str().unwrap();
    assert!(
        problem.contains("limits.stagings") && problem.contains("invalid"),
        "{problem}"
    );
    let message = approve(&h.router, id).await.error(422, "config_problems");
    assert!(message.contains(problem), "{message}");
    assert_eq!(current(&h).content, text(CONFIG));
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();

    let record = h.store.dump()[control::CURRENT].clone();
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    push_config(
        &h.github,
        &h.settings,
        &changed("stagings: 3", "stagings: 1"),
    );
    pass(&h.ops).await;
    assert_eq!(h.store.dump()[control::CURRENT], record);
    assert_eq!(configs(&h.router).await["pending"], pending);
}
