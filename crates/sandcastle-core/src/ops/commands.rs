//! Create, destroy and the commands under a receipt, settled once and
//! answered again on a retry.

use std::collections::BTreeMap;

use crate::{
    basis::Basis,
    receipts::{
        self, Answer, Command, RECEIPTS, Receipt, SUPERSEDED, State, new_request_id,
        valid_request_id,
    },
    replies::COMMENT,
    staging::{DestroyHandle, Handle, Journal, Op, ResultBlock, Status, valid_name},
    store::StoreError,
    watermark::{self, Watermark},
};

use super::{OpError, Ops, Sender, errors::err, guards::Mark, read};

impl Ops {
    /// Creates or updates the staging `name` (as `admit_up` does) under
    /// a receipt: the same request id with the same command answers the
    /// first answer again, whatever happened since. With the sender's
    /// basis (`owner/repo#N`, parsed before anything is written: else
    /// `invalid_basis`), the name defaults to the basis's
    /// ([`Basis::name`]) and the command is the same as by comment on it,
    /// with a comment of its own on the basis ([`Ops::given`]).
    ///
    /// # Errors
    ///
    /// With the refusal the command is answered with, or when the Store fails.
    pub async fn create(
        &self,
        sender: &Sender<'_>,
        name: Option<&str>,
        overrides: &BTreeMap<String, String>,
    ) -> Result<Handle, OpError> {
        let basis = sender.basis.map(Basis::parse).transpose()?;
        let name = match (name, &basis) {
            (Some(name), _) => name.to_owned(),
            (None, Some(basis)) => basis.name(),
            (None, None) => {
                return Err(err(
                    "invalid_name",
                    "a create names its staging, or gives a basis to take the name from",
                ));
            }
        };
        let command = Command {
            op: Op::Up,
            name,
            overrides: overrides.clone(),
            basis,
            pull: false,
        };
        match self.given(sender, command).await? {
            (request_id, Answer::Handle { name, seq, .. }) => Ok(Handle {
                name,
                seq,
                request_id,
            }),
            (_, Answer::Refusal { code, message }) => Err(OpError { code, message }),
        }
    }

    /// Destroys the staging `name` (as `admit_down` does) under a
    /// receipt, as `create` does, with the sender's basis as `create`
    /// takes it (the name stays required).
    ///
    /// # Errors
    ///
    /// With the refusal the command is answered with, or when the Store fails.
    pub async fn destroy(&self, sender: &Sender<'_>, name: &str) -> Result<DestroyHandle, OpError> {
        let basis = sender.basis.map(Basis::parse).transpose()?;
        let command = Command {
            op: Op::Down,
            name: name.into(),
            overrides: BTreeMap::new(),
            basis,
            pull: false,
        };
        match self.given(sender, command).await? {
            (request_id, Answer::Handle { name, seq, status }) => Ok(DestroyHandle {
                name,
                seq,
                status,
                request_id,
            }),
            (_, Answer::Refusal { code, message }) => Err(OpError { code, message }),
        }
    }

    /// Records the command's receipt before anything else, then settles it;
    /// a retry of its request id waits for an admission in progress. Returns
    /// the request id, the receipt's answer and, when this call admitted a
    /// seq, the block its admission wrote. A malformed request id or one
    /// used for another command is refused, and nothing is written. Without
    /// `launch`, a staging left converging gets no execution here: the
    /// caller ensures it ([`Ops::ensure`]) once it has done what must come
    /// first (a reply's body taken while its seq is still converging).
    /// `issued_at` is the command's time ([`Receipt::issued_at`]).
    pub(crate) async fn command(
        &self,
        sender: &Sender<'_>,
        command: Command,
        issued_at: String,
        launch: bool,
    ) -> Result<(String, Answer, Option<ResultBlock>), OpError> {
        self.config()?;
        let id = request_id(sender)?;
        let receipt = Receipt {
            actor: sender.actor.into(),
            surface: sender.surface.into(),
            command,
            issued_at,
            state: State::Received,
            answer: None,
            admitter: self.me.clone(),
        };
        let store = &*self.store;
        if !receipts::put(store, &id, &receipt, 0)? {
            // shortcut: another actor's retry with the same command gets the
            // answer too (PRD §6.1 leaves it open); refuse it once it is settled.
            let first = receipts::read(store, &id)?.map(|(_, r)| r.command);
            if !first.is_some_and(|c| c.same(&receipt.command)) {
                return Err(err(
                    "request_id_reused",
                    format!("request id {id} was used for another command"),
                ));
            }
        }
        let mark = self.admitting.mark(&id).await;
        let by = format!("{} request {id}", sender.surface);
        let (answer, _, first) = self.settle(&id, mark, &by, launch).await?;
        Ok((id, answer, first))
    }

