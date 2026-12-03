//! The core operations behind every surface: they write the desired state to
//! the Store and start an execution; reads come from the Store only.

use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::config::Config;
use crate::model::{Desired, Handle, Journal, Op, ResultBlock};
use crate::provider::{Conflict, Executor, Store};

fn key(name: &str) -> String {
    format!("journal/{name}")
}

pub fn load(store: &dyn Store, name: &str) -> Result<Option<(Journal, u64)>> {
    match store.get(&key(name))? {
        Some((bytes, generation)) => Ok(Some((serde_json::from_slice(&bytes)?, generation))),
        None => Ok(None),
    }
}

/// Read-modify-write of `journal/<name>`, retried while it loses a generation race.
/// `change` returns `None` to leave the journal as it is.
pub fn update(
    store: &dyn Store,
    name: &str,
    mut change: impl FnMut(Option<Journal>) -> Result<Option<Journal>>,
) -> Result<Option<Journal>> {
    loop {
        let (current, generation) = match load(store, name)? {
            Some((journal, generation)) => (Some(journal), generation),
            None => (None, 0),
        };
        let Some(next) = change(current)? else {
            return Ok(None);
        };
        match store.put(&key(name), &serde_json::to_vec_pretty(&next)?, generation) {
            Ok(_) => return Ok(Some(next)),
            Err(e) if e.is::<Conflict>() => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Names: lowercase `[a-z][a-z0-9-]*`, 2–29 characters (PRD §6.1).
pub fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid = (2..=29).contains(&name.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid {
        bail!("invalid name {name:?}: lowercase [a-z][a-z0-9-]*, 2-29 characters");
    }
    Ok(())
}

/// Parses `svc=ref` overrides against the configured services.
pub fn parse_overrides(config: &Config, overrides: &[String]) -> Result<BTreeMap<String, String>> {
    let mut parsed = BTreeMap::new();
    for item in overrides {
        let Some((service, git_ref)) = item.split_once('=') else {
            bail!("override {item:?} is not svc=ref");
        };
        if !config.services.contains_key(service) {
            bail!("unknown service {service:?} in override {item:?}");
        }
        let valid_ref = !git_ref.is_empty()
            && !git_ref.starts_with('-')
            && git_ref
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
        if !valid_ref {
            bail!("invalid ref {git_ref:?} in override {item:?}");
        }
        parsed.insert(service.to_string(), git_ref.to_string());
    }
    Ok(parsed)
}

fn command(
    store: &dyn Store,
    executor: &dyn Executor,
    name: &str,
    next: impl Fn(Option<&Journal>) -> Result<(Op, BTreeMap<String, String>, ResultBlock)>,
) -> Result<Handle> {
    let journal = update(store, name, |current| {
        let seq = current.as_ref().map_or(0, |j| j.desired.seq) + 1;
        let (op, overrides, mut result) = next(current.as_ref())?;
        result.seq = seq;
        Ok(Some(Journal {
            desired: Desired { seq, op, overrides },
            result,
        }))
    })?
    .expect("update always writes here");
    let seq = journal.desired.seq;
    executor.start(&[
        "--name".into(),
        name.into(),
        "--seq".into(),
        seq.to_string(),
    ])?;
    Ok(Handle {
        name: name.into(),
        seq,
    })
}

pub fn create(
    store: &dyn Store,
    executor: &dyn Executor,
    config: &Config,
    name: &str,
    overrides: &[String],
) -> Result<Handle> {
    check_name(name)?;
    let overrides = parse_overrides(config, overrides)?;
    command(store, executor, name, |_| {
        Ok((
            Op::Up,
            overrides.clone(),
            ResultBlock::converging(name, 0, BTreeMap::new()),
        ))
    })
}

pub fn destroy(store: &dyn Store, executor: &dyn Executor, name: &str) -> Result<Handle> {
    check_name(name)?;
    command(store, executor, name, |current| {
        let Some(current) = current else {
            bail!("no staging named {name}");
        };
        Ok((
            Op::Down,
            current.desired.overrides.clone(),
            ResultBlock::converging(name, 0, current.result.composition.clone()),
        ))
    })
}

pub fn get(store: &dyn Store, name: &str) -> Result<ResultBlock> {
    match load(store, name)? {
        Some((journal, _)) => Ok(journal.result),
        None => bail!("no staging named {name}"),
    }
}

/// The current block, and whether the run of `seq` (or a later one) is terminal.
pub fn settled(store: &dyn Store, name: &str, seq: u64) -> Result<(ResultBlock, bool)> {
    let block = get(store, name)?;
    let done = block.seq > seq || (block.seq == seq && block.status.is_terminal());
    Ok((block, done))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(check_name("demo").is_ok());
        assert!(check_name("a-1").is_ok());
        for bad in [
            "d",
            "Demo",
            "1demo",
            "de_mo",
            "a234567890123456789012345678901",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn overrides() {
        let config = Config::parse(
            "version: 1\ncloud: {adapter: local}\nrepos: [o/infra, o/hello]\n\
             stack: {repo: o/infra, path: stack}\n\
             services: {hello: {repo: o/hello, build: {dockerfile: Dockerfile}}}\n",
        )
        .unwrap();
        let parsed = parse_overrides(&config, &["hello=feature/x".into()]).unwrap();
        assert_eq!(parsed["hello"], "feature/x");
        for bad in [
            "hello",
            "web=main",
            "hello=",
            "hello=-x",
            "hello=a b",
            "hello=a;b",
        ] {
            assert!(parse_overrides(&config, &[bad.into()]).is_err(), "{bad}");
        }
        assert!(
            Config::parse("version: 1\nrepos: []\nstack: {repo: o/infra, path: s}\nservices: {}\n")
                .is_err()
        );
    }
}
