//! A fake GitHub for the local stack.
//!
//! It serves the part of the GitHub REST API that
//! sandcastle reads, serving repositories from a directory laid out as
//! `<owner>/<repo>/<branch>/<files…>`. The default branch is `main`, or
//! the branch a file of default branches names for the repository
//! ([`Repos::with_default_branches`], read at every request). A
//! branch's commit SHA is a SHA-1 of its repository, name and files, so it is
//! stable across restarts and differs between branches.
//!
//! - `GET /repos/{owner}/{repo}` → `{full_name, name, default_branch}`
//! - `GET /repos/{owner}/{repo}/branches/{branch}` → `{name, commit: {sha}}`
//! - `GET /repos/{owner}/{repo}/commits/{ref}` → `{sha}`; a ref is a branch, a
//!   full SHA or a unique prefix of 7+ characters; else 422
//! - `GET /repos/{owner}/{repo}/tarball/{ref}` → 302 to
//!   `/codeload/{owner}/{repo}/legacy.tar.gz/{ref}` for any ref of a known
//!   repository, as GitHub redirects to its codeload host; that answers the
//!   gzipped tar of the tree under the top directory `{owner}-{repo}-{sha7}/`,
//!   or 404 for a ref that does not resolve
//! - `GET /{owner}/{repo}/tree/{ref}/{path}` (GitHub's web page of a
//!   directory at a commit) → an HTML page listing
//!   every file under `path` at that ref with its contents; 404 when there
//!   is none
//! - `GET /repos/{owner}/{repo}/contents/{path}?ref={ref}` → the bytes of
//!   the file `path` at that ref, raw, when `Accept` asks for GitHub's
//!   `application/vnd.github.raw+json` (or `…raw`); a directory there is,
//!   as on GitHub, its listing `[{name, path, type}]` as `application/json`;
//!   404 when nothing is there or the ref does not resolve. Without the raw
//!   media type, 406: this fake serves no other representation
//! - `GET /{owner}/{repo}/compare/{base}...{head}` (GitHub's compare view,
//!   an untrusted component's `diff_url`) → an HTML page of each file that
//!   differs between the two refs' commits with a line diff, or "There isn't
//!   anything to compare" when `head` is `base`'s commit; 404 when a ref
//!   does not resolve
//! - `GET /{owner}/{repo}/blob/{ref}/{path}` (GitHub's web page of a file at
//!   a commit, the pending config's link) → an HTML page of that file's
//!   contents; 404 when there is none
//!
//! - `GET /repos/{owner}/{repo}/pulls/{number}` → the pull request as
//!   GitHub shapes it (`{url, html_url, number, state, title, merged, head:
//!   {label, ref, sha, repo}, base: {label, ref, sha, repo}}`, each `repo`
//!   `{id, name, full_name, owner: {login}}`, and `body`) for the PRs of
//!   [`PULLS`], numbered per repository (those of `demo/web` too); 404 for
//!   any other number, an issue's too. A same-repository PR's head is its
//!   head branch as it is now (pushes included), or, for a PR whose head
//!   branch was deleted, its last head, a commit served by its SHA alone (as
//!   GitHub keeps `refs/pull/N/head`); `state` and `merged` are the current
//!   ones (below)
//! - `GET /repos/{owner}/{repo}/pulls?state=open|closed|all` (default `open`;
//!   `per_page`, default 30, at most 100; `page` from 1) → an array of the
//!   repository's PRs in that state, newest (highest number) first, each
//!   shaped as the single answer; a `Link` header with `rel="next"` and
//!   `rel="last"` when a next page exists; `[]` for a known repository
//!   without PRs, 404 for an unknown one, 422 for another `state`
//! - `POST /_stand/repos/{owner}/{repo}/issues/{number}/close` closes an
//!   issue or a PR (not merged), `…/reopen` reopens an issue or a closed,
//!   unmerged PR, `POST /_stand/repos/{owner}/{repo}/pulls/{number}/merge`
//!   merges an open PR (it becomes closed and merged); each answers
//!   `{number, state}` (and `merged` for a PR); 404 for no such issue or PR
//!   (an issue's number to `merge` too), 422 `{message}` for an impossible
//!   change (reopening a merged PR, merging a closed one). The state is in
//!   memory, as pushes are, and every route that shows a state shows the
//!   current one: the issues and pulls reads, the pages, the deliveries
//! - `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push` pushes a new
//!   commit to a same-repository PR's head branch: its tree with the
//!   greeting `<repo> from pull request <number>, push <k>` (k counting the
//!   pushes to that branch since the fake started), under a SHA of its own;
//!   → `{number, ref, sha, greeting}`; 404 for no such PR, 422 for a fork's.
//!   The branch then resolves to the new commit; every earlier head stays
//!   served by its SHA. Pushes live in memory: a restart forgets them
//!
//! - `GET /tampered-releases/{tag}/{file}`: a release source of `IaC`
//!   binaries laid out as `OpenTofu`'s (tag `v<version>`, files `tofu_…`; an
//!   instance's `iac_releases`) and as Terraform's (tag `<version>`, files
//!   `terraform_…`; its `terraform_releases`) whose archives do not match
//!   the checksums it publishes ([`tampered`]);
//!   `GET /silent-releases/{…}` never answers
//!
//! - `GET /user` with `Authorization: Bearer <token>` (or `token <token>`)
//!   → `{login, id, type}` of the demo account [`USERS`] gives that token;
//!   any other token, or none, → 401 `{message: "Bad credentials"}`
//!
//! - with a GitHub App ([`router_with_app`]), its user authorization as
//!   GitHub documents it: `GET /login/oauth/authorize` (`client_id`,
//!   `redirect_uri`, `state`, `code_challenge`, `code_challenge_method=S256`)
//!   shows a page where the person picks a demo account or cancels; its
//!   `POST` sends the browser to `redirect_uri` with a code ([`CODE_PREFIX`])
//!   and the state, or with `error=access_denied`; `POST
//!   /login/oauth/access_token` (form: `client_id`, `client_secret`, `code`,
//!   `redirect_uri`, `code_verifier`) redeems a code once for a user token
//!   ([`TOKEN_PREFIX`]) that `/user` answers for, and answers a refusal with
//!   200 and an `error` field, as GitHub does; JSON with `Accept:
//!   application/json`, else form-encoded
//! - `GET /demo/callback`: the stand's demo redirect page, showing the code
//!   and state, or the error and its description, it was sent
//! - `GET /clients/{name}`: Client ID Metadata Documents of the stand's
//!   demo clients, each naming URLs at the host the request was sent to
//!   (`Host`): [`DEMO_DOCUMENT`], a public client whose redirect URI is the
//!   demo page, and [`WRONG_DOCUMENTS`], each unusable in one way
//!
//! - the issues [`ISSUES`] and the pull requests [`PULLS`] of [`ISSUE_REPO`]
//!   (a PR is an issue to the comments API, as on GitHub) and their
//!   comments, in memory: `GET /repos/{owner}/{repo}/issues/{number}` →
//!   the issue `{number, title, state, html_url, user}`, or a PR the same
//!   with `pull_request` (`url`, `html_url`, `merged_at`, set once merged),
//!   as GitHub's issues API answers both (also for the PRs of `demo/web`);
//!   404 for any other number; only [`ISSUE_REPO`]'s have comments and pages;
//!   `POST /repos/{owner}/{repo}/issues/{number}/comments` (`{"body"}`) →
//!   201 and the comment `{id, node_id, url, html_url, issue_url, body,
//!   user: {login, id, type}, created_at, updated_at}`, authored by the
//!   demo account whose token it presents, or by [`BOT_LOGIN`] (`type: Bot`)
//!   for the installation's token; another token → 401 `Bad credentials`;
//!   `GET` of the same path lists them, oldest first; `PATCH
//!   /repos/{owner}/{repo}/issues/comments/{comment_id}` (`{"body"}`) edits
//!   one, its author only; `GET /{owner}/{repo}/issues/{number}` is the
//!   issue's page, its comments and a form that posts one as a chosen demo
//!   account or a demo bot ([`BOTS`], `type: Bot`), created at the clock's
//!   second or at the form's `created_at` when given (RFC 3339 UTC, to the
//!   second: a stand control GitHub has not, for a comment of an earlier
//!   second; ids still in the order created; a malformed one 422, nothing
//!   stored), and `GET
//!   /{owner}/{repo}/pull/{number}` the same for a PR, showing its head
//!   branch and state; the list takes GitHub's
//!   `per_page` (default 30, at most 100) and `page` (from 1)
//! - `GET /repos/{owner}/{repo}/collaborators/{username}/permission` →
//!   `{permission, role_name, user}` of [`ISSUE_REPO`]'s collaborators
//!   ([`ISSUE_REPO_PERMISSIONS`]; `none` for the bots), 404 for any other
//!   login or repository, 401 without a token the fake knows (the
//!   installation's, a demo account's or a demo bot's)
//! - `GET /_stand/comment-writes` → `{refused}`; `POST` of the form
//!   `refused=true|false` (and optionally `back`, a local path to 303 to)
//!   switches it: while refused, Sandcastle's bot (the installation's token)
//!   creating or editing a comment is answered 503, nothing stored or
//!   delivered; the issue pages show it and a button flips it
//! - `GET /_stand/deliveries/{comment_id}` → the exact bytes of the
//!   comment's last delivery (404 when none was sent), for a walk that
//!   sends the same delivery again
//! - with an [`Installation`], each comment created or edited is delivered
//!   in the background to its webhook URL as GitHub delivers an
//!   `issue_comment` event (`created`, `edited` with `changes.body.from`):
//!   `X-GitHub-Event`, `X-GitHub-Delivery`, and `X-Hub-Signature-256` over
//!   the exact bytes sent ([`sandcastle_core::webhook`]); the payload has
//!   `action`, `issue`, `comment`, `repository`, `sender` and
//!   `installation`; a failed delivery is logged, not retried; the `issue`
//!   of a PR's comment has `pull_request` (`url`, `html_url`, `diff_url`,
//!   `patch_url`, `merged_at`), its `title` and `state` are the PR's, and an
//!   issue's has no `pull_request`
//!
//! An unknown repository or branch answers 404 `{message}` as GitHub does.
//!
//! A branch directory holding a file `.base` derives from the branch that
//! file names (its first line): its tree is that branch's tree with the
//! directory's own files (all but `.base`) added or replacing theirs, and
//! its SHA is the same SHA-1 of the resulting tree, so a ref of the demo
//! holds only the files it changes.
//!
//! A file's exec bit is kept: in its commit's SHA and in the tarball's mode.
//! A repository with a `slow-build` branch also serves, on request, any
//! branch `slow-build-<x>` (`<x>` of `[a-z0-9-]`, from a letter or digit): the
//! tree of `slow-build` with its `greeting.txt` reading `<repo> from
//! slow-build-<x>`, under a SHA of its own, so that each new `<x>` is a build
//! no index and no layer cache holds yet (demo/README.md).

