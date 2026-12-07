//! The module closures of the GitHub double's commits, as the trust check
//! reads them, and the trust records a test writes for them.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use sandcastle_core::{
    closure::{self, Closure},
    config::{Config, Settings},
    staging::Component,
    store::Store,
    trust::{self, Trust},
};

use super::FakeGitHub;

/// The tree of the commit `sha`, written into a directory.
pub fn checkout(github: &FakeGitHub, sha: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, (contents, _)) in github.tree(sha) {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
    dir
}

/// `f` run to its end on a runtime of its own, so a synchronous helper
/// can read a closure from within a test's runtime.
pub fn blocking<T: Send>(f: impl std::future::Future<Output = T> + Send) -> T {
    std::thread::scope(|s| {
        s.spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.unwrap().block_on(f)
        })
        .join()
        .unwrap()
    })
}

/// The remote modules' trees as the trust check fetches them (a commit
/// counts when the double resolves it to itself), written under `dir`;
/// it counts no call of the double.
pub struct Trees<'a> {
    pub github: &'a FakeGitHub,
    pub dir: &'a Path,
}

#[async_trait]
impl closure::Checkout for Trees<'_> {
    async fn checkout(&self, repo: &str, sha: &str) -> anyhow::Result<Option<PathBuf>> {
        let branches = self.github.branches.lock().unwrap().get(repo).cloned();
        let Some(branches) = branches else {
            return Ok(None);
        };
        let known = self
            .github
            .commits
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.1 == sha);
        if branches.get(sha).is_some_and(|b| b != sha) || !known {
            return Ok(None);
        }
        let dest = self.dir.join(repo).join(sha);
        for (path, (contents, _)) in self.github.tree(sha) {
            let file = dest.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, contents)?;
        }
        Ok(Some(dest))
    }
}

/// The module closure of the config's stack of the commit `sha`, as the
/// trust check reads it from the fetched tree, with its remote modules.
pub fn stack_closure(github: &FakeGitHub, config: &Config, sha: &str) -> Closure {
    let dir = checkout(github, sha);
    let remote = tempfile::tempdir().unwrap();
    let trees = Trees {
        github,
        dir: remote.path(),
    };
    let remotes = closure::Remotes {
        repos: &config.repos,
        checkout: Some(&trees),
    };
    let modules = config.modules();
    let reader = closure::Reader::of(config.iac.as_ref());
    let read = closure::stack(dir.path(), &config.stack.path, &modules, &remotes, reader);
    blocking(read).unwrap()
}

/// The closure of the module of the service `svc` at its commit `sha`.
pub fn service_closure(github: &FakeGitHub, config: &Config, svc: &str, sha: &str) -> Closure {
    let module = config.services[svc].module.as_deref().expect("a module");
    let dir = checkout(github, sha);
    let remote = tempfile::tempdir().unwrap();
    let trees = Trees {
        github,
        dir: remote.path(),
    };
    let remotes = closure::Remotes {
        repos: &config.repos,
        checkout: Some(&trees),
    };
    let reader = closure::Reader::of(config.iac.as_ref());
    blocking(closure::service(dir.path(), module, &remotes, reader)).unwrap()
}

pub(super) fn record_trust(store: &dyn Store, role: &str, digest: &str, component: Component) {
    let trust = Trust {
        role: role.into(),
        component,
        approval: "harness".into(),
        by: "harness".into(),
        at: "2027-01-15T08:00:00Z".into(),
    };
    trust::record(store, digest, &trust).unwrap();
}

/// The default branch of each repository of `closure`'s remote modules.
fn defaults(github: &FakeGitHub, closure: &Closure) -> std::collections::BTreeMap<String, String> {
    let repos = closure.remotes.iter().map(|r| r.repo.clone());
    repos.map(|r| (r.clone(), github.default_of(&r))).collect()
}

/// Writes the trust record of the config's stack content at `sha`, linked
/// at the settings' GitHub.
pub fn trust_stack(
    store: &dyn Store,
    github: &FakeGitHub,
    settings: &Settings,
    config: &Config,
    sha: &str,
) {
    let closure = stack_closure(github, config, sha);
    let stack = &config.stack;
    let component = Component::at(
        &settings.github,
        &stack.repo,
        sha,
        &github.default_of(&stack.repo),
        &stack.path,
        &closure.directories,
    )
    .with_remotes(
        &settings.github,
        &closure.remotes,
        &defaults(github, &closure),
    );
    record_trust(
        store,
        trust::STACK,
        &trust::digest(trust::STACK, &closure),
        component,
    );
}

/// Writes the trust record of the module of the service `svc` at `sha`.
pub fn trust_service(
    store: &dyn Store,
    github: &FakeGitHub,
    settings: &Settings,
    config: &Config,
    svc: &str,
    sha: &str,
) {
    let closure = service_closure(github, config, svc, sha);
    let repo = &config.services[svc].repo;
    let component = Component::at(
        &settings.github,
        repo,
        sha,
        &github.default_of(repo),
        &closure.entry,
        &closure.directories,
    )
    .with_remotes(
        &settings.github,
        &closure.remotes,
        &defaults(github, &closure),
    );
    record_trust(
        store,
        trust::SERVICE,
        &trust::digest(trust::SERVICE, &closure),
        component,
    );
}
