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
//! - `GET /repos/{owner}/{repo}` → `{full_name, name, default_branch,
//!   node_id}`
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
//!   does not resolve; `GET /repos/{owner}/{repo}/compare/{base}...{head}`
//!   its REST compare (`status`, `ahead_by`, `behind_by`; `compare`)
//! - `GET /{owner}/{repo}/blob/{ref}/{path}` (GitHub's web page of a file at
//!   a commit, the pending config's link) → an HTML page of that file's
//!   contents; 404 when there is none
//!
//! - `GET /repos/{owner}/{repo}/pulls/{number}` → the pull request as
//!   GitHub shapes it (`{url, html_url, number, state, title, merged, head:
//!   {label, ref, sha, repo}, base: {label, ref, sha, repo}}`, each `repo`
//!   `{id, name, full_name, owner: {login}}`, `body`, and `commits`,
//!   `additions`, `deletions`, `changed_files`) for the PRs of [`PULLS`],
//!   numbered per repository (those of `demo/web` too), and those created
//!   (below); 404 for any other number, an issue's too. A same-repository
//!   PR's head is its head branch as it is now (pushes included), a PR a
//!   move of its base merged its head at that move (`refs`), or, for a
//!   PR whose head branch was deleted, its last head, a commit served by its
//!   SHA alone (as GitHub keeps `refs/pull/N/head`); its base is its base
//!   branch now (a fixture's: the repository's default branch); `state` and
//!   `merged` are the current ones (below); `changed_files` counts every
//!   file of the files route (below) uncapped, `commits` is 1 and a commit
//!   per push
//! - `GET /repos/{owner}/{repo}/pulls/{number}/files` (`per_page`, default
//!   30, at most 100; `page` from 1) → the PR's files by filename, each
//!   `{sha, filename, status, additions, deletions, changes, blob_url,
//!   raw_url, contents_url}` (and `previous_filename` for `renamed`), at
//!   most 3000 over all pages as GitHub lists them (those past the 3000th
//!   never), with the `Link` header of `rel="next"` and `rel="last"` while a
//!   next page exists; 404 for no such PR. The files are the difference
//!   from the PR's merge base to the tree of its head now, as GitHub
//!   compares a PR: the merge base the nearest branch the base and the head
//!   both derive from (a branch directory's `.base`, followed), as loaded,
//!   or the base branch now when they share none; a PR a move merged keeps
//!   the one it had just before that move (`refs`), whatever its base does
//!   after (a fast-forward to its head branch included):
//!   `added`, `removed`, `modified` (other bytes or exec bit; `additions` and
//!   `deletions` by a line diff), and a removed path whose exact bytes and
//!   exec bit an added path has `renamed` to it (each removed and added file
//!   paired once, in path order). A fork's PR lists its head's files when
//!   the fake serves the fork (a repository of the directory, its head
//!   branch there), and none otherwise (its head is not here)
//! - `POST /repos/{owner}/{repo}/pulls` (JSON `{title, head, base, body?}`,
//!   `head` a branch or `<owner>:<branch>` of the repository's owner) with a
//!   token as a comment's (a demo account's or a live installation token;
//!   else 401 `Bad credentials`) → 201 and the PR as `GET …/pulls/{number}`
//!   shapes it: open, from the repository itself, numbered above every issue
//!   and PR the repository has; 422 `{message: "Validation Failed", errors}`
//!   when `head` or `base` is no branch of the repository or a field is
//!   missing, when they are the same, or when an open PR from that head into
//!   that base exists; 404 for an unknown repository. A PR created is a PR as
//!   the fixtures are to every route: read, listed, an issue to the issues
//!   API, commented on and paged as [`ISSUE_REPO`]'s are, pushed to,
//!   closed and merged; it lives in memory (and in the kept state)
//! - `GET /repos/{owner}/{repo}/pulls?state=open|closed|all` (default `open`;
//!   `per_page`, default 30, at most 100; `page` from 1) → an array of the
//!   repository's PRs in that state, newest (highest number) first, each
//!   shaped as the single answer; a `Link` header with `rel="next"` and
//!   `rel="last"` when a next page exists; `[]` for a known repository
//!   without PRs, 404 for an unknown one, 422 for another `state`
//! - `POST /_stand/repos/{owner}/{repo}/issues/{number}/close` closes an
//!   issue or a PR (not merged), `…/reopen` reopens an issue or a closed,
//!   unmerged PR; each answers `{number, state}` (and `merged` for a PR);
//!   404 for no such issue or PR, 422 `{message}` for an impossible change
//!   (reopening a merged PR); `…/pulls/{number}/merge` merges an open PR,
//!   see `merges`. The state is in memory, as pushes are, and every route
//!   that shows a state shows the current one: the issues and pulls reads,
//!   the pages, the deliveries
//! - `POST /_stand/repos/{owner}/{repo}/default-branch` (form
//!   `branch=<name>`, a branch directory of the repository) makes that
//!   branch the repository's default branch → `{full_name, default_branch,
//!   sha}`; 404 for an unknown repository, 422 for another name. In memory,
//!   over the file of default branches: the Google Cloud stand's way to move
//!   `demo/infra-gcp` to `module-change` (its local module changed alone)
//! - `POST /_stand/repos/{owner}/{repo}/pulls/{number}/push` pushes a new
//!   commit to a same-repository PR's head branch: its tree with the
//!   greeting `<repo> from pull request <number>, push <k>` (k counting the
//!   pushes to that branch since the fake started), under a SHA of its own;
//!   → `{number, ref, sha, greeting}`; 404 for no such PR, 422 for a fork's.
//!   The branch then resolves to the new commit; every earlier head stays
//!   served by its SHA. Pushes live in memory (and in the kept state)
//! - with an [`Installation`], creating a PR delivers GitHub's
//!   `pull_request` event `opened` (sent by the token's account), and a
//!   push to a PR `synchronize` with `before` and `after`, its old and new
//!   head SHAs (sent by the PR's author, `demo-agent`): `{action, number,
//!   pull_request, repository, sender, installation}`, `pull_request` the PR
//!   as `GET …/pulls/{number}` shows it then, for a PR of any repository the
//!   fake serves; signed, sent, logged and redeliverable as the comments'
//!   deliveries are (below), each an entry of the App's delivery log with
//!   `event` `pull_request` and its `action`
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
//! - the issues [`ISSUES`] and the pull requests ([`PULLS`] and those
//!   created) of [`ISSUE_REPO`] (a PR is an issue to the comments API, as
//!   on GitHub) and their
//!   comments, in memory: `GET /repos/{owner}/{repo}/issues/{number}` →
//!   the issue `{id, node_id, number, title, body, state, html_url, user}`,
//!   or a PR the same with `pull_request` (`url`, `html_url`, `merged_at`,
//!   set once merged), as GitHub's issues API answers both (also for the
//!   PRs of `demo/web`); 404 for any other number; the pages, forms, comments, titles and
//!   deliveries of every repository served work as [`ISSUE_REPO`]'s, a
//!   comment found by its repository and number, and a `[text](url)` of an
//!   `http(s)` URL in a body is a link on the page;
//!   `POST /repos/{owner}/{repo}/issues/{number}/comments` (`{"body"}`) →
//!   201 and the comment `{id, node_id, url, html_url, issue_url, body,
//!   user: {login, id, type}, created_at, updated_at}`, authored by the
//!   demo account whose token it presents, or by [`BOT_LOGIN`] (`type: Bot`)
//!   for a live installation token; another token → 401 `Bad credentials`;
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
//!   `{permission, role_name, user}` of the demo accounts on every
//!   repository served ([`ISSUE_REPO_PERMISSIONS`]; `none` for the bots),
//!   404 for any other login or a repository not served, 401 without a
//!   token the fake knows (the
//!   live installation token, a demo account's or a demo bot's)
//! - `GET /_stand/comment-writes` → `{refused}`; `POST` of the form
//!   `refused=true|false` (and optionally `back`, a local path to 303 to)
//!   switches it: while refused, Sandcastle's bot (an installation token)
//!   creating or editing a comment is answered 503, nothing stored or
//!   delivered; the issue pages show it and a button flips it
//! - `GET /_stand/api-reads` → `{refused}`; `POST` the same form switches
//!   it: while refused, every API read is answered 503 `{message: "Service
//!   Unavailable"}` (a `GET` of `/repos/…`, `GET /user`, and `POST
//!   /login/oauth/access_token`, the user authorization's code exchange;
//!   a token the fake refuses is still 401), while the HTML pages, the
//!   authorization page, the comment writes and their deliveries, the App's
//!   own routes (`/app/…`, the installation lookup) and the `/_stand`
//!   controls still work; the issue pages show it and a button flips it
//! - `GET /_stand/deliveries/{comment_id}` → the exact bytes of the
//!   comment's last delivery (404 when none was sent), for a walk that
//!   sends the same delivery again
//! - with an [`Installation`], each comment created or edited is delivered
//!   in the background to its webhook URL as GitHub delivers an
//!   `issue_comment` event (`created`, `edited` with `changes.body.from`):
//!   `X-GitHub-Event`, `X-GitHub-Delivery`, and `X-Hub-Signature-256` over
//!   the exact bytes sent ([`sandcastle_core::webhook`]); the payload has
//!   `action`, `issue`, `comment`, `repository`, `sender` and
//!   `installation`; each attempt is an entry of the App's delivery log
//!   (below), a failure when the webhook answered other than 2xx, could not
//!   be reached or did not answer within 10 seconds (the fake's clock),
//!   never retried by the fake itself; the `issue`
//!   of a PR's comment has `pull_request` (`url`, `html_url`, `diff_url`,
//!   `patch_url`, `merged_at`), its `title` and `state` are the PR's, and an
//!   issue's has no `pull_request`
//!
//! - with an [`Installation`], the App authenticating as itself: `GET
//!   /repos/{owner}/{repo}/installation` → the installation `{id,
//!   account, app_id, app_slug, access_tokens_url, permissions, events,
//!   …}` (`events` `issue_comment` and `pull_request`; id 2
//!   for the repositories of [`SECOND_OWNER`], id 1 for every other one
//!   served; 404 for a repository not served), and `POST
//!   /app/installations/{1|2}/access_tokens` → 201 `{token, expires_at,
//!   permissions, repository_selection}`, a token (`ghs_…`) living the
//!   installation's `token_lifetime` ([`TOKEN_LIFETIME`] by default, as
//!   GitHub's) on the fake's clock; both only with the App's JWT (RS256 by
//!   its key, `iss` its id, `iat` not ahead of the clock by more than a
//!   minute, `exp` after now and within ten minutes), else 401. Tokens live
//!   in memory (and in the kept state). The mint's optional body restricts
//!   the token as GitHub documents: `repositories` (names without owner,
//!   each every repository of that name the installation addressed holds,
//!   never another's) and `permissions` (`{name:
//!   level}`), answered with `repository_selection: "selected"` and
//!   `repositories: [{name, full_name}]`; 422 for a repository not served or
//!   a permission past the installation's, 400 for a body not JSON
//! - with an [`Installation`], the App's delivery log as GitHub documents
//!   it, each route only with the App's JWT (else 401): `GET
//!   /app/hook/deliveries` (`per_page`, default 30, at most 100; `cursor`)
//!   → the entries of the last three days on the fake's clock, newest first,
//!   each `{id, guid, delivered_at, redelivery, duration, status,
//!   status_code, event, action, installation_id, repository_id,
//!   throttled_at}` (`status` `OK` for a 2xx, else `Invalid HTTP
//!   Response: <code>`, `failed to connect to host` or `timed out`, with
//!   `status_code` 0), and `Link: <…?per_page=…&cursor=…>; rel="next"`
//!   while more remain; `GET /app/hook/deliveries/{id}` → the same with
//!   `request: {headers, payload}` and `response: {headers, payload}`;
//!   `POST /app/hook/deliveries/{id}/attempts` → 202 `{}`, and the entry's
//!   request is sent again exactly, a new entry (a new `id`, the same
//!   `guid`, `redelivery: true`); both 404 for an entry older than three
//!   days. The log lives in memory (and in the kept state)
//! - `GET /_stand/hook-deliveries` → the whole log, newest first, as a page
//!   (id, guid, time, event and action, comment, status, redelivery, and a
//!   button that redelivers it), or with `Accept: application/json` the
//!   list entries with `comment_id`; `POST
//!   /_stand/hook-deliveries/{id}/redeliver` sends the entry's request again
//!   exactly as first sent, as `/attempts` does but whatever its age, `back`
//!   as the switches' → 202 `{id, guid}`; 404 for no such entry
//! - every other `/repos/…` route: an installation token that expired or
//!   that the fake does not know → 401 `Bad credentials`, refused; a live
//!   one, a demo account's or bot's token, or none → served (the
//!   repositories are public, as GitHub's); but a restricted token's request
//!   to a repository outside it → 404 `Not Found`, and its write its
//!   permissions do not cover → 403 `Resource not accessible by
//!   integration`, both refused: each route's permission is the one
//!   GitHub's documentation names (`grants`), `metadata: read` every
//!   token's; a read they do not cover is served, as to anyone, and
//!   recorded so. An unrestricted token has the installation's
//!   permissions (`contents`, `issues`, `pull_requests` and `statuses`
//!   write)
//! - `GET /_stand/tokens` → a page, or with `Accept: application/json`
//!   `{tokens: [{id, issued_at, expires_at, scope, permissions,
//!   repos_read, reads, writes, refused}], unknown, anonymous}`: each
//!   installation token issued (its id a number from 1, never the token;
//!   `scope` `null`, or `{repositories, permissions}` of a restricted one;
//!   `permissions` the map it was minted with, the installation's when
//!   unrestricted; `repos_read` the distinct `owner/repo` it was served
//!   reads of), the `/repos/…` requests made with it and those it was
//!   refused, the requests refused for a token the fake does not know, and
//!   those that came with no token; each request `{at, request, status,
//!   covered}`, `covered` whether the token's permissions cover it
//! - `POST /_stand/tokens/{id}/revoke` revokes the installation token of that
//!   id (as `/_stand/tokens` numbers it) → `{id, revoked: true}`, 404 for no
//!   such id; `POST /_stand/tokens/revoke-next` arms the revocation of the
//!   next execution's token (limited to repositories, its permissions
//!   `contents: read` alone: any other token minted meanwhile neither takes
//!   nor disarms it), revoked as it is issued → `{revoke_next: true}`. A
//!   revoked token is refused 401 `Bad credentials`, as an expired one;
//!   `/_stand/tokens` shows each token's `installation` and `revoked`, and
//!   whether it is armed (`revoke_next`)
//! - a PR's test merge and the Git database's commits: see `git`
//! - issues opened, edited and listed: see `issue_api`; pinned: see `pins`;
//!   `GET /{owner}/{repo}/issues` is the page that lists them, the pinned
//!   first
//! - commit statuses, on a commit's and a PR's pages: see `statuses`
//! - branches moved (GraphQL `updateRefs`, someone else's push) and the PRs
//!   a move merges: see `refs`
//! - a GitHub App created from a manifest: see `manifest`
//! - the Google Cloud stand's slow apply of the roots example
//!   (`/roots-wait`, `/_stand/roots-slow`): see `slow`
//!
//! - with a [`Stand`] (the Google Cloud stand's mode, [`router_with_stand`]):
//!   the demo accounts' and bots' tokens are the stand's in place of the
//!   fixed ones, and the `/_stand/` routes, the sign-in form
//!   (`/login/oauth/authorize`), an App's creation page and the issues' and
//!   PRs' pages require the stand's credential, else 403 with no challenge: a
//!   script's as the password of HTTP Basic (any user name), a browser's as
//!   `?stand=<credential>` of any of those pages, which leaves a cookie and
//!   goes on to the page itself; the API routes are as above
//!
//! What the fake records lives in memory, and a restart forgets it, unless
//! it keeps a state ([`Repos::with_state`]; `fake-github --state-dir` or
//! `--state-bucket`): then everything a request or a delivery changes (the
//! comments and deliveries, the PRs created, the issues opened and pinned,
//! the issues' and PRs' states, the commit statuses, the commits pushed,
//! merged and created, the branches moved, the moved default branches, the
//! slow apply armed and the resources that asked of it, the user and
//! installation tokens with their requests and revocations, the armed
//! revocation, the switches, the App's delivery log, the Apps created) is one record of a
//! Store, and each change a transaction on it (`persist`).
//!
//! An unknown repository or branch answers 404 `{message}` as GitHub does.
//!
//! A branch directory holding a file `.base` derives from the branch that
//! file names (its first line): its tree is that branch's tree with the
//! directory's own files (all but `.base`) added or replacing theirs, and
//! its SHA is the same SHA-1 of the resulting tree, so a ref of the demo
//! holds only the files it changes. A repository directory holding a file
//! `.variant` (and no branch) is the repository its first line names, under
//! its own name: the same branches and trees, their SHAs its own
//! (`demo-second/hello`, the second installation's, is `demo/hello`'s).
//!
//! A file's exec bit is kept: in its commit's SHA and in the tarball's mode.
//! A repository with a `slow-build` branch also serves, on request, any
//! branch `slow-build-<x>` (`<x>` of `[a-z0-9-]`, from a letter or digit): the
//! tree of `slow-build` with its `greeting.txt` reading `<repo> from
//! slow-build-<x>`, under a SHA of its own, so that each new `<x>` is a build
//! no index and no layer cache holds yet (demo/README.md).

