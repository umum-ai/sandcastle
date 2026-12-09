//! The list of live stagings and the reconciler's pass.

use std::pin::pin;

use crate::{
    config::Limits,
    control,
    events::{self, Event, What},
    reclaim,
    staging::{JOURNALS, Live, Op, Status, rfc3339},
    store::StoreError,
    sweep,
};

use super::{OpError, Ops, admission::go_on_trusted, journal::put, read};

/// What a reconciler pass did.
pub struct Pass {
    /// One line per thing its first parts and its sweep did.
    pub done: Vec<String>,
    /// How many lines its reclamation wrote ([`Ops::say`]).
    pub said: usize,
    /// The first failure of the Store that kept a part of it from its work
    /// (on `gcp` Google's credentials fail so too): the pass could not do
    /// its work, and running it again may. An error of one part that is no
    /// Store's (a staging's, GitHub's, the remover's launch, the registry's
    /// link scan) is no failure of the pass.
    pub failed: Option<String>,
}

/// Whether `e` is a failure of the Store to answer, not a conflict.
fn on_store(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|c| matches!(c.downcast_ref::<StoreError>(), Some(StoreError::Io(_))))
}

/// The same of an operation's error: a [`StoreError::Io`] it was made from
/// (`internal`, its text `store: …`).
fn op_on_store(e: &OpError) -> bool {
    e.code == "internal" && e.message.starts_with("store: ")
}

impl Ops {
    /// The live stagings: every one not destroyed.
    ///
    /// # Errors
    ///
    /// With `no_config` while nothing is approved, or when the Store fails.
    pub fn list(&self) -> Result<Vec<Live>, OpError> {
        self.config()?;
        let mut live = Vec::new();
        for key in self.store.list(JOURNALS)? {
            let Some((_, journal)) = read(&*self.store, &key[JOURNALS.len()..])? else {
                continue;
            };
            let r = journal.result;
            if r.status != Status::Destroyed {
                live.push(Live {
                    name: r.name,
                    seq: r.seq,
                    status: r.status,
                    approval: r.approval,
                    attention: r.attention,
                    expires_at: r.expires_at,
                    composition: r.composition,
                    basis: r.basis,
                });
            }
        }
        Ok(live)
    }

    /// The background work `serve` runs (PRD §7.5): a reconciler pass at
    /// its start and then every `limits.expiry_interval` of the current
    /// config on the clock (its default while nothing is approved; a
    /// config's approval ends a wait, and the next one is the approved
    /// config's), each followed by the replies still owed posted
    /// ([`Ops::publish`]). What lets the roots' flow go on ends the wait with
    /// a pass at once: an approval, an apply admitted, an unlock, a step the
    /// last pass made, and the end of a run a pass saw unfinished, asked
    /// for while one is ([`crate::roots::WATCH`]). Its log (stderr) gets the sweep's lines and the
    /// replies posted.
    pub async fn background(&self) {
        loop {
            for line in self.pass("serve").await.1 {
                eprintln!("{line}");
            }
            for line in self.publish().await {
                eprintln!("{line}");
            }
            loop {
                let mut approved = pin!(self.approved.notified());
                approved.as_mut().enable();
                let mut due = pin!(self.merge_due.notified());
                due.as_mut().enable();
                tokio::select! {
                    // a pass due at once waits out nothing
                    biased;
                    () = due => break,
                    () = self.clock.sleep(self.limits().expiry_interval) => break,
                    () = approved => {}
                    () = self.watch_runs() => {}
                }
            }
        }
    }

    /// The current config's limits, their defaults while nothing is
    /// approved (or its record cannot be read).
    fn limits(&self) -> Limits {
        match self.current() {
            Ok(Some(config)) => config.limits.clone(),
            Ok(None) => Limits::default(),
            Err(e) => {
                eprintln!("the current config: {e}");
                Limits::default()
            }
        }
    }

    /// One pass of the reconciler (PRD §7.5), `serve`'s and `sandcastle
    /// reconcile`'s: the control repository's config is read; the failed
    /// deliveries of the App's delivery log are redelivered (with
    /// [`Ops::with_hooks`]); the receipts left `received` are settled; every staging
    /// whose latest seq converges without a live execution gets one (the
    /// next start of that seq, or `failed` after the last), a lease left on
    /// a terminal staging is cleared and the reservations nothing holds are
    /// returned; one automatic `down` is queued per create past its
    /// `expires_at` (its destroy's log opens with `expired`, naming `by` and
    /// this process) or whose basis closed ([`Ops::close_down`]); the merge
    /// commit of each PR whose roots an approver approved is made
    /// ([`crate::roots`]); last, the sweeper removes what has been unreferenced for
    /// more than twice `limits.ttl` ([`sweep`]; with [`Ops::with_remover`] it only
    /// judges, and the remover is launched when a removal is owed). A part that fails is reported on stderr and the pass
    /// goes on. The starts it launches name `by` (`serve`, `sandcastle
    /// reconcile`) as their launcher; it returns one line per thing it did,
    /// none when it found nothing to do. Each part adds its lines to the
    /// pass's as it acts, so that an error later in the pass loses none.
    ///
    /// Then the registry's stored bytes owed by removed incarnations are
    /// reclaimed ([`reclaim`]); those lines are written by [`Ops::say`] as
    /// their events happen, and only counted here: the second value.
    ///
    /// A part that failed on the Store makes the pass failed
    /// ([`Pass::failed`]), its lines kept.
    pub async fn reconcile(&self, by: &str) -> Pass {
        let (mut pass, swept) = self.pass(by).await;
        pass.done.extend(swept);
        pass
    }

