//! Run events and full logs (PRD §7.2, §6.1 `logs`, milestone 9).
//!
//! `events/<name>/<seq>` holds the bounded structured event log of one seq
//! of a staging, appended by its executions as they go (and by the
//! reconciler for the failure it records itself). `logs/<name>/<seq>-<log>`
//! holds, whole, the output of a tool that failed in that seq (a build,
//! `tofu`, a migration job, a probe's attempts); a failure links it as
//! `/v1/logs/<name>/<seq>/<log>`. Both stay until a destroy ends
//! `destroyed`; then [`purge`] removes every seq of the life it ended.

use std::collections::BTreeSet;

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::provider::{Conflict, Store};

/// At most this many events per seq: past it the oldest event that is
/// neither a failure nor terminal is dropped (and counted in `dropped`).
pub const MAX_EVENTS: usize = 200;
/// An excerpt keeps at most this many bytes, its end (in events and in a
/// failure's `excerpt` alike).
pub const MAX_EXCERPT: usize = 8192;

/// The event log of one seq, as stored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Events {
    pub events: Vec<Value>,
    /// Events dropped to keep the bound.
    pub dropped: u64,
}

fn events_key(name: &str, seq: u64) -> String {
    format!("events/{name}/{seq}")
}

fn log_key(name: &str, seq: u64, log: &str) -> String {
    format!("logs/{name}/{seq}-{log}")
}

/// The path `serve` answers the log `log` of `name`'s `seq` at.
pub fn link(name: &str, seq: u64, log: &str) -> String {
    format!("/v1/logs/{name}/{seq}/{log}")
}

