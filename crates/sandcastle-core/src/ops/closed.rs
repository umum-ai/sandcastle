//! A closed issue or PR, including a merged PR, queues the same automatic
//! teardown as expiry. Both triggers share a single `down` per create.

use crate::{
    basis::Basis,
    staging::{JOURNALS, Journal, Op},
};

use super::{OpError, Ops, journal::put, read};

impl Ops {
    /// One automatic `down` queued per create of each live staging bound
    /// to an issue or pull request that GitHub shows closed (a merged PR is
    /// closed), as expiry queues one: a create still converging is
    /// superseded by it, one in `needs_attention` waits for an approver, one
    /// whose create already had its automatic `down` (ended `failed`
    /// included) gets none again. A read of the basis that fails or goes
    /// unanswered on the clock skips that staging until the next pass. No
    /// comment is written for this `down`.
    pub(super) async fn close_down(&self, by: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        for key in self.store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            let Some((generation, journal)) = read(&*self.store, name)? else {
                continue;
            };
            let Some(basis) = due(&journal) else {
                continue;
            };
            let what = format!("issue {basis}");
            let read = self.github.issue(&basis.repo, basis.number);
            match self.bounded(&what, read).await {
                Ok(Some(issue)) if !issue.open => {}
                Ok(_) => continue,
                Err(e) => {
                    eprintln!("{name}: the state of its basis: {e:#}");
                    continue;
                }
            }
            match self.closed_down(name, generation, journal, by).await {
                Ok(lines) => done.extend(lines),
                Err(e) => eprintln!("{name}: {e}"),
            }
        }
        Ok(())
    }

    /// The `down` of `name` whose basis was read closed, as `inspected` (at
    /// `generation`) was: written only while the record still has the same
    /// binding, incarnation and seq; a newer command, or another pass's
    /// `down`, takes the read's effect away (the next pass reads again).
    async fn closed_down(
        &self,
        name: &str,
        mut generation: u64,
        inspected: Journal,
        by: &str,
    ) -> Result<Vec<String>, OpError> {
        let same = |j: &Journal| {
            (&j.result.basis, j.created, j.result.seq)
                == (
                    &inspected.result.basis,
                    inspected.created,
                    inspected.result.seq,
                )
                && j.close_due()
        };
        let mut journal = inspected.clone();
        loop {
            journal.expired = true;
            // its seq's config while nothing is approved (never once one was)
            let config = self
                .approved()?
                .map_or_else(|| journal.config.clone(), |(c, _)| c);
            journal.next(Op::Down, config);
            if put(&*self.store, name, &journal, generation)? {
                let (basis, seq) = (
                    inspected.result.basis.unwrap_or_default(),
                    journal.result.seq,
                );
                let mut lines = vec![format!(
                    "{name}: its basis {basis} is closed; queued its destroy as seq {seq}"
                )];
                let launched = self.ensure(name, by).await?;
                lines.extend(launched.map(|l| format!("{name} {l}")));
                return Ok(lines);
            }
            match read(&*self.store, name)? {
                Some((g, again)) if same(&again) => (generation, journal) = (g, again),
                _ => return Ok(Vec::new()),
            }
        }
    }
}

/// The basis of a staging whose create may get an automatic `down` now.
fn due(journal: &Journal) -> Option<Basis> {
    let basis = journal.result.basis.as_deref()?;
    journal
        .close_due()
        .then(|| Basis::parse(basis).ok())
        .flatten()
}
