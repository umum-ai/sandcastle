//! The shared states on `gcp` settings (PRD §12): each run of the converge
//! identity asks Google for its own write permissions on a listed bucket
//! and reads the listed objects into run-local files of their outputs only
//! (criteria 5, 8, 9); `sandcastle import` reads them with the operator's
//! credential, unchecked.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sandcastle::gcp::World;
use sandcastle_core::{
    faults::Faults,
    staging::{ResultBlock, Status},
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::faults::{Asked, Fault},
    read_state::PERMISSIONS_DEADLINE,
};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, Serve, Stand, TOKEN, exchange,
    read_state::{DISTINCT, FOUNDATION, NETWORK, SHARED, SPACED, object, reading},
    rest,
    tofu::DEPLOYER,
    walk::{create, destroyed, last_execution, pass, ready, repeating, restarted},
};

const NAME: &str = "first";
const OPERATOR: &str = "ya29.operator";
const STRAY: &str = "projects/p/locations/europe-west1/services/sc-first-stray";

/// The run-local files the last command of the binary running `verb` was
/// given in `TF_VAR_read_state`, as it read them.
fn given(stand: &Stand, verb: &str) -> Vec<Value> {
    let read = stand.tofu.read_state.lock().unwrap().clone();
    let (_, files) = read
        .iter()
        .rev()
        .find(|(v, _)| v == verb)
        .expect("a command");
    let files = files.iter().map(|f| f.as_ref().unwrap());
    files.map(|b| serde_json::from_slice(b).unwrap()).collect()
}

/// Asserts each file of `files` holds the outputs of `sources` now, as
/// version 4 and no resource.
fn outputs_of(stand: &Stand, files: &[Value], sources: &[&str]) {
    assert_eq!(files.len(), sources.len());
    for (file, source) in files.iter().zip(sources) {
        assert_eq!(
            (&file["version"], &file["resources"]),
            (&json!(4), &json!([]))
        );
        assert_eq!(file["outputs"], stand.shared_outputs(source));
        assert!(!file.to_string().contains(DISTINCT), "{file}");
    }
}

/// Every object of the shared bucket with its generation and bytes.
fn snapshot(stand: &Stand) -> BTreeMap<String, (u64, Vec<u8>)> {
    let names = stand.google.names(SHARED).into_iter();
    names
        .map(|n| (n.clone(), stand.google.object(SHARED, &n).unwrap()))
        .collect()
}

/// Criteria 5 and 8: create, update, the replay of a dead apply, destroy
/// and expiry each give the runner the outputs of both listed states as
/// they are then; no command names a listed state, no call writes, deletes
/// or locks one, and every object of their bucket (a lock among them) is
/// byte for byte as it was, no object made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_state_outputs_gcp() {
    let stand = Stand::new(&reading(&[NETWORK, FOUNDATION])).await;
    stand.share(NETWORK, "net-1");
    stand.share(FOUNDATION, "found-1");
    let (bucket, state) = object(FOUNDATION);
    let lock = state.replace(".tfstate", ".tflock");
    stand
        .google
        .put(&bucket, &lock, b"{\"ID\":\"someone-else\"}", None);
    let before = snapshot(&stand);
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    outputs_of(&stand, &given(&stand, "apply"), &[NETWORK, FOUNDATION]);

    stand.share(NETWORK, "net-2");
    let before = BTreeMap::from_iter(
        before
            .into_iter()
            .filter(|(n, _)| !n.starts_with("network")),
    );
    ready(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    outputs_of(&stand, &given(&stand, "apply"), &[NETWORK, FOUNDATION]);

    // an update dies mid-apply; its replay reads them again
    let reached = stand.faults.arm("mid-apply");
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": NAME, "overrides": {}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    let seq = handle["seq"].as_u64().unwrap();
    reached.await.unwrap();
    let cancelled = last_execution(&stand);
    stand.cancel(&cancelled).await;
    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, seq, &cancelled, 2), "{lines:#?}");
    let replayed = stand.finished().await.result.unwrap();
    assert_eq!(replayed.status, Status::Ready, "{replayed:?}");
    outputs_of(&stand, &given(&stand, "apply"), &[NETWORK, FOUNDATION]);

    destroyed(&stand, &serve, NAME).await;
    outputs_of(&stand, &given(&stand, "destroy"), &[NETWORK, FOUNDATION]);
    ready(&stand, &serve, "old", json!({})).await;
    stand.clock.advance(Duration::from_hours(1));
    pass(&stand).await;
    let expired = stand.finished().await.result.unwrap();
    assert_eq!(expired.status, Status::Destroyed, "{expired:?}");
    outputs_of(&stand, &given(&stand, "destroy"), &[NETWORK, FOUNDATION]);

    let after = snapshot(&stand);
    assert_eq!(
        after.keys().collect::<Vec<_>>(),
        [&lock, &state, &"network/default.tfstate".to_owned()]
    );
    for (name, was) in &before {
        assert_eq!(&after[name], was, "{name}");
    }
    for cmd in stand.tofu.commands.lock().unwrap().iter() {
        let words = format!("{:?} {:?}", cmd.args, cmd.env);
        assert!(!words.contains(SHARED), "{words}");
    }
    let calls = stand.google.storage_calls();
    let shared: Vec<_> = calls.iter().filter(|c| c.bucket == SHARED).collect();
    assert!(
        shared
            .iter()
            .any(|c| c.method == "MEDIA" && c.caller == DEPLOYER)
    );
    for call in shared {
        assert!(matches!(call.method.as_str(), "GET" | "MEDIA"), "{call:?}");
        assert!(call.object.ends_with("/default.tfstate"), "{call:?}");
    }
}

