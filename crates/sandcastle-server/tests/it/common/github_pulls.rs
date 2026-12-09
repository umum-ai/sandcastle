//! The double's issues and pull requests as a basis sees them: their
//! states, the bodies of PRs and the list of a repository's open PRs.

use sandcastle_core::providers::{OpenPull, PULL_FILES_LIMIT, PullFile, PullHead, PullRevision};

use super::{FakeGitHub, Tree};

impl FakeGitHub {
    /// Opens pull request `number` of `repo` from its branch `branch` (at
    /// `sha`, set here), its body `body`.
    pub fn link_pull(&self, repo: &str, number: u64, branch: &str, sha: &str, body: &str) {
        self.set_branch(repo, branch, sha);
        let key = (repo.to_owned(), number);
        let pull = (sha.into(), false, "open", branch.into());
        self.pulls.lock().unwrap().insert(key.clone(), pull);
        self.bodies.lock().unwrap().insert(key, body.into());
    }

    /// Sets the state of pull request `number` of `repo`: `open`, `closed`
    /// or `merged`.
    #[allow(
        dead_code,
        reason = "only the server's tests use it; the CLI's, which include this file, do not"
    )]
    pub fn set_pull_state(&self, repo: &str, number: u64, state: &'static str) {
        let mut pulls = self.pulls.lock().unwrap();
        pulls.get_mut(&(repo.to_owned(), number)).unwrap().2 = state;
        drop(pulls);
    }

    /// Closes (`true`) or reopens the issue `number` of `repo`.
    #[allow(
        dead_code,
        reason = "only the server's tests use it; the CLI's, which include this file, do not"
    )]
    pub fn close_issue(&self, repo: &str, number: u64, closed: bool) {
        let key = (repo.to_owned(), number);
        let mut all = self.closed.lock().unwrap();
        if closed {
            all.insert(key);
        } else {
            all.remove(&key);
        }
        drop(all);
    }

    /// The open PRs of `repo`, newest first, heads as
    /// [`sandcastle_core::providers::GitHub::pull_request`] reads them.
    pub(super) fn listed(&self, repo: &str) -> Vec<OpenPull> {
        let pulls = self.pulls.lock().unwrap().clone();
        let bodies = self.bodies.lock().unwrap().clone();
        let branches = self.branches.lock().unwrap().clone();
        pulls
            .into_iter()
            .rev()
            .filter(|((r, _), p)| r == repo && p.2 == "open")
            .map(|(key, (sha, fork, _, branch))| {
                let tip = branches.get(repo).and_then(|b| b.get(&branch));
                let sha = tip.filter(|_| !fork).cloned().unwrap_or(sha);
                OpenPull {
                    number: key.1,
                    head: PullHead { sha, fork, branch },
                    body: bodies.get(&key).cloned().unwrap_or_default(),
                }
            })
            .collect()
    }
}

impl FakeGitHub {
    /// A PR's revision of head `head`: its base the repository's default
    /// branch, its changed files counted as GitHub counts them.
    pub(super) fn revision(&self, repo: &str, head: &PullHead) -> PullRevision {
        let base = self.default_of(repo);
        let branches = self.branches.lock().unwrap();
        let tip = branches.get(repo).and_then(|b| b.get(&base)).cloned();
        drop(branches);
        PullRevision {
            head: head.sha.clone(),
            fork: head.fork,
            base_sha: tip.unwrap_or_default(),
            base,
            changed_files: self.changes(repo, &head.sha).len() as u64,
            merged: false,
            closed: false,
            merge_commit: None,
        }
    }

    /// The files of PR `number` at `head`, as GitHub lists them: at most
    /// [`PULL_FILES_LIMIT`]; then the PR moves to its next head of
    /// [`FakeGitHub::moves`], and the default branch to its next commit of
    /// [`FakeGitHub::base_moves`], if one is set.
    pub(super) fn files(&self, repo: &str, number: u64, head: &PullHead) -> Vec<PullFile> {
        let mut files = self.changes(repo, &head.sha);
        files.truncate(usize::try_from(PULL_FILES_LIMIT).unwrap());
        let mut moves = self.base_moves.lock().unwrap();
        if let Some(at) = moves.iter().position(|(r, _)| r == repo) {
            let (_, sha) = moves.remove(at);
            drop(moves);
            let default = self.default_of(repo);
            let mut branches = self.branches.lock().unwrap();
            branches
                .entry(repo.into())
                .or_default()
                .insert(default, sha);
        }
        let mut moves = self.moves.lock().unwrap();
        let at = moves.iter().position(|(r, n, _)| r == repo && *n == number);
        if let Some((_, _, sha)) = at.map(|at| moves.remove(at)) {
            drop(moves);
            let mut pulls = self.pulls.lock().unwrap();
            let pull = pulls.get_mut(&(repo.to_owned(), number)).unwrap();
            let branch = pull.3.clone();
            pull.0.clone_from(&sha);
            drop(pulls);
            let mut branches = self.branches.lock().unwrap();
            branches.entry(repo.into()).or_default().insert(branch, sha);
        }
        files
    }

    /// What the commit `sha` changes from where it forked from `repo`'s
    /// default branch (GitHub's merge base; the branch's head now when
    /// unknown), by path: added, modified, removed, and a removed file
    /// whose contents an added one has, renamed (`previous_filename`).
    fn changes(&self, repo: &str, sha: &str) -> Vec<PullFile> {
        let default = self.default_of(repo);
        let branches = self.branches.lock().unwrap();
        let tip = branches.get(repo).and_then(|b| b.get(&default)).cloned();
        drop(branches);
        let forked = self.forked.lock().unwrap().get(sha).cloned();
        let base = forked.or(tip).unwrap_or_default();
        let trees = self.trees.lock().unwrap();
        let empty = Tree::new();
        let (base, head) = (
            trees.get(&base).unwrap_or(&empty),
            trees.get(sha).unwrap_or(&empty),
        );
        let mut removed: Vec<&String> = base.keys().filter(|p| !head.contains_key(*p)).collect();
        let mut files = Vec::new();
        for (path, file) in head {
            let previous_filename = if base.contains_key(path) {
                if base[path] == *file {
                    continue;
                }
                None
            } else {
                let renamed = removed.iter().position(|p| base[*p] == *file);
                renamed.map(|at| removed.remove(at).clone())
            };
            files.push(PullFile {
                filename: path.clone(),
                previous_filename,
            });
        }
        files.extend(removed.into_iter().map(|p| PullFile {
            filename: p.clone(),
            previous_filename: None,
        }));
        drop(trees);
        files
    }
}
