//! The core operations behind every surface (PRD §6.1, §7.4). A command
//! writes its receipt first, pins its refs (admission), CASes the journal and
//! starts an execution; reads come from the Store only.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, SecondsFormat, Utc};
use sandcastle_github::GitHub;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::events;
use crate::fault;
use crate::model::{
    Desired, Failure, Handle, Journal, Observed, Op, Pin, Pinned, Receipt, ReceiptState, Reply,
    ResultBlock, Status,
};
use crate::provider::{Conflict, Executor, Store};
use crate::reconcile::{self, Action};

fn journal_key(name: &str) -> String {
    format!("journal/{name}")
}

fn receipt_key(id: &str) -> String {
    format!("receipts/{id}")
}

fn read<T: DeserializeOwned>(store: &dyn Store, key: &str) -> Result<Option<(T, u64)>> {
    match store.get(key)? {
        Some((bytes, generation)) => Ok(Some((serde_json::from_slice(&bytes)?, generation))),
        None => Ok(None),
    }
}

/// Read-modify-write of one key, retried while it loses a generation race.
/// `change` returns `None` to leave the value as it is.
fn cas<T: Serialize + DeserializeOwned>(
    store: &dyn Store,
    key: &str,
    mut change: impl FnMut(Option<T>) -> Result<Option<T>>,
) -> Result<Option<T>> {
    loop {
        let (current, generation) = match read(store, key)? {
            Some((value, generation)) => (Some(value), generation),
            None => (None, 0),
        };
        let Some(next) = change(current)? else {
            return Ok(None);
        };
        match store.put(key, &serde_json::to_vec_pretty(&next)?, generation) {
            Ok(_) => return Ok(Some(next)),
            Err(e) if e.is::<Conflict>() => continue,
            Err(e) => return Err(e),
        }
    }
}

pub fn load(store: &dyn Store, name: &str) -> Result<Option<Journal>> {
    Ok(read(store, &journal_key(name))?.map(|(journal, _)| journal))
}

/// A time as the records write it: ISO 8601 UTC with milliseconds.
pub fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn parse_time(text: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)
        .with_context(|| format!("not an ISO 8601 time: {text:?}"))?
        .with_timezone(&Utc))
}

/// `at` plus `ttl`, as `expires_at` holds it.
fn expiry_after(at: DateTime<Utc>, ttl: Duration) -> Result<String> {
    chrono::TimeDelta::from_std(ttl)
        .ok()
        .and_then(|ttl| at.checked_add_signed(ttl))
        .map(timestamp)
        .context("limits.ttl is out of range")
}

/// A journal without an expiry that is not destroyed: written before
/// milestone 6 (or a destroy admitted after `destroyed`).
fn lacks_expiry(journal: &Journal) -> bool {
    journal.expires_at.is_none() && journal.observed.result.status != Status::Destroyed
}

/// The expiry a journal without one gets: the `issued_at` of the receipt of
/// its last admitted create plus the TTL, else (no receipt names a create)
/// now plus the TTL.
fn first_expiry(store: &dyn Store, journal: &Journal, ttl: Duration) -> Result<String> {
    let mut entered = journal.receipts.clone();
    if let Some(id) = &journal.desired.receipt {
        entered.insert(journal.desired.seq, id.clone());
    }
    for id in entered.values().rev() {
        if let Some(receipt) = receipt(store, id)?
            && receipt.op == Op::Up
        {
            return expiry_after(parse_time(&receipt.issued_at)?, ttl);
        }
    }
    expiry_after(Utc::now(), ttl)
}

/// The journal of `name`; one written before milestone 6 (no expiry, not
/// destroyed) gets its expiry first, once, by a conditional write: whoever
/// reads it first (`get`, `wait`, `list`, a pass) fixes it for all.
pub fn load_stamped(store: &dyn Store, config: &Config, name: &str) -> Result<Option<Journal>> {
    let Some(journal) = load(store, name)? else {
        return Ok(None);
    };
    if !lacks_expiry(&journal) {
        return Ok(Some(journal));
    }
    let expiry = first_expiry(store, &journal, config.limits.ttl)?;
    let stamped = update(store, name, |current| {
        Ok(current.filter(lacks_expiry).map(|mut journal| {
            journal.expires_at = Some(expiry.clone());
            journal.observed.result.expires_at = Some(expiry.clone());
            journal
        }))
    })?;
    match stamped {
        Some(journal) => Ok(Some(journal)),
        None => load(store, name),
    }
}

/// Read-modify-write of `journal/<name>`; `change` returns `None` to leave it.
pub fn update(
    store: &dyn Store,
    name: &str,
    change: impl FnMut(Option<Journal>) -> Result<Option<Journal>>,
) -> Result<Option<Journal>> {
    cas(store, &journal_key(name), change)
}

pub fn receipt(store: &dyn Store, id: &str) -> Result<Option<Receipt>> {
    Ok(read(store, &receipt_key(id))?.map(|(receipt, _)| receipt))
}

/// Names: lowercase `[a-z][a-z0-9-]*`, 2–29 characters (PRD §6.1).
pub fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid = (2..=29).contains(&name.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        bail!("invalid name {name:?}: lowercase [a-z][a-z0-9-]*, 2-29 characters");
    }
    Ok(())
}

