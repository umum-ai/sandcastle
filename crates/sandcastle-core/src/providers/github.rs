//! The providers of GitHub: the repositories' contents and pull requests
//! sandcastle reads, and the bot's comments on an issue.

use async_trait::async_trait;

use super::Result;

/// A pull request's head, as [`GitHub::pull_request`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullHead {
    pub sha: String,
    /// The name of its head branch (`head.ref`), in the head's repository.
    pub branch: String,
    /// The head lives in a fork: its repository is not the PR's base
    /// repository, or GitHub no longer has it (`head.repo` null).
    pub fork: bool,
}

/// An open pull request, as [`GitHub::open_pulls`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPull {
    pub number: u64,
    pub head: PullHead,
    /// Its description (`body`); empty when it has none.
    pub body: String,
}

/// A pull request's revision, as [`GitHub::pull_revision`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRevision {
    /// Its head commit (`head.sha`).
    pub head: String,
    /// The head lives in a fork, as [`PullHead::fork`].
    pub fork: bool,
    /// The name of its base branch (`base.ref`).
    pub base: String,
    /// Its base branch's commit as GitHub reports it with the PR
    /// (`base.sha`), which a live revision compares with the branch read.
    pub base_sha: String,
    /// How many files it changes (`changed_files`), which the list of its
    /// files may fall short of ([`PULL_FILES_LIMIT`]).
    pub changed_files: u64,
    /// GitHub's `merged`: its base branch contains its head (merged on
    /// GitHub, by whoever moved the base).
    pub merged: bool,
    /// Closed without merging (`state` closed, `merged` false).
    pub closed: bool,
    /// The commit its merge put on the base (`merge_commit_sha` of a PR
    /// read `merged`: a merge commit, a squash's, or the head for a base
    /// moved to it); none while it is not merged.
    pub merge_commit: Option<String>,
}

/// The most files GitHub lists of a pull request (`GET
/// /repos/{repo}/pulls/{number}/files`): a PR changing more is listed cut.
pub const PULL_FILES_LIMIT: u64 = 3000;

/// A file a pull request changes, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullFile {
    /// Its path at the head (`filename`).
    pub filename: String,
    /// Its path before, for a file renamed (`previous_filename`).
    pub previous_filename: Option<String>,
}

/// A pull request's test merge, as [`GitHub::test_merge`] reads it: what
/// GitHub made of merging its head onto its base branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestMerge {
    /// Its head commit (`head.sha`) as GitHub shows it now.
    pub head: String,
    /// `mergeable`: `None` while GitHub computes it, `Some(false)` on a
    /// conflict.
    pub mergeable: Option<bool>,
    /// `merge_commit_sha`: the test merge commit while it is mergeable; it
    /// may lag behind a base or head that moved.
    pub commit: Option<String>,
}

/// A commit of the Git database, as [`GitHub::git_commit`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommit {
    /// Its tree's SHA.
    pub tree: String,
    /// Its parents' SHAs, in order.
    pub parents: Vec<String>,
}

/// A commit to create, as [`GitHub::create_commit`] takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCommit<'a> {
    pub message: &'a str,
    pub tree: &'a str,
    pub parents: &'a [String],
}

/// How [`GitHub::advance_branch`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advance {
    /// The branch moved to the commit asked.
    Advanced,
    /// Refused: the branch is no longer at the commit named (someone moved
    /// it); it stays where it is.
    Moved,
    /// Refused: the move is not a fast-forward; the branch stays.
    NotFastForward,
    /// Refused: the token may not write the repository's contents; the
    /// branch stays.
    Forbidden,
}

/// An issue or pull request, as [`GitHub::issue`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Issue {
    /// It is a pull request (GitHub's `pull_request` is set).
    pub pull: bool,
    /// Its `state` is `open`; a merged PR is `closed`.
    pub open: bool,
}

/// A commit status, as [`GitHub::set_status`] creates it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitStatus {
    /// `error`, `failure`, `pending` or `success`.
    pub state: String,
    /// The name that tells it from others' statuses of the commit.
    pub context: String,
    /// At most 140 characters.
    pub description: String,
    /// Where its details are (`target_url`).
    pub url: String,
}

/// A commit's combined status, as [`GitHub::combined_status`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedStatus {
    /// `failure` when one is `error` or `failure`, `pending` when there is
    /// none or one is pending, else `success`.
    pub state: String,
    pub statuses: Vec<CommitStatus>,
}

/// An issue, as [`GitHub::issues`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedIssue {
    pub number: u64,
    /// Its author's login.
    pub login: String,
    pub body: String,
}

