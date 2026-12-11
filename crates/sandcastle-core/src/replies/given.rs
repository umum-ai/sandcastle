//! A create or destroy given with a basis over MCP, REST or the CLI: the
//! same command as by comment on that basis, and a comment of its own on
//! it, which follows its seq as a reply to a command by comment does.

use std::fmt::Write;

use crate::{
    ops::{OpError, Ops, Sender, request_id},
    receipts::{Answer, Command},
    staging::{Op, rfc3339},
};

use super::{Reply, put, shown};

impl Ops {
    /// Records `command` under a receipt and settles it ([`Ops::command`]),
    /// launching its execution: its request id and answer. With a basis,
    /// the record of its comment ([`Reply::key`]) is written first, claimed
    /// by this process, and moved on once the command is settled
    /// ([`Ops::advance`]): posted as the bot on the basis, edited by
    /// a pass until it shows the seq's end. A refusal writes no
    /// comment, and neither does a retry of a recorded request id (its
    /// record is there already). Nothing is written while no config is
    /// approved or the request id is malformed.
    pub(crate) async fn given(
        &self,
        sender: &Sender<'_>,
        command: Command,
    ) -> Result<(String, Answer), OpError> {
        self.config()?;
        let id = request_id(sender)?;
        let sender = Sender {
            request_id: Some(&id),
            ..*sender
        };
        // one time for the comment's record and the receipt
        let issued_at = rfc3339(self.clock.now());
        let Some(basis) = command.basis.as_ref().map(ToString::to_string) else {
            let (id, answer, _) = self.command(&sender, command, issued_at, true).await?;
            return Ok((id, answer));
        };
        let text = quoted(&sender, &command);
        let reply = Reply {
            request_id: id.clone(),
            actor: sender.actor.into(),
            surface: sender.surface.into(),
            basis,
            body: format!("> {}\n\nAdmitting the command…", shown(&text)),
            command: text,
            issued_at: issued_at.clone(),
            comment: None,
            staging: Some(command.clone()),
            ended: false,
            shown: false,
            run: None,
            holder: Some(self.me.clone()),
            posting: None,
            again: false,
        };
        let key = reply.key();
        let recorded = put(&*self.store, &reply, 0)?.is_some();
        let claim = recorded.then(|| self.claimed(&key));
        let (id, answer, _) = self.command(&sender, command, issued_at, true).await?;
        if let Some(claim) = claim
            && self.comments.is_some()
            && let Err(e) = self.move_on(&key, claim, false).await
        {
            eprintln!("the comment of request {id}: {e:#}");
        }
        Ok((id, answer))
    }
}

/// The command as its comment quotes it: `create hello-3 web=main by
/// demo-agent over the CLI`.
fn quoted(sender: &Sender<'_>, command: &Command) -> String {
    let verb = match command.op {
        Op::Up => "create",
        Op::Down => "destroy",
    };
    let refs = command
        .overrides
        .iter()
        .fold(String::new(), |mut refs, (svc, r)| {
            let _ = write!(refs, " {svc}={r}");
            refs
        });
    let over = match sender.surface {
        "mcp" => "MCP",
        "cli" => "the CLI",
        _ => "REST",
    };
    format!(
        "{verb} {}{refs} by {} over {over}",
        command.name, sender.actor
    )
}
