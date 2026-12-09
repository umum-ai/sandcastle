//! Branches moved: a push of files to any branch, a branch moved by someone
//! else (to a new commit or to a PR's head, at once or at the next ref
//! update of that branch), GitHub's GraphQL `updateRefs`, and the PRs a move
//! merges.
//!
//! - `GET /repos/{owner}/{repo}` has `node_id`, the repository's global id
//!   (`R_` and its numeric id in hex), which `updateRefs` names it by
//! - `POST /graphql` (`graphql`) serves the mutation `updateRefs` of
//!   GitHub's GraphQL API, its input the variable `input`: `{repositoryId,
//!   refUpdates: [{name, beforeOid, afterOid, force}]}`, `force` false when
//!   absent. All updates are judged before any is made, and one refused
//!   refuses them all, each ref left where it was: GitHub documents the
//!   checks (`beforeOid` the ref's commit before, `force: false` a
//!   fast-forward) and not the errors' shapes, so these are the fake's own,
//!   each `{data: {updateRefs: null}, errors: [{type, message, path:
//!   ["updateRefs"]}]}`: `FORBIDDEN` for a token whose permissions or
//!   repositories lack `contents: write` on that repository, `STALE_DATA`
//!   for a ref no longer at `beforeOid`, `NOT_FAST_FORWARD` for a move whose
//!   `afterOid` does not contain the ref's commit, `NOT_FOUND` for an
//!   unknown repository id, ref or commit, `UNPROCESSABLE` for another
//!   input. Done → `{data: {updateRefs: {clientMutationId}}}`. A ref moved
//!   to a commit created (`git`) serves that commit's tree wherever a
//!   branch's is served. Each call is counted, refused or not
//! - `GET /_stand/update-refs` → `{calls, drop_next, armed: [{repo, branch,
//!   move}]}`: the `updateRefs` calls received since the fake started, and
//!   what is armed; `POST /_stand/update-refs/drop-next` → `{drop_next:
//!   true}`: the next `updateRefs` takes effect, then is answered 502, as an
//!   answer lost on its way
//! - `POST /_stand/repos/{owner}/{repo}/branches/{branch}/push`, someone
//!   else's push: JSON `{files: {path: text | null}}` pushes a commit to the
//!   branch, its tree with each path given written, or removed for `null`,
//!   under a SHA of its own → `{ref, sha}`; `{head_of: <number>}` moves the
//!   branch to the current head of the same-repository PR of that number
//!   (whatever it was; GitHub's force-push) → `{ref, sha}`; either with
//!   `armed: true` is not made now but when the next `updateRefs` of that
//!   branch arrives, before it is judged (one armed move per branch, the
//!   last one armed) → `{ref, armed: true}`; JSON `{to: <branch>}`
//!   fast-forwards it to that branch's commit as loaded, when that branch
//!   derives from its head (`.base`), as a push of that commit, and from
//!   then on it shares that branch's history (a PR onto it compares from
//!   their merge base there); nothing is delivered; 404 for no such branch
//!   or PR, 422 for another body, a fork's PR or no fast-forward
//!
//! Each move of a branch, by any of these, marks every open PR onto it
//! whose head the branch now contains closed and merged, as GitHub does: its
//! REST answer, its issue, its page show it so (`merged`, `merged_at`,
//! `state` `closed`), its `mergeable` reads `null` (no test merge, a hold's
//! neither), its `merge_commit_sha` is the branch's tip right after that
//! move (the head itself for a move to it), whatever the branch does after,
//! and its head and files are those it had at the merge, whatever its head
//! branch does after. A PR's `base.sha` follows no move of its base branch,
//! as GitHub's does not: it is that branch's commit when the PR was opened
//! or its head last moved, for an open PR as for a merged one.
//!
//! What these change lives in memory only: the kept state (`persist`) keeps
//! none of it (but the PRs' states), and a push is refused 501 by a fake
//! that keeps one.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};

use super::{
    Pull, Repos,
    git::unprocessable,
    graphql,
    pulls::repo_id,
    repos::{Branch, File, commit_sha},
    request::{RepoRef, not_found},
    tokens::Tokens,
};

/// A move of a branch by someone else.
#[derive(Debug, Clone)]
enum Move {
    /// A commit of these edits (a text, or `null` to remove).
    Files(Map<String, Value>),
    /// The current head of this PR.
    HeadOf(u64),
}

