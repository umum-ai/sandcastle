//! The permission GitHub's documentation names for each `/repos/…` route the
//! fake serves ("Permissions required for GitHub Apps", REST API
//! 2022-11-28): what an installation token restricted by `permissions` may
//! do there.
//!
//! `metadata: read` is every token's, asked or not, as GitHub grants it to
//! every installation. A level `write` covers `read`. A route the table
//! does not name is covered by no permission.

use axum::http::Method;
use serde_json::Value;

/// The permission sets of a route: any one of them, each `(name, level)`,
/// covers it.
type Sets = &'static [(&'static str, &'static str)];

/// The sets covering `method` on `parts`, the path's parts after
/// `/repos/{owner}/{repo}` (none for the repository itself).
fn sets(method: &Method, parts: &[&str]) -> Sets {
    let get = [Method::GET, Method::HEAD].contains(method);
    match (get, method.as_str(), parts) {
        (true, _, [] | ["collaborators", _, "permission"]) => &[("metadata", "read")],
        (true, _, ["commits", _, "status" | "statuses"]) => &[("statuses", "read")],
        (false, "POST", ["statuses", _]) => &[("statuses", "write")],
        (
            true,
            _,
            ["branches" | "commits" | "tarball" | "contents", ..] | ["git", "commits", _],
        ) => &[("contents", "read")],
        (true, _, ["pulls", _]) => &[("pull_requests", "read"), ("contents", "read")],
        (true, _, ["pulls"] | ["pulls", _, "files"]) => &[("pull_requests", "read")],
        (false, "POST", ["pulls"]) => &[("pull_requests", "write")],
        (true, _, ["issues"] | ["issues", _]) => &[("issues", "read")],
        (false, "POST", ["issues"]) | (false, "PATCH", ["issues", _]) => &[("issues", "write")],
        (true, _, ["issues", _, "comments"]) => &[("issues", "read"), ("pull_requests", "read")],
        (false, "POST", ["issues", _, "comments"])
        | (false, "PATCH", ["issues", "comments", _]) => {
            &[("issues", "write"), ("pull_requests", "write")]
        }
        (false, "POST", ["git", "commits"]) => &[("contents", "write")],
        _ => &[],
    }
}

/// Whether `permissions` (`{name: level}`) cover `method` on the API path
/// `path` (`/repos/{owner}/{repo}/…`).
pub(super) fn covers(permissions: &Value, method: &Method, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').skip(4).collect();
    let level = |name: &str| match (name, permissions[name].as_str()) {
        (_, Some("admin" | "write")) => 2,
        ("metadata", _) | (_, Some("read")) => 1,
        _ => 0,
    };
    let rank = |level: &str| if level == "write" { 2 } else { 1 };
    sets(method, &parts)
        .iter()
        .any(|(name, needed)| level(name) >= rank(needed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_route_takes_the_permission_githubs_table_names() {
        let read = json!({"contents": "read", "issues": "read", "pull_requests": "read"});
        let reply = json!({"issues": "write"});
        let write = json!({"contents": "write"});
        let cases = [
            ("GET", "/repos/o/r", [true, true, true]),
            (
                "GET",
                "/repos/o/r/collaborators/u/permission",
                [true, true, true],
            ),
            ("GET", "/repos/o/r/contents/a/b.txt", [true, false, true]),
            ("GET", "/repos/o/r/git/commits/abc", [true, false, true]),
            ("GET", "/repos/o/r/pulls/3", [true, false, true]),
            ("GET", "/repos/o/r/pulls/3/files", [true, false, false]),
            ("GET", "/repos/o/r/issues/3", [true, true, false]),
            ("GET", "/repos/o/r/issues/3/comments", [true, true, false]),
            ("POST", "/repos/o/r/issues/3/comments", [false, true, false]),
            (
                "PATCH",
                "/repos/o/r/issues/comments/9",
                [false, true, false],
            ),
            ("GET", "/repos/o/r/issues", [true, true, false]),
            ("POST", "/repos/o/r/issues", [false, true, false]),
            ("PATCH", "/repos/o/r/issues/3", [false, true, false]),
            ("GET", "/repos/o/r/commits/abc", [true, false, true]),
            ("GET", "/repos/o/r/commits/abc/status", [false; 3]),
            ("GET", "/repos/o/r/commits/abc/statuses", [false; 3]),
            ("POST", "/repos/o/r/statuses/abc", [false; 3]),
            ("POST", "/repos/o/r/git/commits", [false, false, true]),
            ("POST", "/repos/o/r/pulls", [false, false, false]),
            (
                "PATCH",
                "/repos/o/r/git/refs/heads/main",
                [false, false, false],
            ),
        ];
        for (method, path, expected) in cases {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            let got = [&read, &reply, &write].map(|p| covers(p, &method, path));
            assert_eq!(got, expected, "{method} {path}");
        }
        let statuses = json!({"statuses": "write"});
        for (method, path, expected) in [
            (Method::GET, "/repos/o/r/commits/abc/status", true),
            (Method::GET, "/repos/o/r/commits/abc/statuses", true),
            (Method::POST, "/repos/o/r/statuses/abc", true),
            (Method::GET, "/repos/o/r/commits/abc", false),
            (Method::POST, "/repos/o/r/issues", false),
        ] {
            assert_eq!(covers(&statuses, &method, path), expected, "{path}");
        }
    }
}
