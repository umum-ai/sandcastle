//! The instance's tag (`bootstrap/gcp/tags.tf`): whether an execution carries
//! the tag bound to its job, and whether a deleted tag key's name is free at
//! once, as an instance removed and installed again needs it.
//!
//! An execution's tags are read by what they do: Resource Manager answers
//! `effectiveTags` for a Cloud Run job and refuses an execution, a type it
//! does not know. So an account of the suite's own gets the deployer's grant
//! (`bootstrap/gcp/identities.tf`: `run.admin`, never on what carries the
//! tag), and reads one execution before its job is tagged and after.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, ensure};
use reqwest::{Method, StatusCode};
use sandcastle_core::clock::SystemClock;
use sandcastle_gcp::credentials::Credentials;
use serde_json::{Value, json};

use super::{
    Checked, Verdict,
    api::Api,
    cleanup::{Scope, untag},
    grants,
    jobs::job,
    recovery::start,
};

pub async fn check(scope: &Scope<'_>, run: &str) -> Checked {
    vec![("contract_job_tag", tagged(scope, run).await)]
}

async fn tagged(scope: &Scope<'_>, run: &str) -> anyhow::Result<Verdict> {
    let key = key(scope).await?.map_err(anyhow::Error::msg)?;
    let value = made(
        scope,
        "tagValues",
        &json!({"parent": key, "shortName": "own"}),
    )
    .await?
    .map_err(anyhow::Error::msg)?;
    let job = job(scope, "tag", "true").await?;
    let execution = start(scope, &job).await?;
    let untagged = excluded(scope, run, &job, &key, &value).await?;

    // the control: the grant reaches the execution while its job has no tag
    let url = |name: &str| format!("{}/v2/{name}", scope.bases.run);
    let get = |name: &str, want| {
        let url = url(name);
        let api = &untagged;
        async move { answered(api, Method::GET, &url, None, want).await }
    };
    let (before, answer) = get(&execution, StatusCode::OK).await?;
    ensure!(
        before == StatusCode::OK,
        "the grant never reached the execution of an untagged job: {before} {answer}"
    );

    let parent = format!("//run.googleapis.com/{job}");
    let bindings = format!("{}/v3/tagBindings", regional(scope));
    let body = json!({"parent": parent, "tagValue": value});
    let binding = scope.api.ok(Method::POST, &bindings, Some(&body)).await?;
    scope.api.done(&regional(scope), "v3", binding).await?;
    // the control: the job itself is out of the grant, so the tag holds
    let (of_job, answer) = get(&job, StatusCode::FORBIDDEN).await?;
    ensure!(
        of_job == StatusCode::FORBIDDEN,
        "the tagged job itself is still in the grant: {of_job} {answer}"
    );
    let (after, answer) = get(&execution, StatusCode::FORBIDDEN).await?;
    let carries = after == StatusCode::FORBIDDEN;

    untag(scope, &key).await?;
    let again = self::key(scope).await?;
    let free = match &again {
        Ok(_) => "free at once".to_owned(),
        Err(refused) => format!("not free: {refused}"),
    };
    Ok(Verdict::of(
        &[
            ("the execution carries the job's tag", carries),
            ("a deleted key's name is free at once", again.is_ok()),
        ],
        format!(
            "the execution carries the job's tag: {carries}; to a grant that excludes the tag its get answers {before} before the job is tagged, {after} after: {}\nthe deleted key's name is {free}",
            answer["error"]["message"]
        ),
    ))
}

/// Resource Manager in the suite's region: the tags bound to what runs there.
fn regional(scope: &Scope<'_>) -> String {
    format!(
        "https://{}-cloudresourcemanager.googleapis.com",
        scope.region
    )
}