/// The part of GitHub the core reads.
#[async_trait]
pub trait GitHub: Send + Sync {
    async fn default_branch(&self, repo: &str) -> Result<String>;
    /// The commit SHA of a branch or a SHA; `None` when it does not resolve.
    async fn resolve(&self, repo: &str, reference: &str) -> Result<Option<String>>;
    /// The commit SHA of the branch `name` of `repo` (GitHub's `GET
    /// /repos/{repo}/branches/{name}`): only a branch, never a commit SHA or
    /// a prefix of one, even of hex digits; `None` when `repo` has no such
    /// branch, an error when GitHub fails.
    async fn branch(&self, repo: &str, name: &str) -> Result<Option<String>>;
    /// The head of pull request `number` of `repo`, whatever its state
    /// (GitHub's `GET /repos/{repo}/pulls/{number}`): its last head commit
    /// and whether that head lives in another repository (a fork); `None`
    /// when `repo` has no such PR (an issue's number answers 404 there).
    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullHead>>;
    /// The revision of pull request `number` of `repo` as GitHub shows it
    /// now (GitHub's `GET /repos/{repo}/pulls/{number}`): its head, base
    /// branch and count of changed files; `None` when `repo` has no such PR.
    async fn pull_revision(&self, repo: &str, number: u64) -> Result<Option<PullRevision>>;
    /// The files pull request `number` of `repo` changes at its current head
    /// (GitHub's `GET /repos/{repo}/pulls/{number}/files`, every page): at
    /// most [`PULL_FILES_LIMIT`]. An error when GitHub fails or has no
    /// such PR.
    async fn pull_files(&self, repo: &str, number: u64) -> Result<Vec<PullFile>>;
    /// Every open pull request of `repo` (GitHub's `GET
    /// /repos/{repo}/pulls?state=open`, every page): its number, head and
    /// body. An error when GitHub fails.
    async fn open_pulls(&self, repo: &str) -> Result<Vec<OpenPull>>;
    /// Whether `number` of `repo` is a pull request or an issue, and whether
    /// it is open (GitHub's `GET /repos/{repo}/issues/{number}`, which
    /// answers for both, a PR with its `pull_request`); `None` when GitHub
    /// shows neither (404 or 410: no such number, or a repository it does
    /// not show), an error when GitHub fails.
    async fn issue(&self, repo: &str, number: u64) -> Result<Option<Issue>>;
    /// Writes the tree of `repo` at `sha` into the empty directory `dest`.
    async fn fetch(&self, repo: &str, sha: &str, dest: &std::path::Path) -> Result<()>;
    /// The bytes of the file `path` (relative to the root, `/`-separated)
    /// of `repo` at the commit `sha`; `None` when no such file is there
    /// (GitHub's contents API, raw). It reads the control repository's
    /// config ([`crate::config::head`]).
    async fn file(&self, repo: &str, sha: &str, path: &str) -> Result<Option<Vec<u8>>>;
    /// The login of the account the GitHub token `token` names (`GET
    /// /user`); `None` when GitHub refuses the token. The token goes only
    /// into the request to GitHub: never into an error or a log.
    async fn user(&self, token: &str) -> Result<Option<String>>;
    /// The URL of the GitHub App's user authorization page, where a browser
    /// goes with `state`, the PKCE `challenge` (S256) and `redirect_uri`, the
    /// callback GitHub sends it back to with a code and that state.
    ///
    /// # Errors
    ///
    /// When the GitHub App is not configured or the URL cannot be built.
    fn authorize_url(&self, state: &str, challenge: &str, redirect_uri: &str) -> Result<String>;
    /// Exchanges a code of the user authorization for a user token (GitHub's
    /// `login/oauth/access_token`, with the App's client id and secret, the
    /// PKCE `verifier` and the `redirect_uri` the code was sent to). Any
    /// refusal is an error; no error names the code, verifier, secret or
    /// token.
    async fn exchange_code(&self, code: &str, verifier: &str, redirect_uri: &str)
    -> Result<String>;
    /// The test merge of pull request `number` of `repo` (GitHub's `GET
    /// /repos/{repo}/pulls/{number}`): its head, `mergeable` and
    /// `merge_commit_sha`; `None` when `repo` has no such PR.
    async fn test_merge(&self, _repo: &str, _number: u64) -> Result<Option<TestMerge>> {
        anyhow::bail!("this GitHub reads no test merge")
    }
    /// The commit `sha` of `repo` (GitHub's `GET
    /// /repos/{repo}/git/commits/{sha}`): its tree and parents; `None` when
    /// GitHub has no such commit there.
    async fn git_commit(&self, _repo: &str, _sha: &str) -> Result<Option<GitCommit>> {
        anyhow::bail!("this GitHub reads no commit of the Git database")
    }
    /// The write token for `repo`: an installation token of `repo`'s
    /// installation with `contents: write` alone, limited to those of
    /// `writable` (`owner/name`) on that installation, held while it lives.
    /// Only a client acting as the App mints one: an execution's never does.
    async fn write_token(&self, _repo: &str, _writable: &[String]) -> Result<String> {
        anyhow::bail!("this GitHub mints no write token")
    }
    /// The token of a root run of a PR of `repo`: an installation token of
    /// `repo`'s installation that reads the contents of `repo` alone. Only
    /// a client acting as the App mints one.
    async fn run_token(&self, _repo: &str) -> Result<String> {
        anyhow::bail!("this GitHub mints no token of a root run")
    }
    /// Creates `commit` in `repo` (GitHub's `POST /repos/{repo}/git/commits`),
    /// which moves no ref: its SHA. It is sent with `token` (a
    /// [`Self::write_token`]) and no other: a token GitHub refuses is
    /// dropped and the call fails, never sent again with a new one.
    async fn create_commit(
        &self,
        _repo: &str,
        _commit: &NewCommit<'_>,
        _token: &str,
    ) -> Result<String> {
        anyhow::bail!("this GitHub creates no commit")
    }
    /// Moves the branch `branch` of `repo` from the commit `from` to `to`,
    /// fast-forward only (GitHub's GraphQL `updateRefs`: one ref
    /// `refs/heads/<branch>`, `beforeOid` `from`, `afterOid` `to`, `force:
    /// false`), sent with `token` (a [`Self::write_token`]) alone: a token
    /// GitHub refuses (401) is dropped, never sent again here. A refusal is
    /// an [`Advance`], the branch left where it is; an error (the answer
    /// lost too) says nothing of whether it moved.
    async fn advance_branch(
        &self,
        _repo: &str,
        _branch: &str,
        _from: &str,
        _to: &str,
        _token: &str,
    ) -> Result<Advance> {
        anyhow::bail!("this GitHub moves no branch")
    }
    /// Whether the commit `tip` of `repo` contains the commit `sha` (GitHub's
    /// `GET /repos/{repo}/compare/{sha}...{tip}`: `ahead` or `identical`).
    async fn contains(&self, _repo: &str, _tip: &str, _sha: &str) -> Result<bool> {
        anyhow::bail!("this GitHub compares no commits")
    }
    /// Creates a status of the commit `sha` of `repo` (GitHub's `POST
    /// /repos/{repo}/statuses/{sha}`, `statuses: write`): the latest of a
    /// context is the one GitHub shows.
    async fn set_status(&self, _repo: &str, _sha: &str, _status: &CommitStatus) -> Result<()> {
        anyhow::bail!("this GitHub sets no commit status")
    }
    /// The combined status of the commit `sha` of `repo` (GitHub's `GET
    /// /repos/{repo}/commits/{sha}/status`, every page): the latest of each
    /// context.
    async fn combined_status(&self, _repo: &str, _sha: &str) -> Result<CombinedStatus> {
        anyhow::bail!("this GitHub reads no commit status")
    }
    /// Opens an issue of `repo` as the App (GitHub's `POST
    /// /repos/{repo}/issues`, `issues: write`): its number. An error (the
    /// answer lost) may still have left it opened.
    async fn open_issue(&self, _repo: &str, _title: &str, _body: &str) -> Result<u64> {
        anyhow::bail!("this GitHub opens no issue")
    }
    /// Replaces the body of `repo`'s issue `number`, open again if it was
    /// closed (GitHub's `PATCH /repos/{repo}/issues/{number}`): `false` when
    /// it is gone (404 or 410).
    async fn edit_issue(&self, _repo: &str, _number: u64, _body: &str) -> Result<bool> {
        anyhow::bail!("this GitHub edits no issue")
    }
    /// The issues of `repo` whatever their state, no pull request among them
    /// (GitHub's `GET /repos/{repo}/issues?state=all`, every page).
    async fn issues(&self, _repo: &str) -> Result<Vec<ListedIssue>> {
        anyhow::bail!("this GitHub lists no issues")
    }
    /// Pins `repo`'s issue `number` (GitHub's GraphQL `pinIssue`, on the
    /// issue's `node_id`): `false` when GitHub refuses (a repository pins at
    /// most three). An issue pinned already is pinned.
    async fn pin_issue(&self, _repo: &str, _number: u64) -> Result<bool> {
        anyhow::bail!("this GitHub pins no issue")
    }
    /// Whether this client may read every one of `repos`. A client acting as
    /// the App may; one holding a token minted for some repositories, only
    /// those.
    fn covers(&self, _repos: &[String]) -> bool {
        true
    }
    /// Whether GitHub refused this client's token (401 or 403) since it was
    /// made: an execution's token revoked or forbidden. A client acting as
    /// the App mints anew instead, and is never refused.
    fn refused(&self) -> bool {
        false
    }
}