    /// The answer of receipt `id`, under its mark: the stored one, or the
    /// verdict reached now and stored before an execution starts. A receipt
    /// whose seq the journal names was admitted before its own update
    /// landed: it is marked admitted at that seq without a resolve.
    /// Otherwise its command is admitted as the newest of its name; a
    /// refusal is stored as `rejected`, a stale command's (`superseded`) as
    /// `superseded`. An internal error stores nothing: the
    /// receipt stays `received` for the next pass. When another process
    /// (`sandcastle reconcile` beside `serve`) stored its answer first, that
    /// answer stands. Another process's receipt is settled only once that
    /// admitter is dead, after taking it over: while it lives it alone
    /// decides (`admission_in_progress`). With `launch`, a staging left
    /// converging gets an execution if no live one holds its lease, launched as `by`; what that
    /// did is returned beside the answer ([`Ops::ensure`]).
    async fn settle(
        &self,
        id: &str,
        _mark: Mark<'_>,
        by: &str,
        launch: bool,
    ) -> Result<(Answer, Option<String>, Option<ResultBlock>), OpError> {
        let store = &*self.store;
        let (generation, mut receipt) = loop {
            let (generation, mut receipt) = receipts::read(store, id)?
                .ok_or_else(|| err("internal", format!("no receipt {id}")))?;
            if let Some(answer) = receipt.answer {
                return Ok((answer, None, None));
            }
            if receipt.admitter == self.me {
                break (generation, receipt);
            }
            if self.lives(&receipt.admitter).await? {
                return Err(err(
                    "admission_in_progress",
                    format!("{} is admitting request {id}", receipt.admitter),
                ));
            }
            receipt.admitter = self.me.clone();
            receipts::put(store, id, &receipt, generation)?;
        };
        let name = receipt.command.name.clone();
        // the seq the journal admitted for `id`, and whether a newer seq
        // superseded it while it waited (PRD §7.4)
        let evidence = || -> Result<Option<(u64, bool)>, StoreError> {
            if !valid_name(&name) {
                return Ok(None);
            }
            Ok(read(store, &name)?.and_then(|(_, j)| {
                let seq = j.receipts.iter().find(|(_, r)| *r == id).map(|(s, _)| *s)?;
                Some((seq, j.superseded.contains(&seq)))
            }))
        };
        let mut generation = generation;
        let mut evidence_now = evidence()?;
        let (answer, first) = match evidence_now {
            Some((seq, _)) => {
                let status = Status::Converging;
                (
                    Answer::Handle {
                        name: name.clone(),
                        seq,
                        status,
                    },
                    None,
                )
            }
            None => match self.admit_command(id, &receipt).await {
                Ok(admitted) => admitted,
                Err(e) if e.code == "internal" => return Err(e),
                Err(OpError { code, message }) => (Answer::Refusal { code, message }, None),
            },
        };
        receipt.answer = Some(answer.clone());
        let (answer, first) = loop {
            receipt.state = match &answer {
                Answer::Handle { .. } if matches!(evidence_now, Some((_, true))) => {
                    State::Superseded
                }
                Answer::Handle { .. } => State::Admitted,
                Answer::Refusal { code, .. } if code == SUPERSEDED => State::Superseded,
                Answer::Refusal { .. } => State::Rejected,
            };
            if receipts::put(store, id, &receipt, generation)? {
                break (answer, first);
            }
            let changed = || err("internal", format!("receipt {id} changed while settled"));
            let (now, stored) = receipts::read(store, id)?.ok_or_else(changed)?;
            if let Some(answer) = stored.answer {
                break (answer, None);
            }
            if stored.admitter != self.me {
                return Err(changed());
            }
            // a newer admission touched the unsettled receipt
            // ([`receipts::supersede`]): the journal says whether it ended
            // this seq
            (generation, evidence_now) = (now, evidence()?);
        };
        if let Answer::Handle {
            status: Status::Converging,
            ..
        } = answer
            && launch
        {
            let done = self.ensure(&name, by).await?;
            return Ok((answer, done.map(|d| format!("{name} {d}")), first));
        }
        Ok((answer, None, first))
    }

    /// Admits the command of `receipt` (request id `id`): its answer and,
    /// when it admitted a seq now, the block its admission wrote. A basis
    /// given over MCP, REST or the CLI is read from GitHub
    /// ([`Ops::basis_head`]); a comment's delivery said what it is.
    async fn admit_command(
        &self,
        id: &str,
        receipt: &Receipt,
    ) -> Result<(Answer, Option<ResultBlock>), OpError> {
        let (actor, command) = (receipt.actor.as_str(), &receipt.command);
        let name = command.name.clone();
        let basis = command.basis.as_ref();
        let comment = receipt.surface == COMMENT;
        let pull = comment.then_some(command.pull);
        let issued = Watermark {
            second: watermark::second(&receipt.issued_at).ok_or_else(|| {
                err(
                    "internal",
                    format!("receipt {id}: issued_at {:?} is no time", receipt.issued_at),
                )
            })?,
            comment: comment.then(|| id.parse().ok()).flatten(),
        };
        match command.op {
            Op::Up => {
                let (seq, block) = self.admit_up(id, receipt, pull, &issued).await?;
                let status = Status::Converging;
                Ok((Answer::Handle { name, seq, status }, block))
            }
            Op::Down => {
                // a destroy composes nothing: its basis is only checked
                if let (Some(given), None) = (basis, pull) {
                    self.basis_head(given, None).await?;
                }
                let basis = basis.map(Basis::to_string);
                self.admit_down(id, actor, &name, basis.as_deref(), &issued)
            }
        }
    }