/// A run's end at `iac`, its message naming `source` with `why`.
fn failed_at_iac(result: &ResultBlock, source: &str, why: &str) {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.clone().unwrap();
    assert_eq!(error.step, "iac", "{error:?}");
    let named = format!("the listed state {source} cannot be read: {why}");
    assert!(error.message.contains(&named), "{}", error.message);
    assert!(!error.message.contains(DISTINCT), "{}", error.message);
}

/// The number of commands of the binary running `verb`.
fn ran(stand: &Stand, verb: &str) -> usize {
    let commands = stand.tofu.commands.lock().unwrap();
    commands
        .iter()
        .filter(|c| c.args.get(1).is_some_and(|a| a == verb))
        .count()
}

/// `sandcastle import` of the stray service from the bundle `command`
/// names, with the operator's own credential.
async fn import(stand: &Stand, command: &str) -> anyhow::Result<String> {
    stand.google.accept(OPERATOR);
    let world = World {
        credentials: Arc::new(Credentials::fixed(OPERATOR, stand.clock.clone())),
        ..stand.world()
    };
    let words: Vec<&str> = command.split_whitespace().collect();
    let after = |flag: &str| words[words.iter().position(|w| *w == flag).unwrap() + 1].to_owned();
    let clean = tempfile::tempdir().unwrap();
    let at = "module.site.google_cloud_run_v2_service.stray";
    let (name, bundle) = (after("--name"), after("--bundle"));
    sandcastle::gcp::import(
        stand.execution_settings(),
        &world,
        &name,
        &bundle,
        at,
        STRAY,
        clean.path(),
    )
    .await
}

/// A container of [`NAME`]'s outside the state, so that its update needs the
/// import whose command it answers.
async fn stray(stand: &Stand, serve: &Serve) -> String {
    let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
    let now = sandcastle_core::clock::Clock::now(&*stand.clock);
    stand.google.services.service(STRAY, &labels, DEPLOYER, now);
    let attention = create(stand, serve, NAME, json!({"hello": "feature"})).await;
    assert_eq!(attention.status, Status::NeedsAttention, "{attention:?}");
    let [outside] = attention.attention.unwrap().resources.try_into().unwrap();
    outside.import
}

/// The state of a prefix holding a space is read by a run and by `sandcastle
/// import` as any other (its judgement: `read_state_problems_gcp`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_state_prefix_with_a_space() {
    let stand = Stand::new(&reading(&[SPACED, FOUNDATION])).await;
    stand.share(SPACED, "spaced");
    stand.share(FOUNDATION, "found");
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    outputs_of(&stand, &given(&stand, "apply"), &[SPACED, FOUNDATION]);
    assert_eq!(
        given(&stand, "apply")[0]["outputs"]["greeting"]["value"],
        "spaced"
    );

    import(&stand, &stray(&stand, &serve).await).await.unwrap();
    outputs_of(&stand, &given(&stand, "import"), &[SPACED, FOUNDATION]);
}

