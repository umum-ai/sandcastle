//! Whose a run of the roots is (docs/root-runs.md, docs/root-applies.md):
//! its record names the launch key and the very execution that took it. The
//! key alone, which another container of the same start has too, takes
//! nothing over, also when the Store failed a write of a lease; and a run
//! whose record or admission names another, or an end, does nothing more.

use std::{pin::pin, sync::Arc};

use sandcastle_core::{
    roots::{Run, keys},
    store::Store as _,
};

use crate::common::{
    root_plans::{DriftStart, FakePlans, RootStart},
    roots_world::{PLATFORM, RootsWorld},
};

use applying::{apply_start, planned, rest_apply};
use planning::{APPROVER, NET_DNS, approved};
use replaced::written;
use store_faults::{at_every_call, paused};

use super::*;

const KINDS: [Run; 3] = [Run::Plan, Run::Apply, Run::Drift];

/// Another container of the start due.
const OTHER: &str = "another-container";

enum Start {
    Root(RootStart),
    Drift(DriftStart),
}

/// A run of `kind` due, of more than one root.
struct Due {
    kind: Run,
    start: Start,
    plans: Arc<FakePlans>,
}

async fn due(kind: Run) -> (RootsWorld, Due) {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let start = match kind {
        Run::Plan => Start::Root(approved(&mut w, NET_DNS.name).await.2),
        Run::Apply => {
            let (_, set) = planned(&mut w, NET_DNS.name, &plans).await;
            assert_eq!(rest_apply(&w, APPROVER, &set).await.0, 200);
            w.pass().await;
            Start::Root(apply_start(&w, &set))
        }
        Run::Drift => {
            w.pass().await;
            Start::Drift(drift_plan::drifts(&w).pop().unwrap())
        }
    };
    w.h.executor.alive.lock().unwrap().insert(OTHER.into());
    (w, Due { kind, start, plans })
}

impl Due {
    fn id(&self) -> &str {
        match &self.start {
            Start::Root(start) => &start.id,
            Start::Drift(start) => &start.id,
        }
    }

    /// The record its lease is in.
    fn record(&self) -> String {
        match (&self.start, self.kind) {
            (Start::Root(start), Run::Plan) => format!("{}{}", keys::ROOT_RUNS, start.run),
            (Start::Root(start), _) => format!("{}{}", keys::APPLY_RUNS, start.run),
            (Start::Drift(_), _) => keys::DRIFT_RUN.into(),
        }
    }

    /// Runs it as the execution `id` of its start: whether it did the work.
    async fn by(&self, w: &RootsWorld, id: &str) -> bool {
        match &self.start {
            Start::Root(start) => {
                let id = id.to_owned();
                let start = RootStart {
                    id,
                    ..start.clone()
                };
                let run = w.f.root_run(&w.h, &start, PLATFORM, &self.plans);
                if self.kind == Run::Plan {
                    Box::pin(run.run(&start.run)).await.unwrap().is_some()
                } else {
                    Box::pin(run.apply(&start.run)).await.unwrap()
                }
            }
            Start::Drift(start) => {
                let id = id.to_owned();
                let start = DriftStart {
                    id,
                    ..start.clone()
                };
                let run = w.f.drift_run(&w.h, &start, &self.plans);
                Box::pin(run.run(&start.run)).await.unwrap()
            }
        }
    }

    /// How many roots the tool was given so far.
    fn tools(&self) -> usize {
        match self.kind {
            Run::Plan => self.plans.planned().len(),
            Run::Apply => self.plans.applies().len(),
            Run::Drift => self.plans.drifts.lock().unwrap().len(),
        }
    }

    /// How many roots the run uses.
    fn roots(&self) -> usize {
        if self.kind == Run::Drift { 4 } else { 2 }
    }
}

#[tokio::test]
async fn another_container_of_a_start_takes_no_lease_over() {
    for kind in KINDS {
        let (w, d) = due(kind).await;
        let release = d.plans.hold();
        let mut first = pin!(d.by(&w, d.id()));
        tokio::select! {
            biased;
            _ = &mut first => panic!("{kind:?}: its tool is held"),
            () = d.plans.held.notified() => {}
        }
        let before = written(&w);
        assert!(!d.by(&w, OTHER).await, "{kind:?}");
        // the first is dead, and no pass saw it yet
        w.h.executor.kill(d.id());
        assert!(!d.by(&w, OTHER).await, "{kind:?}");
        assert_eq!((written(&w), d.tools()), (before, 1), "{kind:?}");
        release.send(()).unwrap();
        assert!(first.await, "{kind:?}");
        // nor once it ended
        assert!(!d.by(&w, OTHER).await, "{kind:?}");
        assert_eq!(d.tools(), d.roots(), "{kind:?}");
    }
}

