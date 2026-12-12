//! Each reconciler pass reads the config from the control repository.
//! Only approval replaces the current config in the Store.
//!
//! `config/current` is one record: the approved config ([`Current`]: its
//! id, the control repository's commit it came from and its content as
//! approved), which every call, command and pass reads and nothing else is
//! in effect; the pending config (its id, commit, link to the file at that
//! commit, the problems `sandcastle validate` reports on it as a config
//! with those of its reach, and its content when its bytes have none); and every id once pending, so that
//! every process, and one restarted, tells a stale id from an unknown one.
//!
//! One record, so that each change is one write conditional on the
//! generation read: an approval checks the pending config and promotes it
//! at the same revision (a pass or another approval that wrote meanwhile
//! makes it judge again, and find its id stale), and a pass writes what it
//! saw only when nothing was written since before it began to read the
//! file (an older, slower read never overwrites a newer one).

use std::{collections::BTreeSet, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    config::{self, Config, Configs, CurrentConfig, PendingConfig, Settings},
    faults::{Faults, fault},
    ops::OpError,
    providers::{GitHub, Secrets, SharedStates},
    store::{Store, StoreError},
    trust,
};

pub const CURRENT: &str = "config/current";

/// How long a pass waits for the control repository's file, on the clock:
/// past it the read failed, and the rest of the pass goes on.
pub const READ_DEADLINE: Duration = Duration::from_secs(30);

/// The approved config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    pub id: String,
    pub commit: String,
    pub content: String,
}

impl Current {
    /// The config of the approved content; it had no problem when approved.
    ///
    /// # Errors
    ///
    /// When the content does not parse, which means the record is corrupt.
    pub fn config(&self) -> Result<Config, StoreError> {
        Config::from_yaml(&self.content)
            .map_err(|e| StoreError::Io(format!("{CURRENT} ({}): {e}", self.id)))
    }
}

/// The record `config/current`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    /// `None` while nothing is approved.
    current: Option<Current>,
    pending: Option<Pending>,
    /// Every id that was ever pending, the pending one's too.
    once: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    /// Its problems are those of its bytes ([`Pending::offline`]) and, when
    /// they have none, those of its reach, judged again on every pass.
    #[serde(flatten)]
    view: PendingConfig,
    /// The problems of the file's bytes ([`problems`]), judged once.
    #[serde(default)]
    offline: Vec<String>,
    /// The file's content, kept only when its bytes have no problems (only
    /// then can it be approved).
    content: Option<String>,
}

impl Pending {
    /// Its problems with those of its reach in `reached` judged now: a
    /// secret or a shared state removed or restored changes them while its
    /// bytes stay.
    async fn judged(&mut self, reached: Reached<'_>) {
        let mut problems = self.offline.clone();
        if let Some(config) = (self.content.as_deref()).and_then(|c| Config::from_yaml(c).ok()) {
            problems.extend(reach(reached, &config).await);
        }
        self.view.problems = problems;
    }
}

/// What the instance reaches: its secrets and its shared states.
#[derive(Clone, Copy)]
pub struct Reached<'a> {
    pub secrets: &'a dyn Secrets,
    pub states: &'a dyn SharedStates,
}

/// The problems of `config`'s reach.
///
/// Each secret of its `env_secrets` and each source of its `build_secrets`
/// the instance does not reach in `secrets`, named with its variable or id
/// and why,
/// judged from what `secrets` tells without a value; and each problem of a
/// source of its `read_state` in `states`, naming it.
pub async fn reach(reached: Reached<'_>, config: &Config) -> Vec<String> {
    let Reached { secrets, states } = reached;
    let mut problems = Vec::new();
    for (var, secret) in &config.env_secrets {
        if let Err(e) = secrets.reach(secret).await {
            problems.push(format!("env_secrets.{var}: {e:#}"));
        }
    }
    for (id, source) in &config.build_secrets {
        let (mut images, mut assets) = (false, false);
        for service in config.services.values() {
            if !service.build.secrets.contains(id) {
                continue;
            }
            match service.build.output {
                crate::config::Output::Image => images = true,
                crate::config::Output::Assets => assets = true,
            }
        }
        if (images || !assets)
            && let Err(e) = secrets.reach_build(source).await
        {
            problems.push(format!("build_secrets.{id}: {e:#}"));
        } else if assets && let Err(e) = secrets.reach_assets(source).await {
            problems.push(format!("build_secrets.{id}: {e:#}"));
        }
    }
    for source in &config.read_state {
        let found = states.reach(source).await;
        problems.extend(found.into_iter().map(|p| format!("read_state: {p}")));
    }
    problems
}

