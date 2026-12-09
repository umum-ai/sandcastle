//! GitHub's web page comparing two refs (`/{owner}/{repo}/compare/{base}...{head}`),
//! an untrusted component's link, and its REST compare of two commits
//! (`GET /repos/{owner}/{repo}/compare/{base}...{head}`): `status`
//! (`identical`, `ahead` when `head` contains `base`, `behind` when `base`
//! contains `head`, else `diverged`), `ahead_by` and `behind_by`; 404 for
//! an unknown repository or a ref that does not resolve.

use std::{collections::BTreeSet, fmt::Write as _, sync::Arc};

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{Repos, escape, page::page, request::not_found};

/// The page of `{base}...{head}`: each file that differs between the two
/// commits with its diff, or, when `head` is `base`'s commit, GitHub's
/// "nothing to compare". 404 for an unknown repository or a ref that does
/// not resolve.
pub(super) async fn compare(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, spec)): UrlPath<(String, String, String)>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    let found = |r: &str| {
        repos
            .by_name
            .contains_key(&full_name)
            .then(|| repos.find(&full_name, r))
            .flatten()
    };
    let Some((base_ref, head_ref)) = spec.split_once("...") else {
        return not_found("Not Found");
    };
    let (Some(base), Some(head)) = (found(base_ref), found(head_ref)) else {
        return not_found("Not Found");
    };
    let title = escape(&format!("{full_name}: {base_ref}...{head_ref}"));
    if base.sha == head.sha {
        let body = format!(
            "<p id=\"nothing\">There isn't anything to compare. {} is up to date with {}.</p>",
            escape(base_ref),
            escape(head_ref)
        );
        return page(StatusCode::OK, &title, &body);
    }
    let paths: BTreeSet<_> = base.files.keys().chain(head.files.keys()).collect();
    let mut changed = 0;
    let mut files = String::new();
    for path in paths {
        let text = |b: &super::repos::Branch| {
            b.files
                .get(path)
                .map(|f| String::from_utf8_lossy(&f.contents).into_owned())
        };
        let (old, new) = (text(&base), text(&head));
        if old == new {
            continue;
        }
        changed += 1;
        let diff = diff(old.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
        let _ = write!(
            files,
            "<h2>{}</h2><pre class=\"diff\">{}</pre>",
            escape(path),
            escape(&diff)
        );
    }
    let body = format!(
        "<p id=\"changed\">{changed} changed file{} of {} against {}</p>{files}",
        if changed == 1 { "" } else { "s" },
        escape(&head.sha),
        escape(base_ref)
    );
    page(StatusCode::OK, &title, &body)
}

/// A line diff of `old` and `new`, every line of both: kept ones prefixed
/// `  `, removed `- `, added `+ ` (a longest common subsequence; the
/// stand's files are small).
pub(super) fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    // lcs[i][j]: the common length of a[i..] and b[j..]
    let mut lcs = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, String::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            let _ = writeln!(out, "  {}", a[i]);
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            let _ = writeln!(out, "- {}", a[i]);
            i += 1;
        } else {
            let _ = writeln!(out, "+ {}", b[j]);
            j += 1;
        }
    }
    out
}

/// `GET /repos/{owner}/{repo}/compare/{base}...{head}`.
pub(super) async fn compare_commits(
    State(repos): State<Arc<Repos>>,
    UrlPath((owner, repo, spec)): UrlPath<(String, String, String)>,
) -> Response {
    let full_name = format!("{owner}/{repo}");
    let found = |r: &str| {
        (repos.by_name.contains_key(&full_name))
            .then(|| repos.find(&full_name, r))
            .flatten()
    };
    let Some((base, head)) = spec.split_once("...") else {
        return not_found("Not Found");
    };
    let (Some(base), Some(head)) = (found(base), found(head)) else {
        return not_found("Not Found");
    };
    let (from, to) = (
        repos.ancestors(&full_name, &base.sha),
        repos.ancestors(&full_name, &head.sha),
    );
    let (ahead, behind) = (to.difference(&from).count(), from.difference(&to).count());
    let status = match (ahead, behind) {
        (0, 0) => "identical",
        (_, 0) => "ahead",
        (0, _) => "behind",
        _ => "diverged",
    };
    Json(json!({"status": status, "ahead_by": ahead, "behind_by": behind})).into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_line_diff_keeps_removes_and_adds() {
        assert_eq!(
            super::diff("a\nb\nc\n", "a\nx\nc\nd\n"),
            "  a\n- b\n+ x\n  c\n+ d\n"
        );
        assert_eq!(super::diff("", "n\n"), "+ n\n");
    }
}
