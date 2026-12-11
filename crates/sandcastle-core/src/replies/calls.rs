//! The calls to GitHub of commands by comment: bounded on the clock, the
//! bot's comments, the permission of a comment's author and a PR's fork.

use std::sync::Arc;

use crate::{
    ops::{OpError, Ops},
    providers::IssueComments,
};

use super::GITHUB_ANSWER;

impl Ops {
    /// The same, reading permissions and writing replies with `comments`
    /// (`serve`'s and `sandcastle reconcile`'s, as the bot).
    #[must_use]
    pub fn with_comments(mut self, comments: Arc<dyn IssueComments>) -> Self {
        self.comments = Some(comments);
        self
    }

    /// `call` to GitHub, failed once it goes [`GITHUB_ANSWER`] unanswered.
    ///
    /// # Errors
    ///
    /// `call`'s error, or `what` unanswered within [`GITHUB_ANSWER`].
    pub async fn bounded<T>(
        &self,
        what: &str,
        call: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        tokio::select! {
            answer = call => answer,
            () = self.clock.sleep(GITHUB_ANSWER) => {
                anyhow::bail!("{what}: GitHub did not answer within {GITHUB_ANSWER:?}")
            }
        }
    }

    pub(super) fn issue_comments(&self) -> anyhow::Result<&Arc<dyn IssueComments>> {
        self.comments.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "this instance has no GitHub App credentials (github-app-id, github-app-key)"
            )
        })
    }

    /// Whether `login` may write to `repo`: GitHub's collaborator permission
    /// is `admin` or `write`. Refused `github_unavailable` when it cannot be
    /// read.
    ///
    /// # Errors
    ///
    /// An `OpError` coded `github_unavailable` when the permission cannot be
    /// read.
    pub async fn writes(&self, repo: &str, login: &str) -> Result<bool, OpError> {
        let read = async {
            let comments = self.issue_comments()?;
            let what = format!("the permission of {login} on {repo}");
            self.bounded(&what, comments.permission(repo, login)).await
        };
        match read.await {
            Ok(permission) => Ok(matches!(permission.as_str(), "admin" | "write")),
            Err(e) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{e:#}"),
            }),
        }
    }

    /// Whether pull request `number` of `repo`, the basis of a comment on
    /// it, is a fork's: read before any answer to the comment. Refused
    /// `github_unavailable` when it cannot be read (GitHub fails, does not
    /// answer in [`GITHUB_ANSWER`], or has no such PR).
    ///
    /// # Errors
    ///
    /// An `OpError` coded `github_unavailable` when the pull request cannot be
    /// read or does not exist.
    pub async fn fork(&self, repo: &str, number: u64) -> Result<bool, OpError> {
        let what = format!("pull request {repo}#{number}");
        let read = self.bounded(&what, self.github.pull_request(repo, number));
        match read.await {
            Ok(Some(head)) => Ok(head.fork),
            Ok(None) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{what}: GitHub has no such pull request"),
            }),
            Err(e) => Err(OpError {
                code: "github_unavailable".into(),
                message: format!("{e:#}"),
            }),
        }
    }
}
