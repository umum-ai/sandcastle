//! The roots on Google Cloud from one approval to the merge: only the passes
//! the flow itself launches run, no tick does.

use std::sync::Arc;

use sandcastle_gcp::{double::run::Ran, executor::TOKEN_VAR};
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, execution,
    roots::{NETWORK_APP, PLATFORM, ROOTS_JOB, Roots},
};

/// The commands of the runs, in the order they were launched.
fn verbs(roots: &Roots) -> Vec<String> {
    let all = roots.stand.google.run.executions().into_iter();
    all.filter(|e| e.job == ROOTS_JOB)
        .map(|e| e.args[0].clone())
        .collect()
}

/// PR `n` reads merged everywhere with Sandcastle's merge commit, made once
/// and advanced to once.
async fn merged(roots: &Roots, n: u64) {
    let approved = roots.record(n).approved.unwrap();
    let merge = approved.merge.unwrap();
    assert!(approved.merged);
    assert_eq!(roots.main().await, merge);
    let pull = roots.read(&format!("/repos/{PLATFORM}/pulls/{n}")).await;
    assert_eq!(pull["merged"], true, "{pull:#}");
    assert_eq!(pull["merge_commit_sha"], json!(merge));
    let made = roots.read("/_stand/git-commits").await;
    assert_eq!(made["created"].as_array().unwrap().len(), 1, "{made:#}");
    let moved = roots.read("/_stand/update-refs").await;
    assert_eq!(moved["calls"], 1, "{moved:#}");
    assert!(roots.reply(n).await.contains(&merge));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_flow_goes_from_one_approval_to_the_merge() {
    let roots = Roots::flowing().await;
    let before = roots.launched().len();
    let n = roots.open(NETWORK_APP).await;
    roots.settled().await;
    assert_eq!(roots.launched().len(), before, "an opened PR is no step");
    // by comment
    let id = roots.record(n).approval.unwrap();
    roots.comment(n, &format!("sandcastle approve {id}")).await;
    roots.settled().await;
    let network = roots.set(n);
    assert!(roots.reply(n).await.contains(&network));
    assert_eq!(
        roots.states(n).await,
        ["network: planned", "app: waiting_for_upstream"]
    );
    // over REST
    roots.apply(&network).await;
    roots.settled().await;
    let app = roots.set(n);
    assert_ne!(app, network);
    assert!(roots.reply(n).await.contains(&app));
    assert_eq!(roots.states(n).await, ["network: applied", "app: planned"]);
    // with the CLI
    let [code, _, err] = roots.cli(&["apply", &app]).await;
    assert_eq!(code, "0", "{err}");
    roots.settled().await;
    merged(&roots, n).await;

    let runs = [
        "drift-run",
        "root-run",
        "root-apply",
        "root-run",
        "root-apply",
    ];
    assert_eq!(verbs(&roots), runs);
    // a pass for each command and each end of a run, as the scheduler runs it
    let passes = roots.launched();
    assert_eq!(passes.len(), before + 3 + 4);
    assert!(passes.iter().all(|p| p.args.is_empty() && p.env.is_empty()));
    reads_alone(&roots).await;
}

/// Every run was given one token, which reads [`PLATFORM`] alone.
async fn reads_alone(roots: &Roots) {
    let runs = roots.stand.google.run.executions().into_iter();
    let runs: Vec<Ran> = runs
        .filter(|e| e.args.iter().any(|a| a == "--run"))
        .collect();
    for run in runs.iter().filter(|r| r.args[0] != "drift-run") {
        assert_eq!(run.env.keys().collect::<Vec<_>>(), [TOKEN_VAR]);
    }
    let tokens = roots.stand.tokens().await;
    let reads = |t: &&Value| {
        let mut asked = t["reads"].as_array().unwrap().iter();
        let tarball = format!("GET /repos/{PLATFORM}/tarball/");
        asked.any(|r| {
            r["request"]
                .as_str()
                .is_some_and(|r| r.starts_with(&tarball))
        })
    };
    let all = tokens["tokens"].as_array().unwrap().iter();
    let given: Vec<&Value> = all.filter(reads).collect();
    assert_eq!(given.len(), runs.len(), "{tokens:#}");
    for token in given {
        assert!(execution(token), "{token:#}");
        assert_eq!(token["scope"]["repositories"], json!([PLATFORM]));
    }
}

/// The same command given by comment, over REST and with the CLI at once is
/// admitted once, and starts one run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_flow_admits_a_command_of_every_surface_once() {
    let roots = Arc::new(Roots::flowing().await);
    let n = roots.open(NETWORK_APP).await;
    let id = roots.record(n).approval.unwrap();
    let path = format!("/v1/approvals/{id}");
    assert_eq!(
        everywhere(&roots, n, "approve", &id, path).await,
        (200, "0".into())
    );
    for planned in 1..=2 {
        assert_eq!(roots.executions("root-run").len(), planned);
        let set = roots.set(n);
        let path = format!("/v1/plan-sets/{set}/apply");
        everywhere(&roots, n, "apply", &set, path).await;
        assert_eq!(roots.executions("root-apply").len(), planned);
    }
    merged(&roots, n).await;
}

/// `sandcastle <verb> <id>` by comment on PR `n`, as `POST path` and with
/// the CLI at once, and what follows: the status and the exit code.
async fn everywhere(
    roots: &Arc<Roots>,
    n: u64,
    verb: &str,
    id: &str,
    path: String,
) -> (u16, String) {
    let (by, line) = (roots.clone(), format!("sandcastle {verb} {id}"));
    let comment = tokio::spawn(async move { by.comment(n, &line).await });
    let by = roots.clone();
    let rest = tokio::spawn(async move { by.asked("POST", &path, APPROVER).await.0 });
    let (by, verb, id) = (roots.clone(), verb.to_owned(), id.to_owned());
    let cli = tokio::spawn(async move { by.cli(&[&verb, &id]).await[0].clone() });
    comment.await.unwrap();
    let answers = (rest.await.unwrap(), cli.await.unwrap());
    roots.settled().await;
    answers
}