/// Criterion 9: the converge identity's own write on the listed bucket, or
/// no answer to its question or its download however often it asks, fails
/// the step `iac` naming the source, as a state that cannot be read does; another identity's write does not;
/// `import` makes no such check, reads the state with the operator's
/// credential and stops, naming it, before the binary runs when it cannot;
/// no value of a state is in anything Sandcastle writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_state_run_failure_gcp() {
    let stand = Stand::new(&reading(&[FOUNDATION])).await;
    stand.share(FOUNDATION, DISTINCT);
    let serve = stand.serve(Faults::default());
    stand
        .google
        .grant_bucket(SHARED, TOKEN, &["storage.objects.create"]);
    ready(&stand, &serve, NAME, json!({})).await;

    let command = stray(&stand, &serve).await;
    stand.google.grant_bucket(
        SHARED,
        DEPLOYER,
        &["storage.objects.create", "storage.objects.delete"],
    );
    stand.share(FOUNDATION, "found-2");
    let output = import(&stand, &command).await.unwrap();
    assert!(output.contains("Import successful!"), "{output}");
    outputs_of(&stand, &given(&stand, "import"), &[FOUNDATION]);

    // the converge identity holds a write: refused before any IaC command
    // the update an approver sends after the import
    let applies = ran(&stand, "apply");
    let approver = exchange(&serve.router, APPROVER).await;
    let body = json!({"name": NAME, "overrides": {}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &approver, body).await;
    assert_eq!(status, 200, "{handle}");
    let failed = stand.finished().await.result.unwrap();
    let write = "this identity holds a write on gs://shared-states: storage.objects.create, storage.objects.delete";
    failed_at_iac(&failed, FOUNDATION, write);
    assert_eq!(ran(&stand, "apply"), applies);

    // gone: import stops naming it before it runs the binary
    let (bucket, name) = object(FOUNDATION);
    stand.google.remove(&bucket, &name);
    let imports = ran(&stand, "import");
    let refused = import(&stand, &command).await.unwrap_err();
    let refused = format!("{refused:#}");
    assert!(
        refused.contains(&format!(
            "the listed state {FOUNDATION} cannot be read: it does not exist"
        )),
        "{refused}"
    );
    assert_eq!(ran(&stand, "import"), imports);
    assert_eq!(stand.holding(DISTINCT), [] as [String; 0]);

    // no answer to the question; then the state gone at a destroy
    let stand = Stand::new(&reading(&[FOUNDATION])).await;
    stand.share(FOUNDATION, DISTINCT);
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let asked = stand.google.faults.asked().len();
    (stand.google.faults).meet(Asked::Permissions, Fault::Status(503), usize::MAX);
    let failed = repeating(&stand, create(&stand, &serve, "second", json!({}))).await;
    failed_at_iac(
        &failed,
        FOUNDATION,
        "no answer to this identity's permissions on gs://shared-states: asked ",
    );
    // the state is never read before that question is answered
    assert!(!stand.google.faults.asked()[asked..].contains(&Asked::State));
    let faults = &stand.google.faults;
    faults.meet(Asked::Permissions, Fault::Status(503), 0);
    faults.meet(Asked::State, Fault::Cut, usize::MAX);
    let failed = repeating(&stand, create(&stand, &serve, "second", json!({}))).await;
    failed_at_iac(
        &failed,
        FOUNDATION,
        "downloading gs://shared-states/foundation: asked ",
    );
    faults.meet(Asked::State, Fault::Cut, 0);
    faults.meet(Asked::Permissions, Fault::Status(503), usize::MAX);
    let (bucket, name) = object(FOUNDATION);
    stand.google.remove(&bucket, &name);
    let agent = exchange(&serve.router, AGENT).await;
    let path = format!("/v1/stagings/{NAME}");
    let (status, handle) = rest(&serve.router, "DELETE", &path, &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let failed = repeating(&stand, stand.finished()).await.result.unwrap();
    failed_at_iac(&failed, FOUNDATION, "no answer");
    assert_eq!(ran(&stand, "destroy"), 0);
    assert_eq!(stand.holding(DISTINCT), [] as [String; 0]);
}

/// No response at all to the permissions question, the connection held
/// open: each attempt ends on the injected clock's deadline, and the last
/// one fails the step `iac`, naming the source, before any media read of it
/// and any apply.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_state_run_failure_gcp_unanswered() {
    let stand = Stand::new(&reading(&[FOUNDATION])).await;
    stand.share(FOUNDATION, DISTINCT);
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let media = |stand: &Stand| {
        let calls = stand.google.storage_calls();
        let read = calls
            .iter()
            .filter(|c| c.bucket == SHARED && c.method == "MEDIA");
        read.count()
    };
    let (applies, reads) = (ran(&stand, "apply"), media(&stand));
    let faults = &stand.google.faults;
    let asked = || {
        let all = faults.asked().into_iter();
        all.filter(|a| *a == Asked::Permissions).count()
    };
    let before = asked();
    faults.meet(Asked::Permissions, Fault::Silent, usize::MAX);
    let agent = exchange(&serve.router, AGENT).await;
    let body = json!({"name": "second", "overrides": {}});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, body).await;
    assert_eq!(status, 200, "{handle}");
    for (attempt, pause) in [5, 10, 20, 0].into_iter().enumerate() {
        let sent = before + attempt + 1;
        faults.until(Asked::Permissions, sent).await;
        stand.clock.until_limited().await;
        stand.clock.advance(PERMISSIONS_DEADLINE);
        if pause > 0 {
            let pause = Duration::from_secs(pause);
            stand.clock.until_sleeping_for(pause).await;
            stand.clock.advance(pause);
        }
    }
    let failed = stand.finished().await.result.unwrap();
    assert_eq!(asked(), before + 4);
    let why = "no answer to this identity's permissions on gs://shared-states: asked 4 times, the last time: none within 30s";
    failed_at_iac(&failed, FOUNDATION, why);
    assert_eq!((ran(&stand, "apply"), media(&stand)), (applies, reads));
    assert_eq!(stand.holding(DISTINCT), [] as [String; 0]);
}
