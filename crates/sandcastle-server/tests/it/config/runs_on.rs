//! What each execution, seq and process runs on: the config current at its
//! start, the sources its seq was admitted under, never the head.

use super::*;

/// An execution that read config A before B was approved runs to its end on
/// A (its `IaC` environment) and is `ready`; the next one runs on B. After B
/// is approved, stagings created under A are destroyed from their bundles,
/// one on request and one by a reconciler pass past its TTL.
#[tokio::test]
async fn an_execution_runs_on_the_config_it_read_and_bundles_destroy_after_a_change() {
    let env = tagged;
    let h = Harness::with_config("test", Arc::default(), &env("a"));
    h.ready("old", json!({})).await;
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    let (reached, release) = h.faults.hold("after-lease");
    let (_, run) = h.spawn_run("demo", 1);
    reached.await.unwrap();
    let b = env("b");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["a", "a"]
    );

    h.ready("new", json!({})).await;
    assert_eq!(tag(&h.iac.applies.lock().unwrap()[2].request), "b");

    let destroyed = h.destroyed("demo").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    h.advance(TTL + 1);
    pass(&h.ops).await;
    let seq = h.seq("old").await;
    h.run("old", seq).await;
    let old = block(h.wait("old", seq, 0).await.unwrap());
    assert_eq!(old.status, Status::Destroyed, "{:?}", old.error);
    // both from the bundles their applies under A wrote
    let destroys = h.iac.destroys.lock().unwrap().clone();
    let tags: Vec<_> = destroys.iter().map(|d| tag(&d.request)).collect();
    assert_eq!(tags, ["a", "a"]);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert_eq!(h.docker.labelled("old", "test"), [] as [String; 0]);
}

/// An execution that died under A before any step is replaced, once B is
/// approved, by one that reads B at its start: its apply has B's `IaC`
/// environment and `env_secrets` mapping (no bundle was written under A),
/// with the pins and sources the seq was admitted with.
#[tokio::test]
async fn a_replacement_execution_runs_on_the_config_current_at_its_start() {
    let a = secrets::mapped(&tagged("a"), "TF_VAR_key: key-a");
    let h = Harness::with_config("test", Arc::default(), &a);
    h.write_env_file("key-a=value-a\nkey-b=value-b\n");
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    h.crash_at("after-lease", "demo", 1).await;
    let b = secrets::mapped(&tagged("b"), "TF_VAR_key: key-b");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    // the pass launches the dead execution's replacement
    pass(&h.ops).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["b"]
    );
    assert_eq!(
        secrets::given(&applies[0]),
        ("key-b".into(), "value-b".into())
    );
}

/// The test config with `TF_VAR_tag: <tag>` in its `IaC` environment.
fn tagged(tag: &str) -> String {
    text(CONFIG).replace(
        "TF_VAR_host: localhost}",
        &format!("TF_VAR_host: localhost, TF_VAR_tag: {tag}}}"),
    )
}

fn tag(request: &sandcastle_core::providers::ApplyRequest) -> String {
    request.env["TF_VAR_tag"].clone()
}

/// An execution held on config A hands off to a newer seq admitted under
/// B, which names a service only B has; C, without that service, is
/// approved before the handoff: the seq keeps B's services, which its
/// pins were resolved against, builds the new service and is `ready`,
/// while its apply keeps A's `IaC` environment, which the execution read at
/// its start.
#[tokio::test]
async fn a_newer_seq_keeps_the_sources_it_was_admitted_under() {
    let h = Harness::with_config("test", Arc::default(), &tagged("a"));
    h.github.set_branch("demo/api", "main", &sha("api-main"));
    create(&h.router, &TOKEN, "demo", json!({})).await.ok();
    let (reached, release) = h.faults.hold("after-lease");
    let (_, run) = h.spawn_run("demo", 1);
    reached.await.unwrap();
    let b = tagged("b")
        .replace("demo/site]", "demo/site, demo/api]")
        .replace(
            "limits:",
            "  api: {repo: demo/api, build: {dockerfile: Dockerfile}}\nlimits:",
        );
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    let update = create(&h.router, &TOKEN, "demo", json!({"api": "main"})).await;
    assert_eq!(update.ok()["seq"], 2);
    let c = tagged("c").replace("stagings: 3", "stagings: 2");
    push_config(&h.github, &h.settings, &c);
    pass(&h.ops).await;
    approve(&h.router, &config_id(c.as_bytes())).await.ok();
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    let context = |b: &common::Built| b.request.context.file_name().unwrap().to_owned();
    let built: Vec<_> = h
        .builder
        .builds
        .lock()
        .unwrap()
        .iter()
        .map(context)
        .collect();
    assert!(
        built
            .iter()
            .any(|c| c.to_string_lossy().starts_with("api-")),
        "{built:?}"
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(
        applies.iter().map(|a| tag(&a.request)).collect::<Vec<_>>(),
        ["a"]
    );
}

/// A new Ops over the same Store runs on `config/current` while the head
/// holds another config: its `allow` and `limits.stagings` are current's.
#[tokio::test]
async fn a_new_process_runs_on_the_current_config_not_the_head() {
    let h = Harness::new();
    let head = changed("stagings: 3", "stagings: 1")
        .replace("allow: [demo-agent, second-agent]", "allow: [second-agent]");
    push_config(&h.github, &h.settings, &head);
    let ops = Arc::new(h.new_ops());
    pass(&ops).await;
    let router = sandcastle_server::router(ops, KEY, None, None);
    create(&router, &TOKEN, "one", json!({})).await.ok();
    create(&router, &TOKEN, "two", json!({})).await.ok();
    let seen = configs(&router).await;
    assert_eq!(seen["current"], view(&text(CONFIG)));
    assert_eq!(seen["pending"]["id"], config_id(head.as_bytes()).as_str());
}
