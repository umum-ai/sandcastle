//! The trust check of an `up` (PRD §7.3 step 2): every component read, its
//! digest looked up, the untrusted ones shown under one approval.

use std::collections::BTreeMap;

use crate::{
    bundles, closure,
    staging::{Approval, Component, Untrusted},
    trust,
};

use super::{
    admission::Waiting,
    converge::{Closures, Stop},
    run::Run,
};

impl Run<'_> {
    /// The trust check (PRD §7.3 step 2) of a create or update: every
    /// component read and its digest looked up in the trust records. The
    /// stack fetched at its recorded SHA into this run's `stack` directory
    /// and its entry directory's local module closure read there; then each
    /// service with a `module`, in name order, fetched at the SHA the seq
    /// resolved for it into `svc/<name>` and its module's closure read. The
    /// closures' files when all are trusted (the bundle is made of them, and
    /// of nothing else of any repository); else `Stop::Waiting` with every
    /// untrusted component under one approval. A fetch that fails, or a
    /// closure that cannot be approved, fails the run at the step `trust`;
    /// a service's refusal names the service and its repository first.
    pub(super) async fn trusted(&self) -> Result<Closures, Stop> {
        let config = &self.config;
        let stack = &self.journal.stack;
        let fail = |e: anyhow::Error| Stop::Failed(self.failure("trust", &e));
        // checked before anything is fetched
        if let Some(e) = trust::names(config).into_iter().next() {
            return Err(fail(e));
        }
        let root = self.work.join("stack");
        let fetch = closure::Fetch {
            github: &*self.c.github,
            dir: self.work.join("remote"),
        };
        let remotes = closure::Remotes {
            repos: &config.repos,
            checkout: Some(&fetch),
        };
        // the files the config's binary reads, which a first apply runs
        let reader = closure::Reader::of(config.iac.as_ref());
        let read = async {
            self.fetch(&stack.repo, &stack.sha, &root).await?;
            closure::stack(&root, &stack.path, &config.modules(), &remotes, reader).await
        };
        let closure = read.await.map_err(fail)?;
        let mut components = vec![(
            trust::STACK,
            Shown {
                repo: stack.repo.clone(),
                sha: stack.sha.clone(),
                path: stack.path.clone(),
                directories: closure.directories.clone(),
                files: closure.files.clone(),
                remotes: closure.remotes.clone(),
            },
            trust::digest(trust::STACK, &closure),
        )];
        let mut closures = Closures {
            entry: closure.entry.clone(),
            stack: closure.files.clone(),
            modules: BTreeMap::new(),
            remotes: bundles::Remotes::default(),
        };
        closures.reach(None, &closure);
        let composition = &self.journal.result.composition;
        for (name, service) in &config.services {
            let Some(module) = &service.module else {
                continue;
            };
            let repo = &service.repo;
            let sha = &composition
                .get(name)
                .ok_or_else(|| fail(anyhow::anyhow!("the seq pins no commit of {name}")))?
                .sha;
            let root = self.work.join("svc").join(name);
            let read = async {
                self.fetch(repo, sha, &root).await?;
                closure::service(&root, module, &remotes, reader).await
            };
            let closure = read
                .await
                .map_err(|e| fail(trust::in_service(name, repo, e)))?;
            let entry = closure.entry.clone();
            let digest = trust::digest(trust::SERVICE, &closure);
            let component = Shown {
                repo: repo.clone(),
                sha: sha.clone(),
                path: entry.clone(),
                directories: closure.directories.clone(),
                files: closure.files.clone(),
                remotes: closure.remotes.clone(),
            };
            components.push((trust::SERVICE, component, digest));
            closures.reach(Some(name), &closure);
            closures
                .modules
                .insert(name.clone(), (entry, closure.files));
        }
        let (untrusted, shown) = self.untrusted(components).await?;
        if untrusted.is_empty() {
            return Ok(closures);
        }
        let digests: Vec<_> = untrusted.iter().map(|u| u.digest.clone()).collect();
        let approval = Approval {
            id: trust::manifest_id(&digests),
            components: shown,
        };
        Err(Stop::Waiting(Waiting {
            approval,
            untrusted,
        }))
    }

    /// The untrusted ones of `components`, each with every directory of
    /// its closure, and each as its approval shows it against the latest
    /// approvals of those directories ([`trust::shown`]). Only an untrusted
    /// component is shown: the default branches of its repositories, each
    /// read once, are the bases of the links of directories never approved.
    async fn untrusted(
        &self,
        components: Vec<(&'static str, Shown, String)>,
    ) -> Result<(Vec<Untrusted>, Vec<Component>), Stop> {
        let fail = |e: anyhow::Error| Stop::Failed(self.failure("trust", &e));
        let (mut untrusted, mut shown) = (Vec::new(), Vec::new());
        let mut defaults = BTreeMap::new();
        let store = &*self.c.store;
        for (role, component, digest) in components {
            if trust::trusted(store, &digest).map_err(Stop::Store)? {
                continue;
            }
            let repos =
                std::iter::once(&component.repo).chain(component.remotes.iter().map(|r| &r.repo));
            for repo in repos {
                if !defaults.contains_key(repo) {
                    let default = self.c.github.default_branch(repo).await.map_err(|e| {
                        fail(e.context(format!("reading the default branch of {repo}")))
                    })?;
                    defaults.insert(repo.clone(), default);
                }
            }
            let Shown {
                repo,
                sha,
                path,
                directories,
                files,
                remotes,
            } = component;
            let directories = trust::dirs_of(&repo, &sha, &defaults[&repo], &directories, &files);
            let remote_modules = remotes
                .iter()
                .flat_map(|r| {
                    let default = &defaults[&r.repo];
                    trust::dirs_of(&r.repo, &r.sha, default, &r.directories, &r.files)
                })
                .collect();
            let component = Untrusted {
                digest,
                role: role.into(),
                repo,
                path: path.trim_matches('/').to_owned(),
                directories,
                remote_modules,
            };
            let github = &self.c.settings.github;
            shown.push(trust::shown(store, github, &component).map_err(Stop::Store)?);
            untrusted.push(component);
        }
        Ok((untrusted, shown))
    }
}

