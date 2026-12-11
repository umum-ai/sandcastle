//! GitHub does not retry failed webhooks automatically. Each reconciler
//! pass requests redelivery while the failures remain in the App's log.

use std::{collections::BTreeMap, time::Duration};

use super::Ops;

/// How far back the log is read: the three days GitHub keeps and
/// redelivers.
const REDELIVERY_WINDOW: Duration = Duration::from_hours(72);

/// What the log shows of one `guid`: its newest failed entry, and whether
/// any attempt was delivered.
#[derive(Default)]
struct Attempts {
    failed: Option<u64>,
    delivered: bool,
}

impl Ops {
    /// Reads the App's delivery log back to [`REDELIVERY_WINDOW`] before the
    /// clock's now, across its pages (stopping at the first older entry),
    /// and asks GitHub, once each, to redeliver every `guid` with a failed
    /// attempt and none delivered: its newest failed entry. One line each.
    /// A log that cannot be read fails the step, nothing redelivered; a
    /// redelivery refused is reported and the others go on.
    pub(super) async fn redeliver(&self, done: &mut Vec<String>) -> anyhow::Result<()> {
        let Some(hooks) = &self.hooks else {
            return Ok(());
        };
        let since = self.clock.now().saturating_sub(REDELIVERY_WINDOW);
        let mut by_guid: BTreeMap<String, Attempts> = BTreeMap::new();
        let mut next: Option<String> = None;
        'pages: loop {
            let page = self.bounded("the App's delivery log", hooks.page(next.as_deref()));
            let page = page.await?;
            for entry in page.deliveries {
                if entry.delivered_at < since {
                    break 'pages;
                }
                let attempts = by_guid.entry(entry.guid).or_default();
                attempts.delivered |= entry.delivered;
                // newest first: the first failure seen is the newest
                if !entry.delivered && attempts.failed.is_none() {
                    attempts.failed = Some(entry.id);
                }
            }
            match page.next {
                Some(cursor) => next = Some(cursor),
                None => break,
            }
        }
        let mut owed: Vec<(u64, String)> = by_guid
            .into_iter()
            .filter(|(_, a)| !a.delivered)
            .filter_map(|(guid, a)| a.failed.map(|id| (id, guid)))
            .collect();
        owed.sort_unstable();
        for (id, guid) in owed {
            match self.bounded("a redelivery", hooks.redeliver(id)).await {
                Ok(()) => done.push(format!("redelivered GitHub's delivery {guid}")),
                Err(e) => eprintln!("redelivery of GitHub's delivery {guid}: {e:#}"),
            }
        }
        Ok(())
    }
}
