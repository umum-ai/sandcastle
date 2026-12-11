//! Runs of the long-lived roots that fail on Google Cloud beside their
//! tool: one whose user could not be prepared (`engineering/gcp-recovery.md#root-backend-locks`),
//! one that held its lease and failed (`engineering/roots.md#run-recovery`), a drift run
//! that lost its lease while its tool ran (`engineering/roots.md#drift`).

use sandcastle_core::roots::keys::{DRIFT_PLANS, DRIFT_RUN};

use crate::gcp_world::{
    roots::Roots,
    roots_kinds::{Due, Kind},
    roots_locks::NETWORK_LOCAL,
};

/// The launcher cannot name the user of the tools: the run fails before its
/// first tool, no lease taken, so that no lock it left could have no owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_runs_without_their_user_call_no_tool() {
    for kind in Kind::ALL {
        let due = Due::new(kind).await;
        due.roots.pass().await;
        let ran = due.executions().pop().unwrap();
        let before = due.roots.tofu().ran().len();
        due.roots.tofu().lose_the_password_file();
        let failed = due.roots.run(&ran).await.unwrap_err();
        assert!(
            failed.contains("naming the uid 0 in "),
            "{kind:?}: {failed}"
        );
        assert_eq!(due.roots.tofu().ran().len(), before, "{kind:?}");
    }
}

/// The tick is not needed for a failure either: the run's end launches the
/// pass that publishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_runs_launch_the_pass_that_publishes_the_failure() {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK_LOCAL).await;
    let before = roots.passes().len();
    roots.approve(n).await;
    roots.settled().await;
    assert_eq!(roots.executions("root-run").len(), 1);
    assert_eq!(
        roots.passes().len(),
        before + 2,
        "the approval's, the run's"
    );
    let reply = roots.reply(n).await;
    assert!(reply.contains("**plan failed**"), "{reply}");
    assert!(reply.contains("state migration action"), "{reply}");
}

/// A pass ended the run while its first root's tool ran: no output and no
/// outcome of it is recorded, and no next root begun.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_runs_of_drift_without_their_lease_record_nothing() {
    let roots = Roots::new().await;
    roots.pass().await;
    let [drift] = roots.executions("drift-run").try_into().unwrap();
    let held = roots.tofu().hold("plan");
    let container = roots.start(&drift);
    held.reached.await.unwrap();
    let google = &roots.stand.google;
    let mut run = roots.stored(DRIFT_RUN);
    run["ended"] = true.into();
    let ended = google.put("store", DRIFT_RUN, run.to_string().as_bytes(), None);
    held.release.send(()).unwrap();
    assert_eq!(container.await.unwrap(), Ok(false));
    let plans = roots.tofu().ran().into_iter();
    assert_eq!(plans.filter(|r| r.verb == "plan").count(), 1);
    let names = google.names("store").into_iter();
    let outputs: Vec<String> = names.filter(|k| k.starts_with(DRIFT_PLANS)).collect();
    assert_eq!(outputs, [] as [String; 0]);
    let (generation, _) = google.object("store", DRIFT_RUN).unwrap();
    assert_eq!(Some(generation), ended, "the record as the pass left it");
}
