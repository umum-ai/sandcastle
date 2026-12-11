//! The guards of one admitter per receipt and one launcher per lease, and what
//! an attempt, a lease's execution or its end came to.

use std::{collections::BTreeSet, pin::pin, sync::Mutex};

/// The request ids being admitted now in this `serve`, so that each receipt
/// has one admitter at a time (the request, a retry of its id, the pass at
/// start, the tick) and one verdict. A mark lives as long as its admitter's
/// future, also one dropped mid-way (the client gone): the tick then admits
/// the receipt.
#[derive(Default)]
pub struct Admitting {
    ids: Mutex<BTreeSet<String>>,
    released: tokio::sync::Notify,
}

pub struct Mark<'a>(&'a Admitting, String);

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        self.0.ids.lock().unwrap().remove(&self.1);
        self.0.released.notify_waiters();
    }
}

impl Admitting {
    pub(crate) fn try_mark(&self, id: &str) -> Option<Mark<'_>> {
        let mut ids = self.ids.lock().unwrap();
        ids.insert(id.to_owned()).then(|| Mark(self, id.to_owned()))
    }

    /// Waits while another admitter holds the mark of `id`.
    pub(crate) async fn mark(&self, id: &str) -> Mark<'_> {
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

/// The launches in flight in this process, by launch key: a lease this
/// process claimed and has no holder yet is in flight while its launch's
/// future lives (a dropped one, the client gone, launched nothing more).
#[derive(Default)]
pub(super) struct Launching(Mutex<BTreeSet<String>>);

pub(super) struct Launch<'a>(&'a Launching, String);

impl Drop for Launch<'_> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(&self.1);
    }
}

impl Launching {
    pub(super) fn begin(&self, key: &str) -> Launch<'_> {
        self.0.lock().unwrap().insert(key.to_owned());
        Launch(self, key.to_owned())
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.0.lock().unwrap().contains(key)
    }
}

/// Why an attempt made nothing: its build or push failed, or its push's fate
/// is unknown (the claim stays, for whoever takes it over to find by tag).
pub(super) enum Made {
    Failed(anyhow::Error),
    Unknown(anyhow::Error),
}

/// What became of the execution of a staging's lease.
pub(super) enum Found {
    /// It lives, or its launch is in flight.
    Live,
    /// Launched, its launcher died before recording it: it lives, with this id.
    Unrecorded(String),
    /// The execution with this id died (also one that died before anyone
    /// recorded it): its start is used.
    Dead(String),
    /// Its launch began and no execution of it is known (none was spawned,
    /// or one died before anyone recorded its id): its start is used.
    Lost,
    /// Never launched (its launcher died first): its start is not used.
    Unlaunched,
}

/// How the lease of an ended execution ended: whether its start is used.
pub(super) enum Ended {
    /// Its execution, with this id, died.
    Dead(String),
    /// Its launch began and nothing recorded an execution of it.
    Lost,
    /// Its launch never began: the same start is launched again.
    Unlaunched,
}