/// The end of `text`, at most [`MAX_EXCERPT`] bytes.
pub fn bounded(text: &str) -> String {
    let mut start = text.len().saturating_sub(MAX_EXCERPT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// A failure or a terminal event: never dropped.
fn kept(event: &Value) -> bool {
    matches!(event["event"].as_str(), Some("failed" | "finished"))
}

/// Appends the event `kind` (with `fields`, an object) to `name`'s `seq`,
/// stamped with the time now; an `excerpt` field is bounded.
pub fn append(store: &dyn Store, name: &str, seq: u64, kind: &str, fields: Value) -> Result<()> {
    let mut event = json!({ "at": crate::ops::timestamp(Utc::now()), "event": kind });
    if let Value::Object(fields) = fields {
        for (key, value) in fields {
            event[key] = value;
        }
    }
    if let Some(excerpt) = event["excerpt"].as_str() {
        event["excerpt"] = bounded(excerpt).into();
    }
    let key = events_key(name, seq);
    loop {
        let (mut log, generation) = match store.get(&key)? {
            Some((bytes, generation)) => (serde_json::from_slice::<Events>(&bytes)?, generation),
            None => (Events::default(), 0),
        };
        log.events.push(event.clone());
        while log.events.len() > MAX_EVENTS {
            let Some(oldest) = log.events.iter().position(|e| !kept(e)) else {
                break;
            };
            log.events.remove(oldest);
            log.dropped += 1;
        }
        match store.put(&key, &serde_json::to_vec(&log)?, generation) {
            Ok(_) => return Ok(()),
            Err(e) if e.is::<Conflict>() => continue,
            Err(e) => return Err(e),
        }
    }
}

/// The events of `name`'s `seq`; none when its run wrote none.
pub fn read(store: &dyn Store, name: &str, seq: u64) -> Result<Events> {
    Ok(match store.get(&events_key(name, seq))? {
        Some((bytes, _)) => serde_json::from_slice(&bytes)?,
        None => Events::default(),
    })
}

/// Keeps `text` whole as the log `log` of `name`'s `seq` (a later start of
/// the seq replaces it); its link.
pub fn put_log(store: &dyn Store, name: &str, seq: u64, log: &str, text: &str) -> Result<String> {
    let key = log_key(name, seq, log);
    loop {
        let generation = store.get(&key)?.map_or(0, |(_, generation)| generation);
        match store.put(&key, text.as_bytes(), generation) {
            Ok(_) => return Ok(link(name, seq, log)),
            Err(e) if e.is::<Conflict>() => continue,
            Err(e) => return Err(e),
        }
    }
}

/// The log `log` of `name`'s `seq` as stored (whoever may read it is the
/// caller's question: [`crate::ops::log`]).
pub fn get_log(store: &dyn Store, name: &str, seq: u64, log: &str) -> Result<Option<String>> {
    // A log name is ours (`build-<svc>`, `apply`, `migrate-<n>`…): anything
    // else is no key.
    if log.is_empty() || !log.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Ok(None);
    }
    Ok(store
        .get(&log_key(name, seq, log))?
        .map(|(bytes, _)| String::from_utf8_lossy(&bytes).into_owned()))
}

/// Removes the events and logs of every seq of `name` up to `through` (the
/// last seq of a life a destroy ended), seq by seq, its logs before its
/// events; never a later seq. Cut short, the next call finishes it.
pub fn purge(store: &dyn Store, name: &str, through: u64) -> Result<()> {
    if through == 0 {
        return Ok(());
    }
    let seq_of = |part: &str| part.split('-').next()?.parse::<u64>().ok();
    let logs = store.list(&format!("logs/{name}"))?;
    let mut seqs = BTreeSet::new();
    for key in store
        .list(&format!("events/{name}"))?
        .iter()
        .chain(logs.iter())
    {
        if let Some(seq) = key.rsplit('/').next().and_then(seq_of)
            && seq <= through
        {
            seqs.insert(seq);
        }
    }
    for seq in seqs {
        for key in &logs {
            if key.rsplit('/').next().and_then(seq_of) == Some(seq) {
                store.delete(key)?;
            }
        }
        store.delete(&events_key(name, seq))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::mem::MemStore;

    #[test]
    fn the_bound_drops_the_oldest_events_but_failures_and_terminal_ones() {
        let store = MemStore::default();
        append(&store, "demo", 1, "failed", json!({ "step": "build" })).unwrap();
        let long = "x".repeat(MAX_EXCERPT * 2);
        for n in 0..MAX_EVENTS + 50 {
            append(
                &store,
                "demo",
                1,
                "probe",
                json!({ "n": n, "excerpt": long }),
            )
            .unwrap();
        }
        append(&store, "demo", 1, "finished", json!({ "status": "failed" })).unwrap();
        let log = read(&store, "demo", 1).unwrap();
        assert_eq!(log.events.len(), MAX_EVENTS);
        assert_eq!(log.dropped, 52);
        assert_eq!(log.events[0]["event"], "failed");
        assert_eq!(log.events[1]["n"], 52);
        assert_eq!(log.events.last().unwrap()["event"], "finished");
        assert_eq!(
            log.events[1]["excerpt"].as_str().unwrap().len(),
            MAX_EXCERPT
        );
        assert_eq!(read(&store, "demo", 2).unwrap(), Events::default());
    }

    #[test]
    fn a_purge_removes_the_seqs_of_the_ended_life_only() {
        let store = MemStore::default();
        for seq in 1..=3 {
            append(&store, "demo", seq, "start", json!({})).unwrap();
            put_log(&store, "demo", seq, "apply", "output").unwrap();
        }
        append(&store, "other", 1, "start", json!({})).unwrap();
        assert_eq!(
            get_log(&store, "demo", 2, "apply").unwrap().as_deref(),
            Some("output")
        );
        assert_eq!(get_log(&store, "demo", 2, "../x").unwrap(), None);
        purge(&store, "demo", 2).unwrap();
        assert_eq!(read(&store, "demo", 2).unwrap(), Events::default());
        assert_eq!(get_log(&store, "demo", 1, "apply").unwrap(), None);
        assert_eq!(read(&store, "demo", 3).unwrap().events.len(), 1);
        assert!(get_log(&store, "demo", 3, "apply").unwrap().is_some());
        assert_eq!(read(&store, "other", 1).unwrap().events.len(), 1);
        assert_eq!(link("demo", 3, "apply"), "/v1/logs/demo/3/apply");
    }
}
