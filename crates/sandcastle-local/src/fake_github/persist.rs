//! The fake's state directory ([`Repos::with_state_dir`]): what it records,
//! kept across a restart. Everything a request or a delivery changes (the
//! comments and their deliveries, the states of issues and PRs, the pushes,
//! the moved default branches, the user and installation tokens with their
//! requests, the switches, the App's delivery log) is one file,
//! `state.json`, written after every request and every logged delivery
//! attempt that changed it: to a file beside it, then renamed over it, so
//! that a reader finds the last whole state.
//!
//! The file, not the memory, is the state: Cloud Run replaces the fake's
//! instance at will and may start the new one while the old one still
//! serves, both on the bucket the Google Cloud stand mounts. So the fake
//! reads the file before each request and before each write, and when
//! another process wrote it since this one last read or wrote it, merges
//! the two ([`merge`]) instead of writing its own over it: a token, a
//! comment or a move one instance acknowledged is known to the other's next
//! request, and kept by its writes.
//! shortcut: two processes that write at the same moment (between one's
//! read and its rename) still lose the first write, and a delivery log
//! entry logged by both at once has its id twice; a lock on the file would
//! close that, which Cloud Storage FUSE does not give.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, atomic::Ordering},
};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Repos,
    comments::{Comment, Comments},
    hook_log::Entry,
    oauth::Oauth,
    states::Status,
    tokens::{Record, Tokens},
};

/// The file of the state, in the state directory.
pub(super) const FILE: &str = "state.json";

/// Everything the fake records, as `state.json` holds it. Every map is a
/// JSON object, so that [`merge`] matches its entries by key.
#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    moved: BTreeMap<String, String>,
    /// Repository → branch → count: the pushes are made again on a restore,
    /// each the same commit as before.
    pushes: BTreeMap<String, BTreeMap<String, usize>>,
    /// Repository → number → status.
    states: BTreeMap<String, BTreeMap<u64, Status>>,
    user_tokens: HashMap<String, String>,
    comments: Vec<Comment>,
    next_id: u64,
    deliveries: HashMap<u64, String>,
    writes_refused: bool,
    reads_refused: bool,
    tokens: Record,
    hook_log: Vec<Entry>,
}

/// The state's parts and where they are kept.
pub(super) struct Persist {
    file: PathBuf,
    repos: Arc<Repos>,
    oauth: Arc<Oauth>,
    comments: Arc<Comments>,
    tokens: Arc<Tokens>,
    /// The file's text as this process last read or wrote it: the base of a
    /// merge; also what keeps two syncs of this process from crossing.
    base: Mutex<String>,
}

impl Persist {
    /// The state of `dir` restored into the parts, and kept there from now
    /// on, the delivery log's attempts included.
    ///
    /// # Panics
    ///
    /// When the directory cannot be made or its state cannot be read: a fake
    /// that forgot it would serve a walk that lost its tokens and log.
    pub(super) fn start(
        dir: &Path,
        repos: Arc<Repos>,
        oauth: Arc<Oauth>,
        comments: Arc<Comments>,
        tokens: Arc<Tokens>,
    ) -> Arc<Self> {
        let file = dir.join(FILE);
        fs::create_dir_all(dir)
            .unwrap_or_else(|e| panic!("the state under {}: {e}", dir.display()));
        let persist = Arc::new(Self {
            file,
            repos,
            oauth,
            comments,
            tokens,
            base: Mutex::default(),
        });
        // the fresh memory is the base: whatever the file holds is taken
        let mut base = persist.base.lock().unwrap();
        *base = serde_json::to_string(&persist.snapshot()).expect("the state as JSON");
        persist
            .sync(&mut base, false)
            .unwrap_or_else(|e| panic!("the state in {}: {e}", persist.file.display()));
        drop(base);
        let weak = Arc::downgrade(&persist);
        let logged = move || {
            if let Some(persist) = weak.upgrade() {
                persist.save(true);
            }
        };
        let _ = persist.comments.log.logged.set(Box::new(logged));
        persist
    }

    fn snapshot(&self) -> Snapshot {
        let mut pushes = BTreeMap::<_, BTreeMap<_, _>>::new();
        for ((repo, branch), commits) in self.repos.pushes.lock().unwrap().iter() {
            let counts = pushes.entry(repo.clone()).or_default();
            counts.insert(branch.clone(), commits.len());
        }
        let mut states = BTreeMap::<_, BTreeMap<_, _>>::new();
        for ((repo, n), status) in self.repos.states.0.lock().unwrap().iter() {
            states.entry(repo.clone()).or_default().insert(*n, *status);
        }
        Snapshot {
            moved: self.repos.moved.lock().unwrap().clone(),
            pushes,
            states,
            user_tokens: self.oauth.tokens.lock().unwrap().clone(),
            comments: self.comments.posted.lock().unwrap().clone(),
            next_id: self.comments.next_id.load(Ordering::SeqCst),
            deliveries: self.comments.deliveries.lock().unwrap().clone(),
            writes_refused: self.comments.refused(),
            reads_refused: self.tokens.reads_refused(),
            tokens: self.tokens.record.lock().unwrap().clone(),
            hook_log: self.comments.log.entries.lock().unwrap().clone(),
        }
    }

