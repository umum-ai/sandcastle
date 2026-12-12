//! Staging timeouts follow the launch through every sequence and bundle.
use std::time::Duration;

use sandcastle_core::{
    clock::Clock,
    ops::{LEASE_LIVENESS, LEASE_RENEW},
};
use sandcastle_core::{faults::Faults, staging::Status};
use sandcastle_gcp::double::run::End;
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, CONFIG, STATE, Serve, Stand, exchange, rest,
    walk::{create, events, last_execution, pass, ready},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_init_that_reaches_the_reserve_must_not_start_apply() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    *stand.tofu.init_delay.lock().unwrap() = Duration::from_mins(50);
    let result = create(&stand, &serve, "first", json!({})).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "apply");
    assert!(error.message.contains("timeout"), "{error:?}");
    assert!(stand.journal("first")["pending"].is_null());
    pass(&stand).await;
    assert_eq!(stand.tofu.applies.lock().unwrap().len(), 1);
}

async fn admit(serve: &Serve, destroy: bool) {
    let token = exchange(&serve.router, AGENT).await;
    let (method, path, body) = if destroy {
        ("DELETE", "/v1/stagings/first", Value::Null)
    } else {
        (
            "POST",
            "/v1/stagings",
            json!({"name":"first", "overrides":{"hello":"feature"}}),
        )
    };
    let (status, answer) = rest(&serve.router, method, path, &token, body).await;
    assert_eq!(status, 200, "{answer}");
}

fn changes(stand: &Stand, verb: &str) -> usize {
    stand
        .tofu
        .commands
        .lock()
        .unwrap()
        .iter()
        .filter(|cmd| cmd.args.get(1).is_some_and(|v| v == verb))
        .count()
}

