//! A pass with a remover only judges: a removal owed launches the remover,
//! once while it lives, and the pass removes nothing itself.

use std::sync::atomic::{AtomicU32, Ordering};

use async_trait::async_trait;
use sandcastle_core::providers::Remover;

use super::*;
use common::FakeExecutor;

/// Launches as the gcp adapter does: the key marked, an execution recorded
/// by it, alive until the test kills it.
struct FakeRemover {
    executor: Arc<FakeExecutor>,
    launched: AtomicU32,
}

#[async_trait]
impl Remover for FakeRemover {
    async fn launch(&self, key: &str) -> anyhow::Result<String> {
        let n = self.launched.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("remover-{n}");
        let e = &self.executor;
        e.begun.lock().unwrap().insert(key.into());
        e.alive.lock().unwrap().insert(id.clone());
        e.keys.lock().unwrap().insert(key.into(), id.clone());
        Ok(id)
    }
}

fn launched(lines: &[String]) -> Vec<&String> {
    lines
        .iter()
        .filter(|l| l.starts_with("removal is owed"))
        .collect()
}

#[tokio::test]
async fn an_owed_removal_launches_the_remover_once_while_it_lives_and_the_pass_removes_nothing() {
    let h = Harness::new();
    let remover = Arc::new(FakeRemover {
        executor: h.executor.clone(),
        launched: AtomicU32::default(),
    });
    let ops = h.new_ops().with_remover(remover.clone());
    let judging = || sandcastle_server::reconcile(&ops);
    h.ready("demo", json!({})).await;
    // all referenced: nothing owed
    let lines = judging().await;
    assert!(launched(&lines).is_empty(), "{lines:?}");

    h.destroyed("demo").await;
    let before = artifacts(&h);
    let lines = judging().await;
    assert_eq!(
        launched(&lines),
        ["removal is owed: launched the remover as execution remover-1"]
    );
    nothing(&lines);
    // while it lives, no second one, whoever passes
    for _ in 0..2 {
        let lines = judging().await;
        assert!(launched(&lines).is_empty(), "{lines:?}");
    }
    let other = h.new_ops().with_remover(remover.clone());
    let lines = sandcastle_server::reconcile(&other).await;
    assert!(launched(&lines).is_empty(), "{lines:?}");
    assert_eq!(artifacts(&h), before);

    // it ended with the removal still owed: one more
    h.executor.kill("remover-1");
    let lines = judging().await;
    assert_eq!(
        launched(&lines),
        ["removal is owed: launched the remover as execution remover-2"]
    );
    assert_eq!(artifacts(&h), before);

    // a pass that removes (the remover's own) takes it all
    let lines = swept(&pass(&h).await);
    assert!(lines.iter().any(|l| l.starts_with("removed ")), "{lines:?}");
    assert_eq!(artifacts(&h), (vec![], vec![], vec![]));
    h.executor.kill("remover-2");
    let lines = judging().await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("nothing to do"), "{lines:?}");
}
