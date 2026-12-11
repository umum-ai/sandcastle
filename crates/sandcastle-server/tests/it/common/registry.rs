//! The registry double: its repositories, the data its storage holds, and
//! the controls and traps a test sets.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    faults::Faults,
    providers::Scan,
};
use sha2::Digest as _;
use tokio::sync::{Notify, oneshot};

use super::{REGISTRY, hex, registry_checks::Checks};

/// The instance's OCI registry, answering as [`REGISTRY`], as `registry:3`
/// does: an artifact is a manifest naming two blobs, a layer (the files of a
/// pushed directory, addressed by a digest of them) and the empty config
/// every artifact shares, in the repository of an incarnation
/// (`sandcastle/<instance>-i/<inc>`); a tag of that repository names one.
/// A push links its blobs in the repository, then stores the manifest and
/// its tag, then answers: an execution killed in between (at `mid-push`)
/// leaves the artifact pushed and its answer lost. A manifest delete drops
/// the manifest with every tag naming it and leaves its blobs linked
/// (fetchable by digest); a blob delete unlinks the blob in that repository
/// only (another repository's link of the same digest stays), also under a
/// live manifest, which then fails to pull; one not linked answers 404,
/// which counts as done. A pull of a manifest the repository does not hold
/// fails as `MANIFEST_UNKNOWN`, one whose layer it no longer links as
/// `BLOB_UNKNOWN`. With `down` it does not answer: every call fails, a push
/// or a pull naming the artifact's reference (with its digest) and the
/// registry. With `push_error`, a push fails while the other calls are
/// answered: [`PushError::Lost`] after it stored the artifact and its tag
/// (the connection closed before the answer), [`PushError::Refused`] before
/// any upload, [`PushError::Interrupted`] after its blobs were uploaded and
/// before its manifest. Before its first upload a push gives its blob
/// digests to the caller. One call can be trapped ([`FakeRegistry::trap`]):
/// delayed on the clock or paused, as a request sent and not yet answered (a
/// delete lands when it is answered, also once its sender is gone), or
/// failed; a trapped push's manifest put was validated (its blobs linked)
/// when it was trapped, as the registry checks them before it writes, and
/// lands when answered, also once its sender is gone, whatever its
/// repository links by then, unless a stop came first: a stop cuts it,
/// nothing stored (`cut <digest>` in the log). A trapped tag write
/// ([`Call::Tag`]) comes after the manifest's data and revision were
/// stored: a stop before it is answered cuts the tag alone, the revision
/// left linked untagged. A tag is written as `registry:3` writes it, its
/// index link (`Repo::index`) first, then its current link (`Repo::tags`),
/// which alone resolves it; a trapped [`Call::Current`] comes between them,
/// and a stop then leaves the index link, which links the manifest as the
/// collector reads links. A delete by digest drops the tags whose current
/// link names it, current and index; one by tag ([`Registry::delete_tag`])
/// drops that tag's both links, the manifest kept.
///
/// Its storage keeps each digest's data (blob or manifest, with its bytes)
/// apart from the links: an upload or a manifest put stores the data, a
/// delete only unlinks, and only [`Registry::free`] deletes data. A digest is
/// linked while any repository (an incarnation's, or a foreign one a test
/// adds) links it as a blob or a manifest. `free` runs the local adapter's
/// collection as the docker double sees it ([`FakeRegistry::docker`]): the
/// gate taken (or an earlier run's kept, once its collector ended), the
/// registry stopped (every call fails as with `down`), a collector that
/// outlives its caller (pausable, [`FakeRegistry::pause_collector`]) checks
/// again and deletes the data still unlinked, the registry started and
/// what it deleted given to `free`'s record, the registry started and
/// probed, the gate released. Its points: `reclaim-after-stop`,
/// `reclaim-after-collect` (the last deletion done, nothing recorded),
/// `reclaim-before-start` (recorded) and `reclaim-after-start` (the registry
/// accepting pushes, nothing reported).
pub struct FakeRegistry {
    pub instance: String,
    pub clock: Arc<ManualClock>,
    pub repos: Arc<Mutex<BTreeMap<String, Repo>>>,
    /// Every blob uploaded, by digest: a layer's files (the config's none).
    pub contents: Mutex<BTreeMap<String, Files>>,
    /// Each layer uploaded, by digest: the gzipped tar the adapter packed
    /// (`sandcastle_core::assets::pack`, links kept as links), which a pull
    /// answers.
    pub layers: Mutex<BTreeMap<String, Vec<u8>>>,
    pub down: Mutex<bool>,
    pub push_error: Mutex<Option<PushError>>,
    /// Every push, by tag, and every pull, by digest.
    pub pushes: Mutex<Vec<String>>,
    pub pulls: Mutex<Vec<String>>,
    /// In order: `pushed <digest>` and, as each delete lands, `deleted
    /// <reference>` or `absent <reference>` (answered 404), and for a blob
    /// `deleted blob <reference>` or `absent blob <reference>`.
    pub log: Arc<Mutex<Vec<String>>>,
    pub trap: Mutex<Option<(Call, Trap)>>,
    /// Signalled when a delayed or paused call starts waiting.
    pub trapped: Arc<Notify>,
    /// The data the storage holds, by digest: its bytes.
    pub stored: Arc<Mutex<BTreeMap<String, u64>>>,
    /// Stopped by a collection: every call fails as with `down`.
    pub stopped: Mutex<bool>,
    /// What the docker double saw of collections, in order: `gate`, `gate
    /// kept`, `stop`, `collector <digests>`, `start`, `probe`, `released`.
    pub docker: Mutex<Vec<String>>,
    /// The kind of the instance's registry gate, while one exists.
    pub gate: Mutex<Option<String>>,
    /// Whether a collector runs.
    pub collecting: Arc<Mutex<bool>>,
    /// The next collector waits for this before it reads anything.
    pub collector_pause: Mutex<Option<oneshot::Receiver<()>>>,
    /// Signalled when a paused collector starts waiting.
    pub collector_paused: Arc<Notify>,
    /// Digests whose links cannot be read, with why; `fail_scan` fails
    /// every scan, `fail_free` the next collection (before anything stops).
    pub unreadable: Mutex<BTreeMap<String, String>>,
    pub fail_scan: Mutex<bool>,
    pub fail_free: Mutex<bool>,
    pub faults: Mutex<Faults>,
    /// The next collection waits for this once it holds the gate, before
    /// it stops anything.
    pub free_pause: Mutex<Option<oneshot::Receiver<()>>>,
    /// Signalled when a paused collection starts waiting.
    pub free_paused: Arc<Notify>,
    /// Every stop so far: a stop cuts the requests in flight, so a trapped
    /// presence check or manifest put that a stop overtook fails as a reset
    /// connection.
    pub stops: Arc<Mutex<u64>>,
    /// The presence checks, the reads of a tag and the pulls, each with what
    /// it meets.
    pub checks: Checks,
    pub finds: Checks,
    pub downloads: Checks,
}

