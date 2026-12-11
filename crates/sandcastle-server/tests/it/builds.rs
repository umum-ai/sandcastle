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

mod concurrent;
mod recovery;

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
