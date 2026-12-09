//! The operations on configs and approvals: the config in effect, the pending
//! one, an approver's approvals and the release of a lock.

use std::sync::Arc;

use crate::{
    basis::Basis,
    config::{Config, Configs, CurrentConfig},
    control::{self, Current},
    events::{self, Event, What},
    faults::fault,
    providers::RepoTokens,
    staging::{
        Approved, BuildRef, HeldLock, JOURNALS, Status, Unlock, Unlocked, rfc3339, valid_name,
    },
    trust::{self, Trust},
};

use super::{
    OpError, Ops,
    admission::go_on_trusted,
    errors::{err, no_config},
    journal::put,
    read,
    trusted::show_again,
};

/// What an approval answers: a manifest's trust, or a PR's roots.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(untagged)]
pub enum Approval {
    Trust(Approved),
    Roots(crate::roots::RootsApproved),
}

impl Ops {
    /// The approved config in effect now (`config/current`, read at each
    /// call), `None` while nothing is approved.
    ///
    /// # Errors
    ///
    /// When the Store fails or the record of the approved config does not parse.
    pub fn current(&self) -> Result<Option<Arc<Config>>, OpError> {
        Ok(self.approved()?.map(|(_, config)| config))
    }

    /// The same, with its record (id, commit, content).
    pub(super) fn approved(&self) -> Result<Option<(Current, Arc<Config>)>, OpError> {
        let Some((generation, current)) = control::current(&*self.store)? else {
            return Ok(None);
        };
        if let Some((g, c, config)) = &*self.config.lock().unwrap()
            && *g == generation
        {
            return Ok(Some((c.clone(), config.clone())));
        }
        // parsed outside the lock: an entry is only ever of its generation
        let config = Arc::new(current.config()?);
        *self.config.lock().unwrap() = Some((generation, current.clone(), config.clone()));
        Ok(Some((current, config)))
    }

    /// The approved config in effect now with its record; refused with
    /// `no_config` while nothing is approved.
    pub(super) fn approved_or_refused(&self) -> Result<(Current, Arc<Config>), OpError> {
        self.approved()?.ok_or_else(no_config)
    }

    /// The approved config in effect now; every staging operation is
    /// refused with `no_config` while nothing is approved.
    ///
    /// # Errors
    ///
    /// With `no_config` while nothing is approved, or when the Store fails.
    pub fn config(&self) -> Result<Arc<Config>, OpError> {
        self.current()?.ok_or_else(no_config)
    }

    /// Whether `account` may run staging operations: the current config's
    /// `allow` lists it (no one while nothing is approved).
    pub fn allowed(&self, account: &str) -> bool {
        let config = self.current().ok().flatten();
        config.is_some_and(|c| c.allow.iter().any(|a| a == account))
    }

    /// Whether `account` is an approver of this instance.
    pub fn approver(&self, account: &str) -> bool {
        self.approvers.iter().any(|a| a == account)
    }

    /// The views of the configs, for any authenticated caller (REST and the
    /// CLI, never MCP): the current config and the pending one.
    ///
    /// # Errors
    ///
    /// When the Store fails or the record does not parse.
    pub fn configs(&self) -> Result<Configs, OpError> {
        Ok(control::configs(&*self.store)?)
    }

    /// Approves the pending config `id` as `actor`, making it the current
    /// config (REST and the CLI, never MCP): refused with `not_approver`
    /// unless `actor` is an approver; else with `config_problems` (each
    /// problem named) for the pending config when its bytes have problems
    /// or a secret of its `env_secrets` is out of reach, judged now,
    /// `stale_config` for an id once pending and no longer, `already_current`
    /// for the current config's id, and
    /// `unknown_config` for any other id ([`control::approve`]); with the
    /// GitHub App ([`Ops::with_installations`]), `config_problems` too for a
    /// pending config without problems whose repositories span more than one
    /// of its installations, asked of GitHub now (`github` when it cannot
    /// be). It answers
    /// the config it made current, which applies from the next call, and
    /// wakes a background loop waiting out its interval.
    ///
    /// # Errors
    ///
    /// With `not_approver`, `config_problems`, `stale_config`, `already_current`, `unknown_config` or
    /// `github` as above, or when the Store fails.
    pub async fn approve_config(&self, actor: &str, id: &str) -> Result<CurrentConfig, OpError> {
        if !self.approver(actor) {
            return Err(err(
                "not_approver",
                format!("{actor} is not an approver of this instance"),
            ));
        }
        if let Some(content) = control::approvable(&*self.store, id)? {
            let config = Config::from_yaml(&content).map_err(|e| err("internal", e.to_string()))?;
            if let Some(app) = &self.installations {
                self.one_installation(&**app, id, &config.repos).await?;
            }
        }
        let current = control::approve(&*self.store, &self.faults, self.reached(), id).await?;
        self.approved.notify_waiters();
        Ok(CurrentConfig {
            id: current.id,
            commit: current.commit,
        })
    }

