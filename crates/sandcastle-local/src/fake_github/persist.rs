//! The fake's kept state ([`Repos::with_state`]): what it records, kept
//! across a restart. Everything a request or a delivery changes (the
//! comments and their deliveries, the PRs created, the issues opened and
//! pinned, the states of issues and PRs, the commit statuses, the commits
//! pushed, made by a merge and created, the trees and test merges shown and
//! their holds, the branches moved and the moves armed, the moved default
//! branches, the roots example's slow apply, the user and installation tokens with their requests and
//! revocations, the armed revocation, the switches, the App's delivery log, the Apps made of a manifest)
//! is one record, [`KEY`], of a [`Store`]: a directory's
//! ([`crate::store::FsStore`]), or a bucket's on the Google Cloud stand.
//!
//! The record, not the memory, is the state: Cloud Run replaces the fake's
//! instance at will and may start the new one while the old one still
//! serves, both on that bucket. So each change is a transaction: the fake
//! reads the record into memory, makes the change (it answers a request, or
//! logs a delivery attempt) and writes the record only if its generation is
//! still the one it read. When another process wrote it meanwhile, the
//! change is dropped and made again on what that process wrote: no
//! acknowledged change is lost, and each id (a comment's, a token's, a
//! delivery's) is given once. A request's webhook deliveries are sent once
//! its change is written, and only then. A process makes one change at a
//! time. A Store that fails (Cloud Storage answers 429 to more than about
//! one write a second of one object) is tried again after a wait, doubled
//! each time; then a request is answered 503.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use sandcastle_core::store::{Store, StoreError};
use serde::{Deserialize, Serialize};

use super::{
    Repos,
    comments::{Comment, Comments},
    git::Git,
    hook_log::Entry,
    manifest::Made,
    oauth::Oauth,
    opened::Opened,
    refs::Refs,
    repos::Branch,
    slow::Slow,
    states::{Created, Status},
    statuses::CommitStatus,
    tokens::{Record, Tokens},
};

/// The record of the state, in the Store.
pub(super) const KEY: &str = "state.json";

/// How often a change is tried again after the Store failed.
const RETRIES: u32 = 5;

/// The first wait before a try again, doubled each time.
pub(super) const BACKOFF: Duration = Duration::from_millis(500);

/// A map of a key that is no string, as JSON holds it: the list of its
/// pairs.
pub(super) mod pairs {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(in crate::fake_github) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        to.collect_seq(map)
    }

    pub(in crate::fake_github) fn deserialize<'de, K, V, D>(
        from: D,
    ) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::deserialize(from)?.into_iter().collect())
    }
}

/// A file's bytes, as JSON holds them: base64.
pub(super) mod bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(in crate::fake_github) fn serialize<S: Serializer>(
        bytes: &[u8],
        to: S,
    ) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(bytes))
    }

    pub(in crate::fake_github) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Vec<u8>, D::Error> {
        STANDARD
            .decode(String::deserialize(from)?)
            .map_err(D::Error::custom)
    }
}

/// Everything the fake records, as [`KEY`] holds it.
///
/// shortcut: each commit pushed and each PR merged holds its whole tree, a
/// few KiB on the stand. Name the trees by their SHA if a stand serves big
/// ones.
#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    moved: BTreeMap<String, String>,
    #[serde(with = "pairs")]
    pushes: BTreeMap<(String, String), Vec<Branch>>,
    #[serde(with = "pairs")]
    forwarded: BTreeMap<(String, String), String>,
    git: Git,
    refs: Refs,
    slow: Slow,
    /// Repository → number → status.
    states: BTreeMap<String, BTreeMap<u64, Status>>,
    /// The PRs created, in the order created.
    #[serde(default)]
    pulls: Vec<Created>,
    issues: Opened,
    statuses: Vec<CommitStatus>,
    user_tokens: HashMap<String, String>,
    comments: Vec<Comment>,
    next_id: u64,
    deliveries: HashMap<u64, String>,
    writes_refused: bool,
    reads_refused: bool,
    tokens: Record,
    hook_log: Vec<Entry>,
    /// The Apps made of a manifest.
    #[serde(default)]
    made: Vec<Made>,
}

