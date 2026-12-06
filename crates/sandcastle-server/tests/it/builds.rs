//! Builds by key (PRD §6.6 `builds`, §7.2 `builds/<key>`, §9.3, §10 "…during
//! a build"): an image is built once per key within its staging's
//! incarnation, claimed in the build index, waited for by every other
//! execution of it that needs it, recovered by tag when its execution dies,
//! and run by its digest; another staging, or the name created again,
//! builds its own.

use crate::common;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use common::{BASE, CONFIG, Harness, Tree, block, sha};
use sandcastle_core::{
    builds::Entry,
    providers::{Attempt, Prober},
    staging::{BuildRef, ImageBuild, Status},
};
use serde_json::{Value, json};

const HELLO: &str = "demo/hello";

/// A reconciler pass through the entry `sandcastle reconcile` calls.
async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

fn from(name: &str, seq: u64) -> BuildRef {
    BuildRef {
        name: name.into(),
        seq,
    }
}

/// The build index: key → entry.
fn index(h: &Harness) -> BTreeMap<String, Entry> {
    h.store
        .dump()
        .into_iter()
        .filter_map(|(k, v)| {
            let key = k.strip_prefix("builds/")?.to_owned();
            Some((key, serde_json::from_slice(&v.value).unwrap()))
        })
        .collect()
}

/// The image of `svc` as `get_staging` shows it.
async fn image(h: &Harness, name: &str, svc: &str) -> ImageBuild {
    block(h.get(name).await.unwrap()).builds[svc].clone()
}

/// The events of a seq's log whose `event` is `kind`.
async fn events(h: &Harness, name: &str, seq: u64, kind: &str) -> Vec<Value> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    events
        .iter()
        .filter(|e| e["event"] == kind)
        .cloned()
        .collect()
}

/// The links of the ended `build` step of a seq: the outputs of its own
/// builds.
async fn build_links(h: &Harness, name: &str, seq: u64) -> Vec<Value> {
    let ended = events(h, name, seq, "ended").await;
    let build = ended.iter().find(|e| e["step"] == "build").unwrap();
    build["links"].as_array().unwrap().clone()
}

/// The text a link serves.
async fn opened(h: &Harness, link: &str) -> String {
    let (status, _, body) = h.open(link).await;
    assert_eq!(status, 200, "{link}");
    body
}

/// The staging answers `hello from <reference>` with its own SHA, from a
/// container created with the digest the result block shows for hello,
/// which is the digest of a hit of the index made by the build shown.
async fn answers(h: &Harness, name: &str, reference: &str) {
    let result = block(h.get(name).await.unwrap());
    assert_eq!(result.status, Status::Ready, "{name}: {:?}", result.error);
    let sha = &result.composition["hello"].sha;
    let page = h.targets.get(&result.urls["hello"]).await.unwrap().body;
    assert_eq!(
        page,
        format!("hello from {reference}\nsha: {sha}\n"),
        "{name}"
    );
    let hello = &result.builds["hello"];
    let container = format!("sandcastle_test_{name}_hello");
    let containers = h.docker.all();
    let container = containers.iter().find(|c| c.name == container).unwrap();
    assert_eq!(container.image, hello.digest, "{name}");
    assert!(hello.digest.starts_with("sha256:"));
    let hit = index(h).into_values().any(|e| {
        matches!(e, Entry::Built { digest, from, .. } if digest == hello.digest && from == hello.from)
    });
    assert!(hit, "{name}: no index entry for {hello:?}");
}

