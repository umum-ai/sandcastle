//! The admission of a create or a destroy into the staging's journal, with the
//! refs it pins.

use std::{collections::BTreeMap, time::Duration};

use crate::{
    basis::Basis,
    config::Config,
    events::{self, Event, What},
    faults::fault,
    receipts::{Answer, Receipt},
    staging::{Journal, Op, Pinned, ResultBlock, StackPin, Status, rfc3339, valid_name},
    watermark::Watermark,
};

use super::{
    OpError, Ops,
    admission::{admitted, pending, supersede, supersede_receipt, unclaimed},
    errors::err,
    journal::{fresh_journal, millis, put, secs},
    read,
    refs::pr_number,
};

impl Ops {
    /// Resolves every ref to a SHA once and records the staging at its next
    /// seq, admitted by receipt `id`: seq 1, the next seq of a destroyed one,
    /// or an update of a live one (latest wins), whose TTL starts again. A
    /// new or destroyed name takes a slot of `limits.stagings`. Returns the
    /// seq and the block written; a receipt the journal already names
    /// (admitted by another process meanwhile) keeps its seq, with no block. A staging that needs attention is
    /// updated only by an approver ([`Ops::clears`]). A new incarnation is
    /// bound to `basis` (a comment's issue); an update keeps the basis the
    /// staging has, and a command by comment from another basis than the
    /// one it is bound to is refused ([`Ops::binds`]). A command `issued`
    /// before the journal's watermark is stale, refused superseded
    /// ([`Ops::newest`]), decided again at the conditional write that
    /// moves the watermark. A refusal writes nothing.
    pub(super) async fn admit_up(
        &self,
        id: &str,
        receipt: &Receipt,
        pull: Option<bool>,
        issued: &Watermark,
    ) -> Result<(u64, Option<ResultBlock>), OpError> {
        let (actor, command) = (receipt.actor.as_str(), &receipt.command);
        let (name, overrides) = (command.name.as_str(), &command.overrides);
        let given = command.basis.as_ref();
        let basis = given.map(Basis::to_string);
        let basis = basis.as_deref();
        if !valid_name(name) {
            return Err(err(
                "invalid_name",
                format!("{name:?} is not [a-z][a-z0-9-]*, 2-29 characters"),
            ));
        }
        // before any ref is resolved, so that a non-approver hears that an
        // approver must act even while GitHub fails; checked again below,
        // at the conditional write
        if let Some((_, prior)) = read(&*self.store, name)?
            && admitted(&prior, id).is_none()
        {
            Self::newest(&prior, issued)?;
            Self::binds(&prior, basis)?;
            self.clears(&prior, actor)?;
        }
        let (approved, config) = self.approved_or_refused()?;
        if let Some(svc) = overrides
            .keys()
            .find(|svc| !config.services.contains_key(*svc))
        {
            return Err(err(
                "unknown_service",
                format!("no service {svc} in the config"),
            ));
        }
        let started = self.clock.now();
        let head = match given {
            Some(given) => self.basis_head(given, pull).await?,
            None => None,
        };
        let (composition, stack) = self
            .pin_all(&config, overrides, given, head.as_deref())
            .await?;

        let created = self.clock.now();
        let expires = created + config.limits.ttl;
        let block = loop {
            let prior = read(&*self.store, name)?;
            if let Some(seq) = prior.as_ref().and_then(|(_, p)| admitted(p, id)) {
                return Ok((seq, None));
            }
            if let Some((_, prior)) = &prior {
                Self::newest(prior, issued)?;
                Self::binds(prior, basis)?;
                self.clears(prior, actor)?;
            }
            let generation = prior.as_ref().map_or(0, |(g, _)| *g);
            let ended = prior.as_ref().map(|(_, p)| p.result.clone());
            let mut watermark = prior.as_ref().map(|(_, p)| p.watermark).unwrap_or_default();
            watermark.admit(issued);
            let mut journal = fresh_journal(name, basis, &composition, &stack, expires, &approved);
            self.carry(&mut journal, prior, name, id).await?;
            // the prior seq's own block, not the one built here for this seq
            if let Some(ended) = &ended {
                journal.keep(ended);
            }
            journal.watermark = watermark;
            let (unclaimed, pending) = (unclaimed(&journal), pending(&journal));
            journal.next(Op::Up, approved.clone());
            if basis.is_some() {
                journal.commented.insert(journal.result.seq);
            }
            if journal.created == 0 {
                // a new incarnation: nothing an earlier one made is its own
                journal.created = journal.result.seq;
            }
            journal.receipts.insert(journal.result.seq, id.into());
            let resolve = secs(
                created
                    .checked_sub(started)
                    .expect("overflow when subtracting durations"),
            );
            journal.result.phases.insert("resolve".into(), resolve);
            if put(&*self.store, name, &journal, generation)? {
                if let Some(old) = unclaimed {
                    supersede(&*self.store, &*self.clock, name, old, old + 1)?;
                }
                supersede_receipt(&*self.store, &journal, pending)?;
                break journal.result;
            }
        };
        let seq = block.seq;
        self.log_resolve(name, seq, started, created)?;
        Ok((seq, Some(block)))
    }