/// Parses `svc=ref` overrides against the configured services.
pub fn parse_overrides(config: &Config, overrides: &[String]) -> Result<BTreeMap<String, String>> {
    let mut parsed = BTreeMap::new();
    for item in overrides {
        let Some((service, git_ref)) = item.split_once('=') else {
            bail!("override {item:?} is not svc=ref");
        };
        if parsed.contains_key(service) {
            bail!("service {service:?} is overridden twice in {overrides:?}");
        }
        if !config.services.contains_key(service) {
            bail!("unknown service {service:?} in override {item:?}");
        }
        let valid_ref = !git_ref.is_empty()
            && !git_ref.starts_with('-')
            && git_ref
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
        if !valid_ref {
            bail!("invalid ref {git_ref:?} in override {item:?}");
        }
        parsed.insert(service.to_string(), git_ref.to_string());
    }
    Ok(parsed)
}

/// A command refused for what it asks (an unknown ref, a staging that does
/// not exist); stored in its receipt and given again to every repeat.
#[derive(Debug)]
pub struct Refusal(pub String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// Request ids: `[a-z0-9_-]{1,64}`; lowercase only, so ids stay distinct on
/// case-insensitive filesystems.
pub fn check_request_id(id: &str) -> Result<()> {
    let valid = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !valid {
        bail!("invalid request id {id:?}: [a-z0-9_-], 1-64 characters");
    }
    Ok(())
}

/// The given request id once checked, or a new one of the same form.
pub fn request_id(given: Option<&str>) -> Result<String> {
    match given {
        Some(id) => check_request_id(id).map(|()| id.to_string()),
        None => Ok(uuid::Uuid::new_v4().simple().to_string()),
    }
}

/// One call of create or destroy, as a surface received it.
pub struct Request {
    pub id: Option<String>,
    /// The account the caller authenticated as.
    pub actor: String,
    pub surface: String,
    pub name: String,
    pub overrides: Vec<String>,
}

/// The handle of an admitted command and the request id it is known by.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Accepted {
    #[serde(flatten)]
    pub handle: Handle,
    pub request_id: String,
}

fn new_receipt(request: &Request, op: Op) -> Receipt {
    let requested = request
        .overrides
        .iter()
        .map(|item| {
            let (service, git_ref) = item.split_once('=').unwrap_or((item, ""));
            (service.to_string(), git_ref.to_string())
        })
        .collect();
    Receipt {
        actor: request.actor.clone(),
        surface: request.surface.clone(),
        basis: None,
        op,
        name: request.name.clone(),
        requested,
        overrides: Some(request.overrides.clone()),
        pinned: None,
        issued_at: timestamp(Utc::now()),
        state: ReceiptState::Received,
        handle: None,
        refusal: None,
        superseded_by: None,
        reply: None,
        expiry: None,
    }
}

/// The actor and surface of the commands sandcastle issues itself.
pub const SANDCASTLE: &str = "sandcastle";
pub const RECONCILER: &str = "reconciler";

/// The request id of the destroy queued for `name`'s expiry `at`: one per
/// expiry, so concurrent passes write one receipt. `+` is outside the
/// request id syntax, so no caller's id is ever one of these.
pub fn expiry_id(name: &str, at: DateTime<Utc>) -> String {
    format!("expire+{name}+{}", at.timestamp_millis())
}

/// The expiry an [`expiry_id`] names, as `expires_at` held it.
fn expiry_of(id: &str) -> Option<String> {
    let (_, ms) = id.strip_prefix("expire+")?.rsplit_once('+')?;
    DateTime::from_timestamp_millis(ms.parse().ok()?).map(timestamp)
}

/// Writes back the expiry its id names into an expiry receipt that lost it:
/// an execution of an older build (milestone 5) still running settles the
/// newer seq with its own schema, which drops the field. No-op otherwise.
pub fn restore_expiry(store: &dyn Store, id: &str) -> Result<()> {
    let Some(expiry) = expiry_of(id) else {
        return Ok(());
    };
    cas(store, &receipt_key(id), |current: Option<Receipt>| {
        Ok(current.filter(|r| r.expiry.is_none()).map(|r| Receipt {
            expiry: Some(expiry.clone()),
            ..r
        }))
    })?;
    Ok(())
}

/// Writes the receipt of the destroy queued for `name`'s `expiry` as
/// request `id`, unless it exists; false when it did.
pub fn queue_expiry(store: &dyn Store, id: &str, name: &str, expiry: &str) -> Result<bool> {
    let request = Request {
        id: Some(id.into()),
        actor: SANDCASTLE.into(),
        surface: RECONCILER.into(),
        name: name.into(),
        overrides: vec![],
    };
    let receipt = Receipt {
        expiry: Some(expiry.into()),
        ..new_receipt(&request, Op::Down)
    };
    receive(store, id, &receipt)
}

/// Writes the receipt if the id is new; false when it was seen before.
fn receive(store: &dyn Store, id: &str, receipt: &Receipt) -> Result<bool> {
    match store.put(&receipt_key(id), &serde_json::to_vec_pretty(receipt)?, 0) {
        Ok(_) => Ok(true),
        Err(e) if e.is::<Conflict>() => Ok(false),
        Err(e) => Err(e),
    }
}

