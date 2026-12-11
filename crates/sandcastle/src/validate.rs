//! Offline checks for `sandcastle validate`.
//!
//! A config file, the control repository's, and local checkouts of the
//! repositories whose code a create reads at its step `trust` (the stack's,
//! and each service's that has a `module`), checked with no instance, token,
//! network or Store. Every problem is reported, in this order:
//!
//! 1. the config's (only that it does not parse, when it does not), each
//!    after the config file's name;
//! 2. the trust check's, in a create's order: the services' names, the
//!    stack's closure, each service's module by name; a missing checkout in
//!    the place of the component it holds;
//! 3. missing input variables and output in the stack's entry directory
//!    ([`closure::contract`]).
//!
//! A refusal of the trust check has the text a create gets at `trust` for
//! the same content; one whose subject is written in the config is shown
//! after the config file's name. The files checked are those the config's
//! binary (`iac.binary`) reads, as a create under it reads them.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
};

use sandcastle_core::{
    closure::{self, FromConfig},
    config::Config,
    trust,
};

/// Checks `config` against the checkouts `checkouts`.
///
/// Each checkout is `<owner>/<repo>=<dir>`. What was checked goes on `out`
/// and the exit is 0, or every problem on `err` (`- ` before each, its
/// further lines indented by two spaces) and the exit is 1.
///
/// # Errors
///
/// A write to `out` or `err` failed.
pub async fn validate(
    config: &Path,
    checkouts: &[String],
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
) -> std::io::Result<i32> {
    let (problems, checked) = problems(config, checkouts).await;
    if problems.is_empty() {
        for line in checked {
            writeln!(out, "checked {line}")?;
        }
        writeln!(out, "no problems")?;
        return Ok(0);
    }
    for problem in &problems {
        writeln!(err, "- {}", problem.replace('\n', "\n  "))?;
    }
    let n = problems.len();
    let s = if n == 1 { "" } else { "s" };
    writeln!(
        err,
        "{n} problem{s} in {} and its checkouts",
        config.display()
    )?;
    Ok(1)
}

/// Every problem, in the order of the module's documentation, and what
/// was checked.
async fn problems(path: &Path, checkouts: &[String]) -> (Vec<String>, Vec<String>) {
    let file = path.display();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => return (vec![format!("{file}: cannot be read: {e}")], vec![]),
    };
    // nothing else can be checked of a config that does not parse
    let (config, found) = match Config::parse(&text) {
        Ok(parsed) => parsed,
        Err(e) => return (vec![format!("{file}: {e}")], vec![]),
    };
    let mut problems: Vec<_> = found.iter().map(|p| format!("{file}: {p}")).collect();
    let mut dirs = BTreeMap::new();
    for given in checkouts {
        match given.split_once('=') {
            Some((repo, dir)) if repo.contains('/') && !dir.is_empty() => {
                dirs.insert(repo.to_owned(), PathBuf::from(dir));
            }
            _ => problems.push(format!(
                "--checkout {given:?} is not <owner>/<repo>=<directory>"
            )),
        }
    }
    let mut checked = vec![format!("the config {file}")];
    // what a create's trust check refuses, as it words it
    let shown = |e: anyhow::Error| match e.downcast_ref::<FromConfig>() {
        Some(_) => format!("{file}: {e:#}"),
        None => format!("{e:#}"),
    };
    let mut missing = BTreeSet::new();
    let mut checkout = |repo: &str, whose: &str, problems: &mut Vec<String>| {
        let dir = dirs.get(repo);
        match dir {
            Some(dir) if dir.is_dir() => return Some(dir.clone()),
            Some(dir) => problems.push(format!(
                "--checkout {repo}={}: no such directory",
                dir.display()
            )),
            None if missing.insert(repo.to_owned()) => problems.push(format!(
                "no checkout of {repo}, {whose} repository: give --checkout {repo}=<directory>"
            )),
            None => {}
        }
        None
    };
    problems.extend(trust::names(&config).into_iter().map(shown));
    let reader = closure::Reader::of(config.iac.as_ref());
    let stack = &config.stack;
    let stack_dir = checkout(&stack.repo, "the stack's", &mut problems);
    if let Some(dir) = &stack_dir {
        let modules = config.modules();
        let found =
            closure::stack_problems(dir, &stack.path, &modules, &config.repos, reader).await;
        problems.extend(found.into_iter().map(shown));
        checked.push(format!(
            "the stack {}, directory {}: its closure and the stack contract",
            stack.repo, stack.path
        ));
    }
    for (name, service) in &config.services {
        let Some(module) = &service.module else {
            continue;
        };
        let whose = format!("the service {name}'s");
        let Some(dir) = checkout(&service.repo, &whose, &mut problems) else {
            continue;
        };
        let found = closure::service_problems(&dir, module, &config.repos, reader).await;
        let found = found.into_iter();
        problems.extend(found.map(|e| shown(trust::in_service(name, &service.repo, e))));
        checked.push(format!(
            "the service {name}'s module {}, directory {module}: its closure",
            service.repo
        ));
    }
    if let Some(dir) = &stack_dir {
        problems.extend(closure::contract(dir, &stack.path, reader));
    }
    (problems, checked)
}