    /// Puts `s` in memory; what memory holds beyond it (a push) stays.
    fn restore(&self, s: Snapshot) {
        *self.repos.moved.lock().unwrap() = s.moved;
        for (repo, branches) in s.pushes {
            for (branch, count) in branches {
                let pull = super::PULLS
                    .iter()
                    .find(|p| p.repo == repo && p.head == branch);
                let key = (repo.clone(), branch);
                let made = || {
                    self.repos
                        .pushes
                        .lock()
                        .unwrap()
                        .get(&key)
                        .map_or(0, Vec::len)
                };
                while let Some(pull) = pull.filter(|_| made() < count) {
                    self.repos.push(pull);
                }
            }
        }
        let states = (s.states.into_iter())
            .flat_map(|(repo, all)| all.into_iter().map(move |(n, s)| ((repo.clone(), n), s)));
        *self.repos.states.0.lock().unwrap() = states.collect();
        *self.oauth.tokens.lock().unwrap() = s.user_tokens;
        *self.comments.posted.lock().unwrap() = s.comments;
        self.comments.next_id.fetch_max(s.next_id, Ordering::SeqCst);
        *self.comments.deliveries.lock().unwrap() = s.deliveries;
        let writes = &self.comments.writes_refused;
        writes.store(s.writes_refused, Ordering::SeqCst);
        let reads = &self.tokens.reads_refused;
        reads.store(s.reads_refused, Ordering::SeqCst);
        *self.tokens.record.lock().unwrap() = s.tokens;
        *self.comments.log.entries.lock().unwrap() = s.hook_log;
    }

    /// Takes into memory what another process wrote to the file since this
    /// one last read or wrote it, merged with what this one changed since
    /// ([`merge`]); then, with `write`, writes the state if it differs from
    /// the file.
    fn sync(&self, base: &mut MutexGuard<'_, String>, write: bool) -> anyhow::Result<()> {
        let theirs = match fs::read_to_string(&self.file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read?,
        };
        let mine = serde_json::to_value(self.snapshot())?;
        // no file yet, or none written since: this process's state is all
        let state = if theirs.is_empty() || theirs == **base {
            mine
        } else {
            let was = serde_json::from_str(base)?;
            let merged = merge(was, mine.clone(), serde_json::from_str(&theirs)?);
            if merged != mine {
                self.restore(serde_json::from_value(merged.clone())?);
            }
            **base = theirs;
            merged
        };
        let text = serde_json::to_string(&state)?;
        if write && text != **base {
            let partial = self.file.with_extension("json.partial");
            fs::write(&partial, &text)?;
            fs::rename(&partial, &self.file)?;
            **base = text;
        }
        Ok(())
    }

    /// [`Self::sync`]; a failure is said on stderr (the fake's log), and
    /// the next sync tries again.
    pub(super) fn save(&self, write: bool) {
        let mut base = self.base.lock().unwrap();
        if let Err(e) = self.sync(&mut base, write) {
            eprintln!("could not keep the state in {}: {e}", self.file.display());
        }
    }
}

/// The three-way merge of `theirs` (the file as another process left it)
/// into `mine` (this process's state), both changed from `base` (the file
/// as this process last saw it). A side unchanged from the base takes the
/// other's; objects merge key by key; lists only grow, so their first
/// elements merge one by one and the elements each side added follow, this
/// side's first (so that an index this process holds stays its own); where
/// both changed one value, this side's wins.
fn merge(base: Value, mine: Value, theirs: Value) -> Value {
    if mine == base {
        return theirs;
    }
    if theirs == base {
        return mine;
    }
    match (base, mine, theirs) {
        (base, Value::Object(mut mine), Value::Object(theirs)) => {
            let mut base = match base {
                Value::Object(base) => base,
                _ => serde_json::Map::new(),
            };
            for (key, their) in theirs {
                let was = base.remove(&key).unwrap_or(Value::Null);
                let my = mine.remove(&key).unwrap_or(Value::Null);
                mine.insert(key, merge(was, my, their));
            }
            Value::Object(mine)
        }
        (base, Value::Array(mine), Value::Array(theirs)) => {
            let base = match base {
                Value::Array(base) => base,
                _ => Vec::new(),
            };
            let shared = base.len().min(mine.len()).min(theirs.len());
            let (mut mine, mut theirs) = (mine.into_iter(), theirs.into_iter());
            let mut merged: Vec<_> = (base.into_iter().take(shared))
                .map(|base| merge(base, mine.next().unwrap(), theirs.next().unwrap()))
                .collect();
            merged.extend(mine);
            merged.extend(theirs);
            Value::Array(merged)
        }
        (_, mine, _) => mine,
    }
}

/// The layer that takes the file's state before each request and writes
/// the state after it.
pub(super) async fn layer(
    State(persist): State<Arc<Persist>>,
    request: Request,
    next: Next,
) -> Response {
    persist.save(false);
    let response = next.run(request).await;
    persist.save(true);
    response
}
