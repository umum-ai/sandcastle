//! The fault-injection points.
//!
//! They are named boundaries where a test stops an execution or an admission,
//! as a crash would, and starts the next one itself. They exist only with the
//! `fault-injection` feature, which only the tests enable: without it
//! [`Faults`] is empty and the `fault!` and `during!` macros expand to nothing
//! at all.
//!
//! Points: `after-reservation` (admission: the slot reserved, the journal not
//! written), `after-claim` (a launcher: the lease claimed, nothing launched),
//! `after-launch` (a launcher: the execution launched, its id not recorded),
//! `after-lease`, `after-build-claim` (a build key claimed, its attempt not
//! submitted), `mid-build` (the attempt submitted and running), `mid-push` (an asset
//! bundle built, its push to the registry running), `after-pending` (the
//! journal references the pending bundle and the apply attempt of its seq,
//! the apply not started), `after-lock` (the record of the state's lock
//! taken, the apply or the destroy not started), `mid-apply` (the lock held,
//! the pending bundle written, the attempt running), `mid-destroy` (the
//! lock held, the `IaC` destroy running), `mid-migration`,
//! `mid-probe` and `before-terminal-write`; in a sweeper's removal of an
//! asset bundle, `sweep-after-mark`, `sweep-after-entries` (its `builds/`
//! entries deleted), `sweep-after-deleting` (the record set *deleting*),
//! `sweep-after-registry-delete` and `sweep-after-record-delete` (its line
//! not written yet); `after-untag` (an image's last tag, or a claim's,
//! removed, the image not deleted); in the removal of a destroyed incarnation,
//! `remove-after-claim` (a claim's attempt tag or pushed artifact removed,
//! its entry not deleted) and `remove-after-blob` (a recorded blob deleted
//! from its repository, the blob record not deleted). A `mid-` point stops the run once
//! its tool has started and waits (its first poll is pending). The
//! acceptance tests' registry double stops a reclamation's collection at
//! `reclaim-after-stop`, `reclaim-after-collect`, `reclaim-before-start` and
//! `reclaim-after-start` through the same points. In a config's approval,
//! `config-approval-after-read` (the pending config read and judged, the
//! promotion not written). In an `unlock`, `after-unlock` (its journal
//! write made, nothing launched). In a `create` or `destroy` by comment,
//! `after-reply-record` (its reply recorded, its receipt not written). In a
//! `pull_request` delivery, `before-root-pr-record` (the PR's revision and
//! files read, its record not written) and `after-root-pr-record` (its
//! record written, its reply not). In an apply of a plan set,
//! `before-root-hold` (judged, its roots' holds not taken: its commit point
//! not reached), `after-root-hold` (the holds taken, its record not
//! written) and `after-apply-admission` (its admission written, its answer
//! not). In a pass, `after-apply-claim` (the launch key recorded before
//! asking the executor) and `after-base-advance` (a PR's base branch moved to its merge
//! commit, the merge not recorded). In an apply run,
//! `between-root-applies` (a
//! root's outcome written, the next root's apply not begun). A test may hold
//! a run at a point ([`Faults::hold`]) and release it, instead of stopping it.

/// Stops at the point if a test armed it: the code after it never runs.
macro_rules! fault {
    ($faults:expr, $point:literal) => {
        #[cfg(feature = "fault-injection")]
        $faults.at($point).await;
    };
}

/// The future, stopped mid-way at the point if a test armed it.
macro_rules! during {
    ($faults:expr, $point:literal, $run:expr) => {{
        #[cfg(feature = "fault-injection")]
        let run = $faults.during($point, $run);
        #[cfg(not(feature = "fault-injection"))]
        let run = $run;
        run
    }};
}

pub(crate) use {during, fault};

/// The armed points; empty without the feature.
#[derive(Clone, Default)]
pub struct Faults(#[cfg(feature = "fault-injection")] std::sync::Arc<Points>);

#[cfg(feature = "fault-injection")]
pub use armed::Points;

#[cfg(feature = "fault-injection")]
mod armed {
    use std::{
        collections::BTreeMap,
        future::{Future, poll_fn},
        pin::pin,
        sync::Mutex,
        task::Poll,
    };

    use tokio::sync::oneshot;

    use super::Faults;

    /// Each armed point: whom to tell it was reached, and what releases a
    /// run held there (none: it stops for good).
    type Armed = (oneshot::Sender<()>, Option<oneshot::Receiver<()>>);

    #[derive(Default)]
    pub struct Points(Mutex<BTreeMap<String, Armed>>);

    impl Faults {
        /// Points none is armed at yet, for a test to arm.
        #[must_use]
        pub fn new() -> Self {
            Self(std::sync::Arc::default())
        }

        /// Arms `point` once: the next run that reaches it stops there for
        /// good, and the receiver is told.
        ///
        /// # Panics
        ///
        /// When the lock on the armed points is poisoned.
        #[must_use]
        pub fn arm(&self, point: &str) -> oneshot::Receiver<()> {
            let (reached, wait) = oneshot::channel();
            self.0
                .0
                .lock()
                .unwrap()
                .insert(point.into(), (reached, None));
            wait
        }

        /// Arms `point` once to hold the next run that reaches it: the
        /// receiver is told it was reached, and the run goes on once the
        /// sender is used or dropped.
        ///
        /// # Panics
        ///
        /// When the lock on the armed points is poisoned.
        #[must_use]
        pub fn hold(&self, point: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
            let (reached, wait) = oneshot::channel();
            let (release, held) = oneshot::channel();
            let armed = (reached, Some(held));
            self.0.0.lock().unwrap().insert(point.into(), armed);
            (wait, release)
        }

        fn take(&self, point: &str) -> Option<Armed> {
            self.0.0.lock().unwrap().remove(point)
        }

        pub async fn at(&self, point: &str) {
            if let Some((reached, held)) = self.take(point) {
                let _ = reached.send(());
                match held {
                    Some(held) => {
                        let _ = held.await;
                    }
                    None => std::future::pending::<()>().await,
                }
            }
        }

        /// Runs `run`; armed, it stops after the first poll that leaves the
        /// run pending (its tool started and waiting).
        ///
        /// # Panics
        ///
        /// When the lock on the armed points is poisoned.
        pub async fn during<F: Future>(&self, point: &str, run: F) -> F::Output {
            let mut run = pin!(run);
            if self.0.0.lock().unwrap().contains_key(point) {
                let first = poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx))).await;
                if let Poll::Ready(value) = first {
                    return value;
                }
                self.at(point).await;
            }
            run.await
        }
    }
}