/// The `updateRefs` calls received and the moves armed.
#[derive(Debug, Default)]
pub(super) struct Refs {
    calls: u64,
    drop_next: bool,
    armed: BTreeMap<(String, String), Move>,
    /// The head of each PR a move merged, as it was then: what the PR
    /// shows from then on, whatever its head branch does after.
    pub(super) merged: BTreeMap<(String, u64), Branch>,
    /// The commit each PR a move merged had its changes compared from just
    /// before that move: its files stay those of the merge, whatever its
    /// base branch does after (a fast-forward to its head branch included).
    pub(super) merged_from: BTreeMap<(String, u64), Branch>,
    /// The `base.sha` of each PR created, or whose head moved, since the
    /// start ([`Repos::shown_base`]).
    bases: BTreeMap<(String, u64), String>,
}

/// The global id of the repository `full_name`.
pub(super) fn node_id(full_name: &str) -> String {
    format!("R_{:08x}", repo_id(full_name))
}

impl Repos {
    /// Makes `mv` of `branch` of `full_name`: the branch's new SHA, or the
    /// refusal.
    fn make(&self, full_name: &str, branch: &str, mv: &Move) -> Result<String, Response> {
        let head = self
            .branch(full_name, branch)
            .ok_or_else(|| not_found("Branch not found"))?;
        let tip = match mv {
            Move::Files(edits) => {
                let mut files = head.files;
                for (path, text) in edits {
                    match text {
                        Value::String(text) => {
                            let contents = text.clone().into_bytes();
                            let file = File {
                                contents,
                                exec: false,
                            };
                            files.insert(path.clone(), file);
                        }
                        Value::Null => {
                            files.remove(path);
                        }
                        _ => return Err(unprocessable("each file is a text or null")),
                    }
                }
                let pushes = self.pushes.lock().unwrap();
                let key = (full_name.to_owned(), branch.to_owned());
                let k = pushes.get(&key).map_or(0, Vec::len) + 1;
                drop(pushes);
                let label = format!("{branch} files {k} after {}", head.sha);
                let sha = commit_sha(full_name, &label, &files);
                Branch { sha, files }
            }
            Move::HeadOf(number) => {
                let pull = (self.states.pull(full_name, *number))
                    .ok_or_else(|| not_found("Pull request not found"))?;
                if pull.fork.is_some() {
                    return Err(unprocessable("a fork's pull request has no head here"));
                }
                (self.pull_head(pull)).ok_or_else(|| not_found("Branch not found"))?
            }
        };
        Ok(self.set_tip(full_name, branch, tip))
    }

    /// The `base.sha` of `pull`, as GitHub shows it: its base branch's
    /// commit when it was opened (a fixture's as loaded) or its head last
    /// moved, whatever that branch did since, its merge included.
    pub(super) fn shown_base(&self, pull: &Pull) -> Option<String> {
        let refs = self.refs.lock().unwrap();
        let kept = refs.bases.get(&(pull.repo.to_owned(), pull.number));
        if let Some(sha) = kept {
            return Some(sha.clone());
        }
        drop(refs);
        let branch = self.pull_base(pull);
        let loaded = self.by_name.get(pull.repo)?.get(&branch);
        let loaded = loaded.map(|b| b.sha.clone());
        loaded.or_else(|| Some(self.branch(pull.repo, &branch)?.sha))
    }

    /// Takes the base branch's commit now as the `base.sha` of `pull`.
    pub(super) fn take_base(&self, pull: &Pull) {
        if let Some(tip) = self.branch(pull.repo, &self.pull_base(pull)) {
            let key = (pull.repo.to_owned(), pull.number);
            self.refs.lock().unwrap().bases.insert(key, tip.sha);
        }
    }

    /// Takes the `base.sha` of each open PR of `full_name` from `branch`,
    /// whose head moved.
    pub(super) fn take_bases(&self, full_name: &str, branch: &str) {
        for pull in self.states.pulls() {
            let current = self.states.current(pull.repo, pull.number);
            if pull.repo == full_name
                && pull.fork.is_none()
                && pull.head == branch
                && current.is_some_and(|s| s.open)
            {
                self.take_base(pull);
            }
        }
    }

    /// Moves `branch` of `full_name` to `tip`, then marks every open PR onto
    /// it whose head it contains merged: the new SHA.
    pub(super) fn set_tip(&self, full_name: &str, branch: &str, tip: Branch) -> String {
        let from = self.compare_bases(full_name, branch);
        let sha = tip.sha.clone();
        let key = (full_name.to_owned(), branch.to_owned());
        self.pushes
            .lock()
            .unwrap()
            .entry(key)
            .or_default()
            .push(tip);
        self.take_bases(full_name, branch);
        self.merge_contained(full_name, branch, &from);
        sha
    }