/// The state's parts and where they are kept.
pub(super) struct Persist {
    store: Arc<dyn Store>,
    repos: Arc<Repos>,
    oauth: Arc<Oauth>,
    comments: Arc<Comments>,
    tokens: Arc<Tokens>,
    /// The state of a fake that recorded nothing: memory's while the Store
    /// holds no record.
    fresh: Vec<u8>,
    /// The change this process makes now.
    turn: tokio::sync::Mutex<()>,
}

impl Persist {
    /// The state of `store` restored into the parts, and kept there from
    /// now on, the delivery log's attempts included.
    ///
    /// # Panics
    ///
    /// When the state cannot be read: a fake that forgot it would serve a
    /// walk that lost its tokens and log.
    pub(super) fn start(
        store: Arc<dyn Store>,
        repos: Arc<Repos>,
        oauth: Arc<Oauth>,
        comments: Arc<Comments>,
        tokens: Arc<Tokens>,
    ) -> Arc<Self> {
        let mut persist = Self {
            store,
            repos,
            oauth,
            comments,
            tokens,
            fresh: Vec::new(),
            turn: tokio::sync::Mutex::default(),
        };
        persist.fresh = persist.state();
        if let Err(e) = persist.load() {
            panic!("the fake's state ({KEY}): {e:#}");
        }
        let persist = Arc::new(persist);
        let _ = persist.comments.log.persist.set(Arc::downgrade(&persist));
        persist
    }

    /// Memory's state, as the record holds it.
    fn state(&self) -> Vec<u8> {
        serde_json::to_vec(&self.snapshot()).expect("the state as JSON")
    }

    fn snapshot(&self) -> Snapshot {
        let mut states = BTreeMap::<_, BTreeMap<_, _>>::new();
        for ((repo, n), status) in self.repos.states.0.lock().unwrap().iter() {
            states
                .entry(repo.clone())
                .or_default()
                .insert(*n, status.clone());
        }
        Snapshot {
            moved: self.repos.moved.lock().unwrap().clone(),
            pushes: self.repos.pushes.lock().unwrap().clone(),
            forwarded: self.repos.forwarded.lock().unwrap().clone(),
            git: self.repos.git.lock().unwrap().clone(),
            refs: self.repos.refs.lock().unwrap().clone(),
            slow: self.repos.slow.lock().unwrap().clone(),
            states,
            pulls: self.repos.states.created(),
            issues: self.repos.states.2.lock().unwrap().clone(),
            statuses: self.repos.statuses.lock().unwrap().clone(),
            user_tokens: self.oauth.tokens.lock().unwrap().clone(),
            comments: self.comments.posted.lock().unwrap().clone(),
            next_id: self.comments.next_id.load(Ordering::SeqCst),
            deliveries: self.comments.deliveries.lock().unwrap().clone(),
            writes_refused: self.comments.refused(),
            reads_refused: self.tokens.reads_refused(),
            tokens: self.tokens.record.lock().unwrap().clone(),
            hook_log: self.comments.log.entries.lock().unwrap().clone(),
            made: self.tokens.made.lock().unwrap().clone(),
        }
    }

    /// Puts `s` in memory, in place of what memory holds.
    fn restore(&self, s: Snapshot) {
        self.repos.states.restore_created(s.pulls);
        *self.repos.states.2.lock().unwrap() = s.issues;
        *self.repos.statuses.lock().unwrap() = s.statuses;
        *self.repos.pushes.lock().unwrap() = s.pushes;
        *self.repos.forwarded.lock().unwrap() = s.forwarded;
        *self.repos.git.lock().unwrap() = s.git;
        *self.repos.refs.lock().unwrap() = s.refs;
        *self.repos.slow.lock().unwrap() = s.slow;
        let states = (s.states.into_iter())
            .flat_map(|(repo, all)| all.into_iter().map(move |(n, s)| ((repo.clone(), n), s)));
        *self.repos.states.0.lock().unwrap() = states.collect();
        *self.repos.moved.lock().unwrap() = s.moved;
        *self.oauth.tokens.lock().unwrap() = s.user_tokens;
        *self.comments.posted.lock().unwrap() = s.comments;
        self.comments.next_id.store(s.next_id, Ordering::SeqCst);
        *self.comments.deliveries.lock().unwrap() = s.deliveries;
        let writes = &self.comments.writes_refused;
        writes.store(s.writes_refused, Ordering::SeqCst);
        let reads = &self.tokens.reads_refused;
        reads.store(s.reads_refused, Ordering::SeqCst);
        *self.tokens.record.lock().unwrap() = s.tokens;
        *self.comments.log.entries.lock().unwrap() = s.hook_log;
        *self.tokens.made.lock().unwrap() = s.made;
    }