#[tokio::test]
async fn a_second_staging_and_a_re_create_build_their_own_hello_with_their_own_source_and_link() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    let built = image(&h, "aa", "hello").await;
    assert!(built.built);
    assert_eq!(built.from, from("aa", 1));
    assert!(built.link.starts_with(&format!("{BASE}/logs/aa/1/")));
    assert!(opened(&h, &built.link).await.contains("hello from main"));
    assert_eq!(build_links(&h, "aa", 1).await.len(), 2);
    assert_eq!(h.builder.builds.lock().unwrap().len(), 2);

    // equal inputs, another staging: nothing is shared, it builds its own
    h.ready("bb", json!({})).await;
    let own = image(&h, "bb", "hello").await;
    assert!(own.built);
    assert_eq!(own.from, from("bb", 1));
    assert!(own.link.starts_with(&format!("{BASE}/logs/bb/1/")));
    assert_eq!(h.builder.builds.lock().unwrap().len(), 4);
    assert_eq!(build_links(&h, "bb", 1).await.len(), 2);
    let shown = events(&h, "bb", 1, "image").await;
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0]["service"], "hello");
    assert_eq!(shown[0]["image"], json!(own));
    assert!(shown.iter().all(|e| e["image"]["built"] == true));
    answers(&h, "aa", "main").await;
    answers(&h, "bb", "main").await;

    // destroyed and created again with the same contents: a new incarnation,
    // every build built again, nothing reused
    h.destroyed("aa").await;
    let again = h.ready("aa", json!({})).await;
    assert_eq!(again.seq, 3);
    for svc in ["hello", "web"] {
        let image = image(&h, "aa", svc).await;
        assert_eq!((image.built, &image.from), (true, &from("aa", 3)), "{svc}");
    }
    assert_eq!(h.builder.builds.lock().unwrap().len(), 6);
    answers(&h, "aa", "main").await;
}

#[tokio::test]
async fn an_update_builds_only_the_service_whose_contents_changed() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    let web = image(&h, "aa", "web").await;
    let hello = image(&h, "aa", "hello").await;

    let update = h.ready("aa", json!({"hello": "feature"})).await;
    let feature = image(&h, "aa", "hello").await;
    assert_eq!(feature.from, from("aa", update.seq));
    assert!(feature.built);
    assert_ne!(feature.digest, hello.digest);
    assert_eq!(
        build_links(&h, "aa", update.seq).await,
        [json!(feature.link)]
    );
    assert_eq!(
        image(&h, "aa", "web").await,
        ImageBuild {
            built: false,
            ..web.clone()
        }
    );
    answers(&h, "aa", "feature").await;

    let update = h
        .ready("aa", json!({"hello": "feature", "web": "feature"}))
        .await;
    let web_feature = image(&h, "aa", "web").await;
    assert!(web_feature.built && web_feature.digest != web.digest);
    assert_eq!(
        image(&h, "aa", "hello").await,
        ImageBuild {
            built: false,
            ..feature
        }
    );
    assert_eq!(build_links(&h, "aa", update.seq).await.len(), 1);
    assert_eq!(
        h.builder.greetings(),
        [
            "hello from main\n",
            "web from main\n",
            "hello from feature\n",
            "web from feature\n"
        ]
    );
    let page = h.targets.get(&update.urls["web"]).await.unwrap().body;
    assert!(page.starts_with("web from feature\n"), "{page}");
}

#[tokio::test]
async fn the_same_contents_at_another_sha_have_the_same_key_and_no_build() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    let tree = h.github.tree(&sha("hello-main"));
    h.github.set_commit(HELLO, "copy", &sha("hello-copy"), tree);
    let copy = h.ready("aa", json!({"hello": "copy"})).await;
    assert_eq!(h.builder.builds.lock().unwrap().len(), 2);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, hello.from), (false, from("aa", 1)));
    assert_eq!(index(&h).len(), 2);
    // the image is the earlier seq's; the SHA it reports is the update's
    let page = h.targets.get(&copy.urls["hello"]).await.unwrap().body;
    assert_eq!(
        page,
        format!("hello from main\nsha: {}\n", sha("hello-copy"))
    );
}

/// The config with hello's build as given.
fn config(build: &str) -> String {
    CONFIG.replace(
        "hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}",
        &format!("hello: {{repo: demo/hello, build: {build}}}"),
    )
}

