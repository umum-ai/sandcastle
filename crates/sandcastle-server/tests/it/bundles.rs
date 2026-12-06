//! Bundles (PRD §9.4, milestone 8a): each apply first writes its bundle to
//! the Store as `bundles/<incarnation>/<digest>`, and the journal references its bundles
//! by digest. Destroy, expiry and the replay of a dead apply run from the
//! stored bundle, with its files, inputs, `IaC` environment and executable,
//! and call GitHub not at all.

use crate::common;

use common::{CONFIG, FakeDocker, Harness, TTL, Tree, block, exe, sha, ticks_until};
use sandcastle_core::{
    binaries,
    bundles::{self, Bundle},
    staging::Status,
};
use serde_json::{Value, json};

/// The config with `tofu` at `version` and the host `host` in the `IaC`
/// environment.
fn config(version: &str, host: &str) -> String {
    CONFIG
        .replace("TF_VAR_host: localhost", &format!("TF_VAR_host: {host}"))
        .replace(
            "stack: {repo",
            &format!("iac: {{binary: tofu, version: {version}}}\nstack: {{repo"),
        )
}

const A: &str = "1.12.0";
const B: &str = "1.11.0";

/// Instance `test` running `tofu` A; the release source publishes A and B.
fn harness() -> Harness {
    let h = Harness::with_config(
        "test",
        std::sync::Arc::<FakeDocker>::default(),
        &config(A, "localhost"),
    );
    for v in [A, B] {
        h.releases
            .publish(&h.settings.iac_releases, v, &exe(v, "release"), None);
    }
    h
}

/// The kept executable of `version` as its release builds it.
fn kept(h: &Harness, version: &str) -> String {
    let checksum = binaries::sha256(&exe(version, "release"));
    let path = h.data.path().join("iac/tofu").join(version).join(checksum);
    path.display().to_string()
}

/// The stack commit `infra-<seed>` on `main`: the root module (naming the
/// commit), an executable hook with bytes outside ASCII, a module beside
/// the root that it calls, and a file outside the stack's closure.
const CALL: &str = "module \"svc\" { source = \"../modules/svc\" }\n";

fn stack(h: &Harness, seed: &str) -> String {
    let sha = sha(&format!("infra-{seed}"));
    let tree = Tree::from([
        (
            "stack/main.tf".into(),
            (format!("# demo/infra@{sha}"), false),
        ),
        (
            "stack/hook.sh".into(),
            ("#!/bin/sh\n\0\u{ff}é\n".into(), true),
        ),
        ("stack/modules.tf".into(), (CALL.into(), false)),
        ("modules/svc/main.tf".into(), ("# svc\n".into(), false)),
        ("README.md".into(), ("outside the closure\n".into(), false)),
    ]);
    h.github.set_commit("demo/infra", "main", &sha, tree);
    h.trust_stack(&sha);
    sha
}

fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

/// The bundle `digest` stored for the incarnation `inc`.
fn bundle(h: &Harness, inc: &str, digest: &str) -> Bundle {
    let record = &h.store.dump()[&bundles::bundle_key(inc, digest)];
    serde_json::from_slice(&record.value).unwrap()
}

fn bundle_keys(h: &Harness) -> Vec<String> {
    let keys = h.store.dump().into_keys();
    keys.filter(|k| k.starts_with("bundles/")).collect()
}

/// The bundles a seq's events name: `apply <digest>` (`replay <digest>`
/// for a replay), `destroy <digest>`.
async fn named(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    let events = logs["events"].as_array().unwrap().iter();
    events
        .filter_map(|e| match e["event"].as_str().unwrap() {
            "apply_bundle" if e["replay"] == true => Some(format!("replay {}", e["bundle"])),
            "apply_bundle" => Some(format!("apply {}", e["bundle"])),
            "destroy_bundle" => Some(format!("destroy {}", e["bundle"])),
            _ => None,
        })
        .map(|s| s.replace('"', ""))
        .collect()
}

/// From now on every call of the GitHub double fails, as when it does not
/// answer. Returns the number of calls made so far.
fn github_down(h: &Harness) -> usize {
    *h.github.down.lock().unwrap() = Some("connection refused".into());
    *h.github.fetch_fails.lock().unwrap() = Some("connection refused".into());
    *h.github.calls.lock().unwrap()
}