/// The Store fails `OTHER` once at each call it makes until its lease is
/// taken, and while it waits the first container comes and, where the lease
/// is free, is at its first tool as the other asks again: one of the two
/// does the work, once.
#[tokio::test]
async fn a_lease_whose_write_failed_is_its_writers_alone() {
    for (kind, lease) in [
        (Run::Apply, "put roots/run/applies/"),
        (Run::Drift, "put roots/run/drift-run"),
    ] {
        let run = async |w: &RootsWorld, d: &Due| {
            let mut first = pin!(d.by(w, d.id()));
            let (mut ended, mut held) = (None, None);
            let comes = async || {
                let release = d.plans.hold();
                tokio::select! {
                    biased;
                    none = &mut first => {
                        ended = Some(none);
                        release.send(()).unwrap();
                    }
                    () = d.plans.held.notified() => held = Some(release),
                }
            };
            let other = paused(w, d.by(w, OTHER), comes).await;
            if let Some(release) = held {
                assert_eq!(d.tools(), 1, "the other began none meanwhile");
                release.send(()).unwrap();
                ended = Some(first.await);
            }
            (ended, other)
        };
        let judged =
            async |_: &mut RootsWorld, d: &Due, (first, other): (Option<bool>, bool), at: &str| {
                // made, its answer lost: the lease is the other's
                let first = first.expect(at);
                assert_ne!(first, other, "{at}");
                assert_eq!(d.tools(), d.roots(), "{at}");
            };
        at_every_call(
            (&[lease], Some(lease)),
            async || due(kind).await,
            run,
            judged,
        )
        .await;
    }
}

/// Writes `value` over `field` of the record `key`.
fn replace(w: &RootsWorld, key: &str, field: &str, value: &str) {
    let record = w.h.store.get(key).unwrap().expect(key);
    let mut text: Value = serde_json::from_slice(&record.value).unwrap();
    assert!(text[field].is_string(), "{field}: {text}");
    text[field] = value.into();
    let bytes = serde_json::to_vec(&text).unwrap();
    w.h.store.put(key, &bytes, record.generation).unwrap();
}

#[tokio::test]
async fn a_run_whose_lease_another_execution_holds_does_nothing_more() {
    for kind in KINDS {
        let (w, d) = due(kind).await;
        let release = d.plans.hold();
        let mut run = pin!(d.by(&w, d.id()));
        tokio::select! {
            biased;
            _ = &mut run => panic!("{kind:?}: its tool is held"),
            () = d.plans.held.notified() => {}
        }
        replace(&w, &d.record(), "execution", OTHER);
        let before = written(&w);
        release.send(()).unwrap();
        assert!(!run.await, "{kind:?}");
        assert_eq!((written(&w), d.tools()), (before, 1), "{kind:?}");
    }
}

/// Between its two roots, the first one's outcome recorded.
#[tokio::test]
async fn an_apply_run_replaced_between_its_roots_begins_no_other() {
    for how in ["another start", "another execution", "a pass"] {
        let (w, d) = due(Run::Apply).await;
        let Start::Root(start) = &d.start else {
            unreachable!()
        };
        let (reached, release) = w.h.faults.hold("between-root-applies");
        let mut run = pin!(d.by(&w, d.id()));
        tokio::select! {
            biased;
            _ = &mut run => panic!("{how}: it is held"),
            reached = reached => reached.unwrap(),
        }
        match how {
            "another start" => {
                let admission = format!("{}{}", keys::ROOT_APPLIES, start.run);
                replace(&w, &admission, "key", "another-start");
            }
            "another execution" => replace(&w, &d.record(), "execution", OTHER),
            _ => {
                w.h.executor.kill(d.id());
                w.pass().await;
            }
        }
        let before = written(&w);
        release.send(()).unwrap();
        assert!(!run.await, "{how}");
        assert_eq!((written(&w), d.tools()), (before, 1), "{how}");
    }
}
