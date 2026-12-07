//! The reads of a staging: its result block, its logs, a tool's full output,
//! and the wait for a settled result.

use std::time::Duration;

use crate::{
    events::{self, StagingLogs},
    logs,
    staging::{MAX_WAIT_SECONDS, ResultBlock},
};

use super::{OpError, Ops, POLL, errors::err, read, superseded};

impl Ops {
    /// The result block of the staging's latest seq.
    ///
    /// # Errors
    ///
    /// With `no_config` while nothing is approved, `not_found` for no such
    /// staging, or when the Store fails.
    pub fn get(&self, name: &str) -> Result<ResultBlock, OpError> {
        self.config()?;
        match read(&*self.store, name)? {
            Some((_, journal)) => Ok(journal.result),
            None => Err(err("not_found", format!("no staging {name}"))),
        }
    }

    /// The events log of a seq of the staging, as far as its run has got.
    ///
    /// # Errors
    ///
    /// With `no_config` while nothing is approved, `not_found` for no such staging
    /// or seq, or when the Store fails.
    pub fn logs(&self, name: &str, seq: u64) -> Result<StagingLogs, OpError> {
        self.config()?;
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
    ///
    /// # Errors
    ///
    /// When the Store fails.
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
    ///
    /// # Errors
    ///
    /// With `no_config` while nothing is approved, `invalid_timeout` above
    /// `MAX_WAIT_SECONDS`, `not_found` for no such staging or seq, or when the
    /// Store fails.
    pub async fn wait(
        &self,
        name: &str,
        seq: u64,
        timeout_seconds: u64,
    ) -> Result<ResultBlock, OpError> {
        self.config()?;
        if timeout_seconds > MAX_WAIT_SECONDS {
            return Err(err(
                "invalid_timeout",
                format!("{timeout_seconds}s is above {MAX_WAIT_SECONDS}s"),
            ));
        }
        let deadline = self.clock.now() + Duration::from_secs(timeout_seconds);
        let mut changes = self.store.changes();
        loop {
            if let Some(changes) = &mut changes {
                changes.borrow_and_update();
            }
            let journal = read(&*self.store, name)?;
            let Some((_, journal)) = journal.filter(|(_, j)| (1..=j.result.seq).contains(&seq))
            else {
                return Err(err(
                    "not_found",
                    format!("no staging {name} with seq {seq}"),
                ));
            };
            if journal.superseded.contains(&seq) {
                return Ok(superseded(name, seq));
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
            // a write the Store tells of ends the sleep early
            let written = async {
                match &mut changes {
                    Some(changes) => {
                        let _ = changes.changed().await;
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = self.clock.sleep(POLL.min(deadline.saturating_sub(now))) => {}
                () = written => {}
            }
        }
    }
}