#[tokio::test]
async fn any_changed_input_is_a_new_key_and_a_build() {
    type Change<'a> = (&'a str, &'a dyn Fn(&Harness));
    let base = tree_with_variants();
    // Each change of one input, against the same staging's first build.
    let changes: [Change; 6] = [
        ("a changed file", &|h| {
            let mut tree = base.clone();
            tree.insert("main.py".into(), ("print(2)\n".into(), false));
            h.github.set_commit(HELLO, "main", &sha("hello-2"), tree);
        }),
        ("only an exec bit", &|h| {
            let mut tree = base.clone();
            tree.insert("main.py".into(), ("print(1)\n".into(), true));
            h.github.set_commit(HELLO, "main", &sha("hello-2"), tree);
        }),
        ("the builder's version", &|h| {
            *h.builder.version.lock().unwrap() = "fake-builder 2".into();
        }),
        ("another Dockerfile in the same tree", &|h| {
            h.reconfigure(&config("{dockerfile: Dockerfile.alt}"));
        }),
        ("another target", &|h| {
            h.reconfigure(&config("{dockerfile: Dockerfile, target: slim}"));
        }),
        ("another arg", &|h| {
            h.reconfigure(&config("{dockerfile: Dockerfile, args: {MODE: fast}}"));
        }),
    ];
    for (change, apply) in changes {
        let h = Harness::new();
        h.github
            .set_commit(HELLO, "main", &sha("hello-1"), base.clone());
        h.ready("aa", json!({})).await;
        let first = image(&h, "aa", "hello").await;
        // the same again is a hit
        h.ready("aa", json!({})).await;
        assert!(!image(&h, "aa", "hello").await.built, "{change}");
        apply(&h);
        let result = h.ready("aa", json!({})).await;
        let second = image(&h, "aa", "hello").await;
        assert!(second.built, "{change}");
        assert_eq!(second.from, from("aa", result.seq), "{change}");
        let hellos = h.builder.of("hello from main\n");
        assert_eq!(hellos.len(), 2, "{change}");
        // the builder's version is in web's key too
        let web = h.builder.of("web from main\n").len();
        let keys = if change == "the builder's version" {
            4
        } else {
            3
        };
        assert_eq!((index(&h).len(), web), (keys, keys - 2), "{change}");
        if change != "the builder's version" {
            assert_ne!(second.digest, first.digest, "{change}");
        }
        let request = &hellos[1].request;
        match change {
            "another Dockerfile in the same tree" => {
                assert_eq!(request.dockerfile, "Dockerfile.alt");
            }
            "another target" => assert_eq!(request.target.as_deref(), Some("slim")),
            "another arg" => assert_eq!(request.args["MODE"], "fast"),
            _ => {}
        }
        answers(&h, "aa", "main").await;
    }
}

/// hello's tree with a second Dockerfile and a source file.
fn tree_with_variants() -> Tree {
    Tree::from([
        (
            "Dockerfile".into(),
            ("FROM busybox:1.37\nCOPY . /\n".into(), false),
        ),
        (
            "Dockerfile.alt".into(),
            ("FROM busybox:1.37\nCOPY greeting.txt /\n".into(), false),
        ),
        ("greeting.txt".into(), ("hello from main\n".into(), false)),
        ("main.py".into(), ("print(1)\n".into(), false)),
    ])
}

#[tokio::test]
async fn a_templated_arg_is_built_with_each_stagings_name_and_kept_by_its_updates() {
    let h = Harness::with_config(
        "test",
        Arc::default(),
        &config("{dockerfile: Dockerfile, args: {URL: 'https://{name}.staging.test', MODE: x}}"),
    );
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({})).await;
    let hellos = h.builder.of("hello from main\n");
    assert_eq!(hellos.len(), 2);
    assert_eq!(hellos[0].request.args["URL"], "https://aa.staging.test");
    assert_eq!(hellos[1].request.args["URL"], "https://bb.staging.test");
    assert_eq!(hellos[1].request.args["MODE"], "x");
    assert_ne!(
        image(&h, "aa", "hello").await.digest,
        image(&h, "bb", "hello").await.digest
    );
    // the same name gives the same key: an update reuses its earlier seq's
    h.ready("aa", json!({})).await;
    assert_eq!(h.builder.of("hello from main\n").len(), 2);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, hello.from), (false, from("aa", 1)));
}