/// Moves a receipt to `to`, conditional on its generation; a no-op where it
/// already went past: admitted and rejected follow only received, done and
/// superseded follow only received or admitted and never replace each other.
fn advance(
    store: &dyn Store,
    id: &str,
    to: ReceiptState,
    fill: impl Fn(&mut Receipt),
) -> Result<()> {
    use ReceiptState::*;
    if id.is_empty() {
        return Ok(()); // a desired from a journal written before receipts
    }
    cas(store, &receipt_key(id), |current: Option<Receipt>| {
        let Some(mut receipt) = current else {
            return Ok(None);
        };
        let open = match to {
            Admitted | Rejected => receipt.state == Received,
            Done | Superseded => matches!(receipt.state, Received | Admitted),
            Received => false,
        };
        if !open {
            return Ok(None);
        }
        receipt.state = to;
        fill(&mut receipt);
        Ok(Some(receipt))
    })?;
    Ok(())
}

fn mark_rejected(store: &dyn Store, id: &str, refusal: &str) -> Result<()> {
    advance(store, id, ReceiptState::Rejected, |r| {
        r.refusal = Some(refusal.into())
    })
}

pub(crate) fn mark_admitted(store: &dyn Store, id: &str, handle: &Handle) -> Result<()> {
    advance(store, id, ReceiptState::Admitted, |r| {
        r.handle = Some(handle.clone())
    })
}

/// The receipt's seq reached its terminal status while it was desired.
pub fn mark_done(store: &dyn Store, id: &str, handle: &Handle) -> Result<()> {
    advance(store, id, ReceiptState::Done, |r| {
        r.handle.get_or_insert_with(|| handle.clone());
    })
}

/// The receipt's seq was replaced by `by` (its direct successor) first.
pub fn mark_superseded(store: &dyn Store, id: &str, handle: &Handle, by: u64) -> Result<()> {
    advance(store, id, ReceiptState::Superseded, |r| {
        r.handle.get_or_insert_with(|| handle.clone());
        r.superseded_by = Some(by);
    })
}

/// Resolves every ref (overrides, default branches, the stack repository's
/// default branch) to a commit SHA.
fn pin(config: &Config, github: &GitHub, overrides: &BTreeMap<String, String>) -> Result<Pinned> {
    let started = Instant::now();
    let mut composition = BTreeMap::new();
    for (service, spec) in &config.services {
        let requested = match overrides.get(service) {
            Some(git_ref) => git_ref.clone(),
            None => github.default_branch(&spec.repo).context(service.clone())?,
        };
        let sha = github
            .resolve(&spec.repo, &requested)
            .context(service.clone())?;
        composition.insert(
            service.clone(),
            Pin {
                requested,
                sha: Some(sha),
            },
        );
    }
    let repo = &config.stack.repo;
    let stack = github
        .default_branch(repo)
        .and_then(|branch| github.resolve(repo, &branch))
        .context("stack")?;
    Ok(Pinned {
        composition,
        stack: Some(stack),
        resolve: Some((started.elapsed().as_secs_f64() * 10.0).round() / 10.0),
    })
}

/// The decision a receipt's arguments get now, by the checks the original
/// call runs: what to pin, or the refusal. A receipt of milestone 2 (no
/// `overrides`) is checked with the overrides rebuilt from `requested`.
fn decide(
    store: &dyn Store,
    github: &GitHub,
    config: &Config,
    receipt: &Receipt,
) -> Result<std::result::Result<Pinned, String>> {
    if let Err(e) = check_name(&receipt.name) {
        return Ok(Err(format!("{e:#}")));
    }
    Ok(match receipt.op {
        Op::Up => {
            let overrides = receipt.overrides.clone().unwrap_or_else(|| {
                receipt
                    .requested
                    .iter()
                    .map(|(service, git_ref)| match git_ref.as_str() {
                        "" => service.clone(),
                        _ => format!("{service}={git_ref}"),
                    })
                    .collect()
            });
            parse_overrides(config, &overrides)
                .and_then(|parsed| pin(config, github, &parsed))
                .map_err(|e| format!("{e:#}"))
        }
        Op::Down => match load(store, &receipt.name)? {
            Some(_) => Ok(Pinned::default()),
            None => Err(format!("no staging named {}", receipt.name)),
        },
    })
}

