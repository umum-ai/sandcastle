//! Asset bundles (milestone 10, part 1; PRD §8 `Registry`, §9.3, §9.4): a
//! service whose build has `output: assets` is built into the files of its
//! target stage, pushed to the instance's registry as an artifact by digest,
//! keyed, claimed and recovered like an image, in a repository of its
//! staging's incarnation and reused only by it (milestone 12); pulled by
//! digest into `assets{svc}` before every apply, destroy and replay; removed
//! with its staging; swept by digest (milestone 11: the cases of its removal
//! by the sweeper are `asset_sweep.rs`).

use crate::common;

use std::{collections::BTreeMap, sync::Arc};

use common::{
    BASE, Call, FakeDocker, Harness, PushError, REGISTRY, Trap, assets_config, block, empty_config,
};
use sandcastle_core::{
    builds::Entry,
    bundles::{self, Bundle},
    config::{Config, Output},
    staging::{BuildRef, ImageBuild, Status},
    store::Store,
    sweep::{self, Record},
};
use serde_json::{Value, json};

const STAGED: &str = "{STAGING: '{name}'}";
const FIXED: &str = "{STAGING: everyone}";

fn harness(args: &str) -> Harness {
    Harness::with_config("test", Arc::<FakeDocker>::default(), &assets_config(args))
}