    /// Puts the record's state in memory (the fresh one while there is no
    /// record); returns its generation (0: none) and memory's state now.
    fn load(&self) -> anyhow::Result<(u64, Vec<u8>)> {
        let (generation, value) = match self.store.get(KEY)? {
            Some(record) => (record.generation, record.value),
            None => (0, self.fresh.clone()),
        };
        self.restore(serde_json::from_slice(&value)?);
        Ok((generation, self.state()))
    }

    /// Writes memory's state over the record at `generation` if it changed
    /// from `was`: `false` when another process wrote the record since.
    fn commit(&self, (generation, was): (u64, Vec<u8>)) -> anyhow::Result<bool> {
        let state = self.state();
        if state == was {
            return Ok(true);
        }
        match self.store.put(KEY, &state, generation) {
            Ok(_) => Ok(true),
            Err(StoreError::Conflict(_)) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Waits on the fake's clock before the next try, after the failure
    /// `e` of the try `tries` counts; `e` when no try is left.
    async fn again(&self, tries: &mut u32, e: anyhow::Error) -> anyhow::Result<()> {
        if *tries == RETRIES {
            return Err(e);
        }
        eprintln!("could not keep the fake's state, trying again: {e:#}");
        self.comments.clock.sleep(BACKOFF * 2u32.pow(*tries)).await;
        *tries += 1;
        Ok(())
    }

    /// Makes `change` a transaction (see [`super::persist`]). A state that
    /// cannot be read or written after the last try is said on stderr (the
    /// fake's log), and the change is not kept.
    pub(super) async fn apply(&self, change: impl Fn()) {
        let _turn = self.turn.lock().await;
        let mut tries = 0;
        loop {
            let read = self.load();
            change();
            match read.and_then(|read| self.commit(read)) {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => {
                    if let Err(e) = self.again(&mut tries, e).await {
                        return eprintln!("could not keep the fake's state: {e:#}");
                    }
                }
            }
        }
    }
}

/// The layer that makes each request a transaction (see
/// [`super::persist`]): a request answered on a state that another process
/// replaced meanwhile is answered again on the new one, and only the answer
/// whose change is written is given, with its deliveries. A state that
/// cannot be read or written is a 503.
pub(super) async fn layer(
    State(persist): State<Arc<Persist>>,
    request: Request,
    next: Next,
) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, usize::MAX).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let _turn = persist.turn.lock().await;
    let log = &persist.comments.log;
    let mut tries = 0;
    loop {
        let written = match persist.load() {
            Ok(read) => {
                log.hold();
                let request = Request::from_parts(parts.clone(), Body::from(body.clone()));
                let response = next.clone().run(request).await;
                let written = persist.commit(read);
                log.release(matches!(written, Ok(true)));
                written.map(|written| written.then_some(response))
            }
            Err(e) => Err(e),
        };
        match written {
            Ok(Some(response)) => return response,
            Ok(None) => {}
            Err(e) => {
                if let Err(e) = persist.again(&mut tries, e).await {
                    return unavailable(&e);
                }
            }
        }
    }
}

fn unavailable(e: &anyhow::Error) -> Response {
    eprintln!("could not keep the fake's state: {e:#}");
    let message = format!("the fake's state: {e:#}");
    (StatusCode::SERVICE_UNAVAILABLE, message).into_response()
}