    /// The open same-repository PRs onto `branch` of `full_name`.
    fn open_onto(&self, full_name: &str, branch: &str) -> Vec<&'static Pull> {
        let mut pulls = self.states.pulls();
        pulls.retain(|pull| {
            pull.repo == full_name
                && pull.fork.is_none()
                && self.pull_base(pull) == branch
                && (self.states.current(full_name, pull.number)).is_some_and(|s| s.open)
        });
        pulls
    }

    /// The commit each open PR onto `branch` of `full_name` compares its
    /// changes from now, by number: taken before a move of that branch,
    /// which may change it.
    pub(super) fn compare_bases(&self, full_name: &str, branch: &str) -> BTreeMap<u64, Branch> {
        (self.open_onto(full_name, branch).into_iter())
            .filter_map(|pull| Some((pull.number, self.compare_base(pull)?)))
            .collect()
    }

    /// Marks every open same-repository PR onto `branch` of `full_name`
    /// whose head that branch contains closed and merged, its head and the
    /// commit it compared from before the move (`from`) kept.
    pub(super) fn merge_contained(
        &self,
        full_name: &str,
        branch: &str,
        from: &BTreeMap<u64, Branch>,
    ) {
        let Some(tip) = self.branch(full_name, branch) else {
            return;
        };
        for pull in self.open_onto(full_name, branch) {
            let head = self.pull_head(pull);
            if let Some(head) = head.filter(|h| self.contains(full_name, &tip.sha, &h.sha)) {
                let from = from.get(&pull.number).cloned();
                self.mark_merged(pull, head, from, &tip.sha);
            }
        }
    }

    /// Marks the open PR `pull` closed and merged by `commit`, its base's
    /// tip after the merge; its head and the commit it compared `from` kept.
    pub(super) fn mark_merged(
        &self,
        pull: &Pull,
        head: Branch,
        from: Option<Branch>,
        commit: &str,
    ) {
        let key = (pull.repo.to_owned(), pull.number);
        let mut refs = self.refs.lock().unwrap();
        if let Some(from) = from {
            refs.merged_from.insert(key.clone(), from);
        }
        refs.merged.insert(key, head);
        drop(refs);
        let commit = Some(commit.to_owned());
        self.states.merged(pull.repo, pull.number, commit);
    }

    /// Makes the move armed for `branch` of `full_name`, if any.
    fn armed_move(&self, full_name: &str, branch: &str) {
        let key = (full_name.to_owned(), branch.to_owned());
        let armed = self.refs.lock().unwrap().armed.remove(&key);
        if let Some(mv) = armed {
            // a move that cannot be made leaves the branch as it is
            let _ = self.make(full_name, branch, &mv);
        }
    }
}

/// `POST /_stand/repos/{owner}/{repo}/branches/{branch}/push`.
pub(super) async fn push_files(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, branch)): RepoRef,
    Json(body): Json<Value>,
) -> Response {
    if repos.state.is_some() {
        let message = "a push of files is not kept: only a fake without a kept state takes one";
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({"message": message})),
        )
            .into_response();
    }
    let full_name = format!("{owner}/{repo}");
    let moving = repos.moving.lock().unwrap();
    if let Some(to) = body["to"].as_str() {
        let from = repos.compare_bases(&full_name, &branch);
        let forwarded = repos.fast_forward(&full_name, &branch, to);
        drop(moving);
        return match forwarded {
            Ok(sha) => {
                repos.merge_contained(&full_name, &branch, &from);
                Json(json!({"ref": branch, "sha": sha})).into_response()
            }
            Err(e) if e.starts_with("Branch") => not_found(e),
            Err(e) => unprocessable(e),
        };
    }
    let mv = match (body["files"].as_object(), body["head_of"].as_u64()) {
        (Some(files), None) => Move::Files(files.clone()),
        (None, Some(number)) => Move::HeadOf(number),
        _ => return unprocessable("give files (an object of paths), head_of (a number) or to"),
    };
    if repos.branch(&full_name, &branch).is_none() {
        return not_found("Branch not found");
    }
    if body["armed"].as_bool() == Some(true) {
        let key = (full_name, branch.clone());
        repos.refs.lock().unwrap().armed.insert(key, mv);
        return Json(json!({"ref": branch, "armed": true})).into_response();
    }
    let made = repos.make(&full_name, &branch, &mv);
    drop(moving);
    match made {
        Ok(sha) => Json(json!({"ref": branch, "sha": sha})).into_response(),
        Err(refusal) => refusal,
    }
}

