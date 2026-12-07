//! The double's issues and pull requests as a basis sees them: their
//! states, the bodies of PRs and the list of a repository's open PRs.

use sandcastle_core::providers::{OpenPull, PullHead};

use super::FakeGitHub;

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
