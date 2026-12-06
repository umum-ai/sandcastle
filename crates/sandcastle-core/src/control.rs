//! The config from the control repository, in effect once approved (PRD
//! §12): its records in the Store, each reconciler pass's read of the file,
//! and the config's approval.
//!
//! - `config/current` ([`Current`]): the approved config, its id, the
//!   control repository's commit it came from and its content as approved.
//!   Every call, command and pass reads it; nothing else is in effect.
//! - `config/pending`: the pending config (its id, commit, link to the file
//!   at that commit, the problems `sandcastle validate` reports on it as a
//!   config, and its content when it has none) and every id once pending,
//!   so that every process, and one restarted, tells a stale id from an
//!   unknown one.
//!
//! The pass and the approval both write `config/pending` conditionally on
//! the generation they read: an approval promotes only the pending config
//! it judged, and a pass that changed it meanwhile makes the approval judge
//! again (and find its id stale). The promotion then writes
//! `config/current`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{
    config::{self, Config, Configs, CurrentConfig, PendingConfig, Settings},
    faults::{Faults, fault},
    ops::OpError,
    providers::GitHub,
    store::{Store, StoreError},
    trust,
};

pub const CURRENT: &str = "config/current";
pub const PENDING: &str = "config/pending";

/// The record `config/current`: the approved config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Current {
    pub id: String,
    pub commit: String,
    pub content: String,
}

impl Current {
    /// The config of the approved content; it had no problem when approved.
    pub fn config(&self) -> Result<Config, StoreError> {
        Config::from_yaml(&self.content)
            .map_err(|e| StoreError::Io(format!("{CURRENT} ({}): {e}", self.id)))
    }
}

/// The record `config/pending`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Pendings {
    pending: Option<Pending>,
    /// Every id that was ever pending, the pending one's too.
    once: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    #[serde(flatten)]
    view: PendingConfig,
    /// The file's content, kept only when it has no problems (only then can
    /// it be approved).
    content: Option<String>,
}

fn get<T: for<'de> Deserialize<'de>>(
    store: &dyn Store,
    key: &str,
) -> Result<Option<(u64, T)>, StoreError> {
    let Some(record) = store.get(key)? else {
        return Ok(None);
    };
    let value =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some((record.generation, value)))
}

/// Writes `value` at `generation`: `false` when another write came first.
fn put<T: Serialize>(
    store: &dyn Store,
    key: &str,
    value: &T,
    generation: u64,
) -> Result<bool, StoreError> {
    let value = serde_json::to_vec(value).expect("a config record serializes");
    match store.put(key, &value, generation) {
        Ok(_) => Ok(true),
        Err(StoreError::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn pendings(store: &dyn Store) -> Result<(u64, Pendings), StoreError> {
    Ok(get(store, PENDING)?.unwrap_or_default())
}

/// The approved config, with its record's generation; `None` while nothing
/// is approved.
pub fn current(store: &dyn Store) -> Result<Option<(u64, Current)>, StoreError> {
    get(store, CURRENT)
}

/// Makes `current` the approved config, whatever was before: the last step
/// of an approval (and how the tests' harnesses start on a config).
pub fn make_current(store: &dyn Store, current: &Current) -> Result<(), StoreError> {
    loop {
        let generation = get::<Current>(store, CURRENT)?.map_or(0, |(g, _)| g);
        if put(store, CURRENT, current, generation)? {
            return Ok(());
        }
    }
}

/// The views of the configs: the current one and the pending one.
pub fn configs(store: &dyn Store) -> Result<Configs, StoreError> {
    let current = current(store)?.map(|(_, c)| CurrentConfig {
        id: c.id,
        commit: c.commit,
    });
    let pending = pendings(store)?.1.pending.map(|p| p.view);
    Ok(Configs { current, pending })
}

/// Every problem `sandcastle validate` reports on the file's bytes as a
/// config (without its checkouts): that it is not UTF-8, or does not parse
/// (the schema's diagnostic), else those [`Config::parse`] finds and the
/// trust check's refusals from the config alone.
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

/// A pass's read of the control repository: the config file at the head of
/// its default branch becomes the pending config when its bytes differ from
/// the current config's (a pending config with the same id stays as it
/// is); when they are the current config's, a pending config is withdrawn
/// and the current config keeps its approved commit. What changed, as a
/// line; an error (the read failed) changes nothing.
pub async fn read(
    store: &dyn Store,
    github: &dyn GitHub,
    settings: &Settings,
) -> anyhow::Result<Option<String>> {
    let control = &settings.control;
    let head = config::head(github, control).await?;
    let id = head.id();
    loop {
        let current = current(store)?.map(|(_, c)| c);
        let (generation, mut record) = pendings(store)?;
        let line = if current.is_some_and(|c| c.content.as_bytes() == head.bytes) {
            let Some(withdrawn) = record.pending.take() else {
                return Ok(None);
            };
            format!(
                "the pending config {} is withdrawn: the head of {} at {} is the current config",
                withdrawn.view.id, control.repo, head.commit
            )
        } else {
            if record.pending.as_ref().is_some_and(|p| p.view.id == id) {
                return Ok(None);
            }
            let problems = problems(&head.bytes);
            let content = match problems.is_empty() {
                true => String::from_utf8(head.bytes.clone()).ok(),
                false => None,
            };
            let n = problems.len();
            record.once.insert(id.clone());
            record.pending = Some(Pending {
                view: PendingConfig {
                    id: id.clone(),
                    commit: head.commit.clone(),
                    link: config::file_link(
                        &settings.github,
                        &control.repo,
                        &head.commit,
                        &control.path,
                    ),
                    problems,
                },
                content,
            });
            format!(
                "the config {id} of {} at {} is pending, with {n} problem{}",
                control.repo,
                head.commit,
                if n == 1 { "" } else { "s" }
            )
        };
        if put(store, PENDING, &record, generation)? {
            return Ok(Some(line));
        }
    }
}

fn refused(code: &str, message: String) -> OpError {
    OpError {
        code: code.into(),
        message,
    }
}

/// Approves the pending config `id` (the caller checked the approver):
/// promoted only when it is the pending config and has no problems; else
/// refused with `config_problems` (each named), `stale_config` (once
/// pending, no longer) or `unknown_config`, changing nothing.
pub async fn approve(store: &dyn Store, faults: &Faults, id: &str) -> Result<Current, OpError> {
    let _ = faults; // its point exists only in test builds
    loop {
        let (generation, mut record) = pendings(store).map_err(OpError::from)?;
        let pending = match record.pending.take() {
            Some(p) if p.view.id == id => p,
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
            Some(content) if pending.view.problems.is_empty() => content,
            _ => {
                return Err(refused(
                    "config_problems",
                    format!(
                        "the config {id} has problems, and is not approved: {}",
                        pending.view.problems.join("; ")
                    ),
                ));
            }
        };
        fault!(faults, "config-approval-after-read");
        if put(store, PENDING, &record, generation).map_err(OpError::from)? {
            let current = Current {
                id: id.into(),
                commit: pending.view.commit,
                content,
            };
            make_current(store, &current).map_err(OpError::from)?;
            return Ok(current);
        }
    }
}