/// `GET /_stand/update-refs`.
pub(super) async fn update_refs_seen(State(repos): State<Arc<Repos>>) -> Response {
    let refs = repos.refs.lock().unwrap();
    let armed: Vec<Value> = (refs.armed.iter())
        .map(|((repo, branch), mv)| {
            let mv = match mv {
                Move::Files(files) => json!({"files": files}),
                Move::HeadOf(n) => json!({"head_of": n}),
            };
            json!({"repo": repo, "branch": branch, "move": mv})
        })
        .collect();
    let seen = json!({"calls": refs.calls, "drop_next": refs.drop_next, "armed": armed});
    drop(refs);
    Json(seen).into_response()
}

/// `POST /_stand/update-refs/drop-next`.
pub(super) async fn drop_next(State(repos): State<Arc<Repos>>) -> Response {
    repos.refs.lock().unwrap().drop_next = true;
    Json(json!({"drop_next": true})).into_response()
}

/// A GraphQL answer of the error `kind` on `updateRefs`.
fn refused(kind: &str, message: &str) -> Response {
    graphql::refused("updateRefs", kind, message)
}

/// One update of `updateRefs`: the branch, its commit before and after.
struct Update {
    branch: String,
    before: Option<String>,
    after: String,
    force: bool,
}

/// The updates of `input`, or the refusal of a malformed one.
fn updates(input: &Value) -> Result<Vec<Update>, Response> {
    let list = input["refUpdates"].as_array();
    let list = list.ok_or_else(|| refused("UNPROCESSABLE", "refUpdates is required"))?;
    let mut updates = Vec::new();
    for update in list {
        let name = update["name"].as_str().unwrap_or_default();
        let Some(branch) = name.strip_prefix("refs/heads/") else {
            return Err(refused("UNPROCESSABLE", "this fake updates branches alone"));
        };
        let after = update["afterOid"].as_str();
        let after = after.ok_or_else(|| refused("UNPROCESSABLE", "afterOid is required"))?;
        updates.push(Update {
            branch: branch.to_owned(),
            before: update["beforeOid"].as_str().map(str::to_owned),
            after: after.to_owned(),
            force: update["force"].as_bool().unwrap_or(false),
        });
    }
    Ok(updates)
}

/// The mutation `updateRefs` of `input`, asked with the live installation
/// token `token`.
pub(super) fn update_refs(tokens: &Tokens, token: &str, input: &Value) -> Response {
    let repos = &tokens.repos;
    let drop = {
        let mut refs = repos.refs.lock().unwrap();
        refs.calls += 1;
        std::mem::take(&mut refs.drop_next)
    };
    let id = input["repositoryId"].as_str().unwrap_or_default();
    let Some(full_name) = (repos.by_name.keys()).find(|name| node_id(name) == id) else {
        let message = format!("Could not resolve to a node with the global id of '{id}'");
        return refused("NOT_FOUND", &message);
    };
    let updates = match updates(input) {
        Ok(updates) => updates,
        Err(refusal) => return refusal,
    };
    if tokens.may_write(token, full_name, "git/commits") != Some(true) {
        return refused("FORBIDDEN", "Resource not accessible by integration");
    }
    // judged and made with no other move between: one from the same tip
    // that lands first holds the ref
    let _moving = repos.moving.lock().unwrap();
    // someone else's move armed for this update lands first
    for update in &updates {
        repos.armed_move(full_name, &update.branch);
    }
    let mut moves = Vec::new();
    for update in &updates {
        let name = format!("refs/heads/{}", update.branch);
        let Some(now) = repos.branch(full_name, &update.branch) else {
            return refused("NOT_FOUND", &format!("{name}: no such ref"));
        };
        if update.before.as_ref().is_some_and(|b| *b != now.sha) {
            let message = format!("{name}: the ref is at {}, not at beforeOid", now.sha);
            return refused("STALE_DATA", &message);
        }
        let Some(after) = repos
            .find(full_name, &update.after)
            .filter(|b| b.sha == update.after)
        else {
            return refused("NOT_FOUND", &format!("{name}: no commit {}", update.after));
        };
        if !update.force && !repos.contains(full_name, &after.sha, &now.sha) {
            let message = format!("{name}: {} is not a fast-forward of {}", after.sha, now.sha);
            return refused("NOT_FAST_FORWARD", &message);
        }
        moves.push((update.branch.clone(), after));
    }
    for (branch, tip) in moves {
        repos.set_tip(full_name, &branch, tip);
    }
    if drop {
        let lost = json!({"message": "Bad Gateway"});
        return (StatusCode::BAD_GATEWAY, Json(lost)).into_response();
    }
    let mutation = json!({"clientMutationId": input["clientMutationId"]});
    Json(json!({"data": {"updateRefs": mutation}})).into_response()
}