    /// Refuses a command from `actor` on a staging that needs attention,
    /// unless `actor` is an approver: only an approver clears it.
    pub(super) fn clears(&self, journal: &Journal, actor: &str) -> Result<(), OpError> {
        if journal.result.status == Status::NeedsAttention && !self.approver(actor) {
            Err(journal.needs_approver(actor))
        } else {
            Ok(())
        }
    }

    /// Refuses `issued`, a command older than the journal's watermark
    /// ([`Watermark::stale`]): it ends superseded, naming the newest seq,
    /// and nothing is admitted (PRD §7.4).
    pub(super) fn newest(journal: &Journal, issued: &Watermark) -> Result<(), OpError> {
        if !journal.watermark.stale(issued) {
            return Ok(());
        }
        let (name, seq) = (&journal.result.name, journal.result.seq);
        Err(err(
            SUPERSEDED,
            format!(
                "this command, issued at {issued}, is older than the newest command admitted for staging {name}, issued at {}: seq {seq} supersedes it, and nothing was admitted",
                journal.watermark
            ),
        ))
    }

    /// Refuses a command from `basis` (by comment, or given over MCP, REST
    /// or the CLI) on a live staging bound to another basis
    /// (`bound_elsewhere`), naming that basis.
    pub(super) fn binds(journal: &Journal, basis: Option<&str>) -> Result<(), OpError> {
        journal.bound_elsewhere(basis).map_or(Ok(()), |bound| {
            Err(err(
                "bound_elsewhere",
                format!(
                    "staging {} is bound to {bound} until it is destroyed",
                    journal.result.name
                ),
            ))
        })
    }

    /// Settles every receipt still `received` that no admitter holds, and
    /// ends superseded every `admitted` one whose seq the journal
    /// superseded: the pass at the start of `serve` and on each tick.
    pub(super) async fn resume(&self, by: &str, done: &mut Vec<String>) -> Result<(), OpError> {
        // the journals read this pass, by name
        let mut journals = BTreeMap::new();
        // shortcut: reads every receipt on each pass; index the received
        // ones once an instance keeps many thousands of receipts.
        for key in self.store.list(RECEIPTS)? {
            let id = &key[RECEIPTS.len()..];
            let Some((_, receipt)) = receipts::read(&*self.store, id)? else {
                continue;
            };
            if receipt.state == State::Admitted {
                self.superseded_since(id, &receipt, &mut journals)?;
            }
            let pending = receipt.answer.is_none();
            let Some(mark) = pending.then(|| self.admitting.try_mark(id)).flatten() else {
                continue;
            };
            // boxed: a settlement inside each pass's future makes the pass too large
            match Box::pin(self.settle(id, mark, by, true)).await {
                Ok((answer, launched, _)) => {
                    done.push(match answer {
                        Answer::Handle { name, seq, .. } => {
                            format!("request {id}: admitted as {name} seq {seq}")
                        }
                        Answer::Refusal { code, .. } => format!("request {id}: refused ({code})"),
                    });
                    done.extend(launched);
                }
                Err(e) if e.code == "admission_in_progress" => {}
                Err(e) => eprintln!("receipt {id}: {e}"),
            }
        }
        Ok(())
    }
}

impl Ops {
    /// Ends superseded the admitted receipt `id` when the journal of its
    /// name superseded its seq: the newer admission's write of it
    /// ([`receipts::supersede`]) was lost with its process (PRD §7.4). Its
    /// answer stays, for retries.
    fn superseded_since(
        &self,
        id: &str,
        receipt: &Receipt,
        journals: &mut BTreeMap<String, Option<Journal>>,
    ) -> Result<(), OpError> {
        let Some(Answer::Handle { name, seq, .. }) = &receipt.answer else {
            return Ok(());
        };
        if !journals.contains_key(name) {
            let journal = if valid_name(name) {
                read(&*self.store, name)?.map(|(_, j)| j)
            } else {
                None
            };
            journals.insert(name.clone(), journal);
        }
        let ended = journals[name].as_ref().is_some_and(|j| {
            j.superseded.contains(seq) && j.receipts.get(seq).is_some_and(|r| r == id)
        });
        if ended {
            receipts::supersede(&*self.store, id)?;
        }
        Ok(())
    }
}

/// The request id of `sender`'s command: the one given, else a new one.
///
/// # Errors
///
/// `invalid_request_id` for a malformed one, or the failure to make one.
pub fn request_id(sender: &Sender<'_>) -> Result<String, OpError> {
    match sender.request_id {
        Some(id) if !valid_request_id(id) => Err(err(
            "invalid_request_id",
            format!("{id:?} is not [A-Za-z0-9][A-Za-z0-9._-]{{0,127}}"),
        )),
        Some(id) => Ok(id.to_owned()),
        None => Ok(new_request_id()?),
    }
}