/// A trapped call's wait for its answer, if it is trapped.
type Waiting = Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>;

/// One repository of the registry.
#[derive(Debug, Clone, Default)]
pub struct Repo {
    /// Each manifest by digest: the blobs it names, layer and config.
    pub manifests: BTreeMap<String, [String; 2]>,
    /// Each tag's current link: what it resolves to.
    pub tags: BTreeMap<String, String>,
    /// Each tag's index link, written before its current link.
    pub index: BTreeMap<String, String>,
    /// The blobs linked here, fetchable by digest.
    pub blobs: BTreeSet<String>,
}

/// An artifact's files: path → contents.
pub type Files = BTreeMap<String, Vec<u8>>;

/// The digest of the empty config every artifact shares, `{}`.
pub fn empty_config() -> String {
    format!("sha256:{}", hex(&sha2::Sha256::digest(b"{}")))
}

#[derive(Clone, Copy)]
#[allow(
    dead_code,
    reason = "only the server's tests construct its variants; the CLI's tests, which include this file, do not"
)]
pub enum PushError {
    Lost,
    Refused,
    Interrupted,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Call {
    /// A push's manifest put, after its blobs.
    Push,
    /// A push's tag write, after its manifest's revision and its link (as
    /// `registry:3` writes them): a stop then cuts the tag alone.
    Tag,
    /// A push's current link of its tag, after the tag's index link.
    Current,
    Delete,
    DeleteBlob,
    Contains,
}

#[allow(
    dead_code,
    reason = "only the server's tests construct its variants; the CLI's tests, which include this file, do not"
)]
pub enum Trap {
    /// Answered (and, for a delete, landed) this long after it was sent,
    /// on the clock.
    Delay(Duration),
    /// Answered once the test sends (or drops the sender).
    Pause(oneshot::Receiver<()>),
    /// Fails, as a registry answering 500.
    Fail,
}