/// Two services of one staging built from the same inputs (an API and its
/// worker from one image) share a key: the first builds it, the second
/// reuses that build in the same run.
#[tokio::test]
async fn services_sharing_a_key_in_one_staging_build_it_once_and_the_second_reuses_it() {
    let both = CONFIG.replace(
        "  web: {repo",
        "  worker: {repo: demo/hello, build: {dockerfile: Dockerfile}}\n  web: {repo",
    );
    let h = Harness::with_config("test", Arc::default(), &both);
    h.ready("aa", json!({})).await;
    assert_eq!(h.builder.of("hello from main\n").len(), 1);
    let hello = image(&h, "aa", "hello").await;
    assert!(hello.built);
    let worker = image(&h, "aa", "worker").await;
    assert_eq!(
        worker,
        ImageBuild {
            built: false,
            ..hello.clone()
        }
    );
    let shown = events(&h, "aa", 1, "image").await;
    let of = |svc: &str| shown.iter().find(|e| e["service"] == svc).unwrap()["image"].clone();
    assert_eq!(of("hello"), json!(hello));
    assert_eq!(of("worker"), json!(worker));
    // the outputs of hello's and web's builds, none of the worker's own
    assert_eq!(build_links(&h, "aa", 1).await.len(), 2);
    answers(&h, "aa", "main").await;
}

#[tokio::test]
async fn the_stack_runs_each_image_by_the_digest_of_its_index_entry() {
    let h = Harness::new();
    h.ready("aa", json!({})).await;
    h.ready("bb", json!({"hello": "feature"})).await;
    h.ready("aa", json!({"hello": "feature"})).await;
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 3);
    let built: BTreeMap<String, String> = index(&h)
        .into_values()
        .map(|e| match e {
            Entry::Built { digest, from, .. } => (digest, format!("{}/{}", from.name, from.seq)),
            other => panic!("{other:?}"),
        })
        .collect();
    for apply in &applies {
        let inputs = &apply.request.inputs;
        for (svc, image) in &inputs.images {
            // a digest of the index, never a tag that names the staging or seq
            assert!(built.contains_key(image), "{svc}: {image}");
            assert!(image.starts_with("sha256:") && image.len() == 71, "{image}");
        }
    }
    // aa's update and bb each built hello alike: the same image ID
    assert_eq!(
        applies[1].request.inputs.images["hello"],
        applies[2].request.inputs.images["hello"]
    );
    for c in h.docker.all().iter().filter(|c| c.port != 0) {
        assert!(built.contains_key(&c.image), "{c:?}");
    }
    answers(&h, "aa", "feature").await;
    answers(&h, "bb", "feature").await;
}

#[tokio::test]
async fn two_stagings_at_once_with_the_same_unbuilt_contents_each_build_their_own() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    h.create("bb", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    // aa's build of the same key is in flight: bb neither waits for it nor
    // reuses it
    let bb = h.run("bb", 1).await;
    assert_eq!(bb.status, Status::Ready, "{:?}", bb.error);
    assert_eq!(
        events(&h, "bb", 1, "waiting_for_build").await,
        [] as [serde_json::Value; 0]
    );
    release.send(()).unwrap();
    let aa = h.driven(aa).await.unwrap().unwrap();
    assert_eq!(aa.status, Status::Ready, "{:?}", aa.error);
    assert_eq!(h.builder.of("hello from feature\n").len(), 2);
    assert_eq!(h.builder.of("web from main\n").len(), 2);
    for name in ["aa", "bb"] {
        let hello = image(&h, name, "hello").await;
        assert_eq!((hello.built, &hello.from), (true, &from(name, 1)), "{name}");
        let shown = events(&h, name, 1, "image").await;
        assert!(shown.iter().all(|e| e["image"]["built"] == true), "{name}");
        answers(&h, name, "feature").await;
    }
}

/// An update admitted while its older seq builds is converged once that
/// build step ends (a step in flight is never interrupted): it reuses what
/// the older seq built, and submits nothing of its own.
#[tokio::test]
async fn an_update_admitted_while_its_older_seq_builds_reuses_that_build() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    let update = h.create("aa", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(update["seq"], 2);
    // no start of its own: the execution of seq 1 converges it next
    assert_eq!(h.executor.starts().len(), 1);
    release.send(()).unwrap();
    let result = h.driven(aa).await.unwrap().unwrap();
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    assert_eq!(h.builder.of("hello from feature\n").len(), 1);
    assert_eq!(h.builder.of("web from main\n").len(), 1);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, hello.from), (false, from("aa", 1)));
    assert_eq!(build_links(&h, "aa", 2).await, [] as [serde_json::Value; 0]);
    answers(&h, "aa", "feature").await;
}

