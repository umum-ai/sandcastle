//! The reads of an execution at the registry, asked again while their fault
//! may pass (`engineering/staging.md#retrying-external-reads`).

use crate::{again::Repeats, providers::Passing, sweep};

use super::run::Run;

impl Run<'_> {
    /// The answer of the registry's read `what`: one that settles it is acted
    /// on at once, a [`Passing`] fault is asked again as `repeats` says, and
    /// the read then fails, naming `what` and the last fault.
    ///
    /// No attempt is sent while a reclamation holds the registry, and that
    /// wait uses up nothing. A call one interrupted counts for nothing,
    /// neither as a fault nor in time: it is made again once the registry is
    /// released.
    async fn registry_read<T, F: Future<Output = anyhow::Result<T>>>(
        &self,
        what: &str,
        mut repeats: Repeats,
        attempt: impl Fn() -> F,
    ) -> anyhow::Result<T> {
        let (clock, guard) = (&*self.c.clock, self.guard());
        loop {
            let counter = guard.clear().await?;
            let began = clock.now();
            let e = match repeats.attempt(attempt()).await {
                Ok(answer) => return Ok(answer),
                Err(e) => e,
            };
            if guard.interrupted(counter)? {
                continue;
            }
            if !e.is::<Passing>() {
                return Err(e);
            }
            if !repeats.again(clock, began).await {
                return Err(repeats.over(what, &e));
            }
        }
    }

    /// Whether the registry holds the asset bundle `digest`. One attempt's
    /// silence for [`sweep::REGISTRY_ANSWER`], whatever of it came, is a
    /// fault. A check that fails is never taken as absent.
    pub(super) async fn check_asset(&self, digest: &str) -> anyhow::Result<bool> {
        let (c, inc) = (self.c, self.inc());
        let reference = c.registry.reference(&inc, digest);
        let what = format!("checking {reference}");
        self.registry_read(&what, Repeats::default(), || async {
            let answer = sweep::answered(&*c.clock, c.registry.contains(&inc, digest)).await;
            answer.unwrap_or_else(|| {
                Err(Passing(format!(
                    "the registry gave no answer within {}s",
                    sweep::REGISTRY_ANSWER.as_secs()
                ))
                .into())
            })
        })
        .await
    }

    /// The asset artifact tagged `attempt` in the incarnation's repository.
    pub(super) async fn find_tag(&self, attempt: &str) -> anyhow::Result<Option<String>> {
        let (registry, inc) = (&self.c.registry, self.inc());
        let what = format!("reading the tag {}", registry.destination(&inc, attempt));
        let find = || registry.find(&inc, attempt);
        self.registry_read(&what, Repeats::default(), find).await
    }

    /// The layer of the asset bundle `digest`, downloaded whole.
    pub(super) async fn pull(&self, digest: &str) -> anyhow::Result<Vec<u8>> {
        let (registry, inc) = (&self.c.registry, self.inc());
        let what = format!("pulling {}", registry.reference(&inc, digest));
        let pull = || registry.pull(&inc, digest);
        self.registry_read(&what, Repeats::download(), pull).await
    }
}