    /// Refuses `config_problems` when `repos`, of the config `id`, span more
    /// than one installation of the GitHub App `app`, each named with its
    /// repositories: an execution's token is minted on one.
    async fn one_installation(
        &self,
        app: &dyn RepoTokens,
        id: &str,
        repos: &[String],
    ) -> Result<(), OpError> {
        let mut found = std::collections::BTreeMap::<u64, Vec<&str>>::new();
        for repo in repos {
            let what = format!("the GitHub App's installation on {repo}");
            let installation = self.bounded(&what, app.installation(repo)).await;
            let installation = installation.map_err(|e| err("github", format!("{e:#}")))?;
            found.entry(installation).or_default().push(repo);
        }
        if found.len() < 2 {
            return Ok(());
        }
        let each = found.iter().map(|(installation, repos)| {
            format!("installation {installation} holds {}", repos.join(", "))
        });
        Err(err(
            "config_problems",
            format!(
                "the config {id} has problems, and is not approved: its repositories span {} \
                 installations of the GitHub App, and an execution's token reads one: {}",
                found.len(),
                each.collect::<Vec<_>>().join("; ")
            ),
        ))
    }

    /// Approves `id` as `actor` over REST or with the CLI: as
    /// [`Ops::approve_on`] with no basis.
    ///
    /// # Errors
    ///
    /// As [`Ops::approve_on`].
    pub async fn approve(&self, actor: &str, id: &str) -> Result<Approval, OpError> {
        self.approve_on(actor, id, None).await
    }

    /// Approves `id` as `actor`, given by comment on the issue or PR `on`
    /// (none over REST and the CLI): refused with `not_approver` unless
    /// `actor` is an approver. A PR's root approval id, current or void, is
    /// approved as [`Ops::approve_roots`] does; any other id is a pending
    /// manifest's ([`Ops::approve_manifest`]).
    ///
    /// # Errors
    ///
    /// With `not_approver`, or as the approval of a root id or of a
    /// manifest.
    pub async fn approve_on(
        &self,
        actor: &str,
        id: &str,
        on: Option<&Basis>,
    ) -> Result<Approval, OpError> {
        if !self.approver(actor) {
            return Err(err(
                "not_approver",
                format!("{actor} is not an approver of this instance"),
            ));
        }
        if let Some(roots) = self.approve_roots(actor, id, on).await? {
            return Ok(Approval::Roots(roots));
        }
        self.approve_manifest(actor, id).await.map(Approval::Trust)
    }

    /// Approves the pending manifest `id` as `actor` (PRD §11.1): refused
    /// with `not_approver` unless `actor` is an approver, and with
    /// `unknown_approval` unless `id` is the pending manifest of a staging
    /// waiting for approval, changing nothing. Else it records trust of the
    /// manifest's components first, then restarts every staging waiting for
    /// approval whose components are now all trusted: the same seq goes on,
    /// launched as `approval <id> by <actor>`. An execution that writes its
    /// wait after this scan reads trust again and goes on by itself.
    ///
    /// # Errors
    ///
    /// With `not_approver` or `unknown_approval` as above, or when the Store fails.
    ///
    /// # Panics
    ///
    /// When the staging found waiting for approval `id` has no approval recorded
    /// on its result, which a waiting staging always has.
    async fn approve_manifest(&self, actor: &str, id: &str) -> Result<Approved, OpError> {
        let store = &*self.store;
        let mut pending = None;
        for key in store.list(JOURNALS)? {
            if let Some((_, journal)) = read(store, &key[JOURNALS.len()..])?
                && journal.waits_on(id)
            {
                pending = Some(journal);
                break;
            }
        }
        let Some(pending) = pending else {
            return Err(err(
                "unknown_approval",
                format!("no staging waits for approval {id}"),
            ));
        };
        let approval = pending.result.approval.expect("waiting");
        let at = rfc3339(self.clock.now());
        // Every directory of the whole closure, not only what the approval
        // listed, before the first component's trust: that record is what
        // lets a pass (or a waiting execution) release a staging.
        for u in &pending.untrusted {
            for dir in u.directories.iter().chain(&u.remote_modules) {
                trust::record_dir(store, dir, id, actor, &at)?;
            }
        }
        for (u, component) in pending.untrusted.iter().zip(&approval.components) {
            let trust = Trust {
                role: u.role.clone(),
                component: component.clone(),
                approval: id.into(),
                by: actor.into(),
                at: at.clone(),
            };
            trust::record(store, &u.digest, &trust)?;
        }
        let by = format!("approval {id} by {actor}");
        let mut restarted = Vec::new();
        for key in store.list(JOURNALS)? {
            let name = &key[JOURNALS.len()..];
            let seq = go_on_trusted(store, &*self.clock, name)?;
            if seq.is_none() {
                show_again(store, &self.settings.github, name)?;
            }
            if let Some(seq) = seq {
                if let Err(e) = self.ensure(name, &by).await {
                    eprintln!("{name}: {e}");
                }
                let name = name.to_owned();
                restarted.push(BuildRef { name, seq });
            }
        }
        Ok(Approved {
            id: id.into(),
            components: approval.components,
            restarted,
        })
    }

