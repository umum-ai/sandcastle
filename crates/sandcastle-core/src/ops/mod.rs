//! All surfaces share these operations. Each staging has its own lease,
//! so separate stagings can converge in parallel.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    clock::Clock,
    config::{Config, Settings},
    control::Current,
    faults::Faults,
    providers::{
        Builder, Documents, Executor, GitHub, HookDeliveries, Images, IssueComments, NoDocuments,
        NoSecrets, NoSharedStates, Passes, Registry, Remover, RepoTokens, Secrets, SharedStates,
        StateBackend,
    },
    store::Store,
};

use guards::{Admitting, Launching};

pub use commands::request_id;
pub use configs::Approval;
pub use converge::{Converge, superseded};
pub use errors::OpError;
pub(crate) use journal::{read, release};
pub use passes::{LAUNCH_ANSWER, PASSES, launch_pass};
pub use reconcile::Pass;
pub use remover::REMOVER;
pub(crate) use {
    admission::{LIVE, Slot},
    remover::Launched,
};

mod admission;
mod admit;
mod apply;
mod build;
mod check;
mod closed;
mod commands;
mod configs;
mod converge;
mod destroy;
mod errors;
mod guards;
mod journal;
mod lease;
mod passes;
mod probe;
mod reads;
mod reconcile;
mod redeliver;
mod refs;
mod remover;
mod run;
mod slots;
mod trusted;

/// How often `wait` re-reads the record and a failing probe is tried again.
pub const POLL: Duration = Duration::from_secs(1);

/// The longest one probe attempt may take, on the injected clock.
pub const PROBE_ATTEMPT: Duration = Duration::from_secs(10);

/// A seq fails at `start` when its last permitted start dies. A launch
/// marked as begun counts even if the launcher died before recording an
/// execution. A claim alone does not consume a start.
pub const MAX_STARTS: u32 = 3;

/// How often an execution that renews its lease ([`Converge::renews`])
/// renews it.
pub const LEASE_RENEW: Duration = Duration::from_secs(30);

/// How long a renewed lease keeps its holder alive after its last renewal,
/// whatever the `Executor` reports of its end: as long as a `gcp` process's
/// record (90 s, three renewals).
pub const LEASE_LIVENESS: Duration = Duration::from_secs(90);

/// Who sent a command, and how.
pub struct Sender<'a> {
    /// The account it was authenticated as.
    pub actor: &'a str,
    /// `mcp`, `api` (REST), `cli` (REST marked by the CLI) or `comment`.
    pub surface: &'a str,
    /// The client's request id; without one the server makes one.
    pub request_id: Option<&'a str>,
    /// The issue or pull request (`owner/repo#N`) the command names: a
    /// comment's own, or one given over MCP, REST or the CLI (parsed by
    /// [`Ops::create`] and [`Ops::destroy`]); none without one.
    pub basis: Option<&'a str>,
}

/// What `serve` does: admit commands and read the records.
pub struct Ops {
    /// The instance settings, read at the start.
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    /// This instance's images, for the sweeper.
    pub images: Arc<dyn Images>,
    /// Tells the sweeper whether a claim's attempt still runs, and its tag.
    pub builder: Arc<dyn Builder>,
    /// The instance's registry, whose asset bundles the sweeper deletes.
    pub registry: Arc<dyn Registry>,
    /// Fetches the metadata documents of clients identified by URL.
    pub documents: Arc<dyn Documents>,
    /// The records of the stagings' state locks, which `unlock` reads.
    pub state: Arc<dyn StateBackend>,
    pub clock: Arc<dyn Clock>,
    pub faults: Faults,
    /// This process's id, by which the `Executor` tells whether it lives: the
    /// admitter of the receipts and the launcher of the leases it writes.
    pub me: String,
    /// Where a reclamation's lines go as their events happen: `serve`'s log
    /// (stderr, the default), `sandcastle reconcile`'s output.
    pub say: Say,
    /// The GitHub logins whose `approve` is accepted ([`APPROVERS`] of
    /// `serve`'s environment, never the config).
    pub approvers: Vec<String>,
    /// The approved config last read, by the generation of its record.
    config: Mutex<Option<(u64, Current, Arc<Config>)>>,
    /// Told of each config approval: it wakes a waiting background loop.
    pub(crate) approved: tokio::sync::Notify,
    /// Told of each root approval, and of whatever else lets the roots' flow
    /// go on (an apply admitted, an unlock, a run ended, a step a pass
    /// made): the background loop runs a pass at once (one told during a
    /// pass runs another after it: the notification is kept until the loop
    /// waits). Where no loop runs, a pass is launched ([`Ops::launch_due`]).
    pub(crate) merge_due: tokio::sync::Notify,
    /// The runs of roots a pass saw unfinished, whose ends the background
    /// loop follows ([`crate::roots::WATCH`]).
    pub(crate) followed: crate::roots::Followed,
    /// The test merges the last pass found GitHub computing still.
    pub(crate) lagging: crate::roots::Lagging,
    admitting: Admitting,
    pub(crate) launching: Launching,
    /// GitHub.s issue comments as the bot: `serve` reads permissions and
    /// writes replies with them, `sandcastle reconcile` writes the replies
    /// owed ([`crate::replies`]).
    pub comments: Option<Arc<dyn IssueComments>>,
    /// The GitHub App's delivery log, which each reconciler pass reads to
    /// redeliver what failed ([`Ops::with_hooks`]); none: nothing is
    /// redelivered.
    pub hooks: Option<Arc<dyn HookDeliveries>>,
    /// Launches the removal a pass finds owed ([`Ops::with_remover`]);
    /// none: the pass removes it itself.
    pub remover: Option<Arc<dyn Remover>>,
    /// Launches the passes due at once ([`Ops::with_passes`]); none: the
    /// background loop runs them.
    pub passes: Option<Arc<dyn Passes>>,
    /// The GitHub App, asked for the installation of each repository of a
    /// config before it is approved ([`Ops::with_installations`]); none:
    /// not asked.
    pub installations: Option<Arc<dyn RepoTokens>>,
    /// The secrets the instance reaches, whose reach each pass and each
    /// `approve-config` judge for a pending config's `env_secrets`
    /// ([`Ops::with_secrets`]); by default none.
    pub secrets: Arc<dyn Secrets>,
    /// The shared states the instance reaches, whose reach each pass and
    /// each `approve-config` judge for a pending config's `read_state`
    /// ([`Ops::with_states`]); by default none.
    pub states: Arc<dyn SharedStates>,
}