use std::sync::{Arc, Mutex};

use sandcastle_core::clock::{Clock, SystemClock};

use comments::Comments;
use oauth::Oauth;
use tokens::Tokens;

use axum::Router;

mod app;
mod comments;
mod commits;
mod compare;
mod contents;
mod deliveries;
mod documents;
mod git;
mod grants;
mod graphql;
mod hook_log;
mod hooks;
mod issue_api;
mod issue_page;
mod issues;
mod manifest;
mod merges;
mod oauth;
mod opened;
mod page;
mod permissions;
mod persist;
mod pins;
mod pull_events;
mod pull_files;
mod pulls;
mod refs;
mod repos;
mod request;
mod revoke;
mod routes;
mod slow;
mod stand;
mod states;
mod statuses;
mod tampered;
mod tokens;
mod writes;

pub use app::SECOND_OWNER;
pub use comments::MAX_COMMENT_CHARS;
pub use documents::{DEMO_DOCUMENT, DEMO_DOCUMENT_NAME, WRONG_DOCUMENTS};
pub use issues::{BOT_LOGIN, BOTS, ISSUE_REPO, ISSUES, Installation};
pub use oauth::{App, CODE_PREFIX, TOKEN_PREFIX};
pub use page::escape;
pub use permissions::ISSUE_REPO_PERMISSIONS;
pub use pulls::{PULLS, Pull};
pub use repos::{DEFAULT_BRANCH, Repos, USERS};
pub use stand::Stand;
pub use tampered::tampered;
pub use tokens::TOKEN_LIFETIME;