/// The record with its generation (0: absent).
fn record(store: &dyn Store) -> Result<(u64, Record), StoreError> {
    let Some(versioned) = store.get(CURRENT)? else {
        return Ok((0, Record::default()));
    };
    let record = serde_json::from_slice(&versioned.value)
        .map_err(|e| StoreError::Io(format!("{CURRENT}: {e}")))?;
    Ok((versioned.generation, record))
}

/// Writes `record` at `generation`: `false` when another write came first.
fn put(store: &dyn Store, record: &Record, generation: u64) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(record).expect("a config record serializes");
    match store.put(CURRENT, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The approved config, with its record's generation; `None` while nothing
/// is approved.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn current(store: &dyn Store) -> Result<Option<(u64, Current)>, StoreError> {
    let (generation, record) = record(store)?;
    Ok(record.current.map(|c| (generation, c)))
}

/// Makes `current` the approved config, whatever was before (how the tests'
/// harnesses start on a config).
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn make_current(store: &dyn Store, current: &Current) -> Result<(), StoreError> {
    loop {
        let (generation, mut record) = record(store)?;
        record.current = Some(current.clone());
        if put(store, &record, generation)? {
            return Ok(());
        }
    }
}

/// The views of the configs: the current one and the pending one.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn configs(store: &dyn Store) -> Result<Configs, StoreError> {
    let (_, record) = record(store)?;
    let current = record.current.map(|c| CurrentConfig {
        id: c.id,
        commit: c.commit,
    });
    let pending = record.pending.map(|p| p.view);
    Ok(Configs { current, pending })
}

/// The content of the pending config `id` while its bytes have no
/// problems: what [`approve`] would make current once its reach is judged
/// ([`reach`]); `None` for any other id.
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn approvable(store: &dyn Store, id: &str) -> Result<Option<String>, StoreError> {
    let (_, record) = record(store)?;
    let pending = record
        .pending
        .filter(|p| p.view.id == id && p.offline.is_empty());
    Ok(pending.and_then(|p| p.content))
}

/// Every problem `sandcastle validate` reports on the file's bytes as a
/// config (without its checkouts).
///
/// They are: that it is not UTF-8, or does not parse
/// (the schema's diagnostic), else those [`Config::parse`] finds and the
/// trust check's refusals from the config alone.
#[must_use]
pub fn problems(bytes: &[u8]) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return vec!["the file is not UTF-8".into()];
    };
    match Config::parse(text) {
        Err(e) => vec![e.to_string()],
        Ok((config, mut found)) => {
            found.extend(trust::names(&config).iter().map(|e| format!("{e:#}")));
            found
        }
    }
}

