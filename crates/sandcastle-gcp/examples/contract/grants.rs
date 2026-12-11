//! The suite's own identity: the service accounts under its prefix, and the
//! project's IAM policy, where one is granted a role and loses it again.
//! Every other binding of the policy is written back as it was read, under
//! the `etag` read, so a change of someone else's in between is never undone.

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::Method;
use serde_json::{Value, json};

use super::cleanup::Scope;

/// The project's IAM policy, its conditions included (version 3).
async fn policy(scope: &Scope<'_>) -> anyhow::Result<Value> {
    let url = format!(
        "{}/v3/projects/{}:getIamPolicy",
        scope.bases.resources, scope.project
    );
    let body = json!({"options": {"requestedPolicyVersion": 3}});
    scope.api.ok(Method::POST, &url, Some(&body)).await
}

/// Writes the project's policy with its bindings as `change` leaves them; a
/// refusal is tried again on a new read for two minutes: another's change
/// came between, or a new account is not known everywhere yet.
pub async fn change(
    scope: &Scope<'_>,
    change: impl Fn(&mut Vec<Value>) + Send,
) -> anyhow::Result<()> {
    let url = format!(
        "{}/v3/projects/{}:setIamPolicy",
        scope.bases.resources, scope.project
    );
    let mut refused = String::new();
    for _ in 0..24 {
        let mut policy = policy(scope).await?;
        let bindings = policy["bindings"].as_array_mut();
        change(bindings.context("the project's policy has no bindings")?);
        policy["version"] = json!(3);
        let body = json!({"policy": policy});
        let (status, answer) = scope.api.send(Method::POST, &url, Some(&body)).await?;
        if status.is_success() {
            return Ok(());
        }
        refused = format!("{status}: {answer}");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    bail!("POST {url}: refused for two minutes: {refused}")
}

/// Whether `member` of a binding is a service account under the prefix, also
/// one deleted before its grant was (`deleted:serviceAccount:…?uid=…`).
fn ours(scope: &Scope<'_>, member: &Value) -> bool {
    let account = format!("serviceAccount:{}", scope.prefix);
    (member.as_str()).is_some_and(|m| m.trim_start_matches("deleted:").starts_with(&account))
}

/// The service accounts under the prefix, by resource name, and whether the
/// project's policy still grants one of them anything.
pub async fn held(scope: &Scope<'_>) -> anyhow::Result<(Vec<String>, bool)> {
    let url = format!(
        "{}/v1/projects/{}/serviceAccounts",
        scope.bases.iam, scope.project
    );
    let listed = scope.api.list(&url, "accounts").await?;
    let under = |a: &&Value| (a["email"].as_str()).is_some_and(|e| e.starts_with(scope.prefix));
    let accounts = (listed.iter().filter(under))
        .filter_map(|a| a["name"].as_str().map(String::from))
        .collect();
    let policy = policy(scope).await?;
    let mut members = (policy["bindings"].as_array().into_iter().flatten())
        .flat_map(|b| b["members"].as_array().into_iter().flatten());
    Ok((accounts, members.any(|m| ours(scope, m))))
}

/// Removes the grants of the accounts under the prefix, then the accounts:
/// what it removed.
pub async fn revoke(scope: &Scope<'_>) -> anyhow::Result<Vec<String>> {
    let (accounts, granted) = held(scope).await?;
    let mut removed = Vec::new();
    if granted {
        change(scope, |bindings| {
            for binding in &mut *bindings {
                if let Some(members) = binding["members"].as_array_mut() {
                    members.retain(|m| !ours(scope, m));
                }
            }
            bindings.retain(|b| b["members"].as_array().is_none_or(|m| !m.is_empty()));
        })
        .await?;
        removed.push(format!("grants in {}", scope.project));
    }
    for name in accounts {
        let url = format!("{}/v1/{name}", scope.bases.iam);
        scope.api.delete(&url).await?;
        removed.push(format!("service account {name}"));
    }
    Ok(removed)
}
