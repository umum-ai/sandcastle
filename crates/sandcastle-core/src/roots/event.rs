//! A `pull_request` delivery: the PR's revision and files read from
//! GitHub, its roots selected and recorded, its reply written.

use crate::{
    basis::Basis,
    ops::{OpError, Ops},
    providers::{PullFile, PullRevision},
    replies::{self, Reply},
    staging::rfc3339,
    webhook::PullRequest,
};

use super::{ROOTS, RootPr, approval_id, body, put, read, reply_id};

/// How many times a PR's files are read while its head moves.
const READS: usize = 5;

fn unavailable(message: String) -> OpError {
    OpError {
        code: "github_unavailable".into(),
        message,
    }
}

impl Ops {
    /// Takes a `pull_request` delivery (`opened`, `synchronize`; any other
    /// action is ignored) on the config in effect: `true` when it recorded
    /// a new selection of the PR's roots. A delivery whose head is not the
    /// PR's current one, or whose head is recorded already, changes
    /// nothing; nor does one with no config approved, or of a repository
    /// with no root and a PR with no record.
    ///
    /// # Errors
    ///
    /// `github_unavailable` when GitHub cannot be read (or the head kept
    /// moving while the files were read), `conflict` when another write of
    /// the PR's record came first, or the Store's failure: the delivery
    /// fails, and its redelivery takes it again.
    pub async fn pull_request_delivered(&self, event: &PullRequest) -> Result<bool, OpError> {
        if !matches!(event.action.as_str(), "opened" | "synchronize") {
            return Ok(false);
        }
        let Some(config) = self.current()? else {
            return Ok(false);
        };
        let basis = Basis {
            repo: event.repository.full_name.clone(),
            number: event.number,
        };
        let ours = config.roots.all().iter().any(|r| r.repo == basis.repo);
        if !ours && read(&*self.store, &basis)?.is_none() {
            return Ok(false);
        }
        let Some(mut revision) = self.revision(&basis).await? else {
            return Ok(false);
        };
        if revision.head != event.pull_request.head.sha {
            return Ok(false);
        }
        let mut reads = 0;
        let files = loop {
            if self.handled(&basis, &revision.head)? {
                return Ok(false);
            }
            let what = format!("the files of {}#{}", basis.repo, basis.number);
            let files = self.bounded(&what, self.github.pull_files(&basis.repo, basis.number));
            let files = files.await.map_err(|e| unavailable(format!("{e:#}")))?;
            let Some(again) = self.revision(&basis).await? else {
                return Ok(false);
            };
            let moved = again.head != revision.head;
            revision = again;
            if !moved {
                break files;
            }
            reads += 1;
            if reads == READS {
                return Err(unavailable(format!(
                    "the head of {}#{} moved on each of {READS} reads of its files",
                    basis.repo, basis.number
                )));
            }
        };
        let what = format!("the branch {} of {}", revision.base, basis.repo);
        let base_sha = self.bounded(&what, self.github.branch(&basis.repo, &revision.base));
        let base_sha = base_sha.await.map_err(|e| unavailable(format!("{e:#}")))?;
        let base_sha = base_sha.ok_or_else(|| unavailable(format!("{what}: no such branch")))?;
        let cut = (files.len() as u64) < revision.changed_files;
        let paths: Vec<String> = files
            .into_iter()
            .flat_map(
                |PullFile {
                     filename,
                     previous_filename,
                 }| { std::iter::once(filename).chain(previous_filename) },
            )
            .collect();
        let roots = config.roots.select(&basis.repo, &paths, cut);
        let shown = format!("{}#{}", basis.repo, basis.number);
        let (generation, old) =
            read(&*self.store, &basis)?.map_or((0, None), |(g, pr)| (g, Some(pr)));
        if old.as_ref().is_some_and(|pr| pr.head == revision.head)
            || old.is_none() && roots.is_empty()
        {
            return Ok(false);
        }
        let mut void = old.map(|pr| {
            let mut void = pr.void;
            void.extend(pr.approval);
            void
        });
        let approval = (!roots.is_empty() && !revision.fork)
            .then(|| approval_id(&shown, &revision.head, &base_sha));
        let pr = RootPr {
            basis: shown,
            head: revision.head,
            base: revision.base,
            base_sha,
            roots,
            cut,
            fork: revision.fork,
            approval,
            void: void.take().unwrap_or_default(),
        };
        if !put(&*self.store, &basis, &pr, generation)? {
            return Err(OpError {
                code: "conflict".into(),
                message: format!("{}: its record was written meanwhile", pr.basis),
            });
        }
        self.roots_reply(&basis, &pr, &event.sender.login).await?;
        Ok(true)
    }

    /// The PR's revision as GitHub shows it now; `None` when it has no such
    /// PR.
    async fn revision(&self, basis: &Basis) -> Result<Option<PullRevision>, OpError> {
        let what = format!("pull request {}#{}", basis.repo, basis.number);
        let read = self.bounded(&what, self.github.pull_revision(&basis.repo, basis.number));
        read.await.map_err(|e| unavailable(format!("{e:#}")))
    }

    /// Whether the PR's record is of `head` already.
    fn handled(&self, basis: &Basis, head: &str) -> Result<bool, OpError> {
        Ok(read(&*self.store, basis)?.is_some_and(|(_, pr)| pr.head == head))
    }

    /// Writes the PR's reply to show `pr`: its record is made with the
    /// first selection and posted; later, its body is replaced and the
    /// comment edited. What cannot be written now is left to the pass,
    /// which computes the body again from the PR's record.
    async fn roots_reply(&self, basis: &Basis, pr: &RootPr, actor: &str) -> Result<(), OpError> {
        let id = reply_id(basis);
        let body = body(pr, &basis.repo);
        for _ in 0..3 {
            let Some((generation, mut reply)) = replies::read(&*self.store, &id)? else {
                if pr.roots.is_empty() {
                    return Ok(());
                }
                let reply = Reply {
                    request_id: id.clone(),
                    actor: actor.into(),
                    surface: ROOTS.into(),
                    basis: pr.basis.clone(),
                    command: String::new(),
                    issued_at: rfc3339(self.clock.now()),
                    body: body.clone(),
                    comment: None,
                    staging: None,
                    run: None,
                    ended: false,
                    shown: false,
                    holder: None,
                    posting: None,
                };
                if self.reply(reply).await? {
                    return Ok(());
                }
                continue;
            };
            if reply.body != body {
                (reply.body, reply.shown) = (body.clone(), false);
                if replies::put(&*self.store, &reply, generation)?.is_none() {
                    continue;
                }
            }
            // a live holder publishes it, or the next pass does
            let written = match self.claim(&id).await {
                Ok(Some(_claim)) => self.advance(&id, false).await.map(drop),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            if let Err(e) = written {
                eprintln!("the reply to {}: {e:#}", pr.basis);
            }
            return Ok(());
        }
        Ok(())
    }
}