/// A pass's read of the control repository.
///
/// The config file at the head of its default branch becomes the pending
/// config when its bytes differ from the current config's (a pending config with the same id stays, its
/// reach judged again in `secrets`, as for a new one); when they are the current config's, a pending config is withdrawn
/// and the current config keeps its approved commit. Every successful read
/// writes the record, changed or not. What changed, as a line; an error (the
/// read failed, or took longer than [`READ_DEADLINE`] on `clock`) changes
/// nothing.
///
/// # Errors
///
/// When the read of the control repository fails or takes longer than
/// [`READ_DEADLINE`], or the Store fails.
pub async fn read(
    store: &dyn Store,
    github: &dyn GitHub,
    clock: &dyn Clock,
    settings: &Settings,
    reached: Reached<'_>,
) -> anyhow::Result<Option<String>> {
    let control = &settings.control;
    loop {
        // Read before the file: what another pass or an approval writes
        // while this read is in flight fails the write below.
        let (generation, mut record) = record(store)?;
        let head = tokio::select! {
            biased;
            head = config::head(github, control) => head?,
            () = clock.sleep(READ_DEADLINE) => anyhow::bail!(
                "{} did not answer within {}s",
                control.repo,
                READ_DEADLINE.as_secs()
            ),
        };
        let id = head.id();
        let current = record.current.as_ref();
        let line = if current.is_some_and(|c| c.content.as_bytes() == head.bytes) {
            record.pending.take().map(|withdrawn| {
                format!(
                    "the pending config {} is withdrawn: the head of {} at {} is the current config",
                    withdrawn.view.id, control.repo, head.commit
                )
            })
        } else if let Some(pending) = record.pending.as_mut().filter(|p| p.view.id == id) {
            let before = pending.view.problems.clone();
            pending.judged(reached).await;
            let n = pending.view.problems.len();
            (pending.view.problems != before).then(|| {
                format!(
                    "the pending config {id} has now {n} problem{}",
                    if n == 1 { "" } else { "s" }
                )
            })
        } else {
            let offline = problems(&head.bytes);
            let content = if offline.is_empty() {
                String::from_utf8(head.bytes.clone()).ok()
            } else {
                None
            };
            record.once.insert(id.clone());
            let mut pending = Pending {
                view: PendingConfig {
                    id: id.clone(),
                    commit: head.commit.clone(),
                    link: config::file_link(
                        &settings.github,
                        &control.repo,
                        &head.commit,
                        &control.path,
                    ),
                    problems: Vec::new(),
                },
                offline,
                content,
            };
            pending.judged(reached).await;
            let n = pending.view.problems.len();
            record.pending = Some(pending);
            Some(format!(
                "the config {id} of {} at {} is pending, with {n} problem{}",
                control.repo,
                head.commit,
                if n == 1 { "" } else { "s" }
            ))
        };
        // Written also when nothing changed: the new generation fences every
        // read that began before this one and ends after it (an older head
        // never overwrites what a newer pass saw).
        if put(store, &record, generation)? {
            return Ok(line);
        }
    }
}

fn refused(code: &str, message: String) -> OpError {
    OpError {
        code: code.into(),
        message,
    }
}

fn has_problems(id: &str, problems: &[String]) -> OpError {
    refused(
        "config_problems",
        format!(
            "the config {id} has problems, and is not approved: {}",
            problems.join("; ")
        ),
    )
}

/// Approves the pending config `id` (the caller checked the approver).
///
/// It is promoted only when it is the pending config, its bytes have no
/// problems and it reaches every secret of its `env_secrets` in `secrets`
/// ([`reach`]), judged on the generation it promotes (judged again after
/// a write came first); else refused with `config_problems` (each named), `stale_config` (once
/// pending, no longer), `already_current` (the current config's id) or
/// `unknown_config`, changing nothing.
///
/// # Errors
///
/// With `config_problems`, `stale_config`, `already_current` or
/// `unknown_config` as above, or
/// an error of the Store.
pub async fn approve(
    store: &dyn Store,
    faults: &Faults,
    reached: Reached<'_>,
    id: &str,
) -> Result<Current, OpError> {
    let _ = faults; // its point exists only in test builds
    loop {
        let (generation, mut record) = record(store).map_err(OpError::from)?;
        let pending = match record.pending.take() {
            Some(p) if p.view.id == id => p,
            _ if record.current.as_ref().is_some_and(|c| c.id == id) => {
                return Err(refused(
                    "already_current",
                    format!("{id} is already the current config: nothing changed"),
                ));
            }
            _ if record.once.contains(id) => {
                return Err(refused(
                    "stale_config",
                    format!("{id} was pending and is no longer: see the pending config"),
                ));
            }
            _ => {
                return Err(refused(
                    "unknown_config",
                    format!("{id} was never a pending config"),
                ));
            }
        };
        let content = match pending.content {
            Some(content) if pending.offline.is_empty() => content,
            _ => return Err(has_problems(id, &pending.offline)),
        };
        // judged now, whatever the last pass found: a secret removed or
        // restored since changes them while the config's bytes stay
        let config = Config::from_yaml(&content).map_err(|e| refused("internal", e.to_string()))?;
        let reach = reach(reached, &config).await;
        if !reach.is_empty() {
            return Err(has_problems(id, &reach));
        }
        fault!(faults, "config-approval-after-read");
        let current = Current {
            id: id.into(),
            commit: pending.view.commit,
            content,
        };
        // The check above and the promotion are one revision of the record.
        record.current = Some(current.clone());
        if put(store, &record, generation).map_err(OpError::from)? {
            return Ok(current);
        }
    }
}
