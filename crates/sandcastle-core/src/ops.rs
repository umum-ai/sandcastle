//! The core operations (PRD §6.1) the surfaces call, and the converge run
//! (PRD §7.3) of one staging, in the part this milestone needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    clock::Clock,
    config::Config,
    events::{self, Event, StagingLogs, What},
    logs,
    process::ToolFailed,
    providers::{
        ApplyRequest, BuildRequest, Builder, Executor, GitHub, IacRunner, Jobs, Probe, Prober,
        Remnants, StackInputs, StackOutput,
    },
    receipts::{self, Answer, Command, RECEIPTS, Receipt, State, new_request_id, valid_request_id},
    staging::{
        AppliedFrom, DestroyHandle, Handle, JOURNALS, Journal, Live, MAX_WAIT_SECONDS, Op, Pinned,
        RESULT_VERSION, ResultBlock, StackPin, StagingError, Status, journal_key, rfc3339,
        valid_name,
    },
    store::{Store, StoreError},
};

/// How often `wait` re-reads the record and a failing probe is tried again.
pub const POLL: Duration = Duration::from_secs(1);

/// The longest one probe attempt may take, on the injected clock.
pub const PROBE_ATTEMPT: Duration = Duration::from_secs(10);

/// An error the caller gets back as `<code>: <message>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    /// `invalid_name`, `unknown_service`, `unresolved_ref`, `staging_limit`,
    /// `not_found`, `invalid_request_id`, `request_id_reused`,
    /// `invalid_timeout`, `github` or `internal`.
    pub code: String,
    pub message: String,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

fn err(code: &str, message: impl Into<String>) -> OpError {
    OpError {
        code: code.into(),
        message: message.into(),
    }
}

impl From<StoreError> for OpError {
    fn from(e: StoreError) -> Self {
        err("internal", e.to_string())
    }
}

fn read(store: &dyn Store, name: &str) -> Result<Option<(u64, Journal)>, StoreError> {
    let Some(record) = store.get(&journal_key(name))? else {
        return Ok(None);
    };
    let journal = serde_json::from_slice(&record.value)
        .map_err(|e| StoreError::Io(format!("journal/{name}: {e}")))?;
    Ok(Some((record.generation, journal)))
}

/// Applies `change` to the record with compare-and-swap, again on a conflict.
fn update(
    store: &dyn Store,
    name: &str,
    mut change: impl FnMut(&mut Journal),
) -> Result<Journal, StoreError> {
    loop {
        let (generation, mut journal) =
            read(store, name)?.ok_or_else(|| StoreError::Io(format!("journal/{name} is gone")))?;
        change(&mut journal);
        let value = serde_json::to_vec(&journal).expect("a journal serializes");
        match store.put(&journal_key(name), &value, generation) {
            Ok(_) => return Ok(journal),
            Err(StoreError::Conflict(_)) => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Writes `journal` if the record is still at `generation`; `false` when
/// another write came first.
fn put(
    store: &dyn Store,
    name: &str,
    journal: &Journal,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(journal).expect("a journal serializes");
    match store.put(&journal_key(name), &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

impl Journal {
    /// Turns the record into the next seq with `op`; a seq still converging
    /// is superseded by it.
    fn next(&mut self, op: Op) {
        if self.result.status == Status::Converging {
            self.superseded.insert(self.result.seq);
        }
        self.result.seq += 1;
        self.result.status = Status::Converging;
        self.result.error = None;
        self.result.phases.clear();
        self.op = op;
    }

    /// Past its `expires_at`, terminal, not destroyed, and its create has not
    /// had its automatic `down` yet. A converging staging waits until it is
    /// terminal.
    fn expired_at(&self, now: Duration) -> bool {
        now >= self.expires
            && !self.expired
            && matches!(self.result.status, Status::Ready | Status::Failed)
    }
}

fn secs(d: Duration) -> u64 {
    d.as_secs()
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The names that hold the slots of `limits.stagings`, each with the seq it
/// took its slot for: every create of a new or destroyed name adds itself
/// here with compare-and-swap before its journal is written, so two creates
/// racing for the last slot meet on this one record. A name counts until its
/// journal is destroyed at that seq or later: while its journal is absent or
/// still destroyed at an earlier seq, its create is in flight.
const LIVE: &str = "live";

/// Writes the journal of an admitted seq if the record is still at
/// `generation`. When no execution runs it sets the mark for this seq in the
/// same write: the caller then launches one; else the running execution
/// converges it. `None` when another write came first.
fn admit(
    store: &dyn Store,
    name: &str,
    generation: u64,
    journal: &mut Journal,
) -> Result<Option<bool>, StoreError> {
    let launch = journal.running.is_none();
    if launch {
        journal.running = Some(journal.result.seq);
    }
    Ok(put(store, name, journal, generation)?.then_some(launch))
}

/// How an attempt to end a seq went.
enum Finish {
    /// The seq ended; the mark is cleared.
    Done(Journal),
    /// A newer seq was admitted first: the record and its generation.
    Newer(u64, Journal),
    /// The execution `owner` no longer holds the mark: nothing was written.
    Lost,
}

/// Ends `seq` with `outcome` and clears the mark in the same write, only
/// while `seq` is the latest and the execution launched for `owner` holds
/// the mark. Its events are the caller's to append.
fn finish(
    store: &dyn Store,
    name: &str,
    seq: u64,
    owner: u64,
    outcome: &Result<Status, StagingError>,
) -> Result<Finish, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(Finish::Lost);
        };
        if journal.running != Some(owner) {
            return Ok(Finish::Lost);
        }
        if journal.result.seq != seq {
            return Ok(Finish::Newer(generation, journal));
        }
        journal.running = None;
        match outcome {
            Ok(status) => {
                journal.result.status = *status;
                if *status == Status::Destroyed {
                    journal.result.urls.clear();
                }
            }
            Err(error) => {
                journal.result.status = Status::Failed;
                journal.result.error = Some(error.clone());
            }
        }
        if put(store, name, &journal, generation)? {
            return Ok(Finish::Done(journal));
        }
    }
}

/// The events that end a seq: its failure, if any, and its terminal status.
fn closing(outcome: &Result<Status, StagingError>, at: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let status = match outcome {
        Ok(status) => *status,
        Err(error) => {
            events.push(Event {
                at: at.into(),
                what: What::Failed(error.clone()),
            });
            Status::Failed
        }
    };
    events.push(Event {
        at: at.into(),
        what: What::Finished { status },
    });
    events
}

/// Ends the log of each seq from `from` up to, not including, `to` with its
/// supersession by the seq after it.
fn supersede(
    store: &dyn Store,
    clock: &dyn Clock,
    name: &str,
    from: u64,
    to: u64,
) -> Result<(), StoreError> {
    let at = rfc3339(clock.now());
    for seq in from..to {
        let what = What::Superseded { by: seq + 1 };
        let at = at.clone();
        events::append(store, name, seq, &[Event { at, what }])?;
    }
    Ok(())
}

/// The request ids being admitted now in this `serve`, so that each receipt
/// has one admitter at a time (the request, a retry of its id, the pass at
/// start, the tick) and one verdict. A mark lives as long as its admitter's
/// future, also one dropped mid-way (the client gone): the tick then admits
/// the receipt.
#[derive(Default)]
struct Admitting {
    ids: Mutex<BTreeSet<String>>,
    released: tokio::sync::Notify,
}

struct Mark<'a>(&'a Admitting, String);

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        self.0.ids.lock().unwrap().remove(&self.1);
        self.0.released.notify_waiters();
    }
}