/// The variable of `serve`'s environment that names the approvers: GitHub
/// logins, separated by commas or whitespace.
pub const APPROVERS: &str = "SANDCASTLE_APPROVERS";

/// The logins a value of [`APPROVERS`] names.
pub fn approvers(value: &str) -> Vec<String> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A writer of lines, called as each event happens.
pub type Say = Arc<dyn Fn(&str) + Send + Sync>;

/// What [`Ops::new`] builds on: one provider each, as `Converge`'s fields.
pub struct Providers {
    pub settings: Arc<Settings>,
    pub store: Arc<dyn Store>,
    pub github: Arc<dyn GitHub>,
    pub executor: Arc<dyn Executor>,
    pub images: Arc<dyn Images>,
    pub builder: Arc<dyn Builder>,
    pub registry: Arc<dyn Registry>,
    pub state: Arc<dyn StateBackend>,
    pub clock: Arc<dyn Clock>,
}

impl Ops {
    /// The operations over `providers`, as the process `me`.
    #[must_use]
    pub fn new(providers: Providers, me: String) -> Self {
        let Providers {
            settings,
            store,
            github,
            executor,
            images,
            builder,
            registry,
            state,
            clock,
        } = providers;
        Self {
            settings,
            store,
            github,
            executor,
            images,
            builder,
            registry,
            state,
            documents: Arc::new(NoDocuments),
            clock,
            faults: Faults::default(),
            me,
            say: Arc::new(|line| eprintln!("{line}")),
            approvers: Vec::new(),
            config: Mutex::default(),
            approved: tokio::sync::Notify::new(),
            merge_due: tokio::sync::Notify::new(),
            followed: crate::roots::Followed::default(),
            lagging: crate::roots::Lagging::default(),
            admitting: Admitting::default(),
            launching: Launching::default(),
            comments: None,
            hooks: None,
            remover: None,
            passes: None,
            installations: None,
            secrets: Arc::new(NoSecrets),
            states: Arc::new(NoSharedStates),
        }
    }

    /// The same, judging the reach of a config's `read_state` in `states`.
    #[must_use]
    pub fn with_states(self, states: Arc<dyn SharedStates>) -> Self {
        Self { states, ..self }
    }

    /// What this instance reaches, as a config's reach is judged.
    pub(crate) fn reached(&self) -> crate::control::Reached<'_> {
        crate::control::Reached {
            secrets: &*self.secrets,
            states: &*self.states,
        }
    }

    /// The same, judging the reach of a config's `env_secrets` in `secrets`.
    #[must_use]
    pub fn with_secrets(self, secrets: Arc<dyn Secrets>) -> Self {
        Self { secrets, ..self }
    }

    /// The same, stopping at the fault-injection points `faults` arms.
    #[must_use]
    pub fn with_faults(self, faults: Faults) -> Self {
        Self { faults, ..self }
    }

    /// The same, fetching client metadata documents with `documents`.
    #[must_use]
    pub fn with_documents(self, documents: Arc<dyn Documents>) -> Self {
        Self { documents, ..self }
    }

    /// The same, accepting `approve` from `approvers` (GitHub logins).
    #[must_use]
    pub fn with_approvers(self, approvers: Vec<String>) -> Self {
        Self { approvers, ..self }
    }

    /// The same, each reconciler pass redelivering the failed deliveries of
    /// `hooks`, the GitHub App's delivery log.
    #[must_use]
    pub fn with_hooks(self, hooks: Arc<dyn HookDeliveries>) -> Self {
        Self {
            hooks: Some(hooks),
            ..self
        }
    }

    /// The same, each reconciler pass only judging what is to be removed
    /// and launching `remover` when a removal is owed.
    #[must_use]
    pub fn with_remover(self, remover: Arc<dyn Remover>) -> Self {
        Self {
            remover: Some(remover),
            ..self
        }
    }

    /// The same, `approve-config` refusing a config whose repositories span
    /// more than one installation of the GitHub App, as `app` finds them.
    #[must_use]
    pub fn with_installations(self, app: Arc<dyn RepoTokens>) -> Self {
        Self {
            installations: Some(app),
            ..self
        }
    }

    /// The same, a reclamation's lines written by `say`.
    #[must_use]
    pub fn saying(self, say: Say) -> Self {
        Self { say, ..self }
    }
}
