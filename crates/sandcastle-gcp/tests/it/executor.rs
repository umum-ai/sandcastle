//! The Executor on Cloud Run against the double: what a start sends and
//! records, when an execution or a process lives, and what became of a
//! launch whose launcher died, at each point the double can hold it.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use reqwest::StatusCode;
use sandcastle_core::{
    clock::ManualClock,
    config::Limits,
    providers::{Executor, Launch, Remover, RepoTokens},
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::{
        Google,
        run::{End, Pause, Ran},
    },
    executor::{CloudRun, REPOS_VAR, TOKEN_VAR, TOKENS_VAR},
    process::Process,
    storage::GcsStore,
};

use serde_json::{Value, json};

const JOB: &str = "projects/p/locations/europe-west1/jobs/converge";
const ROOTS_JOB: &str = "projects/p/locations/europe-west1/jobs/roots";

/// Mints `ghs_<repos>`, or fails; records each request.
#[derive(Default)]
struct Minter {
    asked: Mutex<Vec<Vec<String>>>,
    fails: bool,
}

#[async_trait]
impl RepoTokens for Minter {
    async fn read_token(&self, repos: &[String]) -> anyhow::Result<String> {
        self.asked.lock().unwrap().push(repos.to_vec());
        anyhow::ensure!(!self.fails, "GitHub answered 503");
        Ok(format!("ghs_{}", repos.join("+")))
    }

    async fn installation(&self, _repo: &str) -> anyhow::Result<u64> {
        Ok(1)
    }
}

struct World {
    google: Arc<Google>,
    minter: Arc<Minter>,
    run: Arc<CloudRun>,
}

async fn world(minter: Minter) -> World {
    let google = Arc::new(Google::default());
    google.run.job(JOB);
    google.run.job(ROOTS_JOB);
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(&base, clock.clone()));
    let minter = Arc::new(minter);
    let run = Arc::new(CloudRun {
        base: base.clone(),
        job: JOB.into(),
        roots_job: ROOTS_JOB.into(),
        reconcile_job: String::new(),
        settings: "/etc/sandcastle/settings.yaml".into(),
        credentials: credentials.clone(),
        store: Arc::new(GcsStore::new(&base, "store", credentials)),
        clock,
        tokens: Some(minter.clone()),
    });
    World {
        google,
        minter,
        run,
    }
}

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(|&s| s.to_owned()).collect()
}