#[tokio::test]
async fn a_failed_build_frees_its_key_for_the_update_admitted_meanwhile_which_builds_it_after() {
    let h = Harness::new();
    *h.builder.fail.lock().unwrap() =
        Some("#4 ERROR: process \"/bin/sh -c make\" did not complete".into());
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, aa) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(h.builder.builds.lock().unwrap().len(), 1);
    release.send(()).unwrap();
    let result = h.driven(aa).await.unwrap().unwrap();
    assert_eq!((result.seq, result.status), (2, Status::Failed));
    let error = result.error.as_ref().unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.excerpt.contains("did not complete"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.links.len(), 1);
    let error = block(h.get("aa").await.unwrap()).error.unwrap();
    assert!(
        opened(&h, &error.links[0])
            .await
            .contains("did not complete")
    );
    // seq 1's failure stays in its log, before its supersession
    let ended = events(&h, "aa", 1, "ended").await;
    assert!(ended.iter().any(|e| e["step"] == "build"), "{ended:?}");
    // the update claimed the key again only once seq 1's attempt had
    // failed: two attempts, one after the other
    let attempts = h.builder.of("hello from feature\n");
    assert_eq!(attempts.len(), 2);
    assert_ne!(attempts[0].request.attempt, attempts[1].request.attempt);
    assert!(matches!(
        index(&h).into_values().next(),
        Some(Entry::Failed { .. })
    ));

    // the next command builds the key again
    *h.builder.fail.lock().unwrap() = None;
    let result = h.ready("aa", json!({"hello": "feature"})).await;
    assert_eq!(h.builder.of("hello from feature\n").len(), 3);
    assert_eq!(image(&h, "aa", "hello").await.from, from("aa", result.seq));
    answers(&h, "aa", "feature").await;
}

/// Within one staging a claim's execution can be found dead by a pass (its
/// lease goes to a next start) and answer again: its claim, live, is waited
/// for and never taken over.
#[tokio::test]
async fn a_claim_of_a_live_execution_is_never_taken_over() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    // aa's execution claimed the key and lives on, its build not submitted
    let reached = h.faults.arm("after-build-claim");
    let (live, aa) = h.spawn_run("aa", 1);
    reached.await.unwrap();
    let claim = index(&h);
    h.executor.kill(&live);
    pass(&h).await;
    h.executor.alive.lock().unwrap().insert(live.clone());
    let (_, mut next) = h.spawn_run("aa", 1);
    for _ in 0..120 {
        tokio::select! {
            biased;
            ended = &mut next => panic!("the next start did not wait: {ended:?}"),
            () = h.clock.until_sleeping(1) => h.advance(1),
        }
    }
    assert!(h.executor.lives(&live));
    assert_eq!(index(&h), claim);
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.builder.finds.lock().unwrap().is_empty());
    assert_eq!(
        events(&h, "aa", 1, "claim_taken").await,
        [] as [serde_json::Value; 0]
    );
    let waiting = events(&h, "aa", 1, "waiting_for_build").await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0]["holder"], live.as_str());
    assert!(!next.is_finished());
    aa.abort();
    next.abort();
}

/// Two starts of one staging read an abandoned claim at once (the first's
/// check of the claimant is held while it is found dead itself and a pass
/// starts the second): one takes it, the other loses the write at the
/// generation it read and waits for the winner's claim.
#[tokio::test]
async fn a_claim_abandoned_before_its_submit_is_taken_once_by_two_starts_at_once() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let dead = h.crash_at("after-build-claim", "aa", 1).await;
    let Some(Entry::Claimed { attempt, .. }) = index(&h).into_values().next() else {
        panic!("no claim")
    };
    pass(&h).await;
    let release = h.executor.hold_alive(&dead);
    let (first, first_run) = h.spawn_run("aa", 1);
    h.executor.alive_held.notified().await;
    h.executor.kill(&first);
    pass(&h).await;
    // the second takes the claim; its build is held
    let built = h.gates.hold("build", "aa");
    let (second, second_run) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    // the first's take, at the generation it read, loses: it waits
    release.send(()).unwrap();
    let waiting = loop {
        if let Some(e) = events(&h, "aa", 1, "waiting_for_build").await.pop() {
            break e;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(waiting["holder"], second.as_str());
    built.send(()).unwrap();
    let (first_run, second_run) = h
        .driven(async { (first_run.await, second_run.await) })
        .await;
    // the first lost the lease: it ends without a result of its own
    assert!(first_run.unwrap().is_err());
    let result = second_run.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let taken = events(&h, "aa", 1, "claim_taken").await;
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0]["attempt"], attempt.as_str());
    assert_eq!(taken[0]["holder"], dead.as_str());
    assert_eq!(taken[0]["found"], "absent");
    assert_eq!(taken[0]["then"], "builds again");
    // one submission between them, by the second, under a new attempt
    let hellos = h.builder.of("hello from feature\n");
    assert_eq!(hellos.len(), 1);
    assert_ne!(hellos[0].request.attempt, attempt);
    assert_eq!(*h.builder.finds.lock().unwrap(), [attempt]);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, hello.from), (true, from("aa", 1)));
    answers(&h, "aa", "feature").await;
}