/// CASes the journal to the next seq for receipt `id`, keeping the lease and
/// noting the desired it replaces as superseded if that had not reached its
/// terminal status; then settles that one's receipt. A receipt that already
/// entered the journal is not entered again. A create sets `expires_at` to
/// now plus the configured TTL; a destroy keeps it. A receipt queued for
/// `expiry` enters only while the journal still holds that expiry, else it
/// is refused naming it. The seq of `id`.
pub(crate) fn enter(
    store: &dyn Store,
    config: &Config,
    id: &str,
    name: &str,
    op: Op,
    pinned: &Pinned,
    expiry: Option<&str>,
) -> Result<u64> {
    let mut found = None;
    let mut replaced = None;
    let journal = update(store, name, |current| {
        // The result this command replaces keeps its terminal events.
        if let Some(j) = &current {
            crate::events::settle(store, j)?;
        }
        found = current.as_ref().and_then(|j| j.seq_of(id));
        if found.is_some() {
            return Ok(None);
        }
        let now = current.as_ref().and_then(|j| j.expires_at.as_deref());
        if let Some(expiry) = expiry
            && now != Some(expiry)
        {
            return Err(Refusal(format!(
                "the expiry {expiry} of {name} changed: expires_at is now {}",
                now.unwrap_or("null")
            ))
            .into());
        }
        let expires_at = match op {
            Op::Up => Some(expiry_after(Utc::now(), config.limits.ttl)?),
            Op::Down => now.map(String::from),
        };
        let seq = current.as_ref().map_or(0, |j| j.desired.seq) + 1;
        let (composition, stack, resolve) = match (op, &current) {
            (Op::Up, _) => (
                pinned.composition.clone(),
                pinned.stack.clone(),
                pinned.resolve,
            ),
            (Op::Down, Some(j)) => (j.desired.composition.clone(), j.desired.stack.clone(), None),
            (Op::Down, None) => return Err(Refusal(format!("no staging named {name}")).into()),
        };
        let mut result = ResultBlock::converging(name, seq, composition.clone());
        result.expires_at = expires_at.clone();
        if let Some(seconds) = resolve {
            result.phases.insert("resolve".into(), Some(seconds));
        }
        // A command never drops the bundles: they are what destroy runs.
        let (lease, mut superseded, mut receipts, bundles) = match &current {
            Some(j) => (
                j.lease.clone(),
                j.superseded.clone(),
                j.receipts.clone(),
                j.bundles.clone(),
            ),
            None => (None, BTreeMap::new(), BTreeMap::new(), None),
        };
        if let Some(j) = current.as_ref().filter(|j| j.needs_work()) {
            superseded.insert(j.desired.seq, seq);
        }
        // A milestone-2 journal names only its desired receipt: keep its seq.
        if let Some(j) = &current
            && let Some(previous) = &j.desired.receipt
        {
            receipts.insert(j.desired.seq, previous.clone());
        }
        receipts.insert(seq, id.to_string());
        let jobs = current.as_ref().map(|j| j.jobs.clone()).unwrap_or_default();
        let destroyed_seq = current
            .as_ref()
            .map(Journal::life_ended)
            .filter(|seq| *seq > 0);
        let settles = current.as_ref().and_then(|j| j.settles);
        replaced = current;
        Ok(Some(Journal {
            desired: Desired {
                seq,
                op,
                composition,
                stack,
                receipt: Some(id.into()),
                digests: None,
            },
            observed: Observed {
                result,
                step: None,
                starts: 0,
            },
            lease,
            superseded,
            receipts,
            applies: None,
            bundles,
            watermark: None,
            expires_at,
            release: None,
            jobs,
            destroyed_seq,
            settles,
        }))
    })?;
    let Some(journal) = journal else {
        return found.context("admission wrote no journal");
    };
    let seq = journal.desired.seq;
    if let Some(previous) = replaced.filter(Journal::needs_work) {
        let handle = Handle {
            name: name.into(),
            seq: previous.desired.seq,
        };
        let receipt = previous.desired.receipt.as_deref().unwrap_or_default();
        mark_superseded(store, receipt, &handle, seq)?;
    }
    Ok(seq)
}

/// What resuming a receipt gave: its handle, and what it started, if anything.
#[derive(Debug)]
pub struct Resumed {
    pub accepted: Accepted,
    pub started: Option<Action>,
}

/// Settles receipt `id`, which entered the journal at `seq`: admitted while
/// `seq` is desired, otherwise superseded or done as the journal says; then
/// starts an execution if the staging needs one.
fn settle(
    store: &dyn Store,
    executor: &dyn Executor,
    id: &str,
    name: &str,
    seq: u64,
) -> Result<Resumed> {
    let journal = load(store, name)?.context("the journal vanished")?;
    let handle = Handle {
        name: name.into(),
        seq,
    };
    if seq == journal.desired.seq {
        mark_admitted(store, id, &handle)?;
    } else if let Some(by) = journal.superseded.get(&seq) {
        mark_superseded(store, id, &handle, *by)?;
    } else {
        mark_done(store, id, &handle)?;
    }
    let started = reconcile::start(store, executor, name)?;
    Ok(Resumed {
        accepted: Accepted {
            handle,
            request_id: id.into(),
        },
        started,
    })
}

/// Carries receipt `id` to its one decision and follows it: the original
/// call, a repeat of its request id and a reconciler pass all run this, and
/// whichever records the decision first (by a conditional write on the
/// receipt while it is `received`) binds the others. A refusal comes back as
/// a [`Refusal`] error. A receipt that entered the journal is settled with
/// its seq, never admitted again.
pub fn resume(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
    id: &str,
) -> Result<Resumed> {
    use ReceiptState::*;
    loop {
        let receipt = self::receipt(store, id)?.context("no receipt")?;
        match receipt.state {
            Received => {}
            Rejected => return Err(Refusal(receipt.refusal.unwrap_or_default()).into()),
            Admitted | Done | Superseded => {
                return Ok(Resumed {
                    accepted: Accepted {
                        handle: receipt
                            .handle
                            .context("a settled receipt without a handle")?,
                        request_id: id.into(),
                    },
                    started: None,
                });
            }
        }
        let name = receipt.name.clone();
        let Some(pinned) = receipt.pinned.clone() else {
            // Undecided: in the journal already only if milestone 2 wrote it.
            if check_name(&name).is_ok()
                && let Some(seq) = load(store, &name)?.and_then(|j| j.seq_of(id))
            {
                return settle(store, executor, id, &name, seq);
            }
            let decision = decide(store, github, config, &receipt)?;
            cas(store, &receipt_key(id), |current: Option<Receipt>| {
                let Some(mut stored) =
                    current.filter(|r| r.state == Received && r.pinned.is_none())
                else {
                    return Ok(None);
                };
                match &decision {
                    Ok(pinned) => stored.pinned = Some(pinned.clone()),
                    Err(refusal) => {
                        stored.state = Rejected;
                        stored.refusal = Some(refusal.clone());
                    }
                }
                Ok(Some(stored))
            })?;
            continue;
        };
        fault::point("receipt-journal", None);
        let expiry = receipt.expiry.as_deref();
        let seq = match enter(store, config, id, &name, receipt.op, &pinned, expiry) {
            Ok(seq) => seq,
            // Recorded as the receipt's one decision; the loop returns it.
            Err(e) => {
                let refusal = e.downcast::<Refusal>()?;
                mark_rejected(store, id, &refusal.0)?;
                continue;
            }
        };
        fault::point("journal-receipt", None);
        return settle(store, executor, id, &name, seq);
    }
}

