//! A staging's life on `gcp` settings, end to end in the test's process:
//! `serve` on the Google double and the fake GitHub, each execution of the
//! converge job `gcp::converge` on the run's arguments and environment,
//! reading GitHub only with the token minted for it (its settings' secret
//! area is empty: no App key to read), building on the Cloud Build double,
//! applying with the tofu double on the state bucket.

use sandcastle_core::{
    builds::Entry, bundles::Bundle, faults::Faults, ops::POLL, staging::ResultBlock,
    staging::Status,
};
use sandcastle_gcp::executor::REPOS_VAR;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER, CONFIG, IMAGES, SOURCE, STATE, Stand, exchange, execution, rest, tofu::Applied,
};

const NAME: &str = "first";

/// The config's repositories, as the executions are given them.
const READS: &str = "demo/infra-gcp demo/hello";

/// [`CONFIG`] reading one more repository.
fn wider() -> String {
    CONFIG.replace(
        "repos: [demo/infra-gcp, demo/hello]",
        "repos: [demo/infra-gcp, demo/hello, demo/web]",
    )
}

/// The executions' tokens the fake minted ([`execution`]): each one's
/// scope's repositories (sorted) and the repositories it read.
async fn scoped(stand: &Stand) -> Vec<(Vec<String>, Value, Value)> {
    let tokens = stand.tokens().await;
    let all = tokens["tokens"].as_array().unwrap().iter();
    all.filter(|t| execution(t))
        .map(|t| {
            let mut repos: Vec<String> = (t["scope"]["repositories"].as_array().unwrap().iter())
                .map(|r| r.as_str().unwrap().to_owned())
                .collect();
            repos.sort();
            (
                repos,
                t["scope"]["permissions"].clone(),
                t["repos_read"].clone(),
            )
        })
        .collect()
}

/// Every link of a JSON answer (`link` and `links` fields, at any depth).
fn links(value: &Value) -> Vec<String> {
    match value {
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, v)| match (key.as_str(), v) {
                ("link", Value::String(link)) => vec![link.clone()],
                ("links", Value::Array(all)) => all
                    .iter()
                    .filter_map(|l| l.as_str().map(str::to_owned))
                    .collect(),
                _ => links(v),
            })
            .collect(),
        Value::Array(all) => all.iter().flat_map(links).collect(),
        _ => vec![],
    }
}

/// Each of the two executions read with a token for the config's
/// repositories alone, `contents: read`; the second read both.
async fn tokens_read_the_configs_repositories(stand: &Stand) {
    let runs = stand.google.run.executions();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|r| r.env[REPOS_VAR] == READS), "{runs:?}");
    let tokens = scoped(stand).await;
    assert_eq!(tokens.len(), 2, "{tokens:?}");
    for (repos, permissions, read) in &tokens {
        assert_eq!(repos, &["demo/hello", "demo/infra-gcp"]);
        assert_eq!(permissions, &json!({"contents": "read"}));
        let read = read.as_array().unwrap().iter().map(|r| r.as_str().unwrap());
        assert!(
            read.clone().all(|r| READS.split(' ').any(|c| c == r)),
            "{read:?}"
        );
    }
    let mut read: Vec<&str> = (tokens[1].2.as_array().unwrap().iter())
        .map(|r| r.as_str().unwrap())
        .collect();
    read.sort_unstable();
    assert_eq!(read, ["demo/hello", "demo/infra-gcp"]);
}

