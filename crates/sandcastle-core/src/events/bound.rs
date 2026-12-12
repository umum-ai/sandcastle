//! Budget the stored JSON, including string escapes, commas and the marker.
//! Keep the last failure and outcome even when no step can be dropped.

use super::{Event, EventLog, What};

fn size(event: &Event) -> usize {
    serde_json::to_vec(event)
        .expect("an event serializes")
        .len()
        + 1
}

fn shorten(text: &mut String, bytes: usize) {
    if text.len() > bytes {
        let mark = "… [truncated]";
        text.truncate(text.floor_char_boundary(bytes - mark.len()));
        text.push_str(mark);
    }
}

/// Only compact very large records in a log already over budget. Keep
/// links and recovery commands whole or refer to the staging result.
fn compact(event: &mut Event) {
    match &mut event.what {
        What::Started { job, .. } => *job = None,
        What::Ended { job, links, .. } => {
            *job = None;
            links.clear();
        }
        What::Failed(error) => {
            // Even if every input byte needs a six-byte JSON escape,
            // the diagnostic still leaves room for the marker and outcome.
            shorten(&mut error.step, 256);
            shorten(&mut error.message, 16 * 1024);
            shorten(&mut error.excerpt, 4096);
            error.links.retain(|link| link.len() <= 4096);
            error.links.truncate(1);
        }
        What::NeedsAttention(attention) if attention.lock.is_none() => {
            attention.resources.clear();
            attention.message = Some(
                "Details truncated. Check the staging result for recovery instructions.".into(),
            );
        }
        What::AwaitingApproval(approval) => approval.components.clear(),
        _ => {}
    }
}

impl EventLog {
    pub(super) fn bound(&mut self, limit: usize) {
        // A late prepend can move a previous marker. Coalesce all markers,
        // including those read from older recordings.
        let mut dropped = 0_u64;
        self.events.retain(|e| {
            if let What::Truncated { dropped: n } = e.what {
                dropped = dropped.saturating_add(n);
                return false;
            }
            true
        });
        let Some(first) = self.events.first() else {
            return;
        };
        let mut mark = Event {
            at: first.at.clone(),
            what: What::Truncated { dropped },
        };
        // Each size includes a comma. The marker needs none in an empty array.
        let mut total = Self::default().to_vec().len() + size(&mark) - 1;
        let mut failure = None;
        let mut finish = None;
        let mut superseded = None;
        let mut candidates = Vec::new();
        let len = self.events.len();
        for (i, event) in self.events.iter_mut().enumerate() {
            let mut bytes = size(event);
            if bytes > limit / 2 {
                compact(event);
                bytes = size(event);
            }
            total += bytes;
            match event.what {
                What::Failed(_) => failure = Some(i),
                What::Finished { .. } => finish = Some(i),
                What::Superseded { .. } => superseded = Some(i),
                _ => {}
            }
            let middle = i > 0 && i + 2 < len;
            let step = matches!(event.what, What::Started { .. } | What::Ended { .. });
            // Prefer removing middle steps, then other middle events,
            // before touching the first or the two most recent events.
            // An event that cannot fit even alone must go first.
            candidates.push((bytes <= limit, !middle, !step, i, bytes));
        }
        candidates.sort_unstable();
        let mut keep = vec![true; len];
        for (_, _, _, i, bytes) in candidates {
            if total <= limit {
                break;
            }
            if [failure, finish, superseded].contains(&Some(i)) {
                continue;
            }
            keep[i] = false;
            total -= bytes + size(&mark);
            dropped = dropped.saturating_add(1);
            mark.what = What::Truncated { dropped };
            total += size(&mark);
        }
        let mut keep = keep.into_iter();
        self.events
            .retain(|_| keep.next().expect("one flag per event"));
        let after_first = matches!(self.events.first(), Some(e) if !matches!(
            e.what, What::Failed(_) | What::Finished { .. } | What::Superseded { .. }
        ));
        self.events.insert(usize::from(after_first), mark);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        events::{EVENTS_LIMIT, append, events_key, read},
        staging::{StagingError, Status},
        store::{MemStore, Store},
    };

    fn event(what: What) -> Event {
        Event {
            at: "2027-01-15T08:00:00Z".into(),
            what,
        }
    }

    fn failure(message: String) -> Event {
        event(What::Failed(StagingError {
            message,
            step: "probe".into(),
            excerpt: "unexpected response".into(),
            links: vec!["/logs/demo/1/token".into()],
        }))
    }

    #[test]
    fn an_oversized_recovery_command_is_never_partially_displayed() {
        use crate::staging::{Attention, Outside};

        let outside = Outside {
            id: "uid".into(),
            name: "job".into(),
            import: format!("sandcastle import {}", "x".repeat(EVENTS_LIMIT)),
            delete: None,
        };
        let waiting = event(What::NeedsAttention(Attention::outside(vec![outside])));
        let end = event(What::Finished {
            status: Status::NeedsAttention,
        });
        let store = MemStore::default();
        append(&store, "demo", 1, &[waiting, end.clone()]).unwrap();
        let log = read(&store, "demo", 1).unwrap().unwrap();
        let What::NeedsAttention(attention) = &log.events[0].what else {
            panic!("lost attention")
        };
        assert!(attention.resources.is_empty());
        assert!(attention.message.as_ref().unwrap().contains("truncated"));
        assert_eq!(log.events[1].what, What::Truncated { dropped: 0 });
        assert_eq!(log.events[2], end);
        assert!(log.to_vec().len() <= EVENTS_LIMIT);
    }

    #[test]
    fn the_exact_serialized_limit_is_inclusive() {
        let end = event(What::Finished {
            status: Status::Failed,
        });
        let base = EventLog {
            events: vec![failure(String::new()), end.clone()],
        }
        .to_vec()
        .len();
        for bytes in [EVENTS_LIMIT - 1, EVENTS_LIMIT, EVENTS_LIMIT + 1] {
            let store = MemStore::default();
            let failed = failure("x".repeat(bytes - base));
            append(&store, "demo", 1, &[failed.clone(), end.clone()]).unwrap();
            let size = store
                .get(&events_key("demo", 1))
                .unwrap()
                .unwrap()
                .value
                .len();
            let log = read(&store, "demo", 1).unwrap().unwrap();
            if bytes <= EVENTS_LIMIT {
                assert_eq!(size, bytes);
                assert_eq!(log.events, [failed, end.clone()]);
            } else {
                assert!(size <= EVENTS_LIMIT);
                assert_eq!(log.events[0].what, What::Truncated { dropped: 0 });
                let What::Failed(error) = &log.events[1].what else {
                    panic!("lost failure")
                };
                assert!(error.message.ends_with("[truncated]"));
                assert_eq!(error.links, ["/logs/demo/1/token"]);
                assert_eq!(log.events[2], end);
            }
        }
    }
}