    /// A pass, and the sweep's lines apart from those of its first parts.
    async fn pass(&self, by: &str) -> (Pass, Vec<String>) {
        let mut done = Vec::new();
        let mut failed = None;
        let mut fail = |part: &str, e: &dyn std::fmt::Display, store: bool| {
            eprintln!("{part}: {e:#}");
            if store && failed.is_none() {
                failed = Some(format!("{part}: {e:#}"));
            }
        };
        match control::read(
            &*self.store,
            &*self.github,
            &*self.clock,
            &self.settings,
            self.reached(),
        )
        .await
        {
            Ok(line) => done.extend(line),
            Err(e) => fail("the control repository's config", &e, on_store(&e)),
        }
        if let Err(e) = self.redeliver(&mut done).await {
            fail("the App's delivery log", &e, on_store(&e));
        }
        if let Err(e) = self.resume(by, &mut done).await {
            fail("receipts", &e, op_on_store(&e));
        }
        if let Err(e) = self.recover(by, &mut done).await {
            fail("recovery", &e, op_on_store(&e));
        }
        if let Err(e) = self.expire(by, &mut done).await {
            fail("expiry check", &e, op_on_store(&e));
        }
        if let Err(e) = self.close_down(by, &mut done).await {
            fail("closed bases", &e, op_on_store(&e));
        }
        let before = self.roots_made();
        // boxed: its GitHub calls would grow every caller's future past clippy's limit
        if let Err(e) = Box::pin(self.merge_commits(&mut done)).await {
            fail("the roots' merge commits", &e, op_on_store(&e));
        }
        if let Err(e) = Box::pin(self.root_runs(&mut done)).await {
            fail("the root runs", &e, op_on_store(&e));
        }
        if let Err(e) = Box::pin(self.drift_pass(&mut done)).await {
            fail("the drift of the roots", &e, op_on_store(&e));
        }
        if let (Ok(before), Ok(after)) = (before, self.roots_made())
            && before != after
        {
            self.merge_due.notify_one();
        }
        let mut swept = Vec::new();
        let limits = &self.limits();
        let sweeper = sweep::Sweeper {
            store: &*self.store,
            images: &*self.images,
            registry: &*self.registry,
            builder: &*self.builder,
            executor: &*self.executor,
            me: &self.me,
            faults: &self.faults,
            clock: &*self.clock,
            now: self.clock.now(),
            grace: limits.ttl * 2,
            interval: limits.expiry_interval,
            removes: self.remover.is_none(),
        };
        match sweep::sweep(&sweeper, &mut swept).await {
            Ok(true) => {
                if let Some(remover) = &self.remover {
                    match self.launch_remover(&**remover).await {
                        Ok(line) => swept.extend(line),
                        Err(e) => fail("the remover", &e, on_store(&e)),
                    }
                }
            }
            Ok(false) => {}
            Err(e) => fail("sweep", &e, matches!(e, StoreError::Io(_))),
        }
        let said = std::sync::atomic::AtomicUsize::new(0);
        let say = |line: &str| {
            said.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            (self.say)(line);
        };
        let reclaimer = reclaim::Reclaimer {
            store: &*self.store,
            registry: &*self.registry,
            executor: &*self.executor,
            me: &self.me,
            say: &say,
        };
        if let Err(e) = reclaimer.pass().await {
            say(&format!("reclamation of the registry's stored bytes: {e}"));
            if matches!(e, StoreError::Io(_)) && failed.is_none() {
                failed = Some(format!("reclamation of the registry's stored bytes: {e}"));
            }
        }
        let said = said.into_inner();
        (Pass { done, said, failed }, swept)
    }

    async fn recover(&self, by: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        for key in self.store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            if let Some(seq) = go_on_trusted(&*self.store, &*self.clock, name)? {
                done.push(format!("{name} seq {seq}: its content is trusted now"));
            }
            match self.ensure(name, by).await {
                Ok(line) => done.extend(line.map(|l| format!("{name} {l}"))),
                // the Store failing here fails the part, and so the pass
                Err(e) if op_on_store(&e) => return Err(e),
                Err(e) => eprintln!("{name}: {e}"),
            }
        }
        let freed = self.sweep()?;
        if !freed.is_empty() {
            done.push(format!("returned the reservations of {}", freed.join(", ")));
        }
        Ok(())
    }

    async fn expire(&self, by: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        let now = self.clock.now();
        let mut due = Vec::new();
        for key in self.store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            if let Some((generation, journal)) = read(&*self.store, name)?
                && journal.expired_at(now)
            {
                due.push((name.to_owned(), generation, journal));
            }
        }
        for (name, mut generation, mut journal) in due {
            // The write is conditional on the generation read: on a conflict
            // the record is read and judged again, never destroyed by name.
            while journal.expired_at(now) {
                journal.expired = true;
                // its seq's config while nothing is approved (never once one was)
                let config = self
                    .approved()?
                    .map_or_else(|| journal.config.clone(), |(c, _)| c);
                journal.next(Op::Down, config);
                if put(&*self.store, &name, &journal, generation)? {
                    let seq = journal.result.seq;
                    let what = What::Expired {
                        by: format!("{by} {}", self.me),
                    };
                    let at = rfc3339(now);
                    if let Err(e) = events::append(&*self.store, &name, seq, &[Event { at, what }])
                    {
                        eprintln!("{name} seq {seq}: logging its expiry: {e}");
                    }
                    done.push(format!("{name}: expired; queued its destroy as seq {seq}"));
                    let launched = self.ensure(&name, by).await?;
                    done.extend(launched.map(|l| format!("{name} {l}")));
                    break;
                }
                let Some(again) = read(&*self.store, &name)? else {
                    break;
                };
                (generation, journal) = again;
            }
        }
        Ok(())
    }
}