#[tokio::test]
async fn an_apply_writes_its_bundle_before_it_runs_and_the_journal_and_events_name_it() {
    let h = harness();
    let infra = stack(&h, "one");
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let release = h.gates.hold("apply", "demo");
    let converge = h.converge();
    let run = converge.run("demo", 1);
    let watch = async {
        h.gates.entered.notified().await;
        // the apply runs: its bundle is stored, and pending in the journal
        let keys = bundle_keys(&h);
        assert_eq!(keys.len(), 1);
        let digest = keys[0].strip_prefix("bundles/demo-1/").unwrap().to_owned();
        let j = journal(&h, "demo");
        assert_eq!(j["bundles"], json!([digest]));
        assert_eq!(j["good"], Value::Null);
        let execution = h.executor.last("demo");
        assert_eq!(
            j["pending"],
            json!({"bundle": digest, "seq": 1, "execution": execution})
        );
        release.send(()).unwrap();
        digest
    };
    let (result, digest) = tokio::join!(run, watch);
    let result = result.unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);

    // what the apply ran, whole: the files of the stack's closure, and
    // nothing else of its repository
    let stored = bundle(&h, "demo-1", &digest);
    assert_eq!(stored.digest(), digest);
    let files: Vec<(&str, bool, &[u8])> = stored
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.exec, f.bytes.as_slice()))
        .collect();
    let module = format!("# demo/infra@{infra}");
    assert_eq!(
        files,
        [
            ("modules/svc/main.tf", false, &b"# svc\n"[..]),
            ("stack/hook.sh", true, "#!/bin/sh\n\0\u{ff}é\n".as_bytes()),
            ("stack/main.tf", false, module.as_bytes()),
            ("stack/modules.tf", false, CALL.as_bytes()),
        ]
    );
    assert_eq!(stored.path, "stack");
    assert_eq!(stored.inputs.name, "demo");
    assert_eq!(stored.inputs.refs["web"], sha("web-feature"));
    for (svc, image) in &result.builds {
        assert_eq!(stored.inputs.images[svc], image.digest);
    }
    assert!(stored.inputs.assets.is_empty());
    assert_eq!(stored.env["TF_VAR_host"], "localhost");
    assert_eq!(stored.env["TF_VAR_instance"], "test");
    assert_eq!(
        (stored.iac.binary.as_str(), stored.iac.version.as_str()),
        ("tofu", A)
    );
    assert_eq!(stored.iac.checksum, binaries::sha256(&exe(A, "release")));
    // the IaC ran what the bundle holds
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    assert_eq!(applied.request.binary, kept(&h, A));
    assert_eq!(applied.request.inputs, stored.inputs);
    assert_eq!(applied.request.env, stored.env);
    assert_eq!(
        applied.modules["../modules/svc"],
        [("main.tf".to_owned(), b"# svc\n".to_vec())].into()
    );

    let j = journal(&h, "demo");
    assert_eq!(j["bundles"], json!([digest]));
    assert_eq!(j["good"], json!(digest));
    assert_eq!(j["pending"], Value::Null);
    assert_eq!(named(&h, "demo", 1).await, [format!("apply {digest}")]);
}

#[tokio::test]
async fn identical_content_is_one_record_per_incarnation_and_a_changed_ref_or_name_another() {
    let h = harness();
    h.ready("demo", json!({})).await;
    let first = journal(&h, "demo")["good"].as_str().unwrap().to_owned();
    let key = bundles::bundle_key("demo-1", &first);
    // the same refs again: the same bundle, written once
    h.ready("demo", json!({})).await;
    assert_eq!(journal(&h, "demo")["good"], json!(first));
    assert_eq!(named(&h, "demo", 2).await, [format!("apply {first}")]);
    assert_eq!(bundle_keys(&h), [key.as_str()]);
    assert_eq!(h.store.dump()[&key].generation, 1);
    // a changed ref: another bundle, the only one the journal references
    h.ready("demo", json!({"web": "feature"})).await;
    let changed = journal(&h, "demo")["good"].as_str().unwrap().to_owned();
    assert_ne!(changed, first);
    assert_eq!(journal(&h, "demo")["bundles"], json!([changed]));
    // another staging of the same refs: a bundle of its own
    h.ready("other", json!({})).await;
    let other = journal(&h, "other")["good"].as_str().unwrap().to_owned();
    assert!(other != first && other != changed);
    assert_eq!(bundle_keys(&h).len(), 3);
    // the name created again, at the first refs: the same content, a record
    // of the new incarnation beside the old one's
    h.destroyed("demo").await;
    let again = h.ready("demo", json!({})).await;
    assert_eq!(again.seq, 5);
    assert_eq!(journal(&h, "demo")["good"], json!(first));
    let new = bundles::bundle_key("demo-5", &first);
    assert_eq!(h.store.dump()[&new].generation, 1);
    assert_eq!(bundle(&h, "demo-5", &first), bundle(&h, "demo-1", &first));
    assert_eq!(bundle_keys(&h).len(), 4);
}