/// Mints GitHub access for an execution that may not act as the App (PRD
/// §11.3).
#[async_trait]
pub trait RepoTokens: Send + Sync {
    /// A token that reads the contents of `repos` (`owner/name`) and nothing
    /// else.
    async fn read_token(&self, repos: &[String]) -> Result<String>;
    /// The id of the GitHub App's installation on `repo` (`owner/name`),
    /// as the App asks GitHub. A token reads the repositories of one
    /// installation only.
    async fn installation(&self, repo: &str) -> Result<u64>;
}

/// A comment of an issue, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub id: u64,
    /// Its author's login.
    pub login: String,
    /// Whether its author is of type `Bot`.
    pub bot: bool,
    pub body: String,
}

/// A write GitHub answered with an error status that says it was not made
/// (a client error, 503; never a timeout or a gateway's error, which may
/// come after the write): it may be asked again at once.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Refused(pub String);

/// GitHub's issue comments and collaborator permissions, as the GitHub App's
/// bot (its installation's token).
///
/// It is what commands by comment read and write: `serve`'s, and
/// `sandcastle reconcile`'s to publish the replies owed. The core bounds
/// each call on its clock.
#[async_trait]
pub trait IssueComments: Send + Sync {
    /// The bot's own login: the author of every comment [`Self::post`]
    /// writes, and of no other.
    fn login(&self) -> &str;
    /// `login`'s permission on `repo` (`owner/name`), as GitHub's
    /// collaborator permission names it: `admin`, `write`, `read` or `none`.
    async fn permission(&self, repo: &str, login: &str) -> Result<String>;
    /// Every comment of `repo`'s issue `number`, oldest first.
    async fn comments(&self, repo: &str, number: u64) -> Result<Vec<IssueComment>>;
    /// Posts `body` as a new comment on `repo`'s issue `number`, authored by
    /// the bot; its id. A [`Refused`] error is GitHub's answer that it was
    /// not posted; any other error may still have left it posted (no answer
    /// came).
    async fn post(&self, repo: &str, number: u64, body: &str) -> Result<u64>;
    /// Replaces the body of `repo`'s issue comment `id` with `body`
    /// (`PATCH /repos/{repo}/issues/comments/{id}`); the core edits only the
    /// bot's own recorded reply. An error may still have left the comment
    /// edited (no answer came).
    async fn edit(&self, repo: &str, id: u64, body: &str) -> Result<()>;
}