async fn pass(h: &Harness) -> Vec<String> {
    sandcastle_server::reconcile(&h.ops).await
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

/// The keys whose entry is a hit on `digest`.
fn keys_of(h: &Harness, digest: &str) -> Vec<String> {
    let index = index(h).into_iter();
    index
        .filter(|(_, e)| matches!(e, Entry::Built { digest: d, .. } if d == digest))
        .map(|(k, _)| k)
        .collect()
}

/// The asset builds submitted, in order.
fn asset_builds(h: &Harness) -> Vec<common::Built> {
    let builds = h.builder.builds.lock().unwrap().clone();
    let assets = builds.iter().filter(|b| b.request.output == Output::Assets);
    assets.cloned().collect()
}

async fn site(h: &Harness, name: &str) -> ImageBuild {
    block(h.get(name).await.unwrap()).builds["site"].clone()
}

/// The events of a seq, in order.
async fn events(h: &Harness, name: &str, seq: u64) -> Vec<Value> {
    let logs = h.logs(name, seq).await.unwrap();
    logs["events"].as_array().unwrap().clone()
}

async fn of_kind(h: &Harness, name: &str, seq: u64, kind: &str) -> Vec<Value> {
    let events = events(h, name, seq).await;
    events.into_iter().filter(|e| e["event"] == kind).collect()
}

/// The asset's sweep record in the incarnation `inc`.
fn record(h: &Harness, inc: &str, digest: &str) -> Option<Record> {
    let read = sweep::read(&*h.store, &sweep::asset_key(inc, digest)).unwrap();
    read.map(|(_, r)| r)
}

fn holds(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
    entries.iter().map(|(n, s)| ((*n).into(), *s)).collect()
}

/// The full reference of the asset `digest` in the repository of `inc`.
fn reference(h: &Harness, inc: &str, digest: &str) -> String {
    format!("{REGISTRY}/sandcastle/{}-i/{inc}@{digest}", h.instance)
}

fn bundle(h: &Harness, inc: &str, digest: &str) -> Bundle {
    bundles::read(&*h.store, inc, digest).unwrap()
}

fn github_down(h: &Harness) -> usize {
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    *h.github.fetch_fails.lock().unwrap() = Some("connection refused".into());
    *h.github.calls.lock().unwrap()
}

/// The page the staging's site answers.
async fn page(h: &Harness, name: &str) -> String {
    use sandcastle_core::providers::Prober;
    let result = block(h.get(name).await.unwrap());
    h.targets.get(&result.urls["site"]).await.unwrap().body
}

#[test]
fn the_config_accepts_output_assets_with_a_target_and_refuses_it_without() {
    let yaml = assets_config(STAGED).replace("{instance}", "test");
    let config = Config::from_yaml(&yaml).unwrap();
    let build = &config.services["site"].build;
    assert_eq!(
        (build.output, build.target.as_deref()),
        (Output::Assets, Some("assets"))
    );
    let untargeted = yaml.replace("target: assets, ", "");
    let e = Config::from_yaml(&untargeted).unwrap_err().to_string();
    assert!(
        e.contains("services.site.build: output: assets needs a target"),
        "{e}"
    );
}

#[tokio::test]
async fn an_asset_and_an_image_of_the_same_inputs_have_two_keys_and_two_builds() {
    let config = assets_config(FIXED).replace(
        "limits:",
        "  copy: {repo: demo/site, build: {dockerfile: Dockerfile, target: assets, args: {STAGING: everyone}}}\nlimits:",
    );
    let h = Harness::with_config("test", Arc::default(), &config);
    let ready = h.ready("aa", json!({})).await;
    let (site, copy) = (&ready.builds["site"], &ready.builds["copy"]);
    assert!(site.built && copy.built);
    assert!(site.reference.is_some() && copy.reference.is_none());
    let (site_keys, copy_keys) = (keys_of(&h, &site.digest), keys_of(&h, &copy.digest));
    assert_eq!((site_keys.len(), copy_keys.len()), (1, 1));
    assert_ne!(site_keys, copy_keys);
    // one build of each output kind, from the same context
    let builds = h.builder.builds.lock().unwrap().clone();
    let of = |o: Output| builds.iter().filter(|b| b.request.output == o).count();
    assert_eq!((of(Output::Assets), of(Output::Image)), (1, 3));
}

#[tokio::test]
async fn two_stagings_with_the_same_asset_inputs_each_build_and_push_their_own_into_their_own_repository()
 {
    for (args, same) in [(STAGED, false), (FIXED, true)] {
        let h = harness(args);
        h.ready("aa", json!({})).await;
        h.ready("bb", json!({})).await;
        let (a, b) = (site(&h, "aa").await, site(&h, "bb").await);
        assert_eq!(a.digest == b.digest, same, "{args}");
        assert_eq!(asset_builds(&h).len(), 2, "{args}");
        assert_eq!(h.registry.pushes.lock().unwrap().len(), 2, "{args}");
        for (name, site) in [("aa", &a), ("bb", &b)] {
            let inc = format!("{name}-1");
            let at = reference(&h, &inc, &site.digest);
            assert_eq!(
                (site.built, &site.from, site.reference.as_deref()),
                (true, &from(name, 1), Some(at.as_str())),
                "{args}"
            );
            // its repository holds its artifact alone, held by it alone
            let repo = h.registry.repo(&inc);
            assert_eq!(repo.manifests.keys().collect::<Vec<_>>(), [&site.digest]);
            assert_eq!(
                record(&h, &inc, &site.digest).unwrap().holds,
                holds(&[(name, 1)])
            );
            // its events name its own reference
            for (kind, field) in [
                ("asset_pushed", "/reference"),
                ("asset_pulled", "/reference"),
                ("asset", "/image/reference"),
            ] {
                let events = of_kind(&h, name, 1, kind).await;
                assert_eq!(events.len(), 1, "{args} {name} {kind}");
                assert_eq!(events[0].pointer(field).unwrap(), at.as_str());
            }
        }
    }
}

#[tokio::test]
async fn an_asset_miss_builds_and_pushes_once_and_its_events_name_its_reference() {
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let site = &ready.builds["site"];
    let at = reference(&h, "aa-1", &site.digest);
    assert!(site.digest.starts_with("sha256:"));
    assert_eq!(
        (site.built, &site.from, site.reference.as_deref()),
        (true, &from("aa", 1), Some(at.as_str()))
    );
    // one build of the target stage, with the staging's name in its arg
    let built = asset_builds(&h);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].request.target.as_deref(), Some("assets"));
    assert_eq!(built[0].request.args["STAGING"], "aa");
    // pushed once, tagged with its attempt; the registry holds its files
    let attempt = built[0].request.attempt.clone();
    assert_eq!(*h.registry.pushes.lock().unwrap(), [attempt.as_str()]);
    assert_eq!(
        h.registry.tagged("aa-1", &attempt),
        Some(site.digest.clone())
    );
    let artifact = h.registry.files("aa-1", &site.digest).unwrap();
    assert_eq!(h.registry.blobs_of("aa-1", &site.digest)[1], empty_config());
    assert_eq!(
        String::from_utf8(artifact["index.html"].clone()).unwrap(),
        "<h1>aa</h1> site from main\n"
    );
    assert_eq!(
        index(&h)[&keys_of(&h, &site.digest)[0]],
        Entry::Built {
            digest: site.digest.clone(),
            link: site.link.clone(),
            from: from("aa", 1),
        }
    );

    // the events: the push naming the full reference, the asset as a miss
    let pushed = of_kind(&h, "aa", 1, "asset_pushed").await;
    assert_eq!(
        pushed,
        [
            json!({"at": pushed[0]["at"], "event": "asset_pushed", "service": "site", "reference": at})
        ]
    );
    let asset = of_kind(&h, "aa", 1, "asset").await;
    assert_eq!(asset.len(), 1);
    assert_eq!(asset[0]["image"]["built"], true);
    assert_eq!(asset[0]["image"]["reference"], at.as_str());
    // its link is absolute with the server base, like the image events' links
    let logs = format!("{BASE}/logs/aa/1/");
    assert!(
        asset[0]["image"]["link"]
            .as_str()
            .unwrap()
            .starts_with(&logs),
        "{asset:?}"
    );
    let images = of_kind(&h, "aa", 1, "image").await;
    assert_ne!(images, [] as [serde_json::Value; 0]);
    for image in images {
        assert!(image["image"]["link"].as_str().unwrap().starts_with(&logs));
    }
    // the build's output under its link
    let (status, _, body) = h.open(&self::site(&h, "aa").await.link).await;
    assert_eq!(status, 200);
    assert!(body.contains("DONE"), "{body}");
    // its page shows the staging's name
    assert!(
        page(&h, "aa")
            .await
            .starts_with("<h1>aa</h1> site from main\n")
    );
}

