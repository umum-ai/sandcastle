//! The issue comments and collaborator permissions double, as the bot sees
//! them.

use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;
use sandcastle_core::providers::{IssueComment, IssueComments, Refused};
use tokio::sync::{Notify, oneshot};

/// The login of [`FakeComments`]' bot.
pub const BOT: &str = "sandcastle[bot]";

/// GitHub's issue comments and collaborator permissions as the bot sees
/// them: a permission per repository and login (`none` for any other), the
/// comments posted, oldest first, the edits asked, and the switches a test
/// turns: every permission read fails, every post and edit is refused, an
/// edit's answer is withheld, the next post waits for the test (and may
/// be made by GitHub once its caller gave up: [`FakeComments::land`]).
#[derive(Default)]
pub struct FakeComments {
    /// `"{repo} {login}"` → `admin`, `write`, `read` or `none`.
    pub permissions: Mutex<BTreeMap<String, String>>,
    pub permission_fails: Mutex<bool>,
    /// Every comment posted: its repository, its issue and itself.
    pub posted: Mutex<Vec<(String, u64, IssueComment)>>,
    pub refuse: Mutex<bool>,
    /// Every post asked, refused or not.
    pub posts: Mutex<usize>,
    /// Every edit asked, refused or not: the comment's id and the body.
    pub edits: Mutex<Vec<(u64, String)>>,
    /// While set, an edit is applied and its answer withheld (an error, as
    /// when GitHub's answer is lost).
    pub withhold: Mutex<bool>,
    pub held: Mutex<Option<oneshot::Receiver<()>>>,
    /// Told when a held post waits.
    pub holding: Notify,
    /// The held post's repository, issue and body while it waits.
    pub waiting: Mutex<Option<(String, u64, String)>>,
}

impl FakeComments {
    pub fn permit(&self, repo: &str, login: &str, permission: &str) {
        let key = format!("{repo} {login}");
        self.permissions
            .lock()
            .unwrap()
            .insert(key, permission.into());
    }

    /// The comments posted on `repo`'s issue `number`.
    pub fn on(&self, repo: &str, number: u64) -> Vec<IssueComment> {
        let posted = self.posted.lock().unwrap();
        let on = posted
            .iter()
            .filter(|(r, n, _)| r == repo && *n == number)
            .map(|(_, _, c)| c.clone())
            .collect();
        drop(posted);
        on
    }

    /// Adds the bot's comment `body` on `repo`'s issue `number`: its id.
    pub fn add(&self, repo: &str, number: u64, body: &str) -> u64 {
        let mut posted = self.posted.lock().unwrap();
        let id = 9_000_000 + posted.len() as u64;
        let comment = IssueComment {
            id,
            login: BOT.into(),
            bot: true,
            body: body.into(),
        };
        posted.push((repo.into(), number, comment));
        id
    }
}

#[async_trait]
impl IssueComments for FakeComments {
    fn login(&self) -> &str {
        BOT
    }

    async fn permission(&self, repo: &str, login: &str) -> anyhow::Result<String> {
        if *self.permission_fails.lock().unwrap() {
            anyhow::bail!("GET /repos/{repo}/collaborators/{login}/permission: 502 Bad Gateway");
        }
        let key = format!("{repo} {login}");
        let permissions = self.permissions.lock().unwrap();
        Ok(permissions
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "none".into()))
    }

    async fn comments(&self, repo: &str, number: u64) -> anyhow::Result<Vec<IssueComment>> {
        Ok(self.on(repo, number))
    }

    async fn post(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<u64> {
        *self.posts.lock().unwrap() += 1;
        let held = self.held.lock().unwrap().take();
        if let Some(held) = held {
            *self.waiting.lock().unwrap() = Some((repo.into(), number, body.into()));
            self.holding.notify_one();
            let _ = held.await;
            self.waiting.lock().unwrap().take();
        }
        if *self.refuse.lock().unwrap() {
            let call = format!("POST /repos/{repo}/issues/{number}/comments");
            return Err(Refused(format!("{call}: 503 Service Unavailable")).into());
        }
        Ok(self.add(repo, number, body))
    }

    /// As GitHub's `PATCH /repos/{repo}/issues/comments/{id}`: only an
    /// existing comment of `repo`, and only the bot's own (403 for another's).
    async fn edit(&self, repo: &str, id: u64, body: &str) -> anyhow::Result<()> {
        self.edits.lock().unwrap().push((id, body.into()));
        let call = format!("PATCH /repos/{repo}/issues/comments/{id}");
        if *self.refuse.lock().unwrap() {
            anyhow::bail!("{call}: 503 Service Unavailable");
        }
        let mut posted = self.posted.lock().unwrap();
        let found = posted.iter_mut().find(|(r, _, c)| r == repo && c.id == id);
        let Some((_, _, comment)) = found else {
            anyhow::bail!("{call}: 404 Not Found");
        };
        if comment.login != BOT {
            anyhow::bail!("{call}: 403 Forbidden");
        }
        comment.body = body.into();
        drop(posted);
        if *self.withhold.lock().unwrap() {
            anyhow::bail!("{call}: no answer");
        }
        Ok(())
    }
}
