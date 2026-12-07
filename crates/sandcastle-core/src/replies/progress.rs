//! Where the seq of a reply's `create` or `destroy` stands.

use crate::{
    ops::{self, OpError, Ops, Sender},
    receipts::{self, Answer, Command, Receipt},
    staging::Status,
};

use super::{Progress, Reply, publish::sibling_end, shown, yaml};

impl Ops {
    /// Where the seq of the `create` or `destroy` `command` of `reply`
    /// stands. A command without a receipt, or with one still `received`,
    /// is admitted first ([`Ops::command`]), as its comment's, at the
    /// record's `issued_at` (a recovery stamps no time of its own): a refusal is
    /// its reply's end, as is a receipt of that id for another command
    /// (`request_id_reused`). Then its seq's block: the one its admission
    /// wrote, when admitted now; the end its destroy of a destroyed staging
    /// was answered with; `superseded` (naming the seq
    /// after it) once a newer seq superseded it while it waited; the block
    /// the journal kept for it once it ended and a newer seq came; else the
    /// staging's current block, the end once it is `ready`, `failed` or
    /// `destroyed`; else the end the other record of its request id shows
    /// for the same command ([`Reply::key`]).
    pub(super) async fn progress(
        &self,
        reply: &Reply,
        command: Command,
    ) -> anyhow::Result<Progress> {
        let id = &reply.request_id;
        let store = &*self.store;
        let (mut launch, mut first) = (None, None);
        let answer = match receipts::read(store, id)? {
            Some((_, r)) if !r.command.same(&command) => Answer::Refusal {
                code: "request_id_reused".into(),
                message: format!("request id {id} was used for another command"),
            },
            Some((
                _,
                Receipt {
                    answer: Some(answer),
                    ..
                },
            )) => answer,
            _ => {
                let sender = Sender {
                    actor: &reply.actor,
                    surface: &reply.surface,
                    request_id: Some(id),
                    basis: Some(&reply.basis),
                };
                let issued_at = reply.issued_at.clone();
                match self
                    .command(&sender, command.clone(), issued_at, false)
                    .await
                {
                    Ok((_, answer, admitted)) => {
                        if let Answer::Handle {
                            name,
                            status: Status::Converging,
                            ..
                        } = &answer
                        {
                            (launch, first) = (Some(name.clone()), admitted);
                        }
                        answer
                    }
                    Err(e) if matches!(e.code.as_str(), "internal" | "admission_in_progress") => {
                        anyhow::bail!("its admission: {e}")
                    }
                    Err(OpError { code, message }) => Answer::Refusal { code, message },
                }
            }
        };
        let quoted = format!("> {}\n\n", shown(&reply.command));
        let ended = |body: String| Progress {
            body: quoted.clone() + &body,
            ended: true,
            refused: false,
            taken: None,
            launch: None,
        };
        let (name, seq) = match answer {
            Answer::Refusal { code, message } => {
                let body = yaml::<()>(Err(OpError { code, message }));
                return Ok(Progress {
                    refused: true,
                    ..ended(body)
                });
            }
            Answer::Handle { name, seq, .. } => (name, seq),
        };
        let Some((_, journal)) = ops::read(store, &name)? else {
            anyhow::bail!("no staging {name}, which seq {seq} was admitted for");
        };
        // admitted now: the first body is the admission's, however far an
        // execution another pass launched has gone since
        let answered = journal.answered.get(id).cloned();
        let (block, end) = match (first, answered, journal.kept.get(&seq)) {
            (Some(first), _, _) => (first, false),
            (None, Some(answered), _) => (answered, true),
            _ if journal.superseded.contains(&seq) => (ops::superseded(&name, seq), true),
            (None, None, Some(kept)) => (kept.clone(), true),
            (None, None, None) if journal.result.seq == seq => {
                let end = !journal.result.status.waits();
                (journal.result, end)
            }
            // the other record of this request id took the end and released
            // it before this one was moved on: its end is this one's too
            (None, None, None) => {
                return Ok(ended(sibling_end(store, reply, &command)?.unwrap_or_else(|| {
                    format!(
                        "Staging {name} seq {seq} ended before seq {}, and its result was not kept.",
                        journal.result.seq
                    )
                })));
            }
        };
        let block = block.under(&self.settings.public_url);
        Ok(Progress {
            body: quoted + &yaml(Ok(block)),
            ended: end,
            refused: false,
            taken: end.then_some((name, seq)),
            launch,
        })
    }
}
