//! The resolution of a ref (a branch, a SHA or a PR override `#N`) to a
//! commit.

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
    pub(super) async fn head_branch(&self, basis: &str) -> Result<Option<String>, OpError> {
        let parsed = basis.rsplit_once('#');
        let Some((repo, number)) = parsed.and_then(|(r, n)| Some((r, n.parse::<u64>().ok()?)))
        else {
            return Ok(None);
        };
        let read = self.github.pull_request(repo, number);
        match self.bounded(&format!("pull request {basis}"), read).await {
            Ok(Some(head)) if head.fork => Err(err(
                "fork_pr",
                format!("{basis} is a pull request from a fork: fork PRs are not deployed"),
            )),
            Ok(head) => Ok(head.map(|head| head.branch)),
            Err(e) => Err(err("github", format!("{basis}: {e:#}"))),
        }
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
