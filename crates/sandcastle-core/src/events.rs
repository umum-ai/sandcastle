//! The event log for one staging request lives at `events/<name>/<seq>`.
//!
//! It records step timings, links to tool output, failure excerpts and the
//! outcome. Above 256 KiB, mark the cut and retain the failure and final
//! status even if those events alone exceed the limit.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    staging::{Approval, Attention, ImageBuild, StagingError, Status},
    store::{Store, StoreError},
};

/// The most an events log holds, serialized.
pub const EVENTS_LIMIT: usize = 256 * 1024;

#[must_use]
pub fn events_key(name: &str, seq: u64) -> String {
    format!("events/{name}/{seq}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Event {
    /// RFC3339 UTC.
    pub at: String,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum What {
    /// A step started; a `migrate` step names its job.
    Started {
        step: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<String>,
    },
    /// A step ended, with how long it took and the links to its tool runs.
    Ended {
        step: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<String>,
        duration_ms: u64,
        links: Vec<String>,
    },
    /// The run failed.
    Failed(StagingError),
    /// The run ended with its terminal status.
    Finished { status: Status },
    /// The seq was superseded by the newer seq `by` (latest wins): its run
    /// ends here, or never started.
    Superseded { by: u64 },
    /// The seq is the destroy of an expired staging; `by` is the pass that
    /// queued it and its process (`sandcastle reconcile <process id>`).
    Expired { by: String },
    /// An execution was launched for this seq, or a live one moved on to it:
    /// its start number among the seq's starts (the third that dies ends the
    /// seq `failed`); `by` launched it (see [`Lease::by`]).
    ///
    /// [`Lease::by`]: crate::staging::Lease::by
    ExecutionStarted { start: u32, by: String },
    /// The recovery found the execution of start `start` dead while it held
    /// the staging's lease; `holder` is its id.
    DeadHolder { start: u32, holder: String },
    /// The recovery found start `start` lost: its launch began, and its
    /// launcher died before anyone recorded an execution of it, none of
    /// which lives. It is counted as a dead holder's start is.
    LostStart { start: u32 },
    /// The record of the state lock that a dead execution of this staging
    /// held, or that an approver's `unlock` released, was deleted at the
    /// generation read.
    LockReleased {
        lock: String,
        generation: u64,
        holder: String,
    },
    /// The image a service runs in this seq, built for it or reused from
    /// the build named.
    Image { service: String, image: ImageBuild },
    /// The asset bundle a service's stack gets in this seq, built and pushed
    /// for it or reused from the build named; `image.reference` names it.
    Asset { service: String, image: ImageBuild },
    /// A build of this seq pushed the service's asset bundle: its full
    /// reference, with the digest.
    AssetPushed { service: String, reference: String },
    /// The service's asset bundle was pulled by digest into a local
    /// directory, for the apply or the destroy that follows.
    AssetPulled { service: String, reference: String },
    /// Another live execution holds the claim on the service's build key:
    /// this run waits for its attempt and builds nothing meanwhile.
    WaitingForBuild {
        service: String,
        key: String,
        attempt: String,
        holder: String,
    },
    /// The claim on the service's build key was abandoned (its execution
    /// `holder` dead) and this start took it: what the builder said of the
    /// claimed attempt, and what this start did.
    ClaimTaken {
        service: String,
        key: String,
        attempt: String,
        holder: String,
        found: Found,
        then: String,
    },
    /// The apply runs the bundle `bundle` (`bundles/<digest>`); with
    /// `replay`, the pending bundle a dead execution of this seq left, applied
    /// again without a build.
    ApplyBundle { bundle: String, replay: bool },
    /// The destroy runs from the bundle `bundle`.
    DestroyBundle { bundle: String },
    /// The `IaC` binary was downloaded from `url` (the release source's
    /// archive), whose SHA-256 its release publishes as `checksum`; the
    /// archive matched it ([`crate::binaries`]).
    IacDownloaded {
        binary: String,
        version: String,
        url: String,
        checksum: String,
    },
    /// The `IaC` binary kept in the instance's data was reused: its
    /// executable's SHA-256 is `checksum`, as verified before this run.
    IacReused {
        binary: String,
        version: String,
        checksum: String,
    },
    /// The stack or a service module needs approval. The seq waits before
    /// build or apply, naming the pending manifest and its components.
    AwaitingApproval(Approval),
    /// The components the seq waited on are trusted now (approval `id`): it
    /// goes on, on the same seq.
    Trusted { id: String },
    /// Work stopped before the next apply or destroy. The event carries
    /// the same cause and recovery information as the result's `attention`.
    NeedsAttention(Attention),
    /// An approver released the lock `lock` (at `generation`) the seq waited
    /// on: it goes on, on the same seq.
    Unlocked {
        lock: String,
        generation: u64,
        by: String,
    },
    /// Step events were dropped here to keep the log within its bound.
    Truncated { dropped: u64 },
}

/// What the builder said of a claimed attempt, found by its tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    Running,
    Finished,
    Absent,
}

/// What `logs` answers: the events log of one seq, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StagingLogs {
    pub name: String,
    pub seq: u64,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventLog {
    pub events: Vec<Event>,
}

fn size(event: &Event) -> usize {
    serde_json::to_vec(event).map_or(0, |v| v.len()) + 1
}

impl EventLog {
    fn to_vec(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("an events log serializes")
    }

    /// Drops the oldest step events after the first one, leaving one mark.
    /// Failures, the end of the run and the last two events stay. If those
    /// and other protected events alone exceed `limit`, the log can still
    /// be oversized. How to enforce the cap in that case remains open.
    fn bound(&mut self, limit: usize) {
        let mut total = self.to_vec().len();
        while total > limit {
            if !matches!(self.events.get(1), Some(e) if matches!(e.what, What::Truncated { .. })) {
                let at = self.events[0].at.clone();
                let mark = Event {
                    at,
                    what: What::Truncated { dropped: 0 },
                };
                total += size(&mark);
                self.events.insert(1.min(self.events.len()), mark);
            }
            let last = self.events.len().saturating_sub(2);
            let Some(i) = (2..last).find(|&i| {
                matches!(
                    self.events[i].what,
                    What::Started { .. } | What::Ended { .. }
                )
            }) else {
                break;
            };
            total -= size(&self.events.remove(i));
            let mark = &mut self.events[1];
            total -= size(mark);
            if let What::Truncated { dropped } = &mut mark.what {
                *dropped += 1;
            }
            total += size(mark);
        }
    }
}

fn parse(key: &str, value: &[u8]) -> Result<EventLog, StoreError> {
    serde_json::from_slice(value).map_err(|e| StoreError::Io(format!("{key}: {e}")))
}

/// The log of a seq; `None` when nothing was written for it yet.
///
/// # Errors
///
/// When the Store fails or the log does not parse.
pub fn read(store: &dyn Store, name: &str, seq: u64) -> Result<Option<EventLog>, StoreError> {
    let key = events_key(name, seq);
    store.get(&key)?.map(|r| parse(&key, &r.value)).transpose()
}

/// Appends to the log of a seq, created if absent, with compare-and-swap.
///
/// # Errors
///
/// When the Store fails or the log does not parse.
pub fn append(store: &dyn Store, name: &str, seq: u64, events: &[Event]) -> Result<(), StoreError> {
    write(store, name, seq, |log| log.extend_from_slice(events))
}

/// Logs the start number `start` of an execution of a seq unless its log
/// has it already.
///
/// Each one that learns of the start (its launcher, the execution taking the
/// lease, a pass finding it) logs it, so a writer that died before its write
/// leaves it to the next, and it is logged once.
///
/// # Errors
///
/// When the Store fails or the log does not parse.
pub fn started(
    store: &dyn Store,
    name: &str,
    seq: u64,
    start: u32,
    by: &str,
    at: &str,
) -> Result<(), StoreError> {
    let by = by.to_owned();
    once(store, name, seq, &What::ExecutionStarted { start, by }, at)
}

/// Logs `what` in the log of a seq unless the log has it already: a writer
/// that may die before its write and be retried logs it once.
///
/// # Errors
///
/// When the Store fails or the log does not parse.
pub fn once(
    store: &dyn Store,
    name: &str,
    seq: u64,
    what: &What,
    at: &str,
) -> Result<(), StoreError> {
    let logged = |log: &[Event]| log.iter().any(|e| e.what == *what);
    if read(store, name, seq)?.is_some_and(|log| logged(&log.events)) {
        return Ok(());
    }
    write(store, name, seq, |log| {
        if !logged(log) {
            let (at, what) = (at.to_owned(), what.clone());
            log.push(Event { at, what });
        }
    })
}

/// Puts `events` at the start of the log of a seq: what happened before
/// anything else of the seq, written after others may have logged.
///
/// # Errors
///
/// When the Store fails or the log does not parse.
pub fn prepend(
    store: &dyn Store,
    name: &str,
    seq: u64,
    events: &[Event],
) -> Result<(), StoreError> {
    write(store, name, seq, |log| {
        log.splice(0..0, events.iter().cloned());
    })
}

fn write(
    store: &dyn Store,
    name: &str,
    seq: u64,
    change: impl Fn(&mut Vec<Event>),
) -> Result<(), StoreError> {
    let key = events_key(name, seq);
    loop {
        let (generation, mut log) = match store.get(&key)? {
            Some(r) => (r.generation, parse(&key, &r.value)?),
            None => (0, EventLog::default()),
        };
        change(&mut log.events);
        let mut value = log.to_vec();
        if value.len() > EVENTS_LIMIT {
            log.bound(EVENTS_LIMIT);
            value = log.to_vec();
        }
        match store.put(&key, &value, generation) {
            Ok(_) => return Ok(()),
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(n: usize) -> Event {
        Event {
            at: "t".into(),
            what: What::Ended {
                step: "migrate".into(),
                job: Some(format!("job-{n}-{}", "x".repeat(100))),
                duration_ms: 1,
                links: vec![],
            },
        }
    }

    #[test]
    fn a_log_past_its_bound_drops_middle_step_events_behind_one_mark() {
        let mut log = EventLog::default();
        log.events.extend((0..100).map(step));
        let end = [
            Event {
                at: "t".into(),
                what: What::Failed(StagingError {
                    step: "migrate".into(),
                    message: "job-99 failed".into(),
                    excerpt: "boom".into(),
                    links: vec!["/logs/a/1/x".into()],
                }),
            },
            Event {
                at: "t".into(),
                what: What::Finished {
                    status: Status::Failed,
                },
            },
        ];
        log.events.extend(end.clone());
        log.bound(4096);
        assert!(log.to_vec().len() <= 4096);
        assert_eq!(log.events[0], step(0));
        let What::Truncated { dropped } = log.events[1].what else {
            panic!("{:?}", log.events[1]);
        };
        let kept = log.events.len() - 1; // all but the mark
        assert_eq!(usize::try_from(dropped).unwrap() + kept, 102);
        assert_eq!(log.events[log.events.len() - 2..], end);
        // the steps kept are the latest
        assert_eq!(log.events[log.events.len() - 3], step(99));
    }
}