impl Admitting {
    fn try_mark(&self, id: &str) -> Option<Mark<'_>> {
        let mut ids = self.ids.lock().unwrap();
        ids.insert(id.to_owned()).then(|| Mark(self, id.to_owned()))
    }

    /// Waits while another admitter holds the mark of `id`.
    async fn mark(&self, id: &str) -> Mark<'_> {
        loop {
            let mut released = pin!(self.released.notified());
            released.as_mut().enable();
            if let Some(mark) = self.try_mark(id) {
                return mark;
            }
            released.await;
        }
    }
}

/// Who sent a command, and how.
pub struct Sender<'a> {
    /// The account it was authenticated as.
    pub actor: &'a str,
    /// `mcp` (later `api`, `cli`, `comment`).
    pub surface: &'a str,
    /// The client's request id; without one the server makes one.
    pub request_id: Option<&'a str>,
}

/// What `serve` does: admit commands and read the records.
pub struct Ops {
    pub config: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    pub clock: Arc<dyn Clock>,
    admitting: Admitting,
}

impl Ops {
    pub fn new(
        config: Arc<Config>,
        store: Arc<dyn Store>,
        github: Arc<dyn GitHub>,
        executor: Arc<dyn Executor>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            config,
            store,
            github,
            executor,
            clock,
            admitting: Admitting::default(),
        }
    }

    /// Creates or updates the staging `name` (see [`Ops::admit_up`]) under
    /// a receipt: the same request id with the same command answers the
    /// first answer again, whatever happened since.
    pub async fn create(
        &self,
        sender: &Sender<'_>,
        name: &str,
        overrides: &BTreeMap<String, String>,
    ) -> Result<Handle, OpError> {
        let command = Command {
            op: Op::Up,
            name: name.into(),
            overrides: overrides.clone(),
        };
        match self.command(sender, command).await? {
            (request_id, Answer::Handle { name, seq, .. }) => Ok(Handle {
                name,
                seq,
                request_id,
            }),
            (_, Answer::Refusal { code, message }) => Err(OpError { code, message }),
        }
    }

    /// Destroys the staging `name` (see [`Ops::admit_down`]) under a
    /// receipt, as [`Ops::create`] does.
    pub async fn destroy(&self, sender: &Sender<'_>, name: &str) -> Result<DestroyHandle, OpError> {
        let command = Command {
            op: Op::Down,
            name: name.into(),
            overrides: BTreeMap::new(),
        };
        match self.command(sender, command).await? {
            (request_id, Answer::Handle { name, seq, status }) => Ok(DestroyHandle {
                name,
                seq,
                status,
                request_id,
            }),
            (_, Answer::Refusal { code, message }) => Err(OpError { code, message }),
        }
    }

    /// Records the command's receipt before anything else, then settles it;
    /// a retry of its request id waits for an admission in progress. Returns
    /// the request id and the receipt's answer. A malformed request id or one
    /// used for another command is refused, and nothing is written.
    async fn command(
        &self,
        sender: &Sender<'_>,
        command: Command,
    ) -> Result<(String, Answer), OpError> {
        let id = match sender.request_id {
            Some(id) if !valid_request_id(id) => {
                return Err(err(
                    "invalid_request_id",
                    format!("{id:?} is not [A-Za-z0-9][A-Za-z0-9._-]{{0,127}}"),
                ));
            }
            Some(id) => id.to_owned(),
            None => new_request_id()?,
        };
        let receipt = Receipt {
            actor: sender.actor.into(),
            surface: sender.surface.into(),
            command,
            issued_at: rfc3339(self.clock.now()),
            state: State::Received,
            answer: None,
        };
        let store = &*self.store;
        if !receipts::put(store, &id, &receipt, 0)? {
            // shortcut: another actor's retry with the same command gets the
            // answer too (PRD §6.1 leaves it open); refuse it once it is settled.
            let first = receipts::read(store, &id)?.map(|(_, r)| r.command);
            if first.as_ref() != Some(&receipt.command) {
                return Err(err(
                    "request_id_reused",
                    format!("request id {id} was used for another command"),
                ));
            }
        }
        let mark = self.admitting.mark(&id).await;
        Ok((id.clone(), self.settle(&id, mark).await?))
    }

    /// The answer of receipt `id`, under its mark: the stored one, or the
    /// verdict reached now and stored before an execution starts. A receipt
    /// whose seq the journal names was admitted before its own update
    /// landed: it is marked admitted at that seq without a resolve, and
    /// nothing starts. Otherwise its command is admitted as the newest of
    /// its name; a refusal is stored as `rejected`. An internal error stores
    /// nothing: the receipt stays `received` for the next pass.
    async fn settle(&self, id: &str, _mark: Mark<'_>) -> Result<Answer, OpError> {
        let store = &*self.store;
        let (generation, mut receipt) = receipts::read(store, id)?
            .ok_or_else(|| err("internal", format!("no receipt {id}")))?;
        if let Some(answer) = receipt.answer {
            return Ok(answer);
        }
        let name = receipt.command.name.clone();
        let evidence = match valid_name(&name) {
            true => read(store, &name)?
                .and_then(|(_, j)| j.receipts.into_iter().find(|(_, r)| r == id))
                .map(|(seq, _)| seq),
            false => None,
        };
        let (answer, launch) = match evidence {
            Some(seq) => {
                let status = Status::Converging;
                (
                    Answer::Handle {
                        name: name.clone(),
                        seq,
                        status,
                    },
                    None,
                )
            }
            None => match self.admit_command(id, &receipt.command).await {
                Ok(admitted) => admitted,
                Err(e) if e.code == "internal" => return Err(e),
                Err(OpError { code, message }) => (Answer::Refusal { code, message }, None),
            },
        };
        receipt.state = match answer {
            Answer::Handle { .. } => State::Admitted,
            Answer::Refusal { .. } => State::Rejected,
        };
        receipt.answer = Some(answer.clone());
        if !receipts::put(store, id, &receipt, generation)? {
            return Err(err(
                "internal",
                format!("receipt {id} changed while settled"),
            ));
        }
        if let Some(seq) = launch {
            self.launch(&name, seq).await?;
        }
        Ok(answer)
    }

    /// Admits the command of receipt `id`: its answer and the seq to launch
    /// an execution for, if none runs.
    async fn admit_command(
        &self,
        id: &str,
        command: &Command,
    ) -> Result<(Answer, Option<u64>), OpError> {
        let name = command.name.clone();
        match command.op {
            Op::Up => {
                let (seq, launch) = self.admit_up(id, &name, &command.overrides).await?;
                let status = Status::Converging;
                Ok((Answer::Handle { name, seq, status }, launch.then_some(seq)))
            }
            Op::Down => self.admit_down(id, &name),
        }
    }

    /// Settles every receipt still `received` that no admitter holds: the
    /// pass at the start of `serve` and on each tick.
    async fn resume(&self) -> Result<(), OpError> {
        // shortcut: reads every receipt on each pass; index the received
        // ones once an instance keeps many thousands of receipts.
        for key in self.store.list(RECEIPTS)? {
            let id = &key[RECEIPTS.len()..];
            let pending =
                receipts::read(&*self.store, id)?.is_some_and(|(_, r)| r.answer.is_none());
            if let Some(mark) = pending.then(|| self.admitting.try_mark(id)).flatten()
                && let Err(e) = self.settle(id, mark).await
            {
                eprintln!("receipt {id}: {e}");
            }
        }
        Ok(())
    }

    /// Resolves every ref to a SHA once and records the staging at its next
    /// seq, admitted by receipt `id`: seq 1, the next seq of a destroyed one,
    /// or an update of a live one (latest wins), whose TTL starts again. A
    /// new or destroyed name takes a slot of `limits.stagings`. Returns the
    /// seq and whether no execution runs, so the caller launches one. A
    /// refusal writes nothing.
    async fn admit_up(
        &self,
        id: &str,
        name: &str,
        overrides: &BTreeMap<String, String>,
    ) -> Result<(u64, bool), OpError> {
        if !valid_name(name) {
            return Err(err(
                "invalid_name",
                format!("{name:?} is not [a-z][a-z0-9-]*, 2-29 characters"),
            ));
        }
        if let Some(svc) = overrides
            .keys()
            .find(|svc| !self.config.services.contains_key(*svc))
        {
            return Err(err(
                "unknown_service",
                format!("no service {svc} in the config"),
            ));
        }
        let started = self.clock.now();
        let mut composition = BTreeMap::new();
        for (svc, service) in &self.config.services {
            let requested = match overrides.get(svc) {
                Some(reference) => reference.clone(),
                None => self.default_branch(&service.repo).await?,
            };
            let sha = self.resolve(&service.repo, &requested).await?;
            composition.insert(svc.clone(), Pinned { requested, sha });
        }
        let stack = &self.config.stack;
        let branch = self.default_branch(&stack.repo).await?;
        let stack = StackPin {
            repo: stack.repo.clone(),
            path: stack.path.clone(),
            sha: self.resolve(&stack.repo, &branch).await?,
        };

        let created = self.clock.now();
        let expires = created + self.config.limits.ttl;
        let (seq, launch) = loop {
            let prior = read(&*self.store, name)?;
            let generation = prior.as_ref().map_or(0, |(g, _)| *g);
            let mut journal = Journal {
                result: ResultBlock {
                    version: RESULT_VERSION.into(),
                    name: name.into(),
                    seq: 0,
                    status: Status::Destroyed,
                    superseded_by: None,
                    composition: composition.clone(),
                    urls: BTreeMap::new(),
                    phases: BTreeMap::new(),
                    error: None,
                    expires_at: rfc3339(expires),
                },
                op: Op::Up,
                stack: stack.clone(),
                expires,
                expired: false,
                applied: Vec::new(),
                running: None,
                superseded: BTreeSet::new(),
                receipts: BTreeMap::new(),
            };
            match prior {
                Some((_, prior)) if prior.result.status != Status::Destroyed => {
                    // An update: what is deployed stays until this seq replaces it.
                    journal.result.seq = prior.result.seq;
                    journal.result.status = prior.result.status;
                    journal.result.urls = prior.result.urls;
                    journal.applied = prior.applied;
                    journal.running = prior.running;
                    journal.superseded = prior.superseded;
                    journal.receipts = prior.receipts;
                }
                prior => {
                    let seq = prior.as_ref().map_or(0, |(_, p)| p.result.seq) + 1;
                    self.reserve(name, seq)?;
                    if let Some((_, prior)) = prior {
                        journal.result.seq = prior.result.seq;
                        journal.superseded = prior.superseded;
                        journal.receipts = prior.receipts;
                    }
                }
            }
            journal.next(Op::Up);
            journal.receipts.insert(journal.result.seq, id.into());
            let resolve = secs(created - started);
            journal.result.phases.insert("resolve".into(), resolve);
            if let Some(launch) = admit(&*self.store, name, generation, &mut journal)? {
                break (journal.result.seq, launch);
            }
        };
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
                        duration_ms: millis(created - started),
                        links: Vec::new(),
                    },
                },
            ],
        )?;
        Ok((seq, launch))
    }

    /// Takes a slot of `limits.stagings` for a new or destroyed name, or
    /// refuses it while every slot is held by a live staging.
    fn reserve(&self, name: &str, seq: u64) -> Result<(), OpError> {
        let limit = self.config.limits.stagings;
        loop {
            let (generation, slots) = match self.store.get(LIVE)? {
                None => (0, BTreeMap::new()),
                Some(r) => (
                    r.generation,
                    serde_json::from_slice::<BTreeMap<String, u64>>(&r.value)
                        .map_err(|e| err("internal", format!("{LIVE}: {e}")))?,
                ),
            };
            // A stale request retrying never lowers a newer reservation of
            // its name: the slot stays held until the journal is destroyed
            // at the highest seq taken for it.
            let seq = slots.get(name).map_or(seq, |&taken| taken.max(seq));
            let mut live = BTreeMap::new();
            for (other, taken) in slots.into_iter().filter(|(n, _)| n != name) {
                match read(&*self.store, &other)? {
                    Some((_, j))
                        if j.result.status == Status::Destroyed && j.result.seq >= taken => {}
                    _ => {
                        live.insert(other, taken);
                    }
                }
            }
            if live.len() >= limit {
                return Err(err(
                    "staging_limit",
                    format!(
                        "{} stagings are live, the staging limit (limits.stagings) is {limit}: destroy one, or update a live one",
                        live.len()
                    ),
                ));
            }
            live.insert(name.to_owned(), seq);
            let value = serde_json::to_vec(&live).expect("a map of names serializes");
            match self.store.put(LIVE, &value, generation) {
                Ok(_) => return Ok(()),
                Err(StoreError::Conflict(_)) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Launches the execution that holds the mark for `seq`; one start, no
    /// retry. Its attempt is a `start` step in the events log only when it
    /// fails: a started execution logs its own steps. A failed launch ends
    /// its seq at `start` while that seq is the latest; when newer commands
    /// came while it was pending, it hands the mark to the newest and
    /// launches for it, so that none is left without an execution. A launch
    /// whose mark was taken meanwhile changes nothing.
    async fn launch(&self, name: &str, mut seq: u64) -> Result<(), OpError> {
        let store = &*self.store;
        loop {
            let started = self.clock.now();
            let Err(e) = self.executor.start(name, seq).await else {
                return Ok(());
            };
            let ended = self.clock.now();
            let step = || "start".to_owned();
            events::append(
                store,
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
                        at: rfc3339(ended),
                        what: What::Ended {
                            step: step(),
                            job: None,
                            duration_ms: millis(ended - started),
                            links: Vec::new(),
                        },
                    },
                ],
            )?;
            let failed = Err(StagingError {
                step: "start".into(),
                message: format!("{e:#}"),
                excerpt: String::new(),
                links: Vec::new(),
            });
            let at = rfc3339(ended);
            loop {
                match finish(store, name, seq, seq, &failed)? {
                    Finish::Lost => return Ok(()),
                    Finish::Done(_) => {
                        events::append(store, name, seq, &closing(&failed, &at))?;
                        return Ok(());
                    }
                    Finish::Newer(generation, mut journal) => {
                        let newest = journal.result.seq;
                        journal.running = Some(newest);
                        if put(store, name, &journal, generation)? {
                            let events = closing(&failed, &at);
                            events::append(store, name, seq, &events[..1])?;
                            supersede(store, &*self.clock, name, seq, newest)?;
                            seq = newest;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Admits a `down` at the next seq of a live staging (latest wins: a
    /// converging seq is superseded by it), by receipt `id`; returns its
    /// handle and the seq to launch an execution for when none runs. A
    /// destroyed one is answered as it is: nothing is written.
    fn admit_down(&self, id: &str, name: &str) -> Result<(Answer, Option<u64>), OpError> {
        loop {
            let journal = valid_name(name).then(|| read(&*self.store, name));
            let Some((generation, mut journal)) = journal.transpose()?.flatten() else {
                return Err(err("not_found", format!("no staging {name}")));
            };
            let handle = |journal: &Journal| Answer::Handle {
                name: name.into(),
                seq: journal.result.seq,
                status: journal.result.status,
            };
            if journal.result.status == Status::Destroyed {
                return Ok((handle(&journal), None));
            }
            journal.next(Op::Down);
            let seq = journal.result.seq;
            journal.receipts.insert(seq, id.into());
            if let Some(launch) = admit(&*self.store, name, generation, &mut journal)? {
                return Ok((handle(&journal), launch.then_some(seq)));
            }
        }
    }

    /// The live stagings: every one not destroyed.
    pub fn list(&self) -> Result<Vec<Live>, OpError> {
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
                    expires_at: r.expires_at,
                });
            }
        }
        Ok(live)
    }

    /// The background work `serve` runs (PRD §7.5): at its start, the
    /// receipts left `received`; then every `limits.expiry_interval` on the
    /// clock, those receipts again and one automatic `down` per create past
    /// its `expires_at`.
    pub async fn background(&self) {
        if let Err(e) = self.resume().await {
            eprintln!("receipts: {e}");
        }
        loop {
            self.clock.sleep(self.config.limits.expiry_interval).await;
            if let Err(e) = self.resume().await {
                eprintln!("receipts: {e}");
            }
            if let Err(e) = self.expire().await {
                eprintln!("expiry check: {e}");
            }
        }
    }

    async fn expire(&self) -> Result<(), OpError> {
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
                journal.next(Op::Down);
                // A terminal staging has no execution: admission launches one.
                if let Some(launch) = admit(&*self.store, &name, generation, &mut journal)? {
                    if launch {
                        self.launch(&name, journal.result.seq).await?;
                    }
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

    async fn default_branch(&self, repo: &str) -> Result<String, OpError> {
        self.github
            .default_branch(repo)
            .await
            .map_err(|e| err("github", format!("{repo}: {e:#}")))
    }

    async fn resolve(&self, repo: &str, reference: &str) -> Result<String, OpError> {
        match self.github.resolve(repo, reference).await {
            Ok(Some(sha)) => Ok(sha),
            Ok(None) => Err(err(
                "unresolved_ref",
                format!("{reference} is no branch or commit of {repo}"),
            )),
            Err(e) => Err(err("github", format!("{repo}@{reference}: {e:#}"))),
        }
    }

    /// The result block of the staging's latest seq.
    pub fn get(&self, name: &str) -> Result<ResultBlock, OpError> {
        match read(&*self.store, name)? {
            Some((_, journal)) => Ok(journal.result),
            None => Err(err("not_found", format!("no staging {name}"))),
        }
    }

    /// The events log of a seq of the staging, as far as its run has got.
    pub fn logs(&self, name: &str, seq: u64) -> Result<StagingLogs, OpError> {
        let Some((_, journal)) = read(&*self.store, name)? else {
            return Err(err("not_found", format!("no staging {name}")));
        };
        let last = journal.result.seq;
        if seq == 0 || seq > last {
            return Err(err(
                "not_found",
                format!("staging {name} has no seq {seq}; its seqs are 1 to {last}"),
            ));
        }
        let events = events::read(&*self.store, name, seq)?.map_or_else(Vec::new, |l| l.events);
        Ok(StagingLogs {
            name: name.into(),
            seq,
            events,
        })
    }

    /// The full output a link's path names (`/logs/<name>/<seq>/<id>`), or
    /// `None` for a path no record has.
    pub fn output(&self, name: &str, seq: &str, id: &str) -> Result<Option<Vec<u8>>, OpError> {
        let Some(key) = logs::key_of(name, seq, id) else {
            return Ok(None);
        };
        Ok(self.store.get(&key)?.map(|r| r.value))
    }

    /// The result block once the seq is terminal, or the current one when
    /// `timeout_seconds` pass on the clock. A seq superseded by a newer one
    /// is answered at once with status `superseded`, naming the seq after
    /// it, and nothing else.
    pub async fn wait(
        &self,
        name: &str,
        seq: u64,
        timeout_seconds: u64,
    ) -> Result<ResultBlock, OpError> {
        if timeout_seconds > MAX_WAIT_SECONDS {
            return Err(err(
                "invalid_timeout",
                format!("{timeout_seconds}s is above {MAX_WAIT_SECONDS}s"),
            ));
        }
        let deadline = self.clock.now() + Duration::from_secs(timeout_seconds);
        loop {
            let journal = read(&*self.store, name)?;
            let Some((_, journal)) = journal.filter(|(_, j)| (1..=j.result.seq).contains(&seq))
            else {
                return Err(err(
                    "not_found",
                    format!("no staging {name} with seq {seq}"),
                ));
            };
            if journal.superseded.contains(&seq) {
                return Ok(ResultBlock {
                    version: RESULT_VERSION.into(),
                    name: name.into(),
                    seq,
                    status: Status::Superseded,
                    superseded_by: Some(seq + 1),
                    composition: BTreeMap::new(),
                    urls: BTreeMap::new(),
                    phases: BTreeMap::new(),
                    error: None,
                    expires_at: String::new(),
                });
            }
            let result = journal.result;
            if result.seq != seq {
                return Err(err(
                    "not_found",
                    format!(
                        "staging {name} seq {seq} ended before seq {}; get_staging_logs shows how",
                        result.seq
                    ),
                ));
            }
            let now = self.clock.now();
            if result.status.is_terminal() || now >= deadline {
                return Ok(result);
            }
            self.clock.sleep(POLL.min(deadline - now)).await;
        }
    }
}

/// A probe that did not hold by its deadline: its excerpt and every attempt.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct ProbeFailed {
    message: String,
    excerpt: String,
    attempts: String,
}

/// A failure whose tool output is already kept under `link`.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Kept {
    message: String,
    output: String,
    link: String,
}

/// What one `converge` execution does for a staging: build, apply, migrate,
/// probe, record the terminal status. It never resolves a ref: it works from
/// the SHAs recorded at admission.
pub struct Converge {
    pub config: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub builder: Arc<dyn Builder>,
    pub iac: Arc<dyn IacRunner>,
    pub jobs: Arc<dyn Jobs>,
    pub remnants: Arc<dyn Remnants>,
    pub prober: Arc<dyn Prober>,
    pub clock: Arc<dyn Clock>,
    /// Scratch space for the fetched sources: `<work>/<name>/<seq>/`.
    pub work: PathBuf,
}

/// Why a run of a seq stopped before its end.
enum Stop {
    Failed(StagingError),
    /// A newer seq was admitted: the record read between steps.
    Newer(Box<Journal>),
    /// The execution no longer holds the staging's mark.
    Lost,
    Store(StoreError),
}

impl From<StagingError> for Stop {
    fn from(e: StagingError) -> Self {
        Stop::Failed(e)
    }
}

impl Converge {
    /// The execution launched for `launched`: while it holds the staging's
    /// mark it converges the latest seq. Between steps it reads the journal
    /// again (a step in flight is never interrupted); on a newer seq it ends
    /// the older one as superseded and converges the newest from the top.
    /// The terminal status is written only while its seq is the latest, in
    /// the write that clears the mark.
    pub async fn run(&self, name: &str, launched: u64) -> anyhow::Result<ResultBlock> {
        let Some((_, mut journal)) = read(&*self.store, name)? else {
            anyhow::bail!("no staging {name}");
        };
        if journal.running != Some(launched) {
            anyhow::bail!(
                "staging {name}: no execution of seq {launched} runs (the mark is {:?})",
                journal.running
            );
        }
        let lost = || anyhow::anyhow!("staging {name}: another execution holds the mark");
        // The first seq whose log this execution has yet to end.
        let mut from = launched;
        loop {
            let seq = journal.result.seq;
            supersede(&*self.store, &*self.clock, name, from, seq)?;
            from = seq;
            let run = Run {
                c: self,
                launched,
                work: self.work.join(name).join(seq.to_string()),
                journal,
                links: Mutex::default(),
                firsts: Mutex::default(),
            };
            let outcome = match run.journal.op {
                Op::Up => run.up().await.map(|()| Status::Ready),
                Op::Down => match run.step("destroy", None, run.destroy()).await {
                    Ok(()) => Ok(Status::Destroyed),
                    Err(e) => Err(Stop::Failed(e)),
                },
            };
            let outcome = match outcome {
                Ok(status) => Ok(status),
                Err(Stop::Failed(error)) => Err(error),
                Err(Stop::Newer(newer)) => {
                    journal = *newer;
                    continue;
                }
                Err(Stop::Lost) => return Err(lost()),
                Err(Stop::Store(e)) => return Err(e.into()),
            };
            let at = rfc3339(self.clock.now());
            match finish(&*self.store, name, seq, launched, &outcome)? {
                Finish::Done(journal) => {
                    events::append(&*self.store, name, seq, &closing(&outcome, &at))?;
                    return Ok(journal.result);
                }
                Finish::Newer(_, newer) => {
                    // A failure stays in the log before the supersession.
                    let events = closing(&outcome, &at);
                    if outcome.is_err() {
                        events::append(&*self.store, name, seq, &events[..1])?;
                    }
                    journal = newer;
                }
                Finish::Lost => return Err(lost()),
            }
        }
    }
}

/// One run of a seq: the journal it started from and what its steps share.
struct Run<'a> {
    c: &'a Converge,
    /// The seq the execution was launched for: its mark.
    launched: u64,
    journal: Journal,
    work: PathBuf,
    /// The links of the current step's tool runs.
    links: Mutex<Vec<String>>,
    /// When each step first started: a `migrate` step runs once per job.
    firsts: Mutex<BTreeMap<String, Duration>>,
}

impl Run<'_> {
    fn name(&self) -> &str {
        &self.journal.result.name
    }

    fn seq(&self) -> u64 {
        self.journal.result.seq
    }

    /// Reads the journal between steps: a newer seq, or a mark that is no
    /// longer this execution's, stops the run.
    fn check(&self) -> Result<(), Stop> {
        match read(&*self.c.store, self.name()).map_err(Stop::Store)? {
            Some((_, j)) if j.running != Some(self.launched) => Err(Stop::Lost),
            Some((_, j)) if j.result.seq != self.seq() => Err(Stop::Newer(Box::new(j))),
            Some(_) => Ok(()),
            None => Err(Stop::Lost),
        }
    }

    /// Changes the journal only while this run's seq is the latest.
    fn record(&self, change: impl Fn(&mut Journal)) -> Result<(), StoreError> {
        let seq = self.seq();
        update(&*self.c.store, self.name(), |j| {
            if j.result.seq == seq {
                change(j);
            }
        })
        .map(drop)
    }

    fn event(&self, what: What) -> Result<(), StoreError> {
        let at = rfc3339(self.c.clock.now());
        let (name, seq) = (self.name(), self.journal.result.seq);
        events::append(&*self.c.store, name, seq, &[Event { at, what }])
    }

    /// Keeps a tool run's full output; its link goes to the current step.
    fn keep(&self, output: &str) -> Result<String, StoreError> {
        let link = logs::keep(&*self.c.store, self.name(), self.journal.result.seq, output)?;
        self.links.lock().unwrap().push(link.clone());
        Ok(link)
    }

    /// The failure of a step: the failing tool's output kept, its end as the
    /// excerpt; where no tool wrote anything, the diagnostic stands for it.
    fn failure(&self, step: &str, e: &anyhow::Error) -> StagingError {
        let message = format!("{e:#}");
        if let Some(Kept { output, link, .. }) = e.downcast_ref() {
            return StagingError {
                step: step.into(),
                message,
                excerpt: logs::excerpt(output),
                links: vec![link.clone()],
            };
        }
        let (output, excerpt) = match (e.downcast_ref::<ToolFailed>(), e.downcast_ref()) {
            (Some(t), _) if !t.output.trim().is_empty() => {
                (t.output.clone(), logs::excerpt(&t.output))
            }
            (
                _,
                Some(ProbeFailed {
                    excerpt, attempts, ..
                }),
            ) => (attempts.clone(), excerpt.clone()),
            _ => (message.clone(), logs::excerpt(&message)),
        };
        let links = match self.keep(&output) {
            Ok(link) => vec![link],
            Err(e) => {
                eprintln!("keeping the output of {step}: {e}");
                Vec::new()
            }
        };
        StagingError {
            step: step.into(),
            message,
            excerpt,
            links,
        }
    }

    /// Runs one step between its start and end events and records how long
    /// its phase took; its error is the step's failure.
    async fn step<T>(
        &self,
        step: &str,
        job: Option<&str>,
        run: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<T, StagingError> {
        let started = self.c.clock.now();
        let job = job.map(str::to_owned);
        let first = *self
            .firsts
            .lock()
            .unwrap()
            .entry(step.into())
            .or_insert(started);
        let begun = self.event(What::Started {
            step: step.into(),
            job: job.clone(),
        });
        let outcome = match begun {
            Ok(()) => run.await,
            Err(e) => Err(e.into()),
        };
        let now = self.c.clock.now();
        let outcome = outcome.map_err(|e| self.failure(step, &e));
        let links = std::mem::take(&mut *self.links.lock().unwrap());
        let recorded = self
            .record(|j| {
                j.result.phases.insert(step.into(), secs(now - first));
            })
            .and_then(|_| {
                self.event(What::Ended {
                    step: step.into(),
                    job,
                    duration_ms: millis(now - started),
                    links,
                })
            });
        match (outcome, recorded) {
            (Err(failure), _) => Err(failure),
            (Ok(_), Err(e)) => Err(self.failure(step, &e.into())),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    async fn up(&self) -> Result<(), Stop> {
        let images = self.step("build", None, self.build()).await?;
        self.check()?;
        let output = self.step("apply", None, self.apply(images)).await?;
        self.check()?;
        for job in &output.migrate {
            self.step("migrate", Some(job), self.migrate(job)).await?;
            self.check()?;
        }
        self.step("probe", None, self.probe_all(&output.probes))
            .await?;
        Ok(())
    }

    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        if dest.exists() {
            std::fs::remove_dir_all(dest)?;
        }
        std::fs::create_dir_all(dest)?;
        self.c.github.fetch(repo, sha, dest).await
    }

    async fn build(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let journal = &self.journal;
        let mut images = BTreeMap::new();
        for (svc, pinned) in &journal.result.composition {
            let service = self
                .c
                .config
                .services
                .get(svc)
                .ok_or_else(|| anyhow::anyhow!("service {svc} is no longer in the config"))?;
            let context = self.work.join("src").join(svc);
            self.fetch(&service.repo, &pinned.sha, &context).await?;
            let request = BuildRequest {
                name: journal.result.name.clone(),
                seq: journal.result.seq,
                service: svc.clone(),
                context,
                dockerfile: service.build.dockerfile.clone(),
                args: BTreeMap::new(),
            };
            let built = self.c.builder.build(&request).await?;
            self.keep(&built.output)?;
            images.insert(svc.clone(), built.value);
        }
        Ok(images)
    }

    /// Applies the stack and records its URLs, which stay when a later step
    /// fails.
    async fn apply(&self, images: BTreeMap<String, String>) -> anyhow::Result<StackOutput> {
        let journal = &self.journal;
        let stack = &journal.stack;
        let root = self.work.join("stack");
        self.fetch(&stack.repo, &stack.sha, &root).await?;
        let refs = journal
            .result
            .composition
            .iter()
            .map(|(svc, pinned)| (svc.clone(), pinned.sha.clone()))
            .collect();
        let request = ApplyRequest {
            dir: root.join(&stack.path),
            inputs: StackInputs {
                name: journal.result.name.clone(),
                images,
                assets: BTreeMap::new(),
                refs,
            },
            env: self.c.config.env.clone(),
        };
        let applied = AppliedFrom {
            stack: stack.clone(),
            inputs: request.inputs.clone(),
            env: request.env.clone(),
        };
        // Recorded before the apply runs, so that a partly applied staging
        // can be destroyed; whatever seq is the latest by then, since it is
        // what the staging has deployed. The earlier bundles stay until this
        // apply succeeds: if it fails before it touches the state, they still
        // own it.
        update(&*self.c.store, self.name(), |j| {
            if j.applied.last() != Some(&applied) {
                j.applied.push(applied.clone());
            }
        })?;
        let ran = self.c.iac.apply(&request).await?;
        self.keep(&ran.output)?;
        let output = ran.value;
        let seq = self.seq();
        update(&*self.c.store, self.name(), |j| {
            j.applied = vec![applied.clone()];
            if j.result.seq == seq {
                j.result.urls = output.urls.clone();
            }
        })?;
        Ok(output)
    }

    async fn migrate(&self, job: &str) -> anyhow::Result<()> {
        let run = self.c.jobs.run(self.name(), job).await?;
        let link = self.keep(&run.output)?;
        let message = match run.code {
            Some(0) => return Ok(()),
            Some(code) => format!("migration job {job} exited with code {code}"),
            None => format!("migration job {job} was ended by a signal"),
        };
        Err(Kept {
            message,
            output: run.output,
            link,
        }
        .into())
    }

    async fn probe_all(&self, probes: &[Probe]) -> anyhow::Result<()> {
        for probe in probes {
            self.probe(probe).await?;
        }
        Ok(())
    }

    /// Tries the probe until its condition holds or its timeout passes. Each
    /// attempt is bounded on the clock too, so a pending request cannot carry
    /// the probe past its deadline. Every attempt is kept as the probe's
    /// output.
    async fn probe(&self, probe: &Probe) -> anyhow::Result<()> {
        let clock = &self.c.clock;
        let deadline = clock.now() + probe.timeout;
        let mut attempts = String::new();
        loop {
            let at = rfc3339(clock.now());
            let bound = PROBE_ATTEMPT.min(deadline.saturating_sub(clock.now()));
            let attempt = tokio::select! {
                biased;
                () = clock.sleep(bound) => None,
                answer = self.c.prober.get(&probe.url) => Some(answer),
            };
            let (last, body) = match attempt {
                None => (
                    format!("no answer within {}s", bound.as_secs()),
                    String::new(),
                ),
                Some(Ok(r)) if !probe.status.contains(&r.status) => {
                    (format!("status {}", r.status), r.body)
                }
                Some(Ok(r)) => match &probe.contains {
                    Some(needle) if !r.body.contains(needle.as_str()) => (
                        format!("status {}, body without {needle:?}", r.status),
                        r.body,
                    ),
                    // an answer that arrives at or after the deadline is too late
                    _ if clock.now() < deadline => {
                        attempts.push_str(&format!(
                            "{at} GET {}: status {}\n{}\n",
                            probe.url, r.status, r.body
                        ));
                        self.keep(&attempts)?;
                        return Ok(());
                    }
                    _ => (
                        format!("status {}, a matching answer after the deadline", r.status),
                        r.body,
                    ),
                },
                Some(Err(e)) => (format!("{e:#}"), String::new()),
            };
            attempts.push_str(&format!("{at} GET {}: {last}\n", probe.url));
            if !body.is_empty() {
                attempts.push_str(&body);
                attempts.push('\n');
            }
            let now = clock.now();
            if now < deadline {
                clock.sleep(POLL.min(deadline - now)).await;
            }
            // at the deadline the last attempt's failure stands: no new attempt could still count
            if clock.now() >= deadline {
                let message = format!(
                    "{} did not answer {:?}{} within {}s; last: {last}",
                    probe.url,
                    probe.status,
                    probe
                        .contains
                        .as_ref()
                        .map_or(String::new(), |c| format!(" containing {c:?}")),
                    probe.timeout.as_secs()
                );
                let excerpt = logs::probe_excerpt(&format!("GET {}\n{last}", probe.url), &body);
                return Err(ProbeFailed {
                    message,
                    excerpt,
                    attempts,
                }
                .into());
            }
        }
    }

    /// Destroys what the staging was applied from (the stack at its recorded
    /// SHA, with the recorded inputs; the newest bundle first, an older one
    /// while the state still holds resources), then verifies that its state
    /// holds no resource and that no container labelled for it remains. Only
    /// then it removes its working directories, sources and state. The run
    /// history (events and full outputs) stays.
    async fn destroy(&self) -> anyhow::Result<()> {
        let journal = &self.journal;
        let name = self.name();
        let iac = &self.c.iac;
        // The IaC destroy runs only for what its state manages: an apply that
        // failed before writing state (at init, say) left nothing to destroy,
        // and a destroy would fail the same way.
        let (mut output, mut attempt, mut kept) = (None, None, None);
        for applied in journal.applied.iter().rev() {
            if iac.state(name).await?.is_empty() {
                break;
            }
            let root = self.work.join("stack");
            let request = ApplyRequest {
                dir: root.join(&applied.stack.path),
                inputs: applied.inputs.clone(),
                env: applied.env.clone(),
            };
            let run = async {
                self.fetch(&applied.stack.repo, &applied.stack.sha, &root)
                    .await?;
                iac.destroy(&request).await
            };
            // A failed attempt is reported with what remains after it.
            (output, attempt) = match run.await {
                Ok(o) => (Some(o), None),
                Err(e) => (
                    e.downcast_ref::<ToolFailed>().map(|t| t.output.clone()),
                    Some(format!("{e:#}")),
                ),
            };
            // Kept before the checks: a check that errors must not lose the
            // destroy's output, and a failure links the last such record.
            kept = output
                .as_deref()
                .or(attempt.as_deref())
                .map(|o| self.keep(o))
                .transpose()?;
        }
        let mut remains = Vec::new();
        let state = iac.state(name).await?;
        if !state.is_empty() {
            remains.push(format!("in the IaC state: {}", state.join(", ")));
        }
        let containers = self.c.remnants.containers(name).await?;
        if !containers.is_empty() {
            remains.push(format!(
                "containers labelled sandcastle={name}: {}",
                containers.join(", ")
            ));
        }
        // Both checks decide: an attempt that failed yet left nothing
        // behind still destroyed the staging.
        if !remains.is_empty() {
            let failed =
                attempt.map_or(String::new(), |e| format!("; the IaC destroy failed: {e}"));
            let message = format!(
                "{name} is not destroyed; remaining {}{failed}",
                remains.join("; ")
            );
            return Err(match (output, kept) {
                (Some(output), Some(link)) => Kept {
                    message,
                    output,
                    link,
                }
                .into(),
                _ => anyhow::anyhow!(message),
            });
        }
        iac.remove_state(name).await?;
        match std::fs::remove_dir_all(self.c.work.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
