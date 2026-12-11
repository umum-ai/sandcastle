//! The resolution of a ref (a branch, a SHA or a PR override `#N`) to a
//! commit.

use crate::basis::Basis;

use super::{OpError, Ops, errors::err};

impl Ops {
    pub(super) async fn default_branch(&self, repo: &str) -> Result<String, OpError> {
        self.github
            .default_branch(repo)
            .await
            .map_err(|e| err("github", format!("{repo}: {e:#}")))
    }

    pub(super) async fn resolve(&self, repo: &str, reference: &str) -> Result<String, OpError> {
        match self.github.resolve(repo, reference).await {
            Ok(Some(sha)) => Ok(sha),
            Ok(None) => Err(err(
                "unresolved_ref",
                format!("{reference} is no branch or commit of {repo}"),
            )),
            Err(e) => Err(err("github", format!("{repo}@{reference}: {e:#}"))),
        }
    }

    /// The head branch of the pull request `owner/repo#N`, the basis,
    /// whatever its state; `None` when GitHub has no PR of its number. A
    /// fork's PR is refused `fork_pr`, as a comment on it is; a read that
    /// fails or goes unanswered on the clock is refused `github`.
    async fn head_branch(&self, basis: &Basis) -> Result<Option<String>, OpError> {
        let read = self.github.pull_request(&basis.repo, basis.number);
        match self.bounded(&format!("pull request {basis}"), read).await {
            Ok(Some(head)) if head.fork => Err(err(
                "fork_pr",
                format!("{basis} is a pull request from a fork: fork PRs are not deployed"),
            )),
            Ok(head) => Ok(head.map(|head| head.branch)),
            Err(e) => Err(err("github", format!("{basis}: {e:#}"))),
        }
    }

    /// The head branch a create on `basis` composes from: a pull request's,
    /// read once ([`Ops::head_branch`]: a fork's PR is `fork_pr`); none for
    /// an issue. `pull` is what a comment's delivery said the basis is;
    /// without it (a basis given over MCP, REST or the CLI) GitHub is asked
    /// first: `unknown_basis` when it shows no issue or PR of that number in
    /// that repository (a repository Sandcastle may read is one this read
    /// gets an answer for), `github` when a read fails or goes unanswered on
    /// the clock.
    pub(super) async fn basis_head(
        &self,
        basis: &Basis,
        pull: Option<bool>,
    ) -> Result<Option<String>, OpError> {
        let pull = match pull {
            Some(pull) => pull,
            None => self.is_pull(basis).await?,
        };
        if pull {
            self.head_branch(basis).await
        } else {
            Ok(None)
        }
    }

    /// Whether GitHub shows `basis` as a pull request (`false`: an issue).
    async fn is_pull(&self, basis: &Basis) -> Result<bool, OpError> {
        let read = self.github.issue(&basis.repo, basis.number);
        match self.bounded(&format!("issue {basis}"), read).await {
            Ok(Some(issue)) => Ok(issue.pull),
            Ok(None) => Err(err(
                "unknown_basis",
                format!("{basis} is no issue or pull request of a repository Sandcastle may read"),
            )),
            Err(e) => Err(err("github", format!("{basis}: {e:#}"))),
        }
    }

    /// The newest open pull request of `repo` linked to `basis` (PRD §6.1),
    /// as `#N` and its head SHA: one not a fork's whose body names `basis`
    /// after a closing keyword ([`Basis::closed_by`]); the newest is the one
    /// created last, the highest number in one repository. `None` when no
    /// PR is linked. A read of the open PRs that fails or goes unanswered on
    /// the clock is refused `github`.
    pub(super) async fn linked(
        &self,
        repo: &str,
        basis: &Basis,
    ) -> Result<Option<(String, String)>, OpError> {
        let read = self.github.open_pulls(repo);
        let open = match self.bounded(&format!("the open PRs of {repo}"), read).await {
            Ok(open) => open,
            Err(e) => return Err(err("github", format!("{repo} pulls: {e:#}"))),
        };
        let newest = open
            .into_iter()
            .filter(|p| !p.head.fork && basis.closed_by(&p.body, repo))
            .max_by_key(|p| p.number);
        Ok(newest.map(|p| (format!("#{}", p.number), p.head.sha)))
    }

    /// The branch `branch` of `repo` and its SHA, when `repo` has a branch of
    /// that name (only a branch: a name of hex digits is never taken as a
    /// commit); `None` without a name or when there is no such branch. A
    /// lookup that fails or goes unanswered on the clock is refused
    /// `github`, never taken for a missing branch.
    pub(super) async fn same_named(
        &self,
        repo: &str,
        branch: Option<&str>,
    ) -> Result<Option<(String, String)>, OpError> {
        let Some(branch) = branch else {
            return Ok(None);
        };
        let read = self.github.branch(repo, branch);
        match self
            .bounded(&format!("branch {branch} of {repo}"), read)
            .await
        {
            Ok(sha) => Ok(sha.map(|sha| (branch.to_owned(), sha))),
            Err(e) => Err(err("github", format!("{repo} branch {branch}: {e:#}"))),
        }
    }

    /// The head commit of pull request `#digits` of `repo`, whatever its
    /// state; a PR from a fork is refused `fork_pr` (PRD §6.2), a number no
    /// PR has `unresolved_ref`, as has one past `u64` (no PR's number), which
    /// GitHub is never asked about.
    pub(super) async fn pull(&self, repo: &str, digits: &str) -> Result<String, OpError> {
        let missing = || {
            err(
                "unresolved_ref",
                format!("#{digits} is no pull request of {repo}"),
            )
        };
        let Ok(number) = digits.parse() else {
            return Err(missing());
        };
        match self.github.pull_request(repo, number).await {
            Ok(Some(head)) if head.fork => Err(err(
                "fork_pr",
                format!(
                    "#{number} of {repo} is a pull request from a fork: fork PRs are not deployed"
                ),
            )),
            Ok(Some(head)) => Ok(head.sha),
            Ok(None) => Err(missing()),
            Err(e) => Err(err("github", format!("{repo}#{number}: {e:#}"))),
        }
    }
}

/// The digits of a PR override `#N` (`#[1-9][0-9]*`), of any length; `None`
/// for any other ref, a branch or a commit SHA.
pub(super) fn pr_number(reference: &str) -> Option<&str> {
    let digits = reference.strip_prefix('#')?;
    let decimal = !digits.is_empty()
        && digits.bytes().all(|c| c.is_ascii_digit())
        && !digits.starts_with('0');
    decimal.then_some(digits)
}

#[cfg(test)]
mod tests {
    use super::pr_number;

    #[test]
    fn only_a_hash_and_a_positive_decimal_names_a_pr() {
        assert_eq!(pr_number("#3"), Some("3"));
        assert_eq!(pr_number("#120"), Some("120"));
        // past u64 still a PR number, refused by `pull`, never a branch
        assert_eq!(
            pr_number("#99999999999999999999"),
            Some("99999999999999999999")
        );
        for other in [
            "#", "#0", "#03", "#3a", "#-3", "#+3", "3", "main", "#x", " #3",
        ] {
            assert_eq!(pr_number(other), None, "{other}");
        }
    }
}
