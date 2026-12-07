//! The bundle: both closures, each module linked beside the stack; destroy,
//! expiry and replay run from it alone, offline.

use super::*;

/// The bundle holds exactly both closures, each module under a directory
/// of its own, linked at `../svc/<name>`: two services whose `deploy/app`
/// each call their own `../shared` reach their own bytes. The stack's own
/// `svc/web/…`, which nothing calls, is in neither its component nor the
/// bundle.
#[tokio::test]
async fn the_bundle_holds_both_closures_and_links_each_module_beside_the_stack() {
    let h = harness(&config(&[("hello", "deploy/app"), ("web", "deploy/app")]));
    let hello = service(&h, "hello", "main", "hello-main", &module("hello"));
    let web = service(&h, "web", "main", "web-main", &module("web"));
    let both = format!("{}{}", calls("hello"), calls("web"));
    let own = "# the stack repository's own svc/web\n";
    let infra = stack(
        &h,
        "infra-both",
        &[
            ("stack/main.tf", "# the stack\n"),
            ("stack/svc.tf", &both),
            ("svc/web/main.tf", own),
        ],
    );
    let without = stack(
        &h,
        "infra-without",
        &[("stack/main.tf", "# the stack\n"), ("stack/svc.tf", &both)],
    );
    let config = &h.config;
    assert_eq!(
        common::stack_digest(&h.github, config, &infra),
        common::stack_digest(&h.github, config, &without)
    );
    stack(
        &h,
        "infra-both",
        &[
            ("stack/main.tf", "# the stack\n"),
            ("stack/svc.tf", &both),
            ("svc/web/main.tf", own),
        ],
    );
    let result = run(&h, "demo", json!({})).await;
    let approval = approval(&result);
    let components = serde_json::to_value(&approval.components).unwrap();
    assert_eq!(components[0], stack_component(&infra));
    assert_eq!(components[1]["repo"], "demo/hello");
    assert_eq!(components[2], web_component(&web));
    assert_eq!(h.approve_as(APPROVER, &approval.id).await.0, 200);
    let ready = h.run("demo", 1).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);

    let bundle = good_bundle(&h, "demo", "demo-1");
    let area = "sandcastle-modules";
    assert_eq!(
        paths(&bundle),
        [
            "modules/web/main.tf",
            &format!("{area}/hello/deploy/app/main.tf"),
            &format!("{area}/hello/deploy/shared/main.tf"),
            &format!("{area}/web/deploy/app/main.tf"),
            &format!("{area}/web/deploy/shared/main.tf"),
            "stack/main.tf",
            "stack/modules.tf",
            "stack/svc.tf",
        ]
    );
    assert_eq!(bundle.path, "stack");
    let entries: Vec<_> = bundle.modules.values().cloned().collect();
    assert_eq!(
        entries,
        [
            format!("{area}/hello/deploy/app"),
            format!("{area}/web/deploy/app")
        ]
    );
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    for (svc, commit) in [("hello", &hello), ("web", &web)] {
        let reached = &applied.modules[&format!("../svc/{svc}")];
        assert_eq!(reached["main.tf"], module(svc)[0].1.as_bytes(), "{commit}");
        let shared = &applied.modules[&format!("../{area}/{svc}/deploy/shared")];
        assert_eq!(shared["main.tf"], module(svc)[1].1.as_bytes());
    }
    // the stack repository's own svc/web is not what ../svc/web reaches
    assert!(
        !applied
            .modules
            .values()
            .any(|m| m.values().any(|b| b == own.as_bytes()))
    );
}

/// Destroy, expiry and the replay of a dead apply run from the stored
/// bundle, the service's module and a pinned remote module included, with
/// GitHub answering nothing.
#[tokio::test]
async fn destroy_expiry_and_replay_run_offline_with_the_service_module() {
    let config = config(&[("web", "deploy/app")]).replace("repos: [", "repos: [demo/modules, ");
    let h = harness(&config);
    let web = service(&h, "web", "main", "web-main", &module("main"));
    let remote = sha("modules-one");
    let notice = Tree::from([("notice/main.tf".into(), ("# notice\n".into(), false))]);
    h.github.set_commit("demo/modules", "main", &remote, notice);
    let source = format!("git::https://github.com/demo/modules.git//notice?ref={remote}");
    let infra = stack(
        &h,
        "infra-calls",
        &[
            ("stack/svc.tf", &calls("web")),
            (
                "stack/remote.tf",
                &format!("module \"notice\" {{\n  source = \"{source}\"\n}}\n"),
            ),
        ],
    );
    h.trust_stack(&infra);
    h.trust_service("web", &web);
    let _expiry = h.serve_background();
    h.advance(5);
    let expires = h.now().as_secs() + TTL;
    assert_eq!(run(&h, "aa", json!({})).await.status, Status::Ready);
    assert_eq!(run(&h, "bb", json!({})).await.status, Status::Ready);
    h.create("cc", json!({})).await.unwrap();
    h.crash_at("after-pending", "cc", 1).await;
    // the service's and the remote module's branches move to commits
    // GitHub no longer serves
    h.github.set_branch("demo/web", "main", &sha("web-gone"));
    let gone = Tree::from([("notice/main.tf".into(), ("# gone\n".into(), false))]);
    h.github
        .set_commit("demo/modules", "main", &sha("modules-gone"), gone);
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    *h.github.fetch_fails.lock().unwrap() = Some("connection refused".into());
    let calls = *h.github.calls.lock().unwrap();

    let destroyed = h.destroyed("aa").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    let destroy = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(
        destroy.modules["../svc/web"]["main.tf"],
        module("main")[0].1.as_bytes()
    );
    let copy = format!("../sandcastle-remote/demo/modules/{remote}/notice");
    assert_eq!(destroy.modules[&copy]["main.tf"], b"# notice\n");
    sandcastle_server::reconcile(&h.ops).await;
    let replayed = h.run("cc", 1).await;
    assert_eq!(replayed.status, Status::Ready, "{:?}", replayed.error);
    ticks_until(&h, expires, "bb", 1).await;
    h.run("bb", 2).await;
    let timed_out = block(h.wait("bb", 2, 0).await.unwrap());
    assert_eq!(timed_out.status, Status::Destroyed, "{:?}", timed_out.error);
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
}