    /// What the journal of the next seq of `name`, admitted by receipt `id`,
    /// keeps of the `prior` one: an update all of a live staging's state; a
    /// create (of a new or destroyed name) takes a slot of
    /// `limits.stagings` and keeps the records of the earlier seqs only.
    async fn carry(
        &self,
        journal: &mut Journal,
        prior: Option<(u64, Journal)>,
        name: &str,
        id: &str,
    ) -> Result<(), OpError> {
        match prior {
            Some((_, prior)) if prior.result.status != Status::Destroyed => {
                // An update: what is deployed stays until this seq replaces it.
                journal.result.seq = prior.result.seq;
                journal.result.status = prior.result.status;
                journal.result.urls = prior.result.urls;
                journal.result.basis = prior.result.basis;
                journal.bundles = prior.bundles;
                journal.good = prior.good;
                journal.lease = prior.lease;
                journal.pending = prior.pending;
                journal.locker = prior.locker;
                journal.superseded = prior.superseded;
                journal.receipts = prior.receipts;
                (journal.commented, journal.kept) = (prior.commented, prior.kept);
                journal.answered = prior.answered;
                (journal.created, journal.ready) = (prior.created, prior.ready);
            }
            prior => {
                let seq = prior.as_ref().map_or(0, |(_, p)| p.result.seq) + 1;
                self.reserve(name, seq, id)?;
                fault!(self.faults, "after-reservation");
                if let Some((_, prior)) = prior {
                    journal.result.seq = prior.result.seq;
                    journal.lease = prior.lease;
                    journal.pending = prior.pending;
                    journal.locker = prior.locker;
                    journal.superseded = prior.superseded;
                    journal.receipts = prior.receipts;
                    (journal.commented, journal.kept) = (prior.commented, prior.kept);
                    journal.answered = prior.answered;
                }
            }
        }
        Ok(())
    }

    /// Resolve each service's ref to a SHA at admission, `overrides` first,
    /// else the newest open PR of its repository linked to `basis`
    /// ([`Ops::linked`]), else the branch named as `head` (a pull request
    /// basis's head branch), else its default branch; and the stack at its
    /// default branch, never a linked PR's.
    async fn pin_all(
        &self,
        config: &Config,
        overrides: &BTreeMap<String, String>,
        basis: Option<&Basis>,
        head: Option<&str>,
    ) -> Result<(BTreeMap<String, Pinned>, StackPin), OpError> {
        let mut composition = BTreeMap::new();
        // one read of each service repository's open PRs per admission with a
        // basis, overridden or not: a read that fails refuses the create
        let mut linked = BTreeMap::new();
        if let Some(basis) = basis {
            for service in config.services.values() {
                if !linked.contains_key(&service.repo) {
                    let found = self.linked(&service.repo, basis).await?;
                    linked.insert(service.repo.clone(), found);
                }
            }
        }
        for (svc, service) in &config.services {
            let (requested, sha) = if let Some(reference) = overrides.get(svc) {
                match pr_number(reference) {
                    Some(digits) => (reference.clone(), self.pull(&service.repo, digits).await?),
                    None => (
                        reference.clone(),
                        self.resolve(&service.repo, reference).await?,
                    ),
                }
            } else {
                let pull = linked.get(&service.repo).cloned().flatten();
                self.unpinned(&service.repo, pull, head).await?
            };
            composition.insert(svc.clone(), Pinned { requested, sha });
        }
        let stack = &config.stack;
        let branch = self.default_branch(&stack.repo).await?;
        let stack = StackPin {
            repo: stack.repo.clone(),
            path: stack.path.clone(),
            sha: self.resolve(&stack.repo, &branch).await?,
        };
        Ok((composition, stack))
    }

