//! The core operations behind every surface (PRD §6.1, §7.4). A command
//! writes its receipt first, pins its refs (admission), CASes the journal and
//! starts an execution; reads come from the Store only.

use std::collections::BTreeMap;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sandcastle_github::GitHub;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::fault;
use crate::model::{
    Desired, Handle, Journal, Observed, Op, Pin, Pinned, Receipt, ReceiptState, Reply, ResultBlock,
    Status,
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
        issued_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        state: ReceiptState::Received,
        handle: None,
        refusal: None,
        superseded_by: None,
        reply: None,
    }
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
/// entered the journal is not entered again. The seq of `id`.
pub(crate) fn enter(
    store: &dyn Store,
    id: &str,
    name: &str,
    op: Op,
    pinned: &Pinned,
) -> Result<u64> {
    let mut found = None;
    let mut replaced = None;
    let journal = update(store, name, |current| {
        found = current.as_ref().and_then(|j| j.seq_of(id));
        if found.is_some() {
            return Ok(None);
        }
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
            expires_at: None,
            release: None,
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
        let seq = enter(store, id, &name, receipt.op, &pinned)?;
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

/// The reply for `seq` (`None` for get) and whether a wait on it is over: its
/// run reached its terminal status, a later one was admitted after that, or
/// it was superseded.
pub fn status(store: &dyn Store, name: &str, seq: Option<u64>) -> Result<(Reply, bool)> {
    let Some(journal) = load(store, name)? else {
        bail!("no staging named {name}");
    };
    let superseded_by = seq.and_then(|seq| journal.superseded.get(&seq).copied());
    let block = journal.observed.result;
    let over = superseded_by.is_some()
        || seq
            .is_some_and(|seq| block.seq > seq || (block.seq == seq && block.status.is_terminal()));
    Ok((
        Reply {
            result: block,
            step: journal.observed.step,
            starts: journal.observed.starts,
            superseded_by,
        },
        over,
    ))
}

pub fn get(store: &dyn Store, name: &str) -> Result<Reply> {
    status(store, name, None).map(|(reply, _)| reply)
}

/// One live staging as `list` shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    pub composition: BTreeMap<String, Pin>,
}

/// The stagings not destroyed, by name.
pub fn list(store: &dyn Store) -> Result<Vec<Summary>> {
    let mut live = Vec::new();
    for key in store.list("journal")? {
        let Some((journal, _)) = read::<Journal>(store, &key)? else {
            continue;
        };
        let block = journal.observed.result;
        if block.status != Status::Destroyed {
            live.push(Summary {
                name: block.name,
                seq: block.seq,
                status: block.status,
                composition: block.composition,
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
        assert_eq!(enter(&store, "b", "demo", Op::Up, &pinned("b")).unwrap(), 2);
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

        let (reply, over) = status(&store, "demo", Some(1)).unwrap();
        assert_eq!((reply.superseded_by, over), (Some(2), true));
        assert_eq!(reply.result.seq, 3);
        let (reply, over) = status(&store, "demo", Some(3)).unwrap();
        assert_eq!((reply.superseded_by, over), (None, true));
        assert_eq!(get(&store, "demo").unwrap().superseded_by, None);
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
        let (reply, over) = status(&store, "demo", Some(1)).unwrap();
        assert_eq!((reply.superseded_by, over), (None, true));
        assert_eq!(list(&store).unwrap()[0].seq, 2);
        let holder = hold(&store, &starts);
        assert!(finish(&store, &holder, Status::Destroyed));
        assert!(list(&store).unwrap().is_empty());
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

        let reply = get(&store, "demo").unwrap();
        assert_eq!((reply.result.clone(), reply.step), (block.clone(), None));
        let (waited, over) = status(&store, "demo", Some(4)).unwrap();
        assert_eq!(
            (waited.result.seq, waited.superseded_by, over),
            (4, None, true)
        );
        assert_eq!(list(&store).unwrap()[0].status, Status::Ready);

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
        assert!(list(&store).unwrap().is_empty());
    }
}
