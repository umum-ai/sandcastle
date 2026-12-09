//! The deliveries of the comments' `issue_comment` events (and the signing
//! and sending of every event) to the installation's webhook URL, and
//! `/_stand/deliveries/{comment_id}`.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as UrlPath, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{
    app::installation_of,
    comments::{Comment, Comments, comment_json},
    hook_log::{Sent, delivery_headers},
    issues::{ISSUE_AUTHOR, MERGED_AT, account, node_id, page_path},
    oauth::random_hex,
    pulls::repo_id,
};

/// A repository as a delivery's `repository` shows it.
pub(super) fn repository(base: &str, full_name: &str, id: u64) -> serde_json::Value {
    let (owner, name) = full_name.split_once('/').unwrap_or_default();
    json!({
        "id": id,
        "node_id": format!("R_{id}"),
        "name": name,
        "full_name": full_name,
        "private": false,
        "owner": {"login": owner, "id": 100, "type": "Organization"},
        "html_url": format!("{base}/{full_name}"),
        "url": format!("{base}/repos/{full_name}"),
    })
}

/// The `installation` of a delivery about `repo`.
pub(super) fn installation_json(repo: &str) -> serde_json::Value {
    let id = installation_of(repo);
    let node_id = format!("023:IntegrationInstallation{id}");
    let node_id = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, node_id);
    json!({"id": id, "node_id": node_id})
}

impl Comments {
    /// Sends `payload` as GitHub delivers the event `event` (`action`), in
    /// the background: signed over the exact bytes sent, each attempt in the
    /// App's delivery log (`hook_log`), `about` its log line. The bytes
    /// sent; none without an installation, when nothing is sent.
    pub(super) fn send_event(
        &self,
        (event, action): (&str, &str),
        payload: &serde_json::Value,
        about: String,
    ) -> Option<String> {
        let installation = self.installation.as_ref()?;
        let body = serde_json::to_string(payload).expect("JSON");
        let signed = sandcastle_core::webhook::signature(
            installation.webhook_secret.as_bytes(),
            body.as_bytes(),
        );
        let guid = random_hex(32);
        let guid = format!(
            "{}-{}-{}-{}-{}",
            &guid[..8],
            &guid[8..12],
            &guid[12..16],
            &guid[16..20],
            &guid[20..]
        );
        let sent = Sent {
            headers: delivery_headers(event, &guid, signed),
            guid,
            event: event.into(),
            action: action.into(),
            body: body.clone(),
            about,
        };
        self.log.send(Arc::new(sent), false);
        Some(body)
    }

    /// Delivers the `issue_comment` event `action` of `comment` by `sender`,
    /// as GitHub does, in the background: its JSON signed over the exact
    /// bytes sent, each attempt in the App's delivery log (`hook_log`).
    /// Nothing is delivered without an installation.
    pub(super) fn deliver(
        &self,
        base: &str,
        action: &str,
        comment: &Comment,
        sender: &str,
        from: Option<&str>,
    ) {
        if self.installation.is_none() {
            return;
        }
        let count = self
            .posted
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.repo == comment.repo && c.number == comment.number)
            .count();
        let repo = comment.repo.as_str();
        let pull = self.states.pull(repo, comment.number);
        let status = self.states.current(repo, comment.number);
        let issue = self.states.issue(repo, comment.number);
        let author = (issue.as_ref()).map_or(ISSUE_AUTHOR, |i| i.login.as_str());
        let title = pull.map_or_else(
            || issue.as_ref().map(|i| i.title.as_str()),
            |p| Some(p.title),
        );
        let installation = installation_json(repo);
        let mut payload = json!({
            "action": action,
            "issue": {
                "id": comment.number,
                "node_id": node_id(repo, comment.number),
                "number": comment.number,
                "title": title.unwrap_or_default(),
                "state": status.as_ref().map_or("open", |s| s.state()),
                "url": format!("{base}/repos/{repo}/issues/{}", comment.number),
                "html_url": format!("{base}{}", page_path(&self.states, repo, comment.number)),
                "user": account(author),
                "comments": count,
            },
            "comment": comment_json(&self.states, base, comment),
            "repository": repository(base, repo, repo_id(repo).into()),
            "sender": account(sender),
            "installation": installation,
        });
        if let Some(pull) = pull {
            let n = pull.number;
            payload["issue"]["pull_request"] = json!({
                "url": format!("{base}/repos/{repo}/pulls/{n}"),
                "html_url": format!("{base}/{repo}/pull/{n}"),
                "diff_url": format!("{base}/{repo}/pull/{n}.diff"),
                "patch_url": format!("{base}/{repo}/pull/{n}.patch"),
                "merged_at": status.is_some_and(|s| s.merged).then_some(MERGED_AT),
            });
        }
        if let Some(from) = from {
            payload["changes"] = json!({"body": {"from": from}});
        }
        let about = format!("issue_comment {action} of comment {}", comment.id);
        if let Some(body) = self.send_event(("issue_comment", action), &payload, about) {
            self.deliveries.lock().unwrap().insert(comment.id, body);
        }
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