use std::sync::{Arc, Mutex};

use sandcastle_core::clock::{Clock, SystemClock};

use axum::{
    Router,
    routing::{get, post},
};

mod comments;
mod commits;
mod compare;
mod contents;
mod deliveries;
mod documents;
mod issue_page;
mod issues;
mod oauth;
mod page;
mod permissions;
mod pulls;
mod repos;
mod request;
mod states;
mod tampered;
mod writes;

pub use comments::MAX_COMMENT_CHARS;
pub use documents::{DEMO_DOCUMENT, DEMO_DOCUMENT_NAME, WRONG_DOCUMENTS};
pub use issues::{BOT_LOGIN, BOTS, ISSUE_REPO, ISSUES, Installation};
pub use oauth::{App, CODE_PREFIX, TOKEN_PREFIX};
pub use page::escape;
pub use permissions::ISSUE_REPO_PERMISSIONS;
pub use pulls::{PULLS, Pull};
pub use repos::{DEFAULT_BRANCH, Repos, USERS};
pub use tampered::tampered;

use comments::{Comments, create_comment, edit_comment, list_comments};
use commits::{branch, commit, download, repository, tarball};
use compare::compare;
use contents::{blob, contents, tree, tree_root};
use deliveries::delivery;
use documents::client_document;
use issue_page::{issue_page, issue_post};
use oauth::{Oauth, access_token, authorize_decision, authorize_page, demo_callback, user};
use permissions::permission;
use pulls::{pull_request, pulls, push};
use states::{close, merge, reopen};
use tampered::tampered_release;
use writes::{switch_writes, writes};