impl FakeRegistry {
    pub fn new(instance: &str, clock: Arc<ManualClock>) -> Self {
        Self {
            instance: instance.into(),
            clock,
            repos: Arc::default(),
            contents: Mutex::default(),
            layers: Mutex::default(),
            down: Mutex::default(),
            push_error: Mutex::default(),
            pushes: Mutex::default(),
            pulls: Mutex::default(),
            log: Arc::default(),
            trap: Mutex::default(),
            trapped: Arc::default(),
            stored: Arc::default(),
            stopped: Mutex::default(),
            docker: Mutex::default(),
            gate: Mutex::default(),
            collecting: Arc::default(),
            collector_pause: Mutex::default(),
            collector_paused: Arc::default(),
            unreadable: Mutex::default(),
            fail_scan: Mutex::default(),
            fail_free: Mutex::default(),
            faults: Mutex::default(),
            free_pause: Mutex::default(),
            free_paused: Arc::default(),
            stops: Arc::default(),
            checks: Checks::default(),
            finds: Checks::default(),
            downloads: Checks::default(),
        }
    }

    pub(super) fn saw(&self, what: impl Into<String>) {
        self.docker.lock().unwrap().push(what.into());
    }

    /// What the storage holds of `digests`, every link of every repository
    /// read.
    pub(super) fn scan(
        repos: &BTreeMap<String, Repo>,
        stored: &BTreeMap<String, u64>,
        digests: &[String],
    ) -> Scan {
        let mut scan = Scan::default();
        for d in digests {
            let linked = repos.values().any(|r| {
                let indexed = r.index.values().any(|i| i == d);
                r.blobs.contains(d) || r.manifests.contains_key(d) || indexed
            });
            if linked {
                scan.linked.insert(d.clone());
            } else if let Some(bytes) = stored.get(d) {
                scan.unlinked.insert(d.clone(), *bytes);
            }
        }
        scan
    }

    pub(super) fn unresolved(&self, scan: &mut Scan) -> anyhow::Result<()> {
        if *self.fail_scan.lock().unwrap() {
            anyhow::bail!("the collector's check: find: permission denied");
        }
        for (d, why) in self.unreadable.lock().unwrap().iter() {
            if scan.unlinked.remove(d).is_some() | scan.linked.remove(d) {
                scan.unresolved.insert(d.clone(), why.clone());
            }
        }
        Ok(())
    }

    /// The collector: waits while paused, then checks again and deletes the
    /// data of what is still unlinked. It outlives its caller.
    pub(super) fn collector(&self, digests: &[String]) -> tokio::task::JoinHandle<Scan> {
        let pause = self.collector_pause.lock().unwrap().take();
        let (paused, collecting) = (self.collector_paused.clone(), self.collecting.clone());
        let (repos, stored) = (self.repos.clone(), self.stored.clone());
        let unreadable = self.unreadable.lock().unwrap().clone();
        let digests = digests.to_vec();
        *collecting.lock().unwrap() = true;
        tokio::spawn(async move {
            if let Some(pause) = pause {
                paused.notify_one();
                let _ = pause.await;
            }
            let repos = repos.lock().unwrap().clone();
            let mut stored = stored.lock().unwrap();
            let mut scan = Self::scan(&repos, &stored, &digests);
            for d in unreadable.keys() {
                if scan.unlinked.remove(d).is_some() | scan.linked.remove(d) {
                    scan.unresolved.insert(d.clone(), "unreadable".into());
                }
            }
            for d in scan.unlinked.keys() {
                stored.remove(d);
            }
            drop(stored);
            *collecting.lock().unwrap() = false;
            scan
        })
    }

