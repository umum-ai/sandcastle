//! The fake's state directory ([`Repos::with_state_dir`]): what it records,
//! kept across a restart. Everything a request or a delivery changes (the
//! comments and their deliveries, the states of issues and PRs, the pushes,
//! the moved default branches, the user and installation tokens with their
//! requests, the switches, the App's delivery log) is one file,
//! `state.json`, read at the start and written again after every request
//! and every logged delivery attempt that changed it: to a file beside it,
//! then renamed over it, so that a reader finds the last whole state.
//!
//! The Google Cloud stand keeps it on a bucket mounted into the fake's
//! Cloud Run service, whose instance Cloud Run replaces at will.
//! shortcut: the fake reads the file at its start only, so two instances
//! at once (an old one draining while its replacement starts) each write
//! their own; a change the old one takes after the new one read the file
//! is lost. Read it per request if a walk sees that.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::Ordering},
};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use serde::{Deserialize, Serialize};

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

/// Everything the fake records, as `state.json` holds it.
#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    moved: BTreeMap<String, String>,
    /// `(repo, branch, count)`: the pushes are made again at the start,
    /// each the same commit as before.
    pushes: Vec<(String, String, usize)>,
    states: Vec<(String, u64, Status)>,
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
    /// The text last written; also what keeps two writes from crossing.
    written: Mutex<String>,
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
        let read = || -> anyhow::Result<String> {
            fs::create_dir_all(dir)?;
            match fs::read_to_string(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
                read => Ok(read?),
            }
        };
        let text = read().unwrap_or_else(|e| panic!("the state under {}: {e}", dir.display()));
        let persist = Arc::new(Self {
            file,
            repos,
            oauth,
            comments,
            tokens,
            written: Mutex::new(text.clone()),
        });
        if !text.is_empty() {
            let snapshot = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("the state in {}: {e}", persist.file.display()));
            persist.restore(snapshot);
        }
        let weak = Arc::downgrade(&persist);
        let logged = move || {
            if let Some(persist) = weak.upgrade() {
                persist.save();
            }
        };
        let _ = persist.comments.log.logged.set(Box::new(logged));
        persist
    }

    fn snapshot(&self) -> Snapshot {
        let pushes = (self.repos.pushes.lock().unwrap().iter())
            .map(|((repo, branch), commits)| (repo.clone(), branch.clone(), commits.len()))
            .collect();
        let states = (self.repos.states.0.lock().unwrap().iter())
            .map(|((repo, n), s)| (repo.clone(), *n, *s))
            .collect();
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

    fn restore(&self, s: Snapshot) {
        *self.repos.moved.lock().unwrap() = s.moved;
        for (repo, branch, count) in s.pushes {
            let pull = super::PULLS
                .iter()
                .find(|p| p.repo == repo && p.head == branch);
            for _ in 0..count {
                pull.and_then(|pull| self.repos.push(pull));
            }
        }
        let states = s.states.into_iter().map(|(repo, n, s)| ((repo, n), s));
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

    /// Writes the state when it changed since the last write; a failure is
    /// said on stderr (the fake's log) and the next change writes it all.
    pub(super) fn save(&self) {
        let mut written = self.written.lock().unwrap();
        let text = serde_json::to_string(&self.snapshot()).expect("the state as JSON");
        if *written == text {
            return;
        }
        let partial = self.file.with_extension("json.partial");
        match fs::write(&partial, &text).and_then(|()| fs::rename(&partial, &self.file)) {
            Ok(()) => *written = text,
            Err(e) => eprintln!("could not keep the state in {}: {e}", self.file.display()),
        }
    }
}

/// The layer that saves the state after each request.
pub(super) async fn layer(
    State(persist): State<Arc<Persist>>,
    request: Request,
    next: Next,
) -> Response {
    let response = next.run(request).await;
    persist.save();
    response
}