    /// The ref of a service of `repo` not overridden: the linked PR `pull`,
    /// else the branch named as `head`, else the default branch (a branch,
    /// even one named like `#3`).
    async fn unpinned(
        &self,
        repo: &str,
        pull: Option<(String, String)>,
        head: Option<&str>,
    ) -> Result<(String, String), OpError> {
        if let Some(pinned) = pull {
            return Ok(pinned);
        }
        if let Some(pinned) = self.same_named(repo, head).await? {
            return Ok(pinned);
        }
        let branch = self.default_branch(repo).await?;
        let sha = self.resolve(repo, &branch).await?;
        Ok((branch, sha))
    }

    /// The resolve of `name`'s `seq`, from `started` to `created`, as the
    /// first events of its log.
    fn log_resolve(
        &self,
        name: &str,
        seq: u64,
        started: Duration,
        created: Duration,
    ) -> Result<(), OpError> {
        // The resolve came first: an execution may already have logged this
        // seq's steps or its supersession.
        let step = || "resolve".to_owned();
        events::prepend(
            &*self.store,
            name,
            seq,
            &[
                Event {
                    at: rfc3339(started),
                    what: What::Started {
                        step: step(),
                        job: None,
                    },
                },
                Event {
                    at: rfc3339(created),
                    what: What::Ended {
                        step: step(),
                        job: None,
                        duration_ms: millis(
                            created
                                .checked_sub(started)
                                .expect("overflow when subtracting durations"),
                        ),
                        links: Vec::new(),
                    },
                },
            ],
        )?;
        Ok(())
    }

    /// Admits a `down` at the next seq of a live staging (latest wins: a
    /// converging seq is superseded by it), by receipt `id`; returns its
    /// handle and the block it wrote. A receipt the journal already names
    /// keeps its seq. A destroyed one is answered as it is: nothing is
    /// written but, for a comment, that end under the comment's id
    /// ([`Journal::answered`]), which answers the same comment again. A
    /// staging that needs attention is destroyed only by an approver
    /// ([`Ops::clears`]). A command by comment from another basis than the
    /// one the staging is bound to is refused ([`Ops::binds`]). A command
    /// `issued` before the journal's watermark is stale, refused superseded
    /// ([`Ops::newest`]) in the conditional write that would admit it.
    pub(super) fn admit_down(
        &self,
        id: &str,
        actor: &str,
        name: &str,
        basis: Option<&str>,
        issued: &Watermark,
    ) -> Result<(Answer, Option<ResultBlock>), OpError> {
        loop {
            let journal = valid_name(name).then(|| read(&*self.store, name));
            let Some((generation, mut journal)) = journal.transpose()?.flatten() else {
                return Err(err("not_found", format!("no staging {name}")));
            };
            let handle = |block: &ResultBlock| Answer::Handle {
                name: name.into(),
                seq: block.seq,
                status: block.status,
            };
            if let Some(seq) = admitted(&journal, id) {
                let status = Status::Converging;
                let name = name.into();
                return Ok((Answer::Handle { name, seq, status }, None));
            }
            if let Some(ended) = journal.answered.get(id) {
                return Ok((handle(ended), None));
            }
            Self::newest(&journal, issued)?;
            if journal.result.status == Status::Destroyed {
                if basis.is_none() {
                    return Ok((handle(&journal.result), None));
                }
                journal.answered.insert(id.into(), journal.result.clone());
                if put(&*self.store, name, &journal, generation)? {
                    return Ok((handle(&journal.result), None));
                }
                continue;
            }
            Self::binds(&journal, basis)?;
            self.clears(&journal, actor)?;
            let (unclaimed, pending) = (unclaimed(&journal), pending(&journal));
            let (approved, _) = self.approved_or_refused()?;
            journal.next(Op::Down, approved);
            journal.watermark.admit(issued);
            let seq = journal.result.seq;
            journal.receipts.insert(seq, id.into());
            if basis.is_some() {
                journal.commented.insert(seq);
            }
            if put(&*self.store, name, &journal, generation)? {
                if let Some(old) = unclaimed {
                    supersede(&*self.store, &*self.clock, name, old, old + 1)?;
                }
                supersede_receipt(&*self.store, &journal, pending)?;
                return Ok((handle(&journal.result), Some(journal.result)));
            }
        }
    }
}