const LOCK: &str = "first/sandcastle.lock";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn apply_and_destroy_stop_once_and_keep_the_lease_until_exit() {
    for destroy in [false, true] {
        let stand = Stand::new(CONFIG).await;
        let serve = stand.serve(Faults::default());
        ready(&stand, &serve, "first", json!({})).await;
        if destroy {
            // Leave two bundles. After a stopped destroy the older one
            // must not start even if state still has resources.
            stand.tofu.hold_change().send(false).unwrap();
            admit(&serve, false).await;
            assert_eq!(
                stand.finished().await.result.unwrap().status,
                Status::Failed
            );
            assert_eq!(
                stand.journal("first")["bundles"].as_array().unwrap().len(),
                2
            );
        }
        let verb = if destroy { "destroy" } else { "apply" };
        let before = changes(&stand, verb);
        let exit = stand.tofu.hold_change();
        admit(&serve, destroy).await;
        stand
            .clock
            .until_sleeping_for(Duration::from_mins(50))
            .await;
        let lock = stand.google.object(STATE, LOCK).unwrap();
        let execution = last_execution(&stand);
        stand.clock.advance(Duration::from_secs(2999));
        stand.clock.until_sleeping(2).await;
        let signals = &stand.tofu.interrupted;
        tokio::select! {
            biased;
            () = signals.notified() => panic!("early interrupt"),
            () = std::future::ready(()) => {}
        }
        stand.clock.advance(Duration::from_secs(1));
        signals.notified().await;
        stand.google.run.end(&execution, End::Cancelled);
        for _ in 0..4 {
            stand.clock.until_sleeping(1).await;
            stand.clock.advance(LEASE_RENEW);
        }
        stand.clock.until_sleeping(1).await;
        pass(&stand).await;
        assert_eq!(last_execution(&stand), execution);
        assert_eq!(stand.journal("first")["lease"]["holder"], execution);
        assert_eq!(stand.google.object(STATE, LOCK), Some(lock));
        if !destroy {
            assert_eq!(stand.journal("first")["pending"]["execution"], execution);
        }
        exit.send(false).unwrap();
        let result = stand.finished().await.result.unwrap();
        assert_eq!(result.status, Status::Failed);
        let error = result.error.unwrap();
        assert_eq!(error.step, verb);
        assert!(error.excerpt.contains("State saved"), "{error:?}");
        assert!(stand.google.object(STATE, LOCK).is_none());
        let journal = stand.journal("first");
        assert!(journal["pending"].is_null());
        assert!(journal["lease"].is_null());
        assert_eq!(journal["bundles"].as_array().unwrap().len(), 2);
        let log = events(&serve, "first", result.seq).await;
        assert_eq!(log[log.len() - 2]["event"], "failed");
        assert_eq!(log.last().unwrap()["status"], "failed");
        pass(&stand).await;
        assert_eq!(changes(&stand, verb), before + 1);
        tokio::select! {
            biased;
            () = signals.notified() => panic!("second interrupt"),
            () = std::future::ready(()) => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_seq_in_the_same_task_cannot_reset_the_deadline() {
    let stand = Stand::new(&CONFIG.replace("ttl: 1h", "ttl: 1h, soft_timeout: 30m")).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    let exit = stand.tofu.hold_change();
    admit(&serve, false).await;
    stand
        .clock
        .until_sleeping_for(Duration::from_mins(30))
        .await;
    let execution = last_execution(&stand);
    stand.approve_config(CONFIG);
    admit(&serve, true).await;
    stand.clock.advance(Duration::from_mins(30));
    stand.tofu.interrupted.notified().await;
    exit.send(true).unwrap();
    let result = stand.finished().await.result.unwrap();
    assert_eq!((result.seq, result.status), (3, Status::Failed));
    assert_eq!(last_execution(&stand), execution);
    assert_eq!(changes(&stand, "apply"), 2);
    assert_eq!(changes(&stand, "destroy"), 0);
    assert_eq!(
        events(&serve, "first", 2).await.last().unwrap()["event"],
        "superseded"
    );
    assert!(result.error.unwrap().message.contains("timeout"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_container_uses_its_own_task_timeout_even_after_a_template_change() {
    use crate::gcp_world::{JOB, Runs};

    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    stand.approve_config(&CONFIG.replace("ttl: 1h", "ttl: 1h, hard_timeout: 650s"));
    stand.runs(Runs::Idle);
    admit(&serve, true).await;
    let ran = stand.google.run.executions().pop().unwrap();
    assert_eq!(ran.timeout, Duration::from_secs(650));
    stand.google.run.timeout(JOB, 7200);
    stand.approve_config(CONFIG);
    stand.clock.advance(Duration::from_secs(51));
    let result = stand.container(&ran).await.unwrap();
    assert_eq!(result.status, Status::Failed);
    assert!(result.error.unwrap().message.contains("timeout"));
    assert_eq!(changes(&stand, "destroy"), 0);
    assert!(
        stand
            .google
            .object(STATE, "first/default.tfstate")
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tool_ignoring_the_interrupt_leaves_the_lock_and_pending_bundle_until_death() {
    use crate::gcp_world::Runs;
    // Its lifetime extends past the execution and the lease liveness window.
    let config = CONFIG.replace("ttl: 1h", "ttl: 2h, soft_timeout: 30m, hard_timeout: 75m");
    let stand = Stand::new(&config).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    let _exit = stand.tofu.hold_change();
    stand.runs(Runs::Idle);
    admit(&serve, false).await;
    let ran = stand.google.run.executions().pop().unwrap();
    assert_eq!(ran.timeout, Duration::from_mins(75));
    let execution = ran.name.clone();
    // Model the platform ending this container from its actual jobs.run
    // override. A later approval cannot extend the execution.
    stand.approve_config(CONFIG);
    let running = stand.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            biased;
            result = running.container(&ran) => panic!("exited before hard timeout: {result:?}"),
            () = running.clock.sleep(ran.timeout) => {}
        }
    });
    stand
        .clock
        .until_sleeping_for(Duration::from_mins(30))
        .await;
    stand.clock.until_sleeping(3).await;
    let lock = stand.google.object(STATE, LOCK).unwrap();
    stand.clock.advance(Duration::from_mins(30));
    stand.tofu.interrupted.notified().await;
    let pending = stand.journal("first")["pending"]["bundle"].clone();
    assert!(pending.is_string());
    stand.clock.advance(Duration::from_mins(45));
    task.await.unwrap();
    stand.google.run.end(&execution, End::Failed);
    stand.clock.advance(LEASE_LIVENESS);
    stand.runs(Runs::Converge);
    assert_eq!(stand.google.object(STATE, LOCK), Some(lock.clone()));
    let lines = pass(&stand).await;
    assert!(
        crate::gcp_world::walk::restarted(&lines, "first", 2, &execution, 2),
        "{lines:?}"
    );
    let result = stand.finished().await.result.unwrap();
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    let log = events(&serve, "first", 2).await;
    assert!(
        log.iter()
            .any(|e| e["event"] == "lock_released" && e["generation"] == lock.0)
    );
    assert!(
        log.iter()
            .any(|e| e["event"] == "apply_bundle" && e["bundle"] == pending && e["replay"] == true)
    );
    assert!(stand.journal("first")["pending"].is_null());
    assert_eq!(changes(&stand, "apply"), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn staging_timeouts_for_destroy_are_fixed_when_launched_without_a_token() {
    use crate::gcp_world::Runs;
    let config = CONFIG.replace("ttl: 1h", "ttl: 2h, soft_timeout: 30m, hard_timeout: 1h");
    let stand = Stand::new(&config).await;
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "first", json!({})).await;
    stand.runs(Runs::Idle);
    admit(&serve, true).await;
    let ran = stand.google.run.executions().pop().unwrap();
    assert!(ran.env.is_empty(), "{ran:?}");
    assert_eq!(ran.timeout, Duration::from_hours(1));
    stand.approve_config(CONFIG);
    stand.clock.advance(Duration::from_mins(30));
    let result = stand.container(&ran).await.unwrap();
    assert_eq!(result.status, Status::Failed);
    assert!(result.error.unwrap().message.contains("timeout"));
    assert_eq!(changes(&stand, "destroy"), 0);
}