    /// Releases the lock `lock` that the staging `name` waits on, as `actor`
    /// (REST and the CLI, never MCP): refused with `not_approver` unless
    /// `actor` is an approver, `not_found` for no such staging,
    /// `not_waiting_on_lock` unless its latest seq needs attention for a
    /// lock, `wrong_lock` unless `lock` is the id that seq names, and
    /// `stale_lock` unless the record on the state now is that very record
    /// (its id and generation): a refusal changes nothing. Else one
    /// conditional write turns the seq back to converging and records the
    /// release (id and generation) by `actor`; the seq's run deletes the
    /// record only while it is still at that generation, and goes on. The
    /// launch is claimed as for any converging seq, launched as `unlock
    /// <lock> by <actor>`; one that dies here is the reconciler's.
    ///
    /// # Errors
    ///
    /// With `not_approver`, `not_found`, `not_waiting_on_lock`, `wrong_lock` or
    /// `stale_lock` as above, with `internal` when the state lock cannot be read,
    /// or when the Store fails.
    ///
    /// # Panics
    ///
    /// When a status does not serialize to JSON, which it always does.
    pub async fn unlock(&self, actor: &str, name: &str, lock: &str) -> Result<Unlock, OpError> {
        if !self.approver(actor) {
            return Err(err(
                "not_approver",
                format!("{actor} is not an approver of this instance"),
            ));
        }
        let store = &*self.store;
        loop {
            let journal = valid_name(name).then(|| read(store, name));
            let Some((generation, mut journal)) = journal.transpose()?.flatten() else {
                return Err(err("not_found", format!("no staging {name}")));
            };
            let seq = journal.result.seq;
            let waiting = journal.foreign.clone();
            let Some(waits) = waiting.filter(|_| journal.result.status == Status::NeedsAttention)
            else {
                let status = serde_json::to_value(journal.result.status).expect("a status");
                return Err(err(
                    "not_waiting_on_lock",
                    format!(
                        "staging {name} seq {seq} is {}: it waits on no lock",
                        status.as_str().unwrap_or_default()
                    ),
                ));
            };
            if waits.id != lock {
                return Err(err(
                    "wrong_lock",
                    format!(
                        "staging {name} seq {seq} waits on the lock {} (held by {}), not {lock}",
                        waits.id, waits.holder
                    ),
                ));
            }
            let now = self
                .state
                .lock(name)
                .await
                .map_err(|e| err("internal", format!("the state lock of {name}: {e:#}")))?;
            match now {
                Some(now) if now.id == waits.id && now.generation == waits.generation => {}
                Some(now) => {
                    return Err(err(
                        "stale_lock",
                        format!(
                            "the lock {lock} on the state of {name} was replaced: it is now locked by {} (lock {}); an approver's update or destroy reads it again",
                            now.holder, now.id
                        ),
                    ));
                }
                None => {
                    return Err(err(
                        "stale_lock",
                        format!(
                            "the lock {lock} is no longer on the state of {name}: an approver's update or destroy goes on"
                        ),
                    ));
                }
            }
            journal.result.status = Status::Converging;
            journal.result.attention = None;
            journal.foreign = None;
            journal.unlocked = Some(Unlocked {
                id: waits.id.clone(),
                generation: waits.generation,
                by: actor.into(),
            });
            if !put(store, name, &journal, generation)? {
                continue;
            }
            let what = What::Unlocked {
                lock: waits.id.clone(),
                generation: waits.generation,
                by: actor.into(),
            };
            let at = rfc3339(self.clock.now());
            events::append(store, name, seq, &[Event { at, what }])?;
            fault!(self.faults, "after-unlock");
            if let Err(e) = self
                .ensure(name, &format!("unlock {lock} by {actor}"))
                .await
            {
                eprintln!("{name}: {e}");
            }
            return Ok(Unlock {
                name: name.into(),
                seq,
                lock: HeldLock {
                    id: waits.id,
                    holder: waits.holder,
                },
            });
        }
    }
}