    pub(super) fn store_data(&self, digest: &str, bytes: usize) {
        let mut stored = self.stored.lock().unwrap();
        stored.insert(digest.into(), bytes as u64);
    }

    pub(super) fn trapped(&self, call: Call) -> Option<Trap> {
        let mut trap = self.trap.lock().unwrap();
        match trap.take() {
            Some((c, t)) if c == call => Some(t),
            other => {
                *trap = other;
                None
            }
        }
    }

    /// The repository of `inc`, as it is now.
    pub fn repo(&self, inc: &str) -> Repo {
        let repos = self.repos.lock().unwrap();
        repos.get(inc).cloned().unwrap_or_default()
    }

    /// Whether the repository of `inc` holds the manifest `digest`.
    pub fn holds(&self, inc: &str, digest: &str) -> bool {
        self.repo(inc).manifests.contains_key(digest)
    }

    /// The files of the artifact `digest` of `inc`, when it pulls whole.
    pub fn files(&self, inc: &str, digest: &str) -> Option<Files> {
        let layer = self.layer_of(inc, digest)?;
        self.contents.lock().unwrap().get(&layer).cloned()
    }

    /// The digest of the layer of the artifact `digest` of `inc`, while the
    /// repository holds the artifact and links both its blobs.
    pub fn layer_of(&self, inc: &str, digest: &str) -> Option<String> {
        let repo = self.repo(inc);
        let [layer, config] = repo.manifests.get(digest)?;
        (repo.blobs.contains(layer) && repo.blobs.contains(config)).then(|| layer.clone())
    }

    /// The digest the tag `tag` of `inc` names.
    pub fn tagged(&self, inc: &str, tag: &str) -> Option<String> {
        self.repo(inc).tags.get(tag).cloned()
    }

    pub(super) fn refused(&self, what: &str) -> anyhow::Result<()> {
        if *self.down.lock().unwrap() || *self.stopped.lock().unwrap() {
            anyhow::bail!(
                "{what} the registry {REGISTRY}: error sending request: Connection refused (os error 111)"
            );
        }
        Ok(())
    }

    pub(super) fn repository(&self, inc: &str) -> String {
        format!("sandcastle/{}-i/{inc}", self.instance)
    }

    /// Waits as `call`'s trap says; `Err` when it is to fail.
    pub(super) fn wait(&self, call: Call) -> Result<Waiting, ()> {
        Ok(match self.trapped(call) {
            Some(Trap::Fail) => return Err(()),
            Some(Trap::Delay(by)) => {
                let clock = self.clock.clone();
                Some(Box::pin(async move { clock.sleep(by).await }))
            }
            Some(Trap::Pause(wait)) => Some(Box::pin(async move {
                let _ = wait.await;
            })),
            None => None,
        })
    }

    /// A delete sent: it lands when answered, its sender alive or not.
    pub(super) async fn land(
        &self,
        call: Call,
        at: &str,
        change: impl FnOnce() -> bool + Send + 'static,
        logged: String,
    ) -> anyhow::Result<()> {
        let Ok(wait) = self.wait(call) else {
            anyhow::bail!("{at} the registry {REGISTRY}: 500 Internal Server Error");
        };
        let (log, trapped) = (self.log.clone(), self.trapped.clone());
        let land = async move {
            if let Some(wait) = wait {
                trapped.notify_one();
                wait.await;
            }
            let found = change();
            let what = if found { "deleted" } else { "absent" };
            log.lock().unwrap().push(format!("{what} {logged}"));
        };
        tokio::spawn(land).await?;
        Ok(())
    }

    pub fn change<T>(&self, inc: &str, change: impl FnOnce(&mut Repo) -> T) -> T {
        change(self.repos.lock().unwrap().entry(inc.into()).or_default())
    }
}