/// The fake GitHub without an App, on the system's clock.
pub fn router(repos: Repos) -> Router {
    router_with_app(repos, None, None, Arc::new(SystemClock))
}

/// The fake GitHub with the user authorization of `app`.
///
/// With `installation`, the deliveries of its issues' comments, the App's JWT
/// routes and its installation tokens, the bot's. Its comments' routes include the collaborator permission read and the
/// `/_stand/comment-writes` and `/_stand/api-reads` switches and the App's
/// delivery log (see the module's documentation). Every
/// time it shows or keeps (a comment's `created_at` and `updated_at`) is
/// read from `clock`: the system's on the stand, the test's in tests.
///
/// # Panics
///
/// As [`router_with_stand`].
pub fn router_with_app(
    repos: Repos,
    app: Option<App>,
    installation: Option<Installation>,
    clock: Arc<dyn Clock>,
) -> Router {
    router_with_stand(repos, app, installation, clock, None)
}

/// [`router_with_app`], in the Google Cloud stand's mode with `stand`.
///
/// # Panics
///
/// When the installation's public key is no `SubjectPublicKeyInfo` PEM, or
/// the kept state of `repos` cannot be read ([`Repos::with_state`]).
pub fn router_with_stand(
    repos: Repos,
    app: Option<App>,
    installation: Option<Installation>,
    clock: Arc<dyn Clock>,
    stand: Option<Stand>,
) -> Router {
    let start = clock.now();
    let state = repos.state.clone();
    let repos = Arc::new(repos);
    let digest = stand.as_ref().map(stand::digest);
    let oauth = Arc::new(Oauth {
        app,
        accounts: stand.map(|s| s.tokens),
        ..Default::default()
    });
    let tokens = Arc::new(Tokens::new(
        clock.clone(),
        installation.as_ref(),
        repos.clone(),
        oauth.clone(),
    ));
    let url = installation.as_ref().map(|i| i.webhook_url.clone());
    let log = Arc::new(hook_log::HookLog::new(clock.clone(), url));
    let comments = Arc::new(Comments {
        clock,
        installation,
        tokens: tokens.clone(),
        posted: Mutex::default(),
        next_id: u64::try_from(start.as_millis()).unwrap_or(u64::MAX).into(),
        writes_refused: false.into(),
        deliveries: Mutex::default(),
        log,
        states: repos.states.clone(),
    });
    let kept = state.map(|store| {
        persist::Persist::start(
            store,
            repos.clone(),
            oauth.clone(),
            comments.clone(),
            tokens.clone(),
        )
    });
    let router = routes::all(repos, oauth, comments, tokens);
    let router = match kept {
        Some(kept) => router.layer(axum::middleware::from_fn_with_state(kept, persist::layer)),
        None => router,
    };
    match digest {
        Some(digest) => router.layer(axum::middleware::from_fn_with_state(digest, stand::gate)),
        None => router,
    }
}

#[cfg(test)]
mod tests;