#[tokio::test]
async fn an_update_of_another_service_reuses_the_asset_from_its_own_earlier_seq() {
    let h = harness(STAGED);
    h.ready("aa", json!({})).await;
    let built = site(&h, "aa").await;
    let update = h.ready("aa", json!({"hello": "feature"})).await;
    assert_eq!(
        site(&h, "aa").await,
        ImageBuild {
            built: false,
            ..built.clone()
        }
    );
    assert_eq!(built.from, from("aa", 1));
    let asset = of_kind(&h, "aa", update.seq, "asset").await;
    assert_eq!(asset[0]["image"]["built"], false);
    assert_eq!(
        of_kind(&h, "aa", update.seq, "asset_pushed").await,
        [] as [serde_json::Value; 0]
    );
    assert_eq!(asset_builds(&h).len(), 1);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    let held = record(&h, "aa-1", &built.digest).unwrap().holds;
    assert_eq!(held, holds(&[("aa", update.seq)]));
}

/// A staging has one execution at a time: an update admitted while its
/// older seq builds the asset is converged by that execution once the
/// build ends, and gets the digest of its own claim, built once.
#[tokio::test]
async fn an_update_admitted_while_the_older_seq_builds_its_asset_gets_that_digest_without_a_second_build()
 {
    // the site alone, so that the build held is the asset's
    let only = assets_config(FIXED)
        .replace(
            "  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}\n",
            "",
        )
        .replace(
            "  web: {repo: demo/web, build: {dockerfile: Dockerfile}}\n",
            "",
        );
    let h = Harness::with_config("test", Arc::default(), &only);
    h.create("aa", json!({})).await.unwrap();
    let release = h.gates.hold("build", "aa");
    let (_, run) = h.spawn_run("aa", 1);
    h.gates.entered.notified().await;
    h.create("aa", json!({})).await.unwrap();
    assert_eq!(asset_builds(&h).len(), 1);
    release.send(()).unwrap();
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    let site = &result.builds["site"];
    assert_eq!((site.built, &site.from), (false, &from("aa", 1)));
    assert_eq!(asset_builds(&h).len(), 1);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    // held by the claimant's build, then by the update's hit
    let held = record(&h, "aa-1", &site.digest).unwrap().holds;
    assert_eq!(held, holds(&[("aa", 2)]));
}