#[tokio::test]
async fn a_claim_abandoned_before_its_submit_is_built_by_its_own_next_start() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let dead = h.crash_at("after-build-claim", "aa", 1).await;
    assert!(h.builder.builds.lock().unwrap().is_empty());
    pass(&h).await;
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let taken = events(&h, "aa", 1, "claim_taken").await;
    assert_eq!(taken.len(), 1);
    assert_eq!(
        (&taken[0]["holder"], &taken[0]["found"]),
        (&json!(dead), &json!("absent"))
    );
    assert_eq!(h.builder.of("hello from feature\n").len(), 1);
    assert!(image(&h, "aa", "hello").await.built);
    answers(&h, "aa", "feature").await;
}

#[tokio::test]
async fn a_build_whose_execution_died_is_awaited_while_it_runs_and_never_submitted_again() {
    let h = Harness::new();
    *h.builder.remote.lock().unwrap() = true;
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let dead = h.crash_at("mid-build", "aa", 1).await;
    let attempt = h.builder.builds.lock().unwrap()[0].request.attempt.clone();
    assert_eq!(
        h.builder.attempts.lock().unwrap()[&attempt],
        Attempt::Running
    );
    pass(&h).await;
    let (_, aa) = h.spawn_run("aa", 1);
    // the next start found the attempt running, and waits for it
    for _ in 0..5 {
        h.clock.until_sleeping(1).await;
        h.advance(1);
    }
    assert_eq!(h.builder.builds.lock().unwrap().len(), 1);
    let taken = events(&h, "aa", 1, "claim_taken").await;
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0]["attempt"], attempt.as_str());
    assert_eq!(taken[0]["holder"], dead.as_str());
    assert_eq!(
        (&taken[0]["found"], &taken[0]["then"]),
        (&json!("running"), &json!("waits for it"))
    );
    let output = h.builder.finish(&attempt);
    let result = h.driven(aa).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // one submission of hello: the dead execution's; web's was the new start's
    assert_eq!(h.builder.of("hello from feature\n").len(), 1);
    let hello = image(&h, "aa", "hello").await;
    assert_eq!((hello.built, &hello.from), (true, &from("aa", 1)));
    assert_eq!(opened(&h, &hello.link).await, output);
    answers(&h, "aa", "feature").await;
}

#[tokio::test]
async fn a_finished_attempt_not_yet_indexed_is_indexed_as_the_claimants_build() {
    for held in [true, false] {
        let h = Harness::new();
        *h.builder.remote.lock().unwrap() = true;
        h.create("aa", json!({"hello": "feature"})).await.unwrap();
        let dead = h.crash_at("mid-build", "aa", 1).await;
        let attempt = h.builder.builds.lock().unwrap()[0].request.attempt.clone();
        let output = h.builder.finish(&attempt);
        if !held {
            h.builder.forget_output(&attempt);
        }
        pass(&h).await;
        let result = h.run("aa", 1).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        let taken = events(&h, "aa", 1, "claim_taken").await;
        assert_eq!(
            (&taken[0]["found"], &taken[0]["then"]),
            (&json!("finished"), &json!("indexes its image"))
        );
        assert_eq!(h.builder.of("hello from feature\n").len(), 1);
        let hello = image(&h, "aa", "hello").await;
        assert_eq!(hello.from, from("aa", 1));
        let text = opened(&h, &hello.link).await;
        if held {
            assert_eq!(text, output);
        } else {
            assert!(
                text.contains(&format!(
                    "The output of attempt {attempt} was lost with its execution {dead}"
                )),
                "{text}"
            );
        }
        // an update reuses it, with that source and link
        h.ready("aa", json!({"hello": "feature"})).await;
        assert_eq!(
            image(&h, "aa", "hello").await,
            ImageBuild {
                built: false,
                ..hello
            }
        );
        assert_eq!(h.builder.of("hello from feature\n").len(), 1);
        answers(&h, "aa", "feature").await;
    }
}

