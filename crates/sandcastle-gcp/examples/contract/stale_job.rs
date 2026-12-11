//! What the recovery assumes of Cloud Run where it removes a job a dead start
//! left outside the state (`remnants.rs`): a job's delete with an `etag` no
//! longer current is refused 409, and the job stays.

use anyhow::{Context, bail};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::{
    api::{AGAIN, ASKS, escape},
    cleanup::Scope,
    jobs::{changed, job, label},
    verdict::Verdict,
};

const ACCEPTED: &str = "a job's delete with a stale etag is refused: it was accepted and the job \
    is gone; at fault are the adapter (remnants.rs) and its double, which rely on that refusal \
    when they remove a job a dead start left outside the state";
const PRECONDITION: &str = "a job's delete with a stale etag is refused 409: it was refused 412, \
    so the double's 409 is wrong; the adapter (remnants.rs) takes a 412 as a refusal already";
const BAD_REQUEST: &str = "a job's delete with a stale etag is refused 409: it was refused 400, \
    so the double's 409 is wrong, and the adapter (remnants.rs), which takes no 400 as a refusal, \
    is at fault too";
const BY_OPERATION: &str = "a job's delete with a stale etag is refused 409: it was accepted and \
    its operation refused it, so the double's 409 is wrong, and the adapter (remnants.rs), which \
    takes no operation's error as a refusal, is at fault too";

/// What Google's answer to a delete says of its `etag`.
enum Says {
    /// Refused for it: as the double does, or else what is wrong with that.
    Refused(Option<&'static str>),
    Accepted,
    Nothing,
}

/// The suite's job, changed since its `stale` `etag` was read.
struct Changed {
    url: String,
    uid: Value,
    stale: String,
}

impl Changed {
    async fn made(scope: &Scope<'_>) -> anyhow::Result<Self> {
        let name = job(scope, "delete", "true").await?;
        let stale = changed(scope, &name, label("changed")).await?;
        let url = format!("{}/v2/{name}", scope.bases.run);
        let uid = scope.api.ok(Method::GET, &url, None).await?["uid"].take();
        anyhow::ensure!(uid.is_string(), "{url}: no uid");
        Ok(Self { url, uid, stale })
    }

    /// Whether the job is still there, the same one.
    async fn stays(&self, scope: &Scope<'_>) -> anyhow::Result<bool> {
        let (status, read) = scope.api.send(Method::GET, &self.url, None).await?;
        match status {
            StatusCode::NOT_FOUND => Ok(false),
            s if s.is_success() => Ok(read["uid"] == self.uid && read["deleteTime"].is_null()),
            s => bail!("GET {}: {s}: {read}", self.url),
        }
    }

    /// Sends one delete with `etag` and follows it to its end: what that says
    /// of the `etag`, what was answered, and whether the job stayed.
    async fn delete(&self, scope: &Scope<'_>, etag: &str) -> anyhow::Result<(Says, String, bool)> {
        let url = format!("{}?etag={}", self.url, escape(etag));
        let (status, body) = scope.api.once(Method::DELETE, &url, None).await?;
        let mut said = format!("{} {}", status.as_u16(), unnamed(body.clone()));
        let says = if status.is_success() {
            let ended = scope.api.ended(&scope.bases.run, "v2", body).await;
            let ended = ended.with_context(|| format!("the delete was answered {said}"))?;
            said = format!("{said}; its operation's end: {}", unnamed(ended.clone()));
            of_operation(&ended["error"])
        } else {
            of_refusal(status, &body)
        };
        let stayed = self.stays(scope).await;
        let stayed = stayed.with_context(|| format!("the delete was answered {said}"))?;
        let then = if stayed { "there with its uid" } else { "gone" };
        Ok((says, format!("{said}; the job then: {then}"), stayed))
    }

    /// Deletes the job with its current `etag`: what was answered once it is
    /// gone. It also shows that a refusal before was for the stale one.
    async fn removed(&self, scope: &Scope<'_>) -> anyhow::Result<String> {
        let mut last = String::new();
        for ask in 0..ASKS {
            if ask > 0 {
                tokio::time::sleep(AGAIN).await;
            }
            let read = scope.api.ok(Method::GET, &self.url, None).await?;
            let current = read["etag"].as_str().context("no etag")?;
            let (_, said, stayed) = self.delete(scope, current).await?;
            if !stayed {
                return Ok(format!("the delete with the current etag: {said}"));
            }
            last = said;
        }
        bail!("the delete with the current etag, {ASKS} times, the last: {last}")
    }
}

/// `operation` without who made its job: the log of a run is committed.
fn unnamed(mut operation: Value) -> Value {
    for job in ["metadata", "response"] {
        for who in ["creator", "lastModifier"] {
            if let Some(name) = operation.get_mut(job).and_then(|job| job.get_mut(who)) {
                *name = json!("…");
            }
        }
    }
    operation
}

/// Whether `said` is about the `etag`: Cloud Run calls it a version
/// ("version '…' was specified but current version is '…'").
fn of_etag(said: &Value) -> bool {
    let said = said.to_string().to_lowercase();
    said.contains("etag") || said.contains("current version")
}

fn of_refusal(status: StatusCode, body: &Value) -> Says {
    match status {
        StatusCode::CONFLICT if of_etag(body) => Says::Refused(None),
        // the etag is the one precondition sent
        StatusCode::PRECONDITION_FAILED => Says::Refused(Some(PRECONDITION)),
        // FAILED_PRECONDITION is a 400 over HTTP
        StatusCode::BAD_REQUEST if of_etag(body) => Says::Refused(Some(BAD_REQUEST)),
        _ => Says::Nothing,
    }
}

/// `error` is an ended operation's, `null` when it succeeded.
fn of_operation(error: &Value) -> Says {
    // google.rpc.Code.ABORTED, the code of a conflict
    let conflict = error["code"] == 10 || error.to_string().to_lowercase().contains("conflict");
    match error {
        Value::Null => Says::Accepted,
        _ if conflict || of_etag(error) => Says::Refused(Some(BY_OPERATION)),
        _ => Says::Nothing,
    }
}

/// The verdict of `contract_stale_job_delete`. An answer that says nothing of
/// the `etag` is asked again, of a job made anew when that one is gone.
pub async fn verdict(scope: &Scope<'_>) -> anyhow::Result<Verdict> {
    let mut job = Changed::made(scope).await?;
    let mut last = String::new();
    for ask in 0..ASKS {
        if ask > 0 {
            tokio::time::sleep(AGAIN).await;
        }
        let (says, said, stayed) = job.delete(scope, &job.stale).await?;
        let seen = format!("the delete with the stale etag: {said}");
        match says {
            Says::Refused(fault) if stayed => {
                let removed = job.removed(scope).await.with_context(|| seen.clone())?;
                return Ok(Verdict::of(
                    &[(fault.unwrap_or_default(), fault.is_none())],
                    format!("{seen}\n{removed}"),
                ));
            }
            Says::Accepted if !stayed => return Ok(Verdict::of(&[(ACCEPTED, false)], seen)),
            _ => println!("contract: nothing said of the etag: {seen}"),
        }
        if !stayed {
            job = Changed::made(scope).await.with_context(|| seen.clone())?;
        }
        last = seen;
    }
    bail!("nothing said of the etag in {ASKS} deletes, the last: {last}")
}