/// The fake GitHub without an App, on the system's clock.
pub fn router(repos: Repos) -> Router {
    router_with_app(repos, None, None, Arc::new(SystemClock))
}

/// The fake GitHub with the user authorization of `app`.
///
/// With `installation`, the deliveries of its issues' comments and the bot. Its
/// comments' routes include the collaborator permission read and the
/// `/_stand/comment-writes` switch (see the module's documentation). Every
/// time it shows or keeps (a comment's `created_at` and `updated_at`) is
/// read from `clock`: the system's on the stand, the test's in tests.
pub fn router_with_app(
    repos: Repos,
    app: Option<App>,
    installation: Option<Installation>,
    clock: Arc<dyn Clock>,
) -> Router {
    let start = clock.now();
    let comments = Arc::new(Comments {
        clock,
        installation,
        posted: Mutex::default(),
        next_id: u64::try_from(start.as_millis()).unwrap_or(u64::MAX).into(),
        writes_refused: false.into(),
        deliveries: Mutex::default(),
        http: reqwest::Client::new(),
        states: repos.states.clone(),
    });
    let comments = Router::new()
        .route(
            "/repos/{owner}/{repo}/issues/{number}/comments",
            get(list_comments).post(create_comment),
        )
        .route(
            "/repos/{owner}/{repo}/issues/comments/{comment_id}",
            axum::routing::patch(edit_comment),
        )
        .route(
            "/repos/{owner}/{repo}/collaborators/{username}/permission",
            get(permission),
        )
        .route("/_stand/comment-writes", get(writes).post(switch_writes))
        .route("/_stand/deliveries/{comment_id}", get(delivery))
        .route(
            "/{owner}/{repo}/issues/{number}",
            get(issue_page).post(issue_post),
        )
        .route(
            "/{owner}/{repo}/pull/{number}",
            get(issue_page).post(issue_post),
        )
        .with_state(comments);
    let oauth = Arc::new(Oauth {
        app,
        ..Default::default()
    });
    let authorize = get(authorize_page).post(authorize_decision);
    let oauth = Router::new()
        .route("/login/oauth/authorize", authorize)
        .route(
            "/login/oauth/access_token",
            axum::routing::post(access_token),
        )
        .route("/user", get(user))
        .route("/demo/callback", get(demo_callback))
        .route("/clients/{name}", get(client_document))
        .with_state(oauth);
    Router::new()
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/branches/{branch}", get(branch))
        .route("/repos/{owner}/{repo}/commits/{reference}", get(commit))
        .route("/repos/{owner}/{repo}/pulls", get(pulls))
        .route("/repos/{owner}/{repo}/pulls/{number}", get(pull_request))
        .route("/repos/{owner}/{repo}/issues/{number}", get(issues::issue))
        .route(
            "/_stand/repos/{owner}/{repo}/pulls/{number}/push",
            post(push),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/pulls/{number}/merge",
            post(merge),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/close",
            post(close),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/reopen",
            post(reopen),
        )
        .route("/repos/{owner}/{repo}/tarball/{reference}", get(tarball))
        .route("/repos/{owner}/{repo}/contents/{*path}", get(contents))
        .route("/{owner}/{repo}/blob/{reference}/{*path}", get(blob))
        .route("/{owner}/{repo}/compare/{*spec}", get(compare))
        .route("/{owner}/{repo}/tree/{reference}", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/{*path}", get(tree))
        .route(
            "/codeload/{owner}/{repo}/legacy.tar.gz/{reference}",
            get(download),
        )
        .route("/tampered-releases/{tag}/{file}", get(tampered_release))
        .route("/silent-releases/{*rest}", get(std::future::pending::<()>))
        .with_state(Arc::new(repos))
        .merge(oauth)
        .merge(comments)
}

#[cfg(test)]
mod tests;