#[tokio::test]
async fn a_lost_push_answer_is_recovered_by_the_attempt_tag_without_a_second_build() {
    let h = harness(STAGED);
    h.create("aa", json!({})).await.unwrap();
    let dead = h.crash_at("mid-push", "aa", 1).await;
    // the artifact is in the registry under the attempt's tag; the index
    // still holds the dead execution's claim
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    let digest = h.registry.tagged("aa-1", &attempt).unwrap();
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Claimed { attempt: a, .. } if *a == attempt))
    );

    pass(&h).await;
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let taken = of_kind(&h, "aa", 1, "claim_taken").await;
    assert_eq!(taken.len(), 1);
    assert_eq!(
        (
            &taken[0]["attempt"],
            &taken[0]["holder"],
            &taken[0]["found"],
            &taken[0]["then"]
        ),
        (
            &json!(attempt),
            &json!(dead),
            &json!("finished"),
            &json!("indexes its asset bundle")
        )
    );
    assert_eq!(asset_builds(&h).len(), 1);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
    let site = &site(&h, "aa").await;
    assert_eq!(
        (&site.digest, site.built, &site.from),
        (&digest, true, &from("aa", 1))
    );
    let (_, _, note) = h.open(&site.link).await;
    assert!(
        note.contains(&format!("the registry holds its asset bundle {digest}")),
        "{note}"
    );
    // the dead execution died before its hold: the taker's is the one
    assert_eq!(
        record(&h, "aa-1", &digest).unwrap().holds,
        holds(&[("aa", 1)])
    );
}

#[tokio::test]
async fn the_stack_gets_the_pulled_files_in_a_local_directory_and_the_bundle_only_the_digest() {
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let applies = h.iac.applies.lock().unwrap().clone();
    let first = &applies[0];
    // a local directory of this run, holding the artifact's files
    let dir = &first.request.inputs.assets["site"];
    assert!(dir.starts_with(&h.work().display().to_string()), "{dir}");
    let artifact = h.registry.files("aa-1", &digest).unwrap();
    assert_eq!(first.assets["site"], artifact);
    assert_eq!(first.request.inputs.assets.len(), 1);
    assert!(!first.request.inputs.images.contains_key("site"));
    // the bundle names the digest, never the path
    let events = events(&h, "aa", 1).await;
    let applying = events
        .iter()
        .find(|e| e["event"] == "apply_bundle")
        .unwrap();
    let stored = bundle(&h, "aa-1", applying["bundle"].as_str().unwrap());
    assert_eq!(
        stored.inputs.assets,
        BTreeMap::from([("site".into(), digest.clone())])
    );
    // pulled by digest, before the apply
    assert_eq!(*h.registry.pulls.lock().unwrap(), [digest.as_str()]);
    let kinds: Vec<_> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    let pulled = kinds.iter().position(|k| *k == "asset_pulled").unwrap();
    assert!(pulled < kinds.iter().position(|k| *k == "apply_bundle").unwrap());
    assert_eq!(events[pulled]["reference"], reference(&h, "aa-1", &digest));
    assert_eq!(events[pulled]["service"], "site");
}

