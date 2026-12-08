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

    /// The untrusted ones of `components`, and each as its approval shows
    /// it. Only an untrusted component is shown: the default branches of
    /// its repositories, each read once, are the bases of its compare links.
    async fn untrusted(
        &self,
        components: Vec<(&'static str, Shown, String)>,
    ) -> Result<(Vec<Untrusted>, Vec<Component>), Stop> {
        let fail = |e: anyhow::Error| Stop::Failed(self.failure("trust", &e));
        let (mut untrusted, mut shown) = (Vec::new(), Vec::new());
        let mut defaults = BTreeMap::new();
        let github = &self.c.settings.github;
        for (role, component, digest) in components {
            if trust::trusted(&*self.c.store, &digest).map_err(Stop::Store)? {
                continue;
            }
            untrusted.push(Untrusted {
                digest,
                role: role.into(),
            });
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
                remotes,
            } = component;
            let at = Component::at(github, &repo, &sha, &defaults[&repo], &path, &directories);
            shown.push(at.with_remotes(github, &remotes, &defaults));
        }
        Ok((untrusted, shown))
    }
}

/// A component as an approval would show it, before its links are made.
struct Shown {
    repo: String,
    sha: String,
    path: String,
    directories: Vec<String>,
    remotes: Vec<closure::Remote>,
}
