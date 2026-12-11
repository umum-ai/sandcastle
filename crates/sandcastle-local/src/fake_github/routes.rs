//! The fake GitHub's routes, each over the state it serves from.

use std::sync::Arc;

use axum::{
    Router,
    routing::{get, patch, post},
};

use super::app::{installation_token, repo_installation};
use super::comments::{Comments, create_comment, edit_comment, list_comments};
use super::commits::{branch, commit, download, move_default, repository, tarball};
use super::compare::{compare, compare_commits};
use super::contents::{blob, contents, tree, tree_root};
use super::deliveries::delivery;
use super::documents::client_document;
use super::git::{create_commit, created, hold, read_commit};
use super::graphql::graphql;
use super::issue_page::{issue_page, issue_post, issues_page};
use super::merges::merge;
use super::oauth::{Oauth, access_token, authorize_decision, authorize_page, demo_callback, user};
use super::permissions::permission;
use super::pull_events::{create_pull, push};
use super::pull_files::pull_files;
use super::pulls::{pull_request, pulls};
use super::refs::{drop_next, push_files, update_refs_seen};
use super::states::{close, reopen};
use super::tampered::tampered_release;
use super::tokens::{Tokens, guard, tokens_page};
use super::writes::{reads, switch_reads, switch_writes, writes};
use super::{hooks, issue_api, issues, manifest, pins, repos::Repos, revoke, slow, statuses};

/// Every route of the fake: the repositories', the user authorization's,
/// the comments' and the App's, behind the guard of installation tokens.
pub(super) fn all(
    repos: Arc<Repos>,
    oauth: Arc<Oauth>,
    comments: Arc<Comments>,
    tokens: Arc<Tokens>,
) -> Router {
    let repositories = repositories(repos, &comments);
    let comments = Router::new()
        .route(
            "/repos/{owner}/{repo}/issues/{number}/comments",
            get(list_comments).post(create_comment),
        )
        .route(
            "/repos/{owner}/{repo}/issues/comments/{comment_id}",
            patch(edit_comment),
        )
        .route(
            "/repos/{owner}/{repo}/collaborators/{username}/permission",
            get(permission),
        )
        .route("/_stand/comment-writes", get(writes).post(switch_writes))
        .route("/_stand/api-reads", get(reads).post(switch_reads))
        .route("/_stand/deliveries/{comment_id}", get(delivery))
        .route("/app/hook/deliveries", get(hooks::list))
        .route("/app/hook/deliveries/{id}", get(hooks::one))
        .route("/app/hook/deliveries/{id}/attempts", post(hooks::attempts))
        .route("/_stand/hook-deliveries", get(hooks::stand_page))
        .route(
            "/_stand/hook-deliveries/{id}/redeliver",
            post(hooks::stand_redeliver),
        )
        .route(
            "/repos/{owner}/{repo}/statuses/{sha}",
            post(statuses::create),
        )
        .route("/{owner}/{repo}/issues", get(issues_page))
        .route(
            "/{owner}/{repo}/issues/{number}",
            get(issue_page).post(issue_post),
        )
        .route(
            "/{owner}/{repo}/pull/{number}",
            get(issue_page).post(issue_post),
        )
        .with_state(comments);
    let app = Router::new()
        .route("/repos/{owner}/{repo}/installation", get(repo_installation))
        .route(
            "/app/installations/{id}/access_tokens",
            post(installation_token),
        )
        .route("/repos/{owner}/{repo}/git/commits", post(create_commit))
        .route("/graphql", post(graphql))
        .route("/_stand/tokens", get(tokens_page))
        .route("/_stand/tokens/revoke-next", post(revoke::revoke_next))
        .route("/_stand/tokens/{id}/revoke", post(revoke::revoke))
        .merge(manifest::routes())
        .with_state(tokens.clone());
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
    repositories
        .merge(oauth)
        .merge(comments)
        .merge(app)
        .layer(axum::middleware::from_fn_with_state(tokens, guard))
}

/// The repositories' routes, and the `IaC` release sources.
fn repositories(repos: Arc<Repos>, comments: &Arc<Comments>) -> Router {
    // the PRs created, pushed to and merged are delivered, and the issues are
    // written as an account: their handlers take the comments' state, which
    // sends and knows the author
    let create = post(create_pull).with_state(comments.clone());
    let pushed = post(push).with_state(comments.clone());
    let merged = post(merge).with_state(comments.clone());
    let open_issue = post(issue_api::create).with_state(comments.clone());
    let edit_issue = patch(issue_api::edit).with_state(comments.clone());
    Router::new()
        .route("/repos/{owner}/{repo}", get(repository))
        .route("/repos/{owner}/{repo}/branches/{branch}", get(branch))
        .route("/repos/{owner}/{repo}/commits/{reference}", get(commit))
        .route(
            "/repos/{owner}/{repo}/commits/{reference}/status",
            get(statuses::combined),
        )
        .route(
            "/repos/{owner}/{repo}/commits/{reference}/statuses",
            get(statuses::list),
        )
        .route(
            "/{owner}/{repo}/commit/{reference}",
            get(statuses::commit_page),
        )
        .route("/repos/{owner}/{repo}/pulls", get(pulls).merge(create))
        .route("/repos/{owner}/{repo}/pulls/{number}", get(pull_request))
        .route(
            "/repos/{owner}/{repo}/pulls/{number}/files",
            get(pull_files),
        )
        .route(
            "/repos/{owner}/{repo}/issues",
            get(issue_api::list).merge(open_issue),
        )
        .route(
            "/repos/{owner}/{repo}/issues/{number}",
            get(issues::issue).merge(edit_issue),
        )
        .route("/_stand/issues/drop-next", post(issue_api::drop_next))
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/pin",
            post(pins::pin),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/unpin",
            post(pins::unpin),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/default-branch",
            post(move_default),
        )
        .route("/_stand/repos/{owner}/{repo}/pulls/{number}/push", pushed)
        .route("/_stand/repos/{owner}/{repo}/pulls/{number}/merge", merged)
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/close",
            post(close),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/issues/{number}/reopen",
            post(reopen),
        )
        .route("/repos/{owner}/{repo}/tarball/{reference}", get(tarball))
        .route("/repos/{owner}/{repo}/git/commits/{sha}", get(read_commit))
        .route("/_stand/git-commits", get(created))
        .route("/_stand/update-refs", get(update_refs_seen))
        .route("/_stand/update-refs/drop-next", post(drop_next))
        .route(
            "/_stand/repos/{owner}/{repo}/pulls/{number}/test-merge",
            post(hold),
        )
        .route(
            "/_stand/repos/{owner}/{repo}/branches/{branch}/push",
            post(push_files),
        )
        .route("/repos/{owner}/{repo}/contents/{*path}", get(contents))
        .route("/{owner}/{repo}/blob/{reference}/{*path}", get(blob))
        .route("/{owner}/{repo}/compare/{*spec}", get(compare))
        .route("/repos/{owner}/{repo}/compare/{spec}", get(compare_commits))
        .route("/{owner}/{repo}/tree/{reference}", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/", get(tree_root))
        .route("/{owner}/{repo}/tree/{reference}/{*path}", get(tree))
        .route(
            "/codeload/{owner}/{repo}/legacy.tar.gz/{reference}",
            get(download),
        )
        .route("/tampered-releases/{tag}/{file}", get(tampered_release))
        .route("/roots-wait", get(slow::wait))
        .route("/_stand/roots-slow", post(slow::arm))
        .route("/silent-releases/{*rest}", get(std::future::pending::<()>))
        .with_state(repos)
}