#[tokio::test]
async fn destroy_and_the_replay_of_a_dead_apply_pull_by_digest_with_github_down() {
    // destroy
    let h = harness(STAGED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    let artifact = h.registry.files("aa-1", &digest).unwrap();
    let calls = github_down(&h);
    let destroyed = h.destroyed("aa").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    assert_eq!(
        *h.registry.pulls.lock().unwrap(),
        [digest.clone(), digest.clone()]
    );
    let destroys = h.iac.destroys.lock().unwrap().clone();
    assert_eq!(destroys[0].assets["site"], artifact);
    assert_eq!(h.docker.labelled("aa", "test"), [] as [String; 0]);
    let pulled = of_kind(&h, "aa", destroyed.seq, "asset_pulled").await;
    assert_eq!(pulled[0]["reference"], reference(&h, "aa-1", &digest));

    // the replay of an apply its execution died in
    let h = harness(STAGED);
    h.create("aa", json!({})).await.unwrap();
    h.crash_at("after-pending", "aa", 1).await;
    let built = asset_builds(&h).len();
    let calls = github_down(&h);
    pass(&h).await;
    let digest = site(&h, "aa").await.digest;
    let key = sweep::asset_key("aa-1", &digest);
    let before = h.store.get(&key).unwrap().unwrap().generation;
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // the replay holds the record its pending bundle pins
    assert!(h.store.get(&key).unwrap().unwrap().generation > before);
    assert_eq!(
        record(&h, "aa-1", &digest).unwrap().holds,
        holds(&[("aa", 1)])
    );
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    assert_eq!(asset_builds(&h).len(), built);
    let digest = result.builds["site"].digest.clone();
    assert_eq!(
        *h.registry.pulls.lock().unwrap(),
        [digest.clone(), digest.clone()]
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    let artifact = h.registry.files("aa-1", &digest).unwrap();
    assert_eq!(applies.last().unwrap().assets["site"], artifact);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn a_failing_asset_build_fails_the_staging_at_build_with_an_excerpt_and_a_link() {
    let h = harness(STAGED);
    h.create("aa", json!({"site": "broken"})).await.unwrap();
    h.run("aa", 1).await;
    let result = block(h.get("aa").await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.excerpt.contains("\"/public\": not found"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.links.len(), 1);
    let (status, _, body) = h.open(&error.links[0]).await;
    assert_eq!(status, 200);
    assert!(body.contains("COPY public/ /"), "{body}");
    assert!(h.registry.pushes.lock().unwrap().is_empty());
    // the key is free: a fixed ref builds on
    let fixed = h.ready("aa", json!({})).await;
    assert!(fixed.builds["site"].built);
}

#[tokio::test]
async fn a_push_to_a_registry_that_is_down_fails_the_build_naming_the_digest_and_the_registry_and_keeps_the_claim()
 {
    let h = harness(STAGED);
    *h.registry.down.lock().unwrap() = true;
    h.create("aa", json!({})).await.unwrap();
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains("pushing the asset bundle of site"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    // whether the push reached the registry is unknown: the claim stays
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Claimed { attempt: a, .. } if *a == attempt))
    );
    // the next execution takes it over, finds no artifact by its tag and builds again
    *h.registry.down.lock().unwrap() = false;
    let update = h.ready("aa", json!({})).await;
    let taken = of_kind(&h, "aa", 2, "claim_taken").await;
    assert_eq!(
        (&taken[0]["attempt"], &taken[0]["found"]),
        (&json!(attempt), &json!("absent"))
    );
    // the digest the push would have given
    let digest = &update.builds["site"].digest;
    assert!(error.message.contains(digest.as_str()), "{}", error.message);
    assert_eq!(asset_builds(&h).len(), 2);
}

#[tokio::test]
async fn a_push_the_registry_refused_fails_the_build_and_frees_the_key() {
    let h = harness(STAGED);
    *h.registry.push_error.lock().unwrap() = Some(PushError::Refused);
    h.create("aa", json!({})).await.unwrap();
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "build");
    assert!(
        error.message.contains(&format!("the registry {REGISTRY}")),
        "{}",
        error.message
    );
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Failed { attempt: a, .. } if *a == attempt))
    );
    let repo = h.registry.repo("aa-1");
    assert!(repo.tags.is_empty() && repo.manifests.is_empty());
}

