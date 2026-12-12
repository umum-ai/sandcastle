//! Local staging launches with the real runner, a controlled child process
//! and the same independent hard timer as the converge binary.
use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use sandcastle_core::{
    ops::Converge,
    process::{Cmd, Launcher, Output, StopAt},
    staging::Status,
};
use sandcastle_iac::Tofu;
use sandcastle_local::watchdog;
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

use crate::common::{CONFIG, Harness};

#[derive(Default)]
struct Child {
    running: Notify,
    interrupted: Notify,
    exit: Notify,
}

#[async_trait]
impl Launcher for Child {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let stdout = match cmd.args[0].as_str() {
            "version" => r#"{"terraform_version":"1.13.11"}"#,
            "state" => "docker_container.hello",
            _ => panic!("unexpected command: {:?}", cmd.args),
        };
        Ok(Output {
            code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    async fn run_stoppable(&self, cmd: &Cmd, stop: StopAt<'_>) -> anyhow::Result<Output> {
        stop.check()?;
        match cmd.args[1].as_str() {
            "init" => Ok(Output {
                code: Some(0),
                ..Output::default()
            }),
            "apply" | "destroy" => {
                self.running.notify_one();
                stop.wait(self.exit.notified(), || self.interrupted.notify_one())
                    .await;
                Ok(Output {
                    code: Some(1),
                    stderr: "interrupted".into(),
                    ..Output::default()
                })
            }
            _ => panic!("unexpected change: {:?}", cmd.args),
        }
    }

    async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
        unreachable!("the runner starts no execution")
    }
}

fn harness() -> Harness {
    let config = CONFIG.replace("ttl: 2m", "ttl: 3h, soft_timeout: 30m, hard_timeout: 1h");
    Harness::with_config("test", Arc::default(), &config)
}

fn local(h: &Harness, child: &Arc<Child>) -> Converge {
    Converge {
        iac: Arc::new(Tofu {
            clock: h.clock.clone(),
            launcher: child.clone(),
            state_dir: h.iac.state_dir.clone(),
            plugin_cache: h.data.path().join("plugins"),
            settings: "settings.yaml".into(),
            left_locks: None,
        }),
        ..h.converge()
    }
}

#[tokio::test]
async fn local_apply_and_destroy_wait_for_exit_under_lock_after_the_soft_timeout() {
    for destroy in [false, true] {
        let h = harness();
        let seq = if destroy {
            h.ready("demo", json!({})).await;
            h.destroy("demo").await.unwrap();
            2
        } else {
            h.create("demo", json!({})).await.unwrap();
            1
        };
        h.reconfigure(&CONFIG.replace("ttl: 2m", "ttl: 3h"));
        let child = Arc::new(Child::default());
        let c = local(&h, &child);
        let cutoff = c.started + Duration::from_mins(30);
        let task = tokio::spawn(async move { c.run("demo", seq).await.unwrap() });
        child.running.notified().await;
        h.clock.until_sleeping(1).await;
        let lock = h.iac.locks.lock().unwrap()["demo"].clone();
        let before = cutoff.checked_sub(Duration::from_secs(1)).unwrap();
        h.clock.advance(before.checked_sub(h.now()).unwrap());
        h.clock.until_sleeping(1).await;
        h.advance(1);
        child.interrupted.notified().await;
        sandcastle_server::reconcile(&h.ops).await;
        assert_eq!(
            h.iac.locks.lock().unwrap()["demo"].generation,
            lock.generation
        );
        assert_eq!(h.executor.starts().len(), usize::try_from(seq).unwrap());
        child.exit.notify_one();
        let result = task.await.unwrap();
        assert_eq!(result.status, Status::Failed);
        assert_eq!(
            result.error.unwrap().step,
            if destroy { "destroy" } else { "apply" }
        );
        assert!(!h.iac.locks.lock().unwrap().contains_key("demo"));
    }
}

#[tokio::test]
async fn local_hard_timeout_leaves_pending_and_lock_until_the_holder_dies() {
    let h = harness();
    h.create("demo", json!({})).await.unwrap();
    let child = Arc::new(Child::default());
    let c = local(&h, &child);
    let id = c.execution.clone();
    let hard = h.executor.limits.lock().unwrap()[&id].hard_timeout;
    let (expired, ended) = oneshot::channel();
    let cutoff = c.started + Duration::from_mins(30);
    let deadline = c.started + hard;
    let _watchdog =
        watchdog::arm(h.clock.clone(), deadline, move || expired.send(()).unwrap()).unwrap();
    h.clock.until_sleeping_for(hard).await;
    let task = tokio::spawn(async move { c.run("demo", 1).await });
    child.running.notified().await;
    h.clock.until_sleeping(2).await;
    h.clock.advance(cutoff.checked_sub(h.now()).unwrap());
    child.interrupted.notified().await;
    let lock = h.iac.locks.lock().unwrap()["demo"].clone();
    h.clock.advance(Duration::from_mins(30));
    ended.await.unwrap();
    // Delivery of the termination request alone is no evidence of death.
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.executor.starts().len(), 1);
    assert_eq!(
        h.iac.locks.lock().unwrap()["demo"].generation,
        lock.generation
    );
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    h.executor.kill(&id);
    let journal: Value = serde_json::from_slice(&h.store.dump()["journal/demo"].value).unwrap();
    assert_eq!(journal["pending"]["execution"], id);
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.executor.starts().len(), 2);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    let logs = h.logs("demo", 1).await.unwrap();
    assert!(logs["events"].as_array().unwrap().iter().any(|event|
        event["replay"] == true && event["bundle"] == journal["pending"]["bundle"]));
}
