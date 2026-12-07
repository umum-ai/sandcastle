//! The deliveries of the comments' `issue_comment` events to the
//! installation's webhook URL, and `/_stand/deliveries/{comment_id}`.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    ISSUE_REPO, ISSUES,
    comments::{Comment, Comments, comment_json},
    issues::{ISSUE_AUTHOR, MERGED_AT, account, page_path, pull},
    oauth::random_hex,
};

impl Comments {
    /// Delivers the `issue_comment` event `action` of `comment` by `sender`,
    /// as GitHub does, in the background: its JSON signed over the exact
    /// bytes sent. Nothing is delivered without an installation; a failed
    /// delivery is logged, not retried.
    pub(super) fn deliver(
        &self,
        base: &str,
        action: &str,
        comment: &Comment,
        sender: &str,
        from: Option<&str>,
    ) {
        let Some(installation) = self.installation.clone() else {
            return;
        };
        let count = self
            .posted
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.number == comment.number)
            .count();
        let (owner, name) = ISSUE_REPO.split_once('/').unwrap_or_default();
        let pull = pull(ISSUE_REPO, comment.number);
        let status = self.states.current(ISSUE_REPO, comment.number);
        let title = ISSUES.iter().find(|(n, _)| *n == comment.number);
        let title = pull.map(|p| p.title).or_else(|| title.map(|(_, t)| *t));
        let mut payload = json!({
            "action": action,
            "issue": {
                "id": comment.number,
                "node_id": format!("I_{}", comment.number),
                "number": comment.number,
                "title": title.unwrap_or_default(),
                "state": status.map_or("open", |s| s.state()),
                "url": format!("{base}/repos/{ISSUE_REPO}/issues/{}", comment.number),
                "html_url": format!("{base}{}", page_path(comment.number)),
                "user": account(ISSUE_AUTHOR),
                "comments": count,
            },
            "comment": comment_json(base, comment),
            "repository": {
                "id": 1,
                "node_id": "R_1",
                "name": name,
                "full_name": ISSUE_REPO,
                "private": false,
                "owner": {"login": owner, "id": 100, "type": "Organization"},
                "html_url": format!("{base}/{ISSUE_REPO}"),
                "url": format!("{base}/repos/{ISSUE_REPO}"),
            },
            "sender": account(sender),
            "installation": {"id": 1, "node_id": "MDIzOkludGVncmF0aW9uSW5zdGFsbGF0aW9uMQ=="},
        });
        if let Some(pull) = pull {
            let n = pull.number;
            payload["issue"]["pull_request"] = json!({
                "url": format!("{base}/repos/{ISSUE_REPO}/pulls/{n}"),
                "html_url": format!("{base}/{ISSUE_REPO}/pull/{n}"),
                "diff_url": format!("{base}/{ISSUE_REPO}/pull/{n}.diff"),
                "patch_url": format!("{base}/{ISSUE_REPO}/pull/{n}.patch"),
                "merged_at": status.is_some_and(|s| s.merged).then_some(MERGED_AT),
            });
        }
        if let Some(from) = from {
            payload["changes"] = json!({"body": {"from": from}});
        }
        let body = serde_json::to_vec(&payload).expect("JSON");
        let mut deliveries = self.deliveries.lock().unwrap();
        deliveries.insert(comment.id, body.clone());
        drop(deliveries);
        let signed =
            sandcastle_core::webhook::signature(installation.webhook_secret.as_bytes(), &body);
        let guid = random_hex(32);
        let guid = format!(
            "{}-{}-{}-{}-{}",
            &guid[..8],
            &guid[8..12],
            &guid[12..16],
            &guid[16..20],
            &guid[20..]
        );
        let (http, id, action) = (self.http.clone(), comment.id, action.to_owned());
        tokio::spawn(async move {
            let sent = http
                .post(&installation.webhook_url)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::USER_AGENT, "GitHub-Hookshot/fake")
                .header(sandcastle_core::webhook::EVENT_HEADER, "issue_comment")
                .header(sandcastle_core::webhook::DELIVERY_HEADER, &guid)
                .header(sandcastle_core::webhook::SIGNATURE_HEADER, signed)
                .body(body)
                .send()
                .await;
            let outcome = match sent {
                Ok(answer) => answer.status().to_string(),
                Err(e) => format!("failed: {e}"),
            };
            eprintln!("delivery {guid}: issue_comment {action} of comment {id}: {outcome}");
        });
    }
}

/// `GET /_stand/deliveries/{comment_id}`: the exact bytes of the last
/// delivery of the comment's event, 404 when none was sent.
pub(super) async fn delivery(
    State(comments): State<Arc<Comments>>,
    UrlPath(comment_id): UrlPath<u64>,
) -> Response {
    let deliveries = comments.deliveries.lock().unwrap();
    deliveries.get(&comment_id).map_or_else(
        || {
            let message = format!("no delivery of comment {comment_id}");
            (StatusCode::NOT_FOUND, Json(json!({"message": message}))).into_response()
        },
        |body| ([(header::CONTENT_TYPE, "application/json")], body.clone()).into_response(),
    )
}