/// One entry of the GitHub App's webhook delivery log: one attempt to
/// deliver an event, the first or a redelivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookDelivery {
    /// The entry's id, which a redelivery names.
    pub id: u64,
    /// The delivery's `X-GitHub-Delivery`, the same for each attempt.
    pub guid: String,
    /// When it was attempted, since the Unix epoch.
    pub delivered_at: std::time::Duration,
    /// The webhook answered 2xx.
    pub delivered: bool,
}

/// A page of the delivery log, newest first, and where the next one is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookPage {
    pub deliveries: Vec<HookDelivery>,
    /// What [`HookDeliveries::page`] takes for the next page (the
    /// provider's own); none on the last.
    pub next: Option<String>,
}

/// The GitHub App's webhook delivery log, read and redelivered as the App
/// (its JWT): what each reconciler pass redelivers from.
#[async_trait]
pub trait HookDeliveries: Send + Sync {
    /// A page of the log, newest first: the first without `next`, else the
    /// one an earlier page's `next` names (GitHub's `GET
    /// /app/hook/deliveries` and its cursor).
    async fn page(&self, next: Option<&str>) -> Result<HookPage>;
    /// Asks GitHub to deliver the entry `id`'s request again (`POST
    /// /app/hook/deliveries/{id}/attempts`); GitHub sends it later.
    async fn redeliver(&self, id: u64) -> Result<()>;
}