fn command(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
    request: &Request,
    op: Op,
) -> Result<Accepted> {
    let id = request_id(request.id.as_deref())?;
    if receive(store, &id, &new_receipt(request, op))? {
        fault::point("after-receipt", None);
    }
    resume(store, executor, github, config, &id).map(|resumed| resumed.accepted)
}

/// Blocking: resolves refs through the GitHub client.
pub fn create(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
    request: &Request,
) -> Result<Accepted> {
    command(store, executor, github, config, request, Op::Up)
}

pub fn destroy(
    store: &dyn Store,
    executor: &dyn Executor,
    github: &GitHub,
    config: &Config,
    request: &Request,
) -> Result<Accepted> {
    command(store, executor, github, config, request, Op::Down)
}

/// The result block of a journal, carrying its `expires_at` unless destroyed.
fn block_of(journal: Journal) -> ResultBlock {
    let mut block = journal.observed.result;
    block.expires_at = match block.status {
        Status::Destroyed => None,
        _ => journal.expires_at,
    };
    block
}

/// The reply for `seq` (`None` for get) and whether a wait on it is over: its
/// run reached its terminal status, a later one was admitted after that, or
/// it was superseded.
pub fn status(
    store: &dyn Store,
    config: &Config,
    name: &str,
    seq: Option<u64>,
) -> Result<(Reply, bool)> {
    let Some(journal) = load_stamped(store, config, name)? else {
        bail!("no staging named {name}");
    };
    let superseded_by = seq.and_then(|seq| journal.superseded.get(&seq).copied());
    let (step, starts) = (journal.observed.step.clone(), journal.observed.starts);
    let block = block_of(journal);
    let over = superseded_by.is_some()
        || seq
            .is_some_and(|seq| block.seq > seq || (block.seq == seq && block.status.is_terminal()));
    Ok((
        Reply {
            result: block,
            step,
            starts,
            superseded_by,
        },
        over,
    ))
}

pub fn get(store: &dyn Store, config: &Config, name: &str) -> Result<Reply> {
    status(store, config, name, None).map(|(reply, _)| reply)
}

/// What `get_staging_logs` answers for one seq.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Logs {
    pub name: String,
    pub seq: u64,
    /// The seq's events, in order (none when its run wrote none).
    pub events: Vec<serde_json::Value>,
    /// Events dropped to keep the bound.
    pub dropped: u64,
    /// The failure of a failed run, with its excerpt and links.
    pub error: Option<Failure>,
}

/// The events of `name`'s `seq` (the current seq when `None`). Refused for
/// a name with no journal, a seq never issued, a destroyed staging and a
/// seq of a life a destroy ended.
pub fn logs(store: &dyn Store, name: &str, seq: Option<u64>) -> Result<Logs> {
    let Some(journal) = load(store, name)? else {
        bail!("no staging named {name}");
    };
    let block = &journal.observed.result;
    if block.status == Status::Destroyed {
        bail!("{name} is destroyed: its logs are gone");
    }
    let current = journal.desired.seq;
    let seq = seq.unwrap_or(current);
    if seq == 0 || seq > current {
        bail!("{name} was never issued seq {seq}: its seqs are 1 to {current}");
    }
    if seq <= journal.life_ended() {
        bail!("seq {seq} of {name} belongs to a life a destroy ended: its logs are gone");
    }
    let log = events::read(store, name, seq)?;
    let error = if block.seq == seq && block.status == Status::Failed {
        block.error.clone()
    } else {
        let failed = log
            .events
            .iter()
            .any(|e| e["event"] == "finished" && e["status"] == "failed");
        log.events
            .iter()
            .rev()
            .find(|e| failed && e["event"] == "failed")
            .and_then(|e| serde_json::from_value(e.clone()).ok())
    };
    Ok(Logs {
        name: name.into(),
        seq,
        events: log.events,
        dropped: log.dropped,
        error,
    })
}

/// The log `log` of `name`'s `seq`, unless that seq was never issued or
/// belongs to a life a destroy ended (also when it is still stored).
pub fn log(store: &dyn Store, name: &str, seq: u64, log: &str) -> Result<Option<String>> {
    if check_name(name).is_err() {
        return Ok(None);
    }
    let Some(journal) = load(store, name)? else {
        return Ok(None);
    };
    if seq == 0 || seq > journal.desired.seq || seq <= journal.life_ended() {
        return Ok(None);
    }
    events::get_log(store, name, seq, log)
}

