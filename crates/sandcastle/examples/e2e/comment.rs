//! `local_comment_cli_rest`: a comment creates a staging, one reply follows
//! it to `ready`, the CLI reads and waits on it, REST destroys it, and all
//! three see it gone.

use std::time::Duration;

use anyhow::{Context, ensure};
use reqwest::Method;
use serde_json::Value;

use super::{
    both,
    shell::{command, output, until},
    staging::{approved, clear, is, settled},
    stand::{Stand, Who},
    step,
};

const NAME: &str = "e2e-comment";
/// The demo issue the commands are written on.
const ISSUE: &str = "2";
const COMMENTS: &str = "/repos/demo/hello/issues/2/comments?per_page=100";

pub async fn local() -> anyhow::Result<()> {
    let stand = Stand::local().await?;
    clear(&stand, NAME).await?;
    let ran = scenario(&stand).await;
    both(ran, clear(&stand, NAME).await)
}

async fn scenario(stand: &Stand) -> anyhow::Result<()> {
    let asked = comment(stand, &format!("sandcastle create {NAME} hello=feature")).await?;
    let first = reply(stand, asked, NAME).await?;
    step(&format!("one reply, the comment {}", first["id"]));

    // the reply says it is ready only once it is: any approval comes first
    let seq = until(
        "the staging the comment creates",
        Duration::from_mins(1),
        Duration::from_secs(1),
        || async {
            let path = format!("/stagings/{NAME}");
            let read = stand.rest(Who::Agent, Method::GET, &path, None).await?;
            let seq = read.json()["seq"].as_u64().filter(|_| read.status == 200);
            Ok(seq.ok_or(read.text))
        },
    )
    .await?;
    is(&approved(stand, NAME, seq).await?, "ready")?;
    let ready = reply(stand, asked, "status: ready").await?;
    ensure!(
        ready["id"] == first["id"],
        "expected the reply {} edited in place, got another: {ready:#}",
        first["id"]
    );
    step("that reply, edited in place, says ready");

    output(
        Duration::from_mins(1),
        &mut command(&stand.var("LOGIN")?, &[]),
    )
    .await?;
    for verb in ["status", "wait"] {
        let said = cli(stand, &[verb, NAME]).await?;
        ensure!(
            said.contains("status: ready"),
            "sandcastle {verb}: expected ready, got {said}"
        );
    }
    step("the CLI's status and wait say ready");

    let path = format!("/stagings/{NAME}");
    let handle = stand.ok(Who::Agent, Method::DELETE, &path, None).await?;
    let seq = handle["seq"].as_u64().context("a handle with no seq")?;
    is(&settled(stand, NAME, seq).await?, "destroyed")?;

    let listed = stand.ok(Who::Agent, Method::GET, "/stagings", None).await?;
    ensure!(
        !listed.to_string().contains(NAME),
        "REST still lists it: {listed}"
    );
    let listed = cli(stand, &["list"]).await?;
    ensure!(!listed.contains(NAME), "the CLI still lists it: {listed}");
    let asked = comment(stand, &format!("sandcastle status {NAME}")).await?;
    reply(stand, asked, "status: destroyed").await?;
    step("REST destroyed it, and REST, the CLI and a comment see it gone");
    Ok(())
}

/// Writes a comment on the demo issue as the demo agent: its id.
async fn comment(stand: &Stand, body: &str) -> anyhow::Result<u64> {
    let mut script = command(&stand.var("COMMENT")?, &["demo-agent", ISSUE, body]);
    let posted = output(Duration::from_mins(1), &mut script).await?;
    let json: Value = serde_json::from_str(&posted).context(posted)?;
    step(&format!("commented {body:?}"));
    json["id"].as_u64().context("a comment with no id")
}

/// The one reply of Sandcastle's after the comment `asked` once it says
/// `text`; a second reply fails. A pass, which edits a reply, runs between two
/// reads.
async fn reply(stand: &Stand, asked: u64, text: &str) -> anyhow::Result<Value> {
    let bot = stand.var("BOT")?;
    until(
        &format!("a reply saying {text:?}"),
        Duration::from_mins(2),
        Duration::from_secs(1),
        || async {
            let answer = stand.github(Method::GET, COMMENTS, None).await?.json();
            let after = |c: &&Value| {
                c["id"].as_u64().is_some_and(|id| id > asked) && c["user"]["login"] == bot.as_str()
            };
            let comments = answer.as_array().cloned().unwrap_or_default();
            let replies: Vec<&Value> = comments.iter().filter(after).collect();
            ensure!(
                replies.len() < 2,
                "expected one reply, got {}: {replies:#?}",
                replies.len()
            );
            match replies.first() {
                Some(r) if r["body"].as_str().is_some_and(|b| b.contains(text)) => {
                    Ok(Ok((*r).clone()))
                }
                other => {
                    stand.pass().await?;
                    Ok(Err(format!("{other:#?}")))
                }
            }
        },
    )
    .await
}

/// The stand's CLI as the demo agent it is logged in as.
async fn cli(stand: &Stand, args: &[&str]) -> anyhow::Result<String> {
    let mut cli = command(&stand.var("CLI")?, args);
    // the start's own token, an hour old perhaps, would come before the login
    cli.env_remove("SANDCASTLE_TOKEN");
    output(Duration::from_mins(5), &mut cli).await
}