/// Makes a service account that holds the deployer's `run.admin`, on all but
/// what carries the tag `value` of `key`: the calls it makes. Its name is the
/// run's own: a name used again may meet the grants of the account before it.
async fn excluded(
    scope: &Scope<'_>,
    run: &str,
    job: &str,
    key: &str,
    value: &str,
) -> anyhow::Result<Api> {
    let url = format!(
        "{}/v1/projects/{}/serviceAccounts",
        scope.bases.iam, scope.project
    );
    let body = json!({"accountId": format!("{}-{run}", scope.prefix)});
    let account = scope.api.ok(Method::POST, &url, Some(&body)).await?;
    let email = (account["email"].as_str()).context("a service account with no email")?;

    // who runs the suite, as Cloud Run names the job's maker, may mint its tokens
    let url = format!("{}/v2/{job}", scope.bases.run);
    let made = scope.api.ok(Method::GET, &url, None).await?;
    let me = made["creator"].as_str().context("a job with no creator")?;
    let minter = json!({"policy": {"bindings": [{
        "role": "roles/iam.serviceAccountTokenCreator",
        "members": [format!("user:{me}")],
    }]}});
    let account = format!("projects/-/serviceAccounts/{email}");
    let url = format!("{}/v1/{account}:setIamPolicy", scope.bases.iam);
    let (status, answer) =
        answered(scope.api, Method::POST, &url, Some(&minter), StatusCode::OK).await?;
    ensure!(
        status.is_success(),
        "the account's policy: {status} {answer}"
    );

    let grant = json!({
        "role": "roles/run.admin",
        "members": [format!("serviceAccount:{email}")],
        "condition": {
            "title": "not-the-tagged",
            "expression": format!("!resource.matchTagId('{key}', '{value}')"),
        },
    });
    grants::change(scope, |bindings| bindings.push(grant.clone())).await?;

    let url = format!("https://iamcredentials.googleapis.com/v1/{account}:generateAccessToken");
    let body = json!({"scope": ["https://www.googleapis.com/auth/cloud-platform"]});
    let (status, answer) =
        answered(scope.api, Method::POST, &url, Some(&body), StatusCode::OK).await?;
    ensure!(
        status.is_success(),
        "no token of the account: {status} {answer}"
    );
    let token = (answer["accessToken"].as_str()).context("a mint with no token")?;
    Ok(Api {
        credentials: Arc::new(Credentials::fixed(token, Arc::new(SystemClock))),
        clock: Arc::new(SystemClock),
    })
}

/// What Google answers the call once its status is `want`, asked every five
/// seconds, or its last answer after five minutes: a new account, a grant
/// and a tag each take a while to hold everywhere.
async fn answered(
    api: &Api,
    method: Method,
    url: &str,
    body: Option<&Value>,
    want: StatusCode,
) -> anyhow::Result<(StatusCode, Value)> {
    let mut last = api.send(method.clone(), url, body).await?;
    for _ in 0..60 {
        if last.0 == want {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        last = api.send(method.clone(), url, body).await?;
    }
    Ok(last)
}

/// Makes the suite's tag key: its name, or what Google refused it with.
async fn key(scope: &Scope<'_>) -> anyhow::Result<Result<String, String>> {
    let body = json!({
        "parent": format!("projects/{}", scope.project),
        "shortName": format!("{}-tag", scope.prefix),
    });
    made(scope, "tagKeys", &body).await
}

/// Makes a tag key or value: its resource name, or Google's refusal.
async fn made(
    scope: &Scope<'_>,
    kind: &str,
    body: &Value,
) -> anyhow::Result<Result<String, String>> {
    let url = format!("{}/v3/{kind}", scope.bases.resources);
    let (status, answer) = scope.api.send(Method::POST, &url, Some(body)).await?;
    if !status.is_success() {
        return Ok(Err(format!("{status} {answer}")));
    }
    let done = match scope.api.done(&scope.bases.resources, "v3", answer).await {
        Ok(done) => done,
        Err(e) => return Ok(Err(format!("{e:#}"))),
    };
    let name = done["response"]["name"].as_str();
    Ok(Ok(name.context("a tag made with no name")?.to_owned()))
}
