//! Faults of Cloud Storage inside a staging's run on `gcp`, on the objects
//! beside the Store's records: the record of a state's lock, a build's
//! staged context, the state. One that the run needs ends its execution as
//! a crash, and the next start ends the seq; one that only tidies up stops
//! nothing. An upload that takes long holds up no renewal of the lease.

use std::time::Duration;

use sandcastle_core::{clock::Clock, faults::Faults, ops::POLL, staging::Status};
use sandcastle_gcp::{
    double::{
        faults::{Asked, Fault},
        run::End,
    },
    storage::SILENCE,
};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, CONFIG, Serve, Stand, exchange, rest,
    walk::{last_execution, pass, ready, restarted},
};

const DOWN: Fault = Fault::Status(503);

/// A create (`POST /v1/stagings`) or another command, admitted.
async fn admitted(serve: &Serve, method: &str, path: &str, body: Value) {
    let agent = exchange(&serve.router, AGENT).await;
    let (status, body) = rest(&serve.router, method, path, &agent, body).await;
    assert_eq!(status, 200, "{body}");
}

async fn create(serve: &Serve, name: &str) {
    admitted(serve, "POST", "/v1/stagings", json!({ "name": name })).await;
}

/// The execution of `name`'s `seq` ends on a fault of the Store; a pass
/// launches the second start, which ends it `end`.
async fn crashes_once(stand: &Stand, name: &str, seq: u64, end: Status) {
    let ended = stand.finished().await;
    let error = ended.result.unwrap_err();
    assert!(error.contains("the Store failed"), "{name}: {error}");
    let lines = pass(stand).await;
    let again = restarted(&lines, name, seq, &ended.execution, 2);
    assert!(again, "{name}: {lines:#?}");
    // a claim left with no build is asked of Cloud Build twice, POLL apart
    let mut finished = std::pin::pin!(stand.finished());
    let ended = loop {
        tokio::select! {
            biased;
            ended = &mut finished => break ended,
            () = stand.clock.until_sleeping_for(POLL) => stand.clock.advance(POLL),
        }
    };
    let result = ended.result.unwrap();
    assert_eq!(result.status, end, "{name}: {result:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_on_a_lock_a_context_or_a_state_costs_a_start_one_of_tidying_up_nothing() {
    let stand = Stand::new(&CONFIG.replace("stagings: 2", "stagings: 20")).await;
    let serve = stand.serve(Faults::default());
    let faults = &stand.google.faults;
    // its approval trusts the stack of those after it
    ready(&stand, &serve, "first", json!({})).await;
    for (n, (asked, fault, crashes)) in [
        (Asked::Lock, DOWN, true),
        (Asked::TakeLock, DOWN, true),
        (Asked::TookLock, Fault::Closed, true),
        (Asked::Unlock, DOWN, false),
        (Asked::Stage, DOWN, true),
        (Asked::Staged, Fault::Closed, true),
        (Asked::Unstage, DOWN, false),
    ]
    .into_iter()
    .enumerate()
    {
        let (name, builds) = (format!("s{n}"), stand.google.build.builds().len());
        faults.meet(asked, fault, 1);
        create(&serve, &name).await;
        if crashes {
            crashes_once(&stand, &name, 1, Status::Ready).await;
        } else {
            let result = stand.finished().await.result.unwrap();
            assert_eq!(result.status, Status::Ready, "{asked:?}: {result:?}");
        }
        assert_eq!(stand.google.build.builds().len(), builds + 1, "{asked:?}");
    }

    // a build taken over, found ended
    stand.google.build.hold_builds();
    create(&serve, "taken").await;
    stand.clock.until_sleeping(2).await;
    let builds = stand.google.build.builds();
    stand.cancel(&last_execution(&stand)).await;
    let removals = || {
        faults
            .asked()
            .iter()
            .filter(|a| **a == Asked::Unstage)
            .count()
    };
    let removed = removals();
    faults.meet(Asked::Unstage, DOWN, 1);
    pass(&stand).await;
    stand.clock.until_sleeping(2).await;
    let id = builds.last().unwrap()["id"].as_str().unwrap();
    stand.google.build.finish(id, "SUCCESS");
    stand.clock.advance(POLL);
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(removals(), removed + 1);
    assert_eq!(stand.google.build.builds().len(), builds.len());

    faults.meet(Asked::State, DOWN, 1);
    admitted(&serve, "DELETE", "/v1/stagings/first", Value::Null).await;
    crashes_once(&stand, "first", 2, Status::Destroyed).await;
}

/// Cloud Run reports the execution cancelled while its container goes on
/// uploading its build's context, for 100 s in all, the answer coming piece
/// by piece: its lease is renewed meanwhile, so a pass starts nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_execution_uploading_a_context_for_long_keeps_its_lease_and_ends_ready() {
    const NAME: &str = "slow";
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    let upload = stand.google.faults.slowly(Asked::Staged);
    create(&serve, NAME).await;
    stand.google.faults.until(Asked::Staged, 2).await;
    let execution = last_execution(&stand);
    stand.google.run.end(&execution, End::Cancelled);
    let begun = stand.clock.now().as_secs();
    for _ in 0..2 {
        stand.clock.until_limited_anew(SILENCE).await;
        stand.clock.advance(Duration::from_secs(45));
        upload.send(()).unwrap();
    }
    stand.clock.until_limited_anew(SILENCE).await;
    stand.clock.advance(Duration::from_secs(10));
    while stand.journal(NAME)["lease"]["renewed"].as_u64().unwrap() <= begun {
        tokio::task::yield_now().await;
    }
    let lines = pass(&stand).await;
    assert!(!lines.iter().any(|l| l.contains("is dead")), "{lines:#?}");
    assert_eq!(last_execution(&stand), execution);

    drop(upload);
    let ended = stand.finished().await;
    assert_eq!(ended.execution, execution);
    let result = ended.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(stand.google.build.builds().len(), 2, "one for each staging");
}