/// One live staging as `list` shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    pub composition: BTreeMap<String, Pin>,
    pub expires_at: Option<String>,
}

/// The stagings not destroyed, by name.
pub fn list(store: &dyn Store, config: &Config) -> Result<Vec<Summary>> {
    let mut live = Vec::new();
    for key in store.list("journal")? {
        let name = key.trim_start_matches("journal/");
        let Some(journal) = load_stamped(store, config, name)? else {
            continue;
        };
        let block = block_of(journal);
        if block.status != Status::Destroyed {
            live.push(Summary {
                name: block.name,
                seq: block.seq,
                status: block.status,
                composition: block.composition,
                expires_at: block.expires_at,
            });
        }
    }
    Ok(live)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(check_name("demo").is_ok());
        assert!(check_name("a-1").is_ok());
        for bad in [
            "d",
            "Demo",
            "1demo",
            "de_mo",
            "a234567890123456789012345678901",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn overrides() {
        let config = Config::parse(
            "version: 1\ncloud: {adapter: local}\nrepos: [o/infra, o/hello]\n\
             stack: {repo: o/infra, path: stack}\n\
             services: {hello: {repo: o/hello, build: {dockerfile: Dockerfile}}}\n",
        )
        .unwrap();
        let parsed = parse_overrides(&config, &["hello=feature/x".into()]).unwrap();
        assert_eq!(parsed["hello"], "feature/x");
        let twice = parse_overrides(&config, &["hello=a".into(), "hello=a".into()]);
        assert!(twice.unwrap_err().to_string().contains("twice"));
        for bad in [
            "hello",
            "web=main",
            "hello=",
            "hello=-x",
            "hello=a b",
            "hello=a;b",
        ] {
            assert!(parse_overrides(&config, &[bad.into()]).is_err(), "{bad}");
        }
        assert!(
            Config::parse("version: 1\nrepos: []\nstack: {repo: o/infra, path: s}\nservices: {}\n")
                .is_err()
        );
    }

    use crate::converge::{record, take};
    use crate::model::ReceiptState::*;
    use crate::provider::mem::{MemStore, Starts};

    pub(crate) fn pinned(sha: &str) -> Pinned {
        Pinned {
            composition: BTreeMap::from([(
                "hello".into(),
                Pin {
                    requested: "main".into(),
                    sha: Some(sha.into()),
                },
            )]),
            stack: Some("stack-sha".into()),
            resolve: Some(0.1),
        }
    }

    pub(crate) fn receipt_of(id: &str, name: &str, op: Op) -> Receipt {
        let request = Request {
            id: Some(id.into()),
            actor: "sandcastle-dev".into(),
            surface: "mcp".into(),
            name: name.into(),
            overrides: vec![],
        };
        new_receipt(&request, op)
    }

    /// Nothing in these tests reaches GitHub: every create is decided already.
    pub(crate) fn github() -> GitHub {
        GitHub::new("http://127.0.0.1:9")
    }

    /// A command through receipt and admission; a create comes decided with
    /// `pin` (what its resolve would give).
    pub(crate) fn command(
        store: &MemStore,
        starts: &Starts,
        id: &str,
        op: Op,
        pin: Option<&Pinned>,
    ) -> Result<Handle> {
        let mut receipt = receipt_of(id, "demo", op);
        receipt.pinned = pin.cloned();
        receive(store, id, &receipt)?;
        resume(store, starts, &github(), &config(), id).map(|r| r.accepted.handle)
    }

    pub(crate) fn state(store: &MemStore, id: &str) -> Receipt {
        receipt(store, id).unwrap().unwrap()
    }

    pub(crate) fn handle(seq: u64) -> Handle {
        Handle {
            name: "demo".into(),
            seq,
        }
    }

    /// The execution admission (or a pass) reserved last, alive and holding
    /// the lease; its id.
    pub(crate) fn hold(store: &MemStore, starts: &Starts) -> String {
        let execution = starts.last();
        starts.set_alive(&execution, true);
        assert!(take(store, "demo", &execution).unwrap().is_some());
        execution
    }

    /// What the holder records at the end of `seq`'s run.
    pub(crate) fn finish(store: &MemStore, holder: &str, status: Status) -> bool {
        let mut block = load(store, "demo").unwrap().unwrap().observed.result;
        block.status = status;
        record(store, holder, &block, None, true).unwrap()
    }

    #[test]
    fn request_ids() {
        for good in ["a", "retry-1_x", &"z".repeat(64)] {
            assert!(check_request_id(good).is_ok(), "{good}");
        }
        for bad in ["", &"z".repeat(65), "Abc", "a.b", "a/b", "../x", "a b"] {
            assert!(check_request_id(bad).is_err(), "{bad}");
        }
        let generated = request_id(None).unwrap();
        assert!(check_request_id(&generated).is_ok(), "{generated}");
        assert_ne!(generated, request_id(None).unwrap());
    }

    #[test]
    fn a_repeat_returns_the_first_outcome() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let first = command(&store, &starts, "same", Op::Up, Some(&pinned("one"))).unwrap();
        let again = command(&store, &starts, "same", Op::Up, Some(&pinned("two"))).unwrap();
        assert_eq!((first.clone(), again), (handle(1), handle(1)));
        assert_eq!(starts.count(), 1);
        let stored = state(&store, "same");
        assert_eq!((stored.state, stored.handle), (Admitted, Some(first)));
        assert_eq!(stored.actor, "sandcastle-dev");

        // A refusal is stored and given again; nothing is admitted.
        let receipt = receipt_of("ghost", "ghost", Op::Down);
        assert!(receive(&store, "ghost", &receipt).unwrap());
        let resume = || resume(&store, &starts, &github(), &config(), "ghost").unwrap_err();
        let refused = resume();
        assert!(!receive(&store, "ghost", &receipt).unwrap());
        let again = resume();
        assert!(refused.is::<Refusal>() && again.is::<Refusal>());
        assert_eq!(refused.to_string(), "no staging named ghost");
        assert_eq!(again.to_string(), refused.to_string());
        assert_eq!(state(&store, "ghost").state, Rejected);
        assert!(load(&store, "ghost").unwrap().is_none());
        assert_eq!(starts.count(), 1);
    }

    #[test]
    fn receipts_settle_by_the_journal() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);

        // B reaches the journal; its own receipt is still `received`.
        assert!(receive(&store, "b", &receipt_of("b", "demo", Op::Up)).unwrap());
        assert_eq!(
            enter(&store, &config(), "b", "demo", Op::Up, &pinned("b"), None).unwrap(),
            2
        );
        let a = state(&store, "a");
        assert_eq!(
            (a.state, a.handle, a.superseded_by),
            (Superseded, Some(handle(1)), Some(2))
        );
        assert_eq!(state(&store, "b").state, Received);

        // The destroy supersedes B, which gets its handle from the journal.
        assert_eq!(
            command(&store, &starts, "d", Op::Down, None).unwrap(),
            handle(3)
        );
        // The lease is held: the holder picks the destroy up, nothing is started.
        assert_eq!(starts.count(), 1);
        let b = state(&store, "b");
        assert_eq!(
            (b.state, b.handle.clone(), b.superseded_by),
            (Superseded, Some(handle(2)), Some(3))
        );
        // A late `admitted` write and a `done` change nothing.
        mark_admitted(&store, "b", &handle(2)).unwrap();
        mark_done(&store, "b", &handle(2)).unwrap();
        assert_eq!(state(&store, "b"), b);

        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.superseded, BTreeMap::from([(1, 2), (2, 3)]));
        assert_eq!(
            journal.desired.composition["hello"].sha.as_deref(),
            Some("b")
        );
        assert_eq!(journal.lease.unwrap().execution, holder);

        // The holder's write for seq 1 is refused; the destroy finishes.
        let mut stale = journal.observed.result.clone();
        stale.seq = 1;
        assert!(!record(&store, &holder, &stale, Some("build"), false).unwrap());
        assert!(finish(&store, &holder, Status::Destroyed));
        mark_done(&store, "d", &handle(3)).unwrap();
        mark_superseded(&store, "d", &handle(3), 4).unwrap();
        let d = state(&store, "d");
        assert_eq!((d.state, d.superseded_by), (Done, None));
        assert!(load(&store, "demo").unwrap().unwrap().lease.is_none());

        let (reply, over) = status(&store, &config(), "demo", Some(1)).unwrap();
        assert_eq!((reply.superseded_by, over), (Some(2), true));
        assert_eq!(reply.result.seq, 3);
        let (reply, over) = status(&store, &config(), "demo", Some(3)).unwrap();
        assert_eq!((reply.superseded_by, over), (None, true));
        assert_eq!(get(&store, &config(), "demo").unwrap().superseded_by, None);
    }

    #[test]
    fn a_seq_finished_before_the_next_was_admitted_is_not_superseded() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Ready));
        mark_done(&store, "a", &handle(1)).unwrap();
        command(&store, &starts, "d", Op::Down, None).unwrap();
        assert_eq!(state(&store, "a").state, Done);
        let journal = load(&store, "demo").unwrap().unwrap();
        assert!(journal.superseded.is_empty());
        // The destroy keeps the pins of the staging it removes.
        assert_eq!(
            journal.desired.composition["hello"].sha.as_deref(),
            Some("a")
        );
        let (reply, over) = status(&store, &config(), "demo", Some(1)).unwrap();
        assert_eq!((reply.superseded_by, over), (None, true));
        assert_eq!(list(&store, &config()).unwrap()[0].seq, 2);
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Destroyed));
        assert!(list(&store, &config()).unwrap().is_empty());
    }

    #[test]
    fn one_execution_holds_a_staging() {
        let (store, starts) = (MemStore::default(), Starts::default());
        command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        let first = hold(&store, &starts);
        assert!(take(&store, "demo", "second").unwrap().is_none());
        // Neither does a start while the holder lives.
        assert_eq!(
            crate::reconcile::start(&store, &starts, "demo").unwrap(),
            None
        );
        assert!(finish(&store, &first, Status::Ready));

        // A delayed execution finds the terminal status of its seq: zero steps,
        // and the journal stays as it is.
        let before = load(&store, "demo").unwrap();
        assert!(take(&store, "demo", &first).unwrap().is_none());
        assert!(take(&store, "demo", "late").unwrap().is_none());
        assert_eq!(load(&store, "demo").unwrap(), before);

        // A newer command needs work again.
        command(&store, &starts, "b", Op::Up, Some(&pinned("b"))).unwrap();
        let next = starts.last();
        let journal = take(&store, "demo", &next).unwrap().unwrap();
        assert_eq!(journal.desired.seq, 2);
        assert_eq!(starts.count(), 2);
    }

    pub(crate) fn config() -> Config {
        Config::parse(
            "version: 1\ncloud: {adapter: local}\nrepos: [o/infra, o/hello]\n\
             stack: {repo: o/infra, path: stack}\n\
             services: {hello: {repo: o/hello, build: {dockerfile: Dockerfile}}}\n",
        )
        .unwrap()
    }

    fn request(id: &str, name: &str, overrides: &[&str]) -> Request {
        Request {
            id: Some(id.into()),
            actor: "sandcastle-dev".into(),
            surface: "mcp".into(),
            name: name.into(),
            overrides: overrides.iter().map(|o| o.to_string()).collect(),
        }
    }

    #[test]
    fn the_receipt_comes_before_every_check_of_the_arguments() {
        let (store, starts, config) = (MemStore::default(), Starts::default(), config());
        // Nothing here reaches GitHub: every call is settled by its receipt or its arguments.
        let github = github();
        let create = |id: &str, name: &str, overrides: &[&str]| {
            super::create(
                &store,
                &starts,
                &github,
                &config,
                &request(id, name, overrides),
            )
        };
        let accepted = command(&store, &starts, "a", Op::Up, Some(&pinned("a"))).unwrap();
        // An admitted id gives its handle, also for arguments that would fail.
        assert_eq!(create("a", "demo", &["web=main"]).unwrap().handle, accepted);
        assert_eq!(create("a", "Bad", &[]).unwrap().handle, accepted);

        // A new id with bad arguments leaves one rejected receipt and no journal change.
        let before = load(&store, "demo").unwrap();
        let refused = create("bad", "demo", &["web=main", "hello"]).unwrap_err();
        assert!(refused.is::<Refusal>(), "{refused:#}");
        assert!(refused.to_string().contains("unknown service"), "{refused}");
        let stored = state(&store, "bad");
        assert_eq!(stored.state, Rejected);
        assert_eq!(
            stored.requested,
            BTreeMap::from([("web".into(), "main".into()), ("hello".into(), "".into())])
        );
        // Its replay, with valid arguments now, gives the same refusal.
        let again = create("bad", "demo", &[]).unwrap_err();
        assert_eq!(again.to_string(), refused.to_string());
        let down = |id: &str, name: &str| {
            super::destroy(&store, &starts, &github, &config, &request(id, name, &[]))
        };
        let refused = down("bad-name", "Bad").unwrap_err();
        assert!(refused.to_string().contains("invalid name"), "{refused}");
        assert_eq!(state(&store, "bad-name").state, Rejected);
        assert_eq!(
            down("bad-name", "demo").unwrap_err().to_string(),
            refused.to_string()
        );
        assert_eq!(load(&store, "demo").unwrap(), before);
        assert_eq!(starts.count(), 1);
    }

    #[test]
    fn a_milestone_1_journal_stays_usable() {
        let (store, starts) = (MemStore::default(), Starts::default());
        let mut block = ResultBlock::converging(
            "demo",
            4,
            BTreeMap::from([(
                "hello".into(),
                Pin {
                    requested: "main".into(),
                    sha: Some("abc".into()),
                },
            )]),
        );
        block.status = Status::Ready;
        block.urls.insert("hello".into(), "http://x".into());
        let old = serde_json::json!({
            "desired": { "seq": 4, "op": "up", "overrides": {} },
            "result": block,
        });
        store
            .put(&journal_key("demo"), &serde_json::to_vec(&old).unwrap(), 0)
            .unwrap();

        // No receipt names a create: it expires one TTL after its first read.
        let before = Utc::now();
        let reply = get(&store, &config(), "demo").unwrap();
        let expires = parse_time(reply.result.expires_at.as_deref().unwrap()).unwrap();
        let ttl = chrono::TimeDelta::hours(72);
        assert!(expires >= before + ttl - chrono::TimeDelta::milliseconds(1));
        assert!(expires <= Utc::now() + ttl);
        block.expires_at = reply.result.expires_at.clone();
        assert_eq!((reply.result.clone(), reply.step), (block.clone(), None));
        let (waited, over) = status(&store, &config(), "demo", Some(4)).unwrap();
        assert_eq!(
            (waited.result.clone(), waited.superseded_by, over),
            (block.clone(), None, true)
        );
        assert_eq!(
            list(&store, &config()).unwrap()[0].expires_at,
            block.expires_at
        );
        assert_eq!(list(&store, &config()).unwrap()[0].status, Status::Ready);

        // The destroy admits at the next seq, starts an execution and keeps the pins.
        assert_eq!(
            command(&store, &starts, "d", Op::Down, None).unwrap(),
            handle(5)
        );
        assert_eq!(starts.count(), 1);
        let journal = load(&store, "demo").unwrap().unwrap();
        assert_eq!(journal.desired.composition, block.composition);
        assert!(journal.superseded.is_empty());
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Destroyed));
        assert!(list(&store, &config()).unwrap().is_empty());
    }
}
