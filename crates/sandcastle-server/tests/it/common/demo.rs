//! The demo's config pushed to the control repository, and the doubles of a
//! harness as the demo sets them up.

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use sandcastle_core::{
    clock::ManualClock,
    config::{Config, Settings},
    store::Store,
};

use super::{FakeBuilder, FakeDocker, FakeGitHub, FakeIac, GITHUB_USERS, Gates, Tree, sha};

/// The config `text` committed as the file of the control repository of
/// `settings` at the head of its default branch, which the GitHub double then
/// serves (the commit is named by the file's id): that commit.
pub fn push_config(github: &FakeGitHub, settings: &Settings, text: &str) -> String {
    let control = &settings.control;
    let commit = sha(&format!(
        "control-{}",
        sandcastle_core::config::config_id(text.as_bytes())
    ));
    let tree = Tree::from([(control.path.clone(), (text.to_owned(), false))]);
    github.set_commit(&control.repo, "main", &commit, tree);
    commit
}

/// The config `text` pushed ([`push_config`]) and made the current config
/// of `store` as if approved; parsed.
pub fn serve_config(
    github: &FakeGitHub,
    store: &dyn Store,
    settings: &Settings,
    text: &str,
) -> Arc<Config> {
    let commit = push_config(github, settings, text);
    let current = sandcastle_core::control::Current {
        id: sandcastle_core::config::config_id(text.as_bytes()),
        commit,
        content: text.into(),
    };
    sandcastle_core::control::make_current(store, &current).unwrap();
    Arc::new(Config::from_yaml(text).unwrap())
}

/// A writer of lines into `said`.
pub fn saying(said: &Arc<Mutex<Vec<String>>>) -> sandcastle_core::ops::Say {
    let said = said.clone();
    Arc::new(move |line| said.lock().unwrap().push(line.to_owned()))
}

/// The GitHub double of the harness: the demo repositories and their branches.
pub(super) fn demo_github(gates: &Arc<Gates>) -> Arc<FakeGitHub> {
    let github = Arc::new(FakeGitHub {
        gates: gates.clone(),
        users: GITHUB_USERS
            .iter()
            .map(|(token, login)| (token.to_string(), login.to_string()))
            .collect(),
        ..Default::default()
    });
    for (repo, branch) in [
        ("hello", "main"),
        ("hello", "feature"),
        ("web", "main"),
        ("web", "feature"),
        ("web", "broken"),
        ("infra", "main"),
    ] {
        github.set_branch(
            &format!("demo/{repo}"),
            branch,
            &sha(&format!("{repo}-{branch}")),
        );
    }
    for branch in ["main", "second", "broken"] {
        github.set_site(branch, &sha(&format!("site-{branch}")));
    }
    github
}

/// The builder double of the harness, working under `data`.
pub(super) fn demo_builder(
    instance: &str,
    clock: &Arc<ManualClock>,
    gates: &Arc<Gates>,
    docker: &Arc<FakeDocker>,
    data: &Path,
) -> Arc<FakeBuilder> {
    Arc::new(FakeBuilder {
        instance: instance.into(),
        clock: clock.clone(),
        gates: gates.clone(),
        docker: docker.clone(),
        work: data.join("work"),
        builds: Mutex::default(),
        attempts: Mutex::default(),
        fail: Mutex::default(),
        launch: Mutex::default(),
        remote: Mutex::default(),
        version: Mutex::new("fake-builder 1".into()),
        finds: Mutex::default(),
        ids: Mutex::default(),
        link: Mutex::default(),
        images: Mutex::default(),
        publishes: Mutex::default(),
        published: Mutex::default(),
        links: Mutex::default(),
    })
}

/// The `IaC` double of the harness, keeping its state under `data`.
pub(super) fn demo_iac(
    clock: &Arc<ManualClock>,
    gates: &Arc<Gates>,
    docker: &Arc<FakeDocker>,
    data: &Path,
) -> Arc<FakeIac> {
    Arc::new(FakeIac {
        clock: clock.clone(),
        gates: gates.clone(),
        docker: docker.clone(),
        state_dir: data.join("state"),
        applies: Mutex::default(),
        destroys: Mutex::default(),
        fail: Mutex::default(),
        leave: Mutex::default(),
        destroy_fails: Mutex::default(),
        init: Mutex::default(),
        invalid: Mutex::default(),
        probe_contains: Mutex::default(),
        jobs: Mutex::new(vec!["hello_migrate".into()]),
        locks: Mutex::default(),
        generations: Mutex::default(),
        relock: Mutex::default(),
        invoked: Mutex::default(),
        unrecorded: Mutex::default(),
    })
}
