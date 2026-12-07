//! The list of live stagings and the reconciler's pass.

use std::pin::pin;

use crate::{
    config::Limits,
    control,
    events::{self, Event, What},
    reclaim,
    staging::{JOURNALS, Live, Op, Status, rfc3339},
    sweep,
};

use super::{OpError, Ops, admission::go_on_trusted, journal::put, read};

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
    /// ([`Ops::publish`]). Its log (stderr) gets the sweep's lines and the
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
                tokio::select! {
                    () = self.clock.sleep(self.limits().expiry_interval) => break,
                    () = approved => {}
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
    /// this process) or whose basis closed ([`Ops::close_down`]); last, the sweeper removes what has been unreferenced for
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
    pub async fn reconcile(&self, by: &str) -> (Vec<String>, usize) {
        let (mut done, swept, said) = self.pass(by).await;
        done.extend(swept);
        (done, said)
    }

    /// A pass: the lines of its first parts, the sweep's, and the number of
    /// lines its reclamation wrote.
    async fn pass(&self, by: &str) -> (Vec<String>, Vec<String>, usize) {
        let mut done = Vec::new();
        match control::read(&*self.store, &*self.github, &*self.clock, &self.settings).await {
            Ok(line) => done.extend(line),
            Err(e) => eprintln!("the control repository's config: {e:#}"),
        }
        if let Err(e) = self.redeliver(&mut done).await {
            eprintln!("the App's delivery log: {e:#}");
        }
        if let Err(e) = self.resume(by, &mut done).await {
            eprintln!("receipts: {e}");
        }
        if let Err(e) = self.recover(by, &mut done).await {
            eprintln!("recovery: {e}");
        }
        if let Err(e) = self.expire(by, &mut done).await {
            eprintln!("expiry check: {e}");
        }
        if let Err(e) = self.close_down(by, &mut done).await {
            eprintln!("closed bases: {e}");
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
                        Err(e) => eprintln!("the remover: {e:#}"),
                    }
                }
            }
            Ok(false) => {}
            Err(e) => eprintln!("sweep: {e}"),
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
        }
        (done, swept, said.into_inner())
    }

    async fn recover(&self, by: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        for key in self.store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            if let Some(seq) = go_on_trusted(&*self.store, &*self.clock, name)? {
                done.push(format!("{name} seq {seq}: its content is trusted now"));
            }
            match self.ensure(name, by).await {
                Ok(line) => done.extend(line.map(|l| format!("{name} {l}"))),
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