/// A ready staging whose update's new stack fails `init`: its journal
/// references the last good bundle and the failed one, which still own the
/// state. Returns both digests.
async fn failed_update(h: &Harness) -> (String, String) {
    stack(h, "one");
    h.ready("demo", json!({})).await;
    let good = journal(h, "demo")["good"].as_str().unwrap().to_owned();
    let broken = stack(h, "two");
    *h.iac.invalid.lock().unwrap() = Some(broken);
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Failed);
    assert_eq!(result.error.unwrap().step, "apply");
    let j = journal(h, "demo");
    let failed = j["bundles"][1].as_str().unwrap().to_owned();
    assert_eq!(j["bundles"], json!([good, failed]));
    assert_eq!(j["good"], json!(good));
    assert_eq!(j["pending"], Value::Null);
    assert_eq!(named(h, "demo", 2).await, [format!("apply {failed}")]);
    (good, failed)
}

#[tokio::test]
async fn a_destroy_runs_offline_from_the_bundles_with_their_environment_files_and_executable() {
    let h = harness();
    let (good, failed) = failed_update(&h).await;
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    // the config moves on: another environment, another executable
    h.reconfigure(&config(B, "elsewhere"));
    let calls = github_down(&h);
    h.iac.invoked.lock().unwrap().clear();

    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    // the failed bundle first (its init fails again), then the good one
    assert_eq!(
        named(&h, "demo", 3).await,
        [format!("destroy {failed}"), format!("destroy {good}")]
    );
    let destroys = h.iac.destroys.lock().unwrap().clone();
    assert_eq!(destroys.len(), 2);
    let last = &destroys[1];
    assert_eq!(last.request.env, applied.request.env);
    assert_eq!(last.request.env["TF_VAR_host"], "localhost");
    assert_eq!(last.request.inputs, applied.request.inputs);
    assert_eq!(last.files, applied.files);
    assert_eq!(
        last.files["hook.sh"],
        ("#!/bin/sh\n\0\u{ff}é\n".as_bytes().to_vec(), true)
    );
    assert!(destroys.iter().all(|d| d.request.binary == kept(&h, A)));
    let invoked = h.iac.invoked.lock().unwrap().clone();
    assert!(
        !invoked.is_empty() && invoked.iter().all(|b| *b == kept(&h, A)),
        "{invoked:?}"
    );
    // nothing was asked of GitHub
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert!(!h.iac.state_dir.join("demo.tfstate").exists());
    let j = journal(&h, "demo");
    assert_eq!((&j["bundles"], &j["good"]), (&json!([]), &Value::Null));
    // the bundles stay until the next reconciler pass removes them with the
    // staging
    assert_eq!(bundle_keys(&h).len(), 2);
    pass(&h).await;
    assert_eq!(bundle_keys(&h), [] as [String; 0]);
}