#[tokio::test]
async fn a_local_build_that_died_with_its_execution_is_built_again_once() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    h.crash_at("mid-build", "aa", 1).await;
    pass(&h).await;
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let taken = events(&h, "aa", 1, "claim_taken").await;
    assert_eq!(
        (&taken[0]["found"], &taken[0]["then"]),
        (&json!("absent"), &json!("builds again"))
    );
    let hellos = h.builder.of("hello from feature\n");
    assert_eq!(hellos.len(), 2);
    assert_ne!(hellos[0].request.attempt, hellos[1].request.attempt);
    // each attempt had a context of its own
    assert_ne!(hellos[0].request.context, hellos[1].request.context);
    answers(&h, "aa", "feature").await;
}

/// `BuildKit` reuses its synced copy of an earlier context whose path ends in
/// the same component, skipping files of the same size and mtime: every
/// build, of two stagings and of a recovery start, has a last component of
/// its own.
#[tokio::test]
async fn every_build_context_ends_in_a_path_component_of_its_own() {
    let h = Harness::new();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    h.crash_at("mid-build", "aa", 1).await;
    pass(&h).await;
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    h.ready("bb", json!({"hello": "main"})).await;
    let builds = h.builder.builds.lock().unwrap().clone();
    let hellos = builds
        .iter()
        .filter(|b| b.greeting.starts_with("hello from"));
    assert_eq!(hellos.count(), 3, "{builds:?}");
    let last: BTreeSet<_> = builds
        .iter()
        .map(|b| b.request.context.file_name().unwrap().to_owned())
        .collect();
    assert_eq!(last.len(), builds.len(), "{builds:?}");
}

/// Criterion 17 of milestone 7, in process: X is created with a fresh slow
/// ref, killed during its build and recovered; updated to `slow-probe`,
/// killed during its probe and recovered; updated to `main`. Y lives on
/// beside it, updated to the next of `slow-build`, `slow-probe`, `main`
/// before each step of X. After every `ready` both answer their own ref.
#[tokio::test]
async fn every_staging_answers_its_own_ref_through_kills_and_recoveries() {
    async fn y(h: &Harness, reference: &str) {
        h.ready("yy", json!({"hello": reference})).await;
        answers(h, "yy", reference).await;
    }
    let h = Harness::new();
    for branch in ["slow-build", "slow-probe", "slow-build-x1"] {
        h.github
            .set_branch(HELLO, branch, &sha(&format!("hello-{branch}")));
    }

    y(&h, "slow-build").await;
    h.create("xx", json!({"hello": "slow-build-x1"}))
        .await
        .unwrap();
    h.crash_at("mid-build", "xx", 1).await;
    pass(&h).await;
    h.run("xx", 1).await;
    answers(&h, "xx", "slow-build-x1").await;
    answers(&h, "yy", "slow-build").await;

    y(&h, "slow-probe").await;
    let seq = h
        .create("xx", json!({"hello": "slow-probe"}))
        .await
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    // the service does not answer yet: killed while its probe waits
    *h.targets.hang.lock().unwrap() = true;
    h.crash_at("mid-probe", "xx", seq).await;
    *h.targets.hang.lock().unwrap() = false;
    pass(&h).await;
    h.run("xx", seq).await;
    answers(&h, "xx", "slow-probe").await;
    answers(&h, "yy", "slow-probe").await;

    y(&h, "main").await;
    h.ready("xx", json!({"hello": "main"})).await;
    answers(&h, "xx", "main").await;
    answers(&h, "yy", "main").await;
    // slow-probe was built once by each: nothing is shared between stagings
    assert_eq!(h.builder.of("hello from slow-probe\n").len(), 2);
    assert_eq!(h.builder.of("hello from slow-build-x1\n").len(), 2);
}
