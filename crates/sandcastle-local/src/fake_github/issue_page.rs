//! The web pages of an issue and of a pull request, with their comments and
//! a form that posts one, and of a repository's issues.

use std::{fmt::Write as _, sync::Arc};

use axum::{
    extract::{Form, Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{
    BOTS, MAX_COMMENT_CHARS, USERS,
    comments::{Comments, too_long},
    escape,
    issues::{issue_title, page_path},
    page::{page, with_links},
    pull_files::served_head,
    request::{Params, Repo, RepoRef, base},
    statuses,
};

/// `GET /{owner}/{repo}/issues/{number}` and `…/pull/{number}`: the page of
/// the issue (its body) or PR (its head and that commit's statuses), its
/// comments and a form to post one as a demo account.
pub(super) async fn issue_page(
    State(comments): State<Arc<Comments>>,
    UrlPath((owner, repo, number)): RepoRef,
) -> Response {
    let Some((number, title)) = issue_title(&comments.states, &owner, &repo, &number) else {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such issue.</p>");
    };
    let repo = format!("{owner}/{repo}");
    let all = comments.posted.lock().unwrap();
    let shown = all
        .iter()
        .filter(|c| c.repo == repo && c.number == number)
        .fold(String::new(), |mut out, c| {
            let _ = write!(
                out,
                "<li id=\"issuecomment-{id}\"><b class=\"author\">{}</b> <code class=\"id\">{id}</code><pre class=\"body\">{}</pre></li>",
                escape(&c.login),
                with_links(&c.body),
                id = c.id
            );
            out
        });
    drop(all);
    let accounts = USERS
        .iter()
        .chain(&BOTS)
        .fold(String::new(), |mut out, (login, _)| {
            let _ = write!(out, "<option value=\"{login}\">{login}</option>");
            out
        });
    let switch = |id: &str, what: &str, refused: bool| {
        let (state, flipped, button) = if refused {
            ("refused", "false", "Allow")
        } else {
            ("allowed", "true", "Refuse")
        };
        format!(
            "<p id=\"{id}\">{what}: {state}</p><form method=\"post\" action=\"/_stand/{id}\"><input type=\"hidden\" name=\"refused\" value=\"{flipped}\"><input type=\"hidden\" name=\"back\" value=\"{}\"><button>{button}</button></form>",
            page_path(&comments.states, &repo, number),
        )
    };
    let switch = [
        switch(
            "comment-writes",
            "Sandcastle's comment writes",
            comments.refused(),
        ),
        switch(
            "api-reads",
            "GitHub's API reads",
            comments.tokens.reads_refused(),
        ),
    ]
    .concat();
    let state = comments
        .states
        .current(&repo, number)
        .map_or("open", |s| if s.merged { "merged" } else { s.state() });
    let about = comments.states.pull(&repo, number).map_or_else(
        || {
            let body = comments.states.issue(&repo, number).map(|i| i.body);
            let body = with_links(&body.unwrap_or_default());
            format!("<p id=\"state\">{state}</p><pre id=\"body\">{body}</pre>")
        },
        |p| {
            let gone = if p.head_deleted { " (deleted)" } else { "" };
            let repos = &comments.tokens.repos;
            let statuses = served_head(repos, p).map_or_else(String::new, |(_, head)| {
                statuses::html(repos, &repo, &head.sha)
            });
            let head = escape(p.head);
            format!("<p id=\"pull\">head {head}{gone}, {state}</p>{statuses}")
        },
    );
    let body = format!(
        "{switch}<p>{repo}#{number}</p>{about}<ol id=\"comments\">{shown}</ol><form method=\"post\"><label>As <select name=\"login\">{accounts}</select></label><br><textarea name=\"body\" rows=\"4\" cols=\"60\"></textarea><br><label>Created at <input name=\"created_at\" placeholder=\"now, or 2026-12-07T10:00:00Z\"></label><br><button>Comment</button></form>"
    );
    page(StatusCode::OK, &escape(&title), &body)
}

/// `GET /{owner}/{repo}/issues`: the repository's issues, those pinned
/// first, oldest pin first, then the others, newest first.
pub(super) async fn issues_page(
    State(comments): State<Arc<Comments>>,
    UrlPath((owner, repo)): Repo,
) -> Response {
    let repo = format!("{owner}/{repo}");
    if !comments.tokens.repos.by_name.contains_key(&repo) {
        return page(
            StatusCode::NOT_FOUND,
            "Not Found",
            "<p>No such repository.</p>",
        );
    }
    let pinned = comments.states.pinned(&repo);
    let mut issues = comments.states.issues(&repo);
    let place = |n: u64| pinned.iter().position(|p| *p == n);
    issues.sort_by_key(|i| place(i.number).unwrap_or(pinned.len()));
    let items = issues.iter().fold(String::new(), |mut out, i| {
        let (n, title) = (i.number, escape(&i.title));
        let state = comments.states.current(&repo, n);
        let state = state.map_or("open", |s| s.state());
        let mark = place(n).map_or("", |_| " <b class=\"pinned\">pinned</b>");
        let _ = write!(
            out,
            "<li><a href=\"/{repo}/issues/{n}\">#{n} {title}</a>{mark} {state}</li>"
        );
        out
    });
    let body = format!("<ul id=\"issues\">{items}</ul>");
    page(StatusCode::OK, &format!("{repo} issues"), &body)
}

/// The page's form: a comment as the chosen demo account, created now or
/// at the `created_at` given (RFC 3339 UTC, to the second; a stand control
/// GitHub has not), then back to the page.
pub(super) async fn issue_post(
    State(comments): State<Arc<Comments>>,
    headers: header::HeaderMap,
    UrlPath((owner, repo, number)): RepoRef,
    Form(params): Form<Params>,
) -> Response {
    let Some((number, _)) = issue_title(&comments.states, &owner, &repo, &number) else {
        return page(StatusCode::NOT_FOUND, "Not Found", "<p>No such issue.</p>");
    };
    let login = params
        .get("login")
        .filter(|l| USERS.iter().chain(&BOTS).any(|(u, _)| u == *l));
    let (Some(login), Some(body)) = (login, params.get("body")) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Bad request",
            "<p>A demo account and a body are needed.</p>",
        );
    };
    let created_at = params.get("created_at").filter(|at| !at.trim().is_empty());
    let created_at = match created_at.map(|at| sandcastle_core::watermark::second(at.trim())) {
        None => None,
        Some(Some(second)) => Some(second),
        Some(None) => {
            return page(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Bad created_at",
                "<p>created_at is an RFC 3339 UTC time, as 2026-12-07T10:00:00Z.</p>",
            );
        }
    };
    if too_long(body) {
        return page(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Body is too long",
            &format!("<p>A comment is at most {MAX_COMMENT_CHARS} characters.</p>"),
        );
    }
    let repo = format!("{owner}/{repo}");
    comments.create(&base(&headers), (&repo, number), login, body, created_at);
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, page_path(&comments.states, &repo, number))],
    )
        .into_response()
}