#[tokio::test]
async fn expiry_destroys_offline_from_the_bundle() {
    let h = harness();
    stack(&h, "one");
    let _expiry = h.serve_background();
    h.advance(5);
    let expires = h.now().as_secs() + TTL;
    h.ready("demo", json!({})).await;
    let digest = journal(&h, "demo")["good"].as_str().unwrap().to_owned();
    let applied = h.iac.applies.lock().unwrap()[0].clone();
    h.reconfigure(&config(B, "elsewhere"));
    let calls = github_down(&h);
    h.iac.invoked.lock().unwrap().clear();

    ticks_until(&h, expires, "demo", 1).await;
    h.run("demo", 2).await;
    let result = block(h.wait("demo", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(named(&h, "demo", 2).await, [format!("destroy {digest}")]);
    let destroyed = h.iac.destroys.lock().unwrap()[0].clone();
    assert_eq!(destroyed.request.env, applied.request.env);
    assert_eq!(destroyed.files, applied.files);
    let invoked = h.iac.invoked.lock().unwrap().clone();
    assert!(
        !invoked.is_empty() && invoked.iter().all(|b| *b == kept(&h, A)),
        "{invoked:?}"
    );
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    assert!(!h.iac.state_dir.join("demo.tfstate").exists());
}

/// The bundle's executable is gone and its release now builds another: the
/// destroy ends at the step `iac`, naming the bundle and both checksums, and
/// no `IaC` command runs; a kept executable whose bytes changed is not run as
/// it is either, and stays as it is while nothing verified replaces it.
#[tokio::test]
async fn a_destroy_whose_bundle_executable_cannot_be_recovered_fails_at_iac_running_nothing() {
    let h = harness();
    h.ready("demo", json!({})).await;
    let digest = journal(&h, "demo")["good"].as_str().unwrap().to_owned();
    let recorded = binaries::sha256(&exe(A, "release"));
    h.reconfigure(&config(B, "localhost"));
    std::fs::remove_file(kept(&h, A)).unwrap();
    let source = h.settings.iac_releases.clone();
    h.releases.publish(&source, A, &exe(A, "rebuilt"), None);
    h.iac.invoked.lock().unwrap().clear();
    let other = h.destroyed("demo").await;
    assert_eq!(other.status, Status::Failed);
    let error = other.error.unwrap();
    assert_eq!(error.step, "iac");
    let rebuilt = binaries::sha256(&exe(A, "rebuilt"));
    for named in [&digest, &recorded, &rebuilt] {
        assert!(error.message.contains(named.as_str()), "{}", error.message);
    }

    // kept with other bytes, and the release gone
    let path = std::path::Path::new(&kept(&h, A)).to_owned();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, exe(A, "tampered")).unwrap();
    h.releases.files.lock().unwrap().clear();
    let tampered = h.destroyed("demo").await;
    let error = tampered.error.unwrap();
    assert_eq!(
        (tampered.status, error.step.as_str()),
        (Status::Failed, "iac")
    );
    assert!(error.message.contains("404 Not Found"), "{}", error.message);
    // never unlinked: only a verified download is renamed over it
    assert_eq!(std::fs::read(&path).unwrap(), exe(A, "tampered"));

    // no executable ran, and nothing was destroyed
    assert_eq!(*h.iac.invoked.lock().unwrap(), Vec::<String>::new());
    assert!(h.iac.destroys.lock().unwrap().is_empty());
    assert_eq!(h.docker.labelled("demo", "test").len(), 3);
    assert_eq!(journal(&h, "demo")["bundles"], json!([digest]));
}

/// A reconciler pass through the entry `sandcastle reconcile` calls.
async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

#[tokio::test]
async fn a_dead_apply_is_replayed_from_its_pending_bundle_without_a_build_or_github() {
    let h = harness();
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let dead = h.crash_at("after-pending", "demo", 1).await;
    let j = journal(&h, "demo");
    let digest = j["pending"]["bundle"].as_str().unwrap().to_owned();
    assert_eq!(
        j["pending"],
        json!({"bundle": digest, "seq": 1, "execution": dead})
    );
    let builds = j["result"]["builds"].clone();
    let built = h.builder.builds.lock().unwrap().len();
    let calls = github_down(&h);

    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    // no build, no GitHub call: the dead execution's bundle and builds
    assert_eq!(h.builder.builds.lock().unwrap().len(), built);
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    assert_eq!(serde_json::to_value(&result.builds).unwrap(), builds);
    // the dead start's apply, then the replay of its bundle
    assert_eq!(
        named(&h, "demo", 1).await,
        [format!("apply {digest}"), format!("replay {digest}")]
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 1);
    assert_eq!(
        applies[0].request.inputs,
        bundle(&h, "demo-1", &digest).inputs
    );
    let j = journal(&h, "demo");
    assert_eq!(j["good"], json!(digest));
    assert_eq!(j["pending"], Value::Null);
}

#[tokio::test]
async fn a_newer_seq_admitted_before_recovery_applies_its_own_inputs_not_the_dead_bundle() {
    let h = harness();
    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-pending", "demo", 1).await;
    let stopped = journal(&h, "demo")["pending"]["bundle"]
        .as_str()
        .unwrap()
        .to_owned();
    h.create("demo", json!({"web": "feature"})).await.unwrap();

    pass(&h).await;
    let result = h.run("demo", 2).await;
    assert_eq!(
        (result.seq, result.status),
        (2, Status::Ready),
        "{:?}",
        result.error
    );
    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 1);
    assert_eq!(applies[0].request.inputs.refs["web"], sha("web-feature"));
    let named = named(&h, "demo", 2).await;
    assert_eq!(named.len(), 1);
    assert!(
        named[0].starts_with("apply ") && !named[0].ends_with(&stopped),
        "{named:?}"
    );
    assert_eq!(
        journal(&h, "demo")["bundles"],
        json!([named[0].strip_prefix("apply ").unwrap()])
    );
}