/// The one build, on Cloud Build from the staged context, and the one apply,
/// given its image by reference as stored in the bundle and index.
fn built_and_applied(stand: &Stand, ready: &ResultBlock) -> (Value, Applied) {
    let builds = stand.google.build.builds();
    let [build] = builds.as_slice() else {
        panic!("{builds:?}")
    };
    let source = &build["source"]["storageSource"];
    assert_eq!(source["bucket"], SOURCE, "{build:#}");
    assert!(source["object"].as_str().unwrap().starts_with("contexts/"));
    assert_eq!(build["options"]["logging"], "CLOUD_LOGGING_ONLY");
    assert!(
        stand.google.names(SOURCE).is_empty(),
        "the context is removed"
    );

    // the stack got the image by reference; the bundle and index keep the same reference
    let digest = ready.builds["hello"].digest.clone();
    let pushed = stand.google.build.pushed();
    assert_eq!(pushed.values().collect::<Vec<_>>(), [&digest]);
    let seen = stand.tofu.applies.lock().unwrap().clone();
    let [applied] = seen.as_slice() else {
        panic!("{seen:?}")
    };
    assert_eq!(applied.images["hello"], format!("{IMAGES}/build@{digest}"));
    let store = stand.google.names("store");
    let bundles: Vec<Bundle> = (store.iter().filter(|k| k.starts_with("bundles/")))
        .map(|k| serde_json::from_slice(&stand.google.object("store", k).unwrap().1).unwrap())
        .collect();
    let [bundle] = bundles.as_slice() else {
        panic!("{store:?}")
    };
    assert_eq!(bundle.inputs.images["hello"], applied.images["hello"]);
    let indexed = store.iter().filter(|k| k.starts_with("builds/")).any(|k| {
        let entry = serde_json::from_slice(&stand.google.object("store", k).unwrap().1);
        matches!(entry.unwrap(), Entry::Built { digest: d, reference: Some(r), .. } if d == digest && r == applied.images["hello"])
    });
    assert!(indexed, "no index entry holds {digest}: {store:?}");
    (build.clone(), applied.clone())
}

/// A create waits for approval, then is ready: its image built on Cloud
/// Build from the staged context, the stack given the image by reference,
/// applied under Sandcastle's lock on the state bucket, every read of
/// GitHub with a token for the config's repositories alone. Its destroy
/// mints nothing: it reaches `destroyed` while the App cannot mint.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_create_is_ready_after_approval_and_its_destroy_needs_no_token() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let agent = exchange(&serve.router, AGENT).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let router = &serve.router;

    let (status, handle) = rest(
        router,
        "POST",
        "/v1/stagings",
        &agent,
        json!({"name": NAME}),
    )
    .await;
    assert_eq!(status, 200, "{handle}");
    let waiting = stand.finished().await.result.unwrap();
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let id = waiting.approval.unwrap().id;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    let ended = stand.finished().await;
    let ready = ended.result.unwrap();
    assert_eq!(ready.status, Status::Ready, "{ready:?}");

    assert_eq!(stand.google.run.executions()[1].name, ended.execution);
    tokens_read_the_configs_repositories(&stand).await;
    let (build, applied) = built_and_applied(&stand, &ready);

    // the build's link is Cloud Build's own, in the result and in the logs
    let log_url = build["logUrl"].as_str().unwrap();
    assert!(log_url.starts_with("https://console.cloud.google.com/cloud-build/builds;"));
    let (_, got) = rest(router, "GET", "/v1/stagings/first", &agent, Value::Null).await;
    assert_eq!(got["builds"]["hello"]["link"], log_url, "{got:#}");
    let (_, logs) = rest(
        router,
        "GET",
        "/v1/stagings/first/logs?seq=1",
        &agent,
        Value::Null,
    )
    .await;
    assert!(links(&logs).iter().any(|l| l == log_url), "{logs:#}");

    // applied under Sandcastle's lock record, released since; from an empty
    // bucket, `tofu` created the state under its own lock beside it
    let lock = applied
        .lock
        .as_ref()
        .expect("the lock was held during the apply");
    assert_eq!(lock["Operation"], "sandcastle", "{lock}");
    for lock in ["first/default.tflock", "first/sandcastle.lock"] {
        assert_eq!(stand.google.object(STATE, lock), None, "{lock}");
    }
    let services = stand.google.services.services();
    let [(service, uid)] = services.iter().collect::<Vec<_>>()[..] else {
        panic!("{services:?}")
    };
    assert_eq!(
        service,
        "projects/p/locations/europe-west1/services/sc-first-hello"
    );
    let state = stand
        .google
        .object(STATE, "first/default.tfstate")
        .unwrap()
        .1;
    assert!(String::from_utf8(state).unwrap().contains(uid.as_str()));

    // the App cannot mint now; a destroy needs no token
    stand
        .mint_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, handle) = rest(router, "DELETE", "/v1/stagings/first", &agent, Value::Null).await;
    assert_eq!(status, 200, "{handle}");
    let destroyed = stand.finished().await.result.unwrap();
    assert_eq!(destroyed.status, Status::Destroyed, "{destroyed:?}");
    let runs = stand.google.run.executions();
    assert!(runs.last().unwrap().env.is_empty(), "{runs:?}");
    assert_eq!(scoped(&stand).await.len(), 2);
    let state = stand.google.names(STATE);
    assert!(state.iter().all(|n| !n.starts_with("first/")), "{state:?}");
    assert!(stand.google.services.services().is_empty());
}