/// A registry commits the manifest and its tag before it answers: a push
/// whose answer is lost is found by the attempt's tag, in the same execution.
#[tokio::test]
async fn a_push_whose_answer_is_lost_is_found_by_its_tag_with_no_second_build() {
    let h = harness(STAGED);
    *h.registry.push_error.lock().unwrap() = Some(PushError::Lost);
    h.create("aa", json!({})).await.unwrap();
    let result = h.run("aa", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let attempt = asset_builds(&h)[0].request.attempt.clone();
    let digest = h.registry.tagged("aa-1", &attempt).unwrap();
    let site = site(&h, "aa").await;
    assert_eq!((&site.digest, site.built), (&digest, true));
    assert!(
        index(&h)
            .values()
            .any(|e| matches!(e, Entry::Built { digest: d, .. } if *d == digest))
    );
    let pushed = of_kind(&h, "aa", 1, "asset_pushed").await;
    assert_eq!(
        pushed[0]["reference"],
        json!(reference(&h, "aa-1", &digest))
    );
    assert_eq!(asset_builds(&h).len(), 1);
    assert_eq!(h.registry.pushes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_pull_fails_its_apply_or_destroy_naming_the_digest_and_the_registry() {
    let h = harness(FIXED);
    let ready = h.ready("aa", json!({})).await;
    let digest = ready.builds["site"].digest.clone();
    // the registry fails the pull alone: the build's presence check is answered
    let pull_fails = || h.registry.trap(Call::Pull, Trap::Fail);
    let named = |message: &str| {
        assert!(
            message.contains(&reference(&h, "aa-1", &digest)),
            "{message}"
        );
        assert!(
            message.contains(&format!("the registry {REGISTRY}")),
            "{message}"
        );
    };
    // an update reusing the asset fails at its apply, which pulls it
    pull_fails();
    h.create("aa", json!({"hello": "feature"})).await.unwrap();
    let update = h.run("aa", 2).await;
    let error = update.error.unwrap();
    assert_eq!(
        (update.status, error.step.as_str()),
        (Status::Failed, "apply")
    );
    named(&error.message);
    // the destroy fails at its pull, and the staging stays
    pull_fails();
    h.destroy("aa").await.unwrap();
    let down = h.run("aa", 3).await;
    let error = down.error.unwrap();
    assert_eq!(
        (down.status, error.step.as_str()),
        (Status::Failed, "destroy")
    );
    named(&error.message);
    assert_ne!(h.docker.labelled("aa", "test"), [] as [String; 0]);
    // with the registry answering, the destroy goes through
    assert_eq!(h.destroyed("aa").await.status, Status::Destroyed);
}

/// `aa` ready, destroyed, and one pass: its asset, its blobs (layer and
/// config) and the pass's lines of removals.
async fn removed(h: &Harness) -> (ImageBuild, [String; 2], Vec<String>) {
    let ready = h.ready("aa", json!({})).await;
    let site = ready.builds["site"].clone();
    let held = record(h, "aa-1", &site.digest).unwrap().holds;
    assert_eq!(held, holds(&[("aa", 1)]));
    let blobs = h.registry.blobs_of("aa-1", &site.digest);
    h.destroyed("aa").await;
    let lines = pass(h).await;
    let removals = lines.into_iter().filter(|l| l.starts_with("removed "));
    (site, blobs, removals.collect())
}

#[tokio::test]
async fn a_destroyed_stagings_asset_goes_at_the_next_pass_with_its_blobs_entries_and_record() {
    let h = harness(STAGED);
    let (site, blobs, lines) = removed(&h).await;
    let (digest, at) = (&site.digest, reference(&h, "aa-1", &site.digest));
    let of = "of staging aa created at seq 1";
    let named: Vec<_> = lines.iter().filter(|l| l.contains(digest)).collect();
    assert_eq!(named, [&format!("removed asset {at}; {of}")]);
    // its manifest, then its blobs, in its own repository
    assert_eq!(h.registry.deletes(), [format!("deleted {at}")]);
    assert!(!h.registry.holds("aa-1", digest));
    for blob in &blobs {
        assert!(!h.registry.has_blob("aa-1", blob), "{blob}");
        let line = format!("removed blob {}; {of}", reference(&h, "aa-1", blob));
        assert!(lines.contains(&line), "{lines:?}");
    }
    assert_eq!(h.registry.blob_deletes().len(), 2);
    assert!(h.registry.repo("aa-1").tags.is_empty());
    assert_eq!(keys_of(&h, digest), [] as [String; 0]);
    assert!(record(&h, "aa-1", digest).is_none());
    assert!(sweep::read_blobs(&*h.store, "aa-1").unwrap().is_none());
    let again = pass(&h).await;
    assert!(again[0].starts_with("nothing to do"), "{again:?}");
}

#[tokio::test]
async fn recreated_a_staging_builds_and_pushes_its_asset_again_and_serves_it() {
    let h = harness(STAGED);
    let (site, _, _) = removed(&h).await;
    let again = h.ready("aa", json!({})).await;
    let rebuilt = &again.builds["site"];
    // the same files: the same digest, in the new incarnation's repository
    let inc = format!("aa-{}", again.seq);
    let at = reference(&h, &inc, &site.digest);
    assert_eq!(
        (&rebuilt.digest, rebuilt.built, rebuilt.reference.as_deref()),
        (&site.digest, true, Some(at.as_str()))
    );
    let pushed = of_kind(&h, "aa", again.seq, "asset_pushed").await;
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["reference"], at.as_str());
    let pulled = of_kind(&h, "aa", again.seq, "asset_pulled").await;
    assert_eq!(pulled.len(), 1);
    assert_eq!(pulled[0]["reference"], at.as_str());
    assert!(h.registry.holds(&inc, &site.digest));
    assert!(!h.registry.holds("aa-1", &site.digest));
    assert_eq!(asset_builds(&h).len(), 2);
    assert!(
        page(&h, "aa")
            .await
            .starts_with("<h1>aa</h1> site from main\n")
    );
}