/// Once the journal names a pending bundle, every later write of it names
/// that digest as pending or as good: an execution that dies at the output
/// write of its successful apply (held here) leaves the bundle to replay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_successful_apply_stays_pending_until_its_bundle_is_recorded_good() {
    let h = harness();
    h.create("demo", json!({})).await.unwrap();
    let lost = std::sync::Arc::new(std::sync::Mutex::new((None::<String>, Vec::new())));
    let seen = lost.clone();
    let release = h.store.hold(move |key, value| {
        if key == "journal/demo" {
            let j: Value = serde_json::from_slice(value).unwrap();
            let mut seen = seen.lock().unwrap();
            if let Some(digest) = j["pending"]["bundle"].as_str() {
                seen.0 = Some(digest.to_owned());
            } else if let Some(digest) = seen.0.clone()
                && j["good"] != json!(digest)
            {
                seen.1.push(j);
            }
        }
        String::from_utf8_lossy(value).contains("Apply complete!")
    });
    let converge = h.converge();
    let run = tokio::spawn(async move { converge.run("demo", 1).await });
    h.store.entered.notified().await;
    let j = journal(&h, "demo");
    let digest = lost.lock().unwrap().0.clone().unwrap();
    assert_eq!(j["pending"]["bundle"], json!(digest));
    release.send(()).unwrap();
    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let j = journal(&h, "demo");
    assert_eq!((&j["good"], &j["pending"]), (&json!(digest), &Value::Null));
    assert_eq!(lost.lock().unwrap().1, Vec::<Value>::new());
}

/// A destroy reads what the newest bundle's destroy left with that bundle's
/// executable: when it emptied the state, an older bundle whose executable
/// is gone is not needed, and not started.
#[tokio::test]
async fn a_destroy_that_empties_the_state_needs_no_older_bundles_executable() {
    let h = harness();
    h.ready("demo", json!({})).await;
    let first = journal(&h, "demo")["good"].as_str().unwrap().to_owned();
    // the update runs B and fails partway, its container created
    h.reconfigure(&config(B, "localhost"));
    *h.iac.fail.lock().unwrap() = Some("Error: provider crashed".into());
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Failed);
    let j = journal(&h, "demo");
    let failed = j["bundles"][1].as_str().unwrap().to_owned();
    assert_eq!(j["bundles"], json!([first, failed]));
    *h.iac.fail.lock().unwrap() = None;
    let calls = github_down(&h);
    // A cannot be had again
    std::fs::remove_file(kept(&h, A)).unwrap();
    h.releases.files.lock().unwrap().clear();
    h.iac.invoked.lock().unwrap().clear();

    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(named(&h, "demo", 3).await, [format!("destroy {failed}")]);
    assert_eq!(*h.github.calls.lock().unwrap(), calls);
    let invoked = h.iac.invoked.lock().unwrap().clone();
    assert!(
        !invoked.is_empty() && invoked.iter().all(|b| *b == kept(&h, B)),
        "{invoked:?}"
    );
    assert_eq!(h.docker.labelled("demo", "test"), [] as [String; 0]);
    let j = journal(&h, "demo");
    assert_eq!(
        (&j["bundles"], &j["good"], &j["pending"]),
        (&json!([]), &Value::Null, &Value::Null)
    );
}
