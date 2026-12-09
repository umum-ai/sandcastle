//! The issues of the repositories served, as the fake keeps them: the
//! fixtures ([`ISSUES`]), those opened or edited over the REST API, and
//! which are pinned.

use serde::{Deserialize, Serialize};

use super::{ISSUE_REPO, ISSUES, PULLS, Pull, issues::ISSUE_AUTHOR, states::States};

/// How many issues a repository pins at most.
const PINS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Issue {
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) title: String,
    /// Empty when it has none.
    pub(super) body: String,
    /// Its author.
    pub(super) login: String,
}

/// What changed of the issues since the start (and in the kept state).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct Opened {
    /// Those opened, and the fixtures edited, in place of theirs.
    issues: Vec<Issue>,
    /// The repository and number of each issue pinned, oldest pin first.
    pinned: Vec<(String, u64)>,
    /// The next issue opened or edited is answered 502
    /// (`/_stand/issues/drop-next`).
    drop_next: bool,
}

impl States {
    /// The issue `number` of `repo` (`owner/name`); none for a PR's number.
    pub(super) fn issue(&self, repo: &str, number: u64) -> Option<Issue> {
        (self.issues(repo).into_iter()).find(|i| i.number == number)
    }

    /// The issues of `repo`, newest first.
    pub(super) fn issues(&self, repo: &str) -> Vec<Issue> {
        let mut issues = self.2.lock().unwrap().issues.clone();
        issues.retain(|i| i.repo == repo);
        for (number, title) in ISSUES.iter().filter(|_| repo == ISSUE_REPO) {
            if !issues.iter().any(|i| i.number == *number) {
                issues.push(Issue {
                    repo: repo.into(),
                    number: *number,
                    title: (*title).into(),
                    body: String::new(),
                    login: ISSUE_AUTHOR.into(),
                });
            }
        }
        issues.sort_by_key(|i| std::cmp::Reverse(i.number));
        issues
    }

    /// The number above every issue and PR of `repo`, whose PRs `created`
    /// the caller holds locked until the number is taken.
    pub(super) fn next_number(&self, repo: &str, created: &[&'static Pull]) -> u64 {
        let pulls = PULLS.iter().chain(created.iter().copied());
        let pulls = pulls.filter(|p| p.repo == repo).map(|p| p.number);
        let issues = self.issues(repo).into_iter().map(|i| i.number);
        issues.chain(pulls).max().unwrap_or(0) + 1
    }

    /// Opens an issue of `repo` by `login`; and whether its answer is lost.
    pub(super) fn open_issue(
        &self,
        repo: &str,
        (title, body): (&str, &str),
        login: &str,
    ) -> (Issue, bool) {
        let created = self.1.lock().unwrap();
        let issue = Issue {
            repo: repo.into(),
            number: self.next_number(repo, &created),
            title: title.into(),
            body: body.into(),
            login: login.into(),
        };
        let mut opened = self.2.lock().unwrap();
        opened.issues.push(issue.clone());
        let lost = std::mem::take(&mut opened.drop_next);
        drop(opened);
        drop(created);
        (issue, lost)
    }

    /// Puts `issue` in place of the one of its number; whether the answer is
    /// lost.
    pub(super) fn edit_issue(&self, issue: Issue) -> bool {
        let mut opened = self.2.lock().unwrap();
        (opened.issues).retain(|i| (&i.repo, i.number) != (&issue.repo, issue.number));
        opened.issues.push(issue);
        std::mem::take(&mut opened.drop_next)
    }

    pub(super) fn drop_next_issue(&self) {
        self.2.lock().unwrap().drop_next = true;
    }

    /// Pins `repo`'s issue `number`; `false` when the repository pins
    /// [`PINS`] others.
    pub(super) fn pin(&self, repo: &str, number: u64) -> bool {
        let mut opened = self.2.lock().unwrap();
        let pin = (repo.to_owned(), number);
        if opened.pinned.contains(&pin) {
            return true;
        }
        let free = opened.pinned.iter().filter(|(r, _)| r == repo).count() < PINS;
        if free {
            opened.pinned.push(pin);
        }
        free
    }

    pub(super) fn unpin(&self, repo: &str, number: u64) {
        let mut opened = self.2.lock().unwrap();
        (opened.pinned).retain(|(r, n)| (r.as_str(), *n) != (repo, number));
    }

    /// The numbers of `repo`'s issues pinned, oldest pin first.
    pub(super) fn pinned(&self, repo: &str) -> Vec<u64> {
        let mut pinned = self.2.lock().unwrap().pinned.clone();
        pinned.retain(|(r, _)| r == repo);
        pinned.into_iter().map(|(_, n)| n).collect()
    }
}