fn record(google: &Google, key: &str) -> Option<String> {
    let object = google.object("store", &format!("launches/{key}"));
    object.map(|(_, bytes)| String::from_utf8(bytes).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_runs_the_job_with_its_arguments_and_a_token_for_its_repositories() {
    let w = world(Minter::default()).await;
    let ran = Arc::new(Mutex::new(Vec::new()));
    w.google.run.on_run({
        let ran = ran.clone();
        move |execution| ran.lock().unwrap().push(execution)
    });
    let repos = strings(&["acme/api", "acme/web"]);
    let id = w
        .run
        .start("demo", 3, "demo.3.1.k", &repos, &Limits::default())
        .await
        .unwrap();

    let executions = w.google.run.executions();
    assert_eq!(*ran.lock().unwrap(), executions);
    let [execution] = &executions[..] else {
        panic!("{executions:?}")
    };
    assert_eq!(execution.name, id);
    assert_eq!(execution.timeout, Duration::from_hours(1));
    assert!(id.starts_with("converge-") && !id.contains('.'), "{id}");
    let args = "converge --settings /etc/sandcastle/settings.yaml --name demo --seq 3 --launch demo.3.1.k --soft-timeout-ms 3000000";
    assert_eq!(execution.args, args.split(' ').collect::<Vec<_>>());
    let env = BTreeMap::from([
        (TOKEN_VAR.to_owned(), "ghs_acme/api+acme/web".to_owned()),
        (REPOS_VAR.to_owned(), "acme/api acme/web".to_owned()),
    ]);
    assert_eq!(execution.env, env);
    assert_eq!(*w.minter.asked.lock().unwrap(), [repos]);
    assert_eq!(
        record(&w.google, "demo.3.1.k").unwrap(),
        format!("{{\"execution\":\"{id}\"}}")
    );
    assert_eq!(
        w.run.launched("demo.3.1.k").await.unwrap(),
        Launch::Execution(id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_without_repositories_mints_nothing_and_sets_no_environment() {
    let w = world(Minter::default()).await;
    w.run
        .start("demo", 4, "demo.4.1.k", &[], &Limits::default())
        .await
        .unwrap();
    let executions = w.google.run.executions();
    assert!(executions[0].env.is_empty(), "{executions:?}");
    assert!(w.minter.asked.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_remover_is_launched_without_a_token_or_an_environment() {
    let w = world(Minter::default()).await;
    let id = w.run.launch("remove.k").await.unwrap();
    let executions = w.google.run.executions();
    let [execution] = &executions[..] else {
        panic!("{executions:?}")
    };
    assert_eq!(execution.name, id);
    let args = "remove --settings /etc/sandcastle/settings.yaml --launch remove.k";
    assert_eq!(execution.args, args.split(' ').collect::<Vec<_>>());
    assert!(execution.env.is_empty(), "{execution:?}");
    assert!(w.minter.asked.lock().unwrap().is_empty());
    assert_eq!(
        record(&w.google, "remove.k").unwrap(),
        format!("{{\"execution\":\"{id}\"}}")
    );
    assert_eq!(
        w.run.launched("remove.k").await.unwrap(),
        Launch::Execution(id.clone())
    );
    // and found by its key when the record is only the mark
    w.google.put("store", "launches/remove.k", b"{}", None);
    assert_eq!(
        w.run.launched("remove.k").await.unwrap(),
        Launch::Execution(id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_mint_begins_nothing() {
    let w = world(Minter {
        fails: true,
        ..Minter::default()
    })
    .await;
    let repos = strings(&["acme/api"]);
    let error = w
        .run
        .start("demo", 1, "demo.1.1.k", &repos, &Limits::default())
        .await;
    let error = error.unwrap_err().to_string();
    assert!(error.contains("503"), "{error}");
    assert_eq!(record(&w.google, "demo.1.1.k"), None);
    assert_eq!(w.google.run.executions(), Vec::<Ran>::new());
    assert_eq!(
        w.run.launched("demo.1.1.k").await.unwrap(),
        Launch::NotBegun
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_execution_lives_until_it_ends_whichever_way() {
    let w = world(Minter::default()).await;
    for (n, end) in [End::Succeeded, End::Failed, End::Cancelled]
        .into_iter()
        .enumerate()
    {
        let key = format!("demo.1.{n}.k");
        let id = w
            .run
            .start("demo", 1, &key, &[], &Limits::default())
            .await
            .unwrap();
        assert!(w.run.alive(&id).await.unwrap());
        w.google.run.end(&id, end);
        assert!(!w.run.alive(&id).await.unwrap(), "{end:?}");
    }
    assert!(!w.run.alive("converge-zzzzz").await.unwrap());

    let id = w.google.run.executions()[0].name.clone();
    w.google.run.fail_runs(StatusCode::INTERNAL_SERVER_ERROR);
    let error = format!("{:#}", w.run.alive(&id).await.unwrap_err());
    assert!(error.contains("500"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_id_lives_by_its_record() {
    let w = world(Minter::default()).await;
    let process = Process::begin(w.run.store.clone(), w.run.clock.clone()).unwrap();
    assert!(w.run.alive(process.id()).await.unwrap());
    assert!(
        !w.run
            .alive("process.00000000000000000000000000000000")
            .await
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_run_request_leaves_the_mark_and_the_launch_lost() {
    let w = world(Minter::default()).await;
    w.google.run.fail_runs(StatusCode::SERVICE_UNAVAILABLE);
    let error = w
        .run
        .start("demo", 1, "demo.1.1.k", &[], &Limits::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(record(&w.google, "demo.1.1.k").unwrap(), "{}");
    assert_eq!(w.run.launched("demo.1.1.k").await.unwrap(), Launch::Lost);
}

/// A root run, an apply run and a drift run are executions of the roots
/// job, each with the launch key and one token, read-only, in its
/// environment. The mark of a start is written before the request and says
/// what it is a start of; the execution is added to it, and a later start
/// of the same run leaves it as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_of_the_roots_is_marked_with_its_run_and_attempt() {
    let w = world(Minter::default()).await;
    let mark = |key: &str| -> Value {
        let (_, bytes) = (w.google)
            .object("store", &format!("roots/launches/{key}"))
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    };
    w.google.run.pause_runs(Pause::After);
    let launcher = tokio::spawn({
        let run = w.run.clone();
        async move { run.start_root("set1", 1, "k1", "ghs_read").await }
    });
    w.google.run.paused().await;
    let first = json!({"kind": "plan", "run": "set1", "attempt": 1});
    assert_eq!(mark("k1"), first);
    launcher.abort();
    assert!(launcher.await.unwrap_err().is_cancelled());

    let tokens = BTreeMap::from([("acme/infra".to_owned(), "ghs_drift".to_owned())]);
    let again = w.run.start_root("set1", 2, "k2", "ghs_read").await.unwrap();
    let apply = w.run.start_apply("set1", "k3", "ghs_read").await.unwrap();
    let drift = w.run.start_drift("d.1", "k4", &tokens).await.unwrap();
    assert_eq!(mark("k1"), first);

    let token = (TOKEN_VAR, "ghs_read");
    let tokens = (TOKENS_VAR, r#"{"acme/infra":"ghs_drift"}"#);
    let started = [
        ("root-run", "plan", "set1", 2, "k2", again, token),
        ("root-apply", "apply", "set1", 1, "k3", apply, token),
        ("drift-run", "drift", "d.1", 1, "k4", drift, tokens),
    ];
    let executions = w.google.run.executions().split_off(1);
    assert_eq!(executions.len(), started.len());
    for (ran, (verb, kind, run, attempt, key, id, (var, value))) in
        executions.into_iter().zip(started)
    {
        assert_eq!((ran.job.as_str(), &ran.name), (ROOTS_JOB, &id));
        let args =
            format!("{verb} --settings /etc/sandcastle/settings.yaml --run {run} --launch {key}");
        assert_eq!(ran.args, args.split(' ').collect::<Vec<_>>());
        assert_eq!(ran.env, BTreeMap::from([(var.into(), value.into())]));
        let said = json!({"kind": kind, "run": run, "attempt": attempt, "execution": id});
        assert_eq!(mark(key), said);
        assert_eq!(w.run.launched(key).await.unwrap(), Launch::Execution(id));
    }
    // none of them is minted here: the pass that claims the run mints it
    assert!(w.minter.asked.lock().unwrap().is_empty());
}

/// Starts `key` in a task the test kills once the double holds its run
/// request at `pause`.
async fn killed_at(w: &World, pause: Pause, key: &str) {
    w.google.run.pause_runs(pause);
    let launcher = tokio::spawn({
        let (run, key) = (w.run.clone(), key.to_owned());
        async move { run.start("demo", 2, &key, &[], &Limits::default()).await }
    });
    w.google.run.paused().await;
    launcher.abort();
    assert!(launcher.await.unwrap_err().is_cancelled());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_launcher_killed_before_the_execution_leaves_a_lost_launch() {
    let w = world(Minter::default()).await;
    assert_eq!(
        w.run.launched("demo.2.1.k").await.unwrap(),
        Launch::NotBegun
    );
    killed_at(&w, Pause::Before, "demo.2.1.k").await;
    assert_eq!(record(&w.google, "demo.2.1.k").unwrap(), "{}");
    assert_eq!(w.google.run.executions(), Vec::<Ran>::new());
    assert_eq!(w.run.launched("demo.2.1.k").await.unwrap(), Launch::Lost);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unrecorded_execution_is_found_by_its_key_on_a_later_page() {
    let w = world(Minter::default()).await;
    w.google.run.page(1);
    let first = w
        .run
        .start("demo", 1, "demo.1.1.k", &[], &Limits::default())
        .await
        .unwrap();
    killed_at(&w, Pause::After, "demo.2.1.k").await;
    assert_eq!(record(&w.google, "demo.2.1.k").unwrap(), "{}");
    let executions = w.google.run.executions();
    assert_eq!(executions.len(), 2);
    assert_eq!(executions[0].name, first);
    let launched = w.run.launched("demo.2.1.k").await.unwrap();
    assert_eq!(launched, Launch::Execution(executions[1].name.clone()));
    // a mark whose key no execution holds is lost, every page read
    w.google.put("store", "launches/demo.3.1.k", b"{}", Some(0));
    assert_eq!(w.run.launched("demo.3.1.k").await.unwrap(), Launch::Lost);
}