/// Shows the approval the staging `name` waits on against the latest
/// approvals of its directories ([`trust::shown`]), written when it shows
/// something else: an approval of other content meanwhile narrows its list
/// and moves its bases, on every surface that reads the journal. A write
/// that meets another reads the journal and the records again: the other
/// writer may have read older records than these.
///
/// # Errors
///
/// When the Store fails.
pub(super) fn show_again(
    store: &dyn crate::store::Store,
    github: &crate::config::GitHub,
    name: &str,
) -> Result<(), crate::store::StoreError> {
    loop {
        let Some((generation, mut journal)) = super::read(store, name)? else {
            return Ok(());
        };
        let Some(approval) = journal
            .result
            .approval
            .as_mut()
            .filter(|_| journal.result.status == crate::staging::Status::AwaitingApproval)
        else {
            return Ok(());
        };
        let shown = journal
            .untrusted
            .iter()
            .map(|u| trust::shown(store, github, u))
            .collect::<Result<Vec<_>, _>>()?;
        if approval.components == shown {
            return Ok(());
        }
        approval.components = shown;
        if super::journal::put(store, name, &journal, generation)? {
            return Ok(());
        }
    }
}

/// [`go_on`] for the execution that wrote the wait of `name`'s `seq` on
/// approval `id` under `lease`; when it does not go on, its approval is
/// shown again against the records ([`show_again`]): an approval of other
/// content may have written them after this run read them and before it
/// wrote its wait, and found it not waiting yet.
impl super::Converge {
    pub(super) fn go_on_or_show(
        &self,
        name: &str,
        seq: u64,
        id: &str,
        lease: &crate::staging::Lease,
    ) -> Result<Option<crate::staging::Journal>, crate::store::StoreError> {
        let (store, clock) = (&*self.store, &*self.clock);
        let resumed = super::admission::go_on(store, clock, name, seq, id, Some(lease))?;
        if resumed.is_none() {
            show_again(store, &self.settings.github, name)?;
        }
        Ok(resumed)
    }
}

/// A component as an approval would show it, before its links are made.
struct Shown {
    repo: String,
    sha: String,
    path: String,
    directories: Vec<String>,
    files: Vec<crate::bundles::File>,
    remotes: Vec<closure::Remote>,
}