/// A seq admitted under one config whose execution died is restarted, after
/// a config reading more repositories was approved, with a token for the
/// repositories of the config it was admitted under.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_seq_reads_the_repositories_of_its_admitted_config() {
    let stand = Stand::new(CONFIG).await;
    stand.runs(crate::gcp_world::Runs::Die);
    let serve = stand.serve(Faults::default());
    let agent = exchange(&serve.router, AGENT).await;
    let create = json!({"name": NAME});
    let (status, handle) = rest(&serve.router, "POST", "/v1/stagings", &agent, create).await;
    assert_eq!(status, 200, "{handle}");

    stand.approve_config(&wider());
    stand.runs(crate::gcp_world::Runs::Converge);
    let lines = sandcastle_server::reconcile(&serve.ops).await;
    let restarted = lines
        .iter()
        .any(|l| l.starts_with("first seq 1: holder") && l.ends_with("is dead; launched start 2"));
    assert!(restarted, "{lines:#?}");
    let waiting = stand.finished().await.result.unwrap();
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let runs = stand.google.run.executions();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs.iter().all(|r| r.env[REPOS_VAR] == READS), "{runs:?}");
    let tokens = scoped(&stand).await;
    assert!(
        tokens
            .iter()
            .all(|t| t.0 == ["demo/hello", "demo/infra-gcp"]),
        "{tokens:?}"
    );
}

/// An execution that hands over to a newer seq its token does not cover
/// (admitted under a config reading one more repository) ends there, its
/// lease released and the seq converging; the next pass starts an execution
/// for it with a token of its own, which takes it to `ready`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handoff_the_token_does_not_cover_ends_the_execution_and_a_pass_starts_another() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let agent = exchange(&serve.router, AGENT).await;
    let approver = exchange(&serve.router, APPROVER).await;
    let router = &serve.router;
    let create = json!({"name": NAME});
    let (status, handle) = rest(router, "POST", "/v1/stagings", &agent, create.clone()).await;
    assert_eq!(status, 200, "{handle}");
    let id = stand.finished().await.result.unwrap().approval.unwrap().id;

    // the approved seq's execution waits on its build
    stand.google.build.hold_builds();
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    // its build's poll, and its lease's renewal
    stand.clock.until_sleeping(2).await;

    // seq 2, admitted under a config reading demo/web too
    stand.approve_config(&wider());
    let (status, handle) = rest(router, "POST", "/v1/stagings", &agent, create).await;
    assert_eq!((status, &handle["seq"]), (200, &json!(2)), "{handle}");
    let build = stand.google.build.builds()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    stand.google.build.finish(&build, "SUCCESS");
    stand.clock.advance(POLL);
    let handed = stand.finished().await.result.unwrap();
    assert_eq!(
        (handed.seq, handed.status),
        (2, Status::Converging),
        "{handed:?}"
    );
    let journal = stand.journal(NAME);
    assert_eq!(journal["lease"], Value::Null, "{journal:#}");
    assert_eq!(stand.tofu.applies.lock().unwrap().len(), 0);

    let lines = sandcastle_server::reconcile(&serve.ops).await;
    let started = "first seq 2: no execution holds it; launched start 1";
    assert!(lines.iter().any(|l| l == started), "{lines:#?}");
    let ready = stand.finished().await.result.unwrap();
    assert_eq!((ready.seq, ready.status), (2, Status::Ready), "{ready:?}");
    let (_, logs) = rest(
        router,
        "GET",
        "/v1/stagings/first/logs?seq=2",
        &agent,
        Value::Null,
    )
    .await;
    let events = logs["events"].as_array().unwrap();
    assert!(
        events.iter().all(|e| e["event"] != "dead_holder"),
        "{logs:#}"
    );

    let runs = stand.google.run.executions();
    assert_eq!(runs.len(), 3, "{runs:?}");
    assert_eq!(runs[2].env[REPOS_VAR], "demo/infra-gcp demo/hello demo/web");
    let tokens = scoped(&stand).await;
    let last = tokens.last().unwrap();
    assert_eq!(
        last.0,
        ["demo/hello", "demo/infra-gcp", "demo/web"],
        "{tokens:?}"
    );
    assert_eq!(last.1, json!({"contents": "read"}));
}
