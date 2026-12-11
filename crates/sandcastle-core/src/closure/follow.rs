//! The read of a closure: the calls followed from the entry directory,
//! directory by directory, and the files of every directory reached.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

use crate::bundles::{self, File};

use super::{
    Block, Call, Closure, Edge, Pin, Place, Reader, Remote, RemoteCall, Remotes, Source,
    files::{Walk, prefix, read_blocks, tofu_files, walk},
    is_override, keep, one_component, parent,
    remote::remote_target,
};

/// The calls followed from the entry so far, and the directories still to
/// visit with the call that reached each.
#[derive(Default)]
pub(super) struct Reach {
    /// Each remote module's checkout, by its commit.
    roots: BTreeMap<Pin, PathBuf>,
    reached: BTreeMap<Place, Option<Call>>,
    edges: BTreeSet<Edge>,
    calls: BTreeSet<RemoteCall>,
    queue: VecDeque<(Place, Option<Call>)>,
}

/// Each block's sources as declared, in the order the binary merges them:
/// (from an override file, its directory if remote).
pub(super) type Declared = BTreeMap<String, Vec<(bool, Option<Place>)>>;

/// The closure from `entry`; `stack`: the stack's, with its services (its
/// test files read, its `../svc/<name>` calls kept).
pub(super) async fn read(
    root: &Path,
    entry: &str,
    stack: Option<&BTreeMap<String, bool>>,
    remotes: &Remotes<'_>,
    reader: Reader,
    mut all: Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Closure> {
    // a refusal is kept, and the block, file or directory it is about
    // skipped, with `all`; else it ends the read
    let own = Place {
        pin: None,
        dir: entry.to_owned(),
    };
    let mut reach = Reach::default();
    reach.queue.push_back((own.clone(), None));
    reach.reached.insert(own.clone(), None);
    while let Some((place, by)) = reach.queue.pop_front() {
        let base = match &place.pin {
            None => root.to_path_buf(),
            Some(pin) => reach.roots[pin].clone(),
        };
        let tests = stack.is_some() && place == own;
        let read_files = match read_place(&base, &place, by.as_ref(), tests, reader, &mut all) {
            Ok(read_files) => read_files,
            Err(e) => {
                keep(&mut all, e)?;
                continue;
            }
        };
        let mut declared = Declared::new();
        for (path, file, test, blocks) in read_files {
            let at = InFile {
                place: &place,
                base: &base,
                path: &path,
                file: &file,
                test,
            };
            for block in blocks {
                let called = follow(&mut reach, &at, block, stack, &own, remotes, &mut declared);
                if let Err(e) = called.await {
                    keep(&mut all, e)?;
                }
            }
        }
        remote_calls(&place, declared, &mut reach.calls);
    }
    let owner = if stack.is_some() {
        "the stack"
    } else {
        "the module"
    };
    let Reach {
        roots,
        reached,
        edges,
        calls,
        ..
    } = reach;
    let (files, remote) = reached_files(root, owner, &reached, &roots, reader, &mut all)?;
    Ok(Closure {
        entry: entry.to_owned(),
        directories: reached
            .keys()
            .filter(|p| p.pin.is_none())
            .map(|p| p.dir.clone())
            .collect(),
        edges: edges.into_iter().collect(),
        files: files.into_values().collect(),
        remotes: remote
            .into_iter()
            .map(|(Pin { repo, sha }, (directories, files))| Remote {
                repo,
                sha,
                directories,
                files: files.into_values().collect(),
            })
            .collect(),
        calls: calls.into_iter().collect(),
    })
}

/// A module file of `place` (in the checkout `base`), read: its path, its
/// name in messages, and whether it is a test file.
pub(super) struct InFile<'a> {
    place: &'a Place,
    base: &'a Path,
    path: &'a str,
    file: &'a str,
    test: bool,
}

/// Follows the call `block` of the file `at`: its edge and its source as
/// declared recorded, the directory it reaches queued once. `Err` is the
/// refusal of the call.
pub(super) async fn follow(
    reach: &mut Reach,
    at: &InFile<'_>,
    block: Block,
    stack: Option<&BTreeMap<String, bool>>,
    own: &Place,
    remotes: &Remotes<'_>,
    declared: &mut Declared,
) -> anyhow::Result<()> {
    let InFile {
        place,
        base,
        path,
        file,
        test,
    } = *at;
    let Block {
        module,
        label,
        source,
    } = block;
    let refuse = |why: String| anyhow::anyhow!("{file}: {module} {why}");
    let source = match source {
        Source::Plain(s) if s.contains("${") || s.contains("%{") => {
            return Err(refuse(format!(
                "has the source \"{s}\", a template, not a plain string"
            )));
        }
        Source::Plain(s) => s,
        Source::Missing if !test && is_override(path) => return Ok(()),
        Source::Missing => return Err(refuse("has no source".into())),
        Source::Expression(e) => {
            return Err(refuse(format!(
                "has the source {e}, an expression, not a plain string"
            )));
        }
    };
    // the stack's call of a service's module: this spelling only, in a file
    // of the entry directory
    let service = source
        .strip_prefix("../svc/")
        .filter(|name| place == own && parent(path) == own.dir && one_component(name));
    if let (Some(services), Some(name)) = (stack, service) {
        return match services.get(name) {
            Some(true) => {
                let reached = format!("service:{name}");
                reach
                    .edges
                    .insert((place.dir.clone(), source.clone(), reached));
                if let Some(label) = label {
                    declared
                        .entry(label)
                        .or_default()
                        .push((is_override(path), None));
                }
                Ok(())
            }
            Some(false) => Err(refuse(format!(
                "has the source \"{source}\", and the service {name} has no module"
            ))),
            None => Err(refuse(format!(
                "has the source \"{source}\", and no service {name} exists"
            ))),
        };
    }
    // OpenTofu and Terraform read `\` in a local source as `/`, on every
    // platform
    let local = source.replace('\\', "/");
    let is_local = local.starts_with("./") || local.starts_with("../");
    let target = if is_local {
        local_target(base, place, &source, &local).map_err(refuse)?
    } else {
        // a test file's call is downloaded by `init`: no override of
        // Sandcastle's can point it at a copy
        if test || label.is_none() {
            return Err(refuse(format!(
                "has the source \"{source}\": a test file's module must be local (./…, ../…)"
            )));
        }
        match remote_target(&source, remotes, &mut reach.roots, refuse).await? {
            Some(target) => target,
            // offline: the source checked, its content never read
            None => return Ok(()),
        }
    };
    if let Some(label) = label.filter(|_| !test) {
        let remote = (!is_local).then(|| target.clone());
        let set = (is_override(path), remote);
        declared.entry(label).or_default().push(set);
    }
    reach
        .edges
        .insert((place.to_string(), source.clone(), target.to_string()));
    if !reach.reached.contains_key(&target) {
        let call = || Call {
            module: module.clone(),
            file: named(place, path),
            source: source.clone(),
        };
        reach.reached.insert(target.clone(), Some(call()));
        reach.queue.push_back((target, Some(call())));
    }
    Ok(())
}

/// A file of `place`, named with the repository of a remote module.
pub(super) fn named(place: &Place, path: &str) -> String {
    place
        .pin
        .as_ref()
        .map_or_else(|| path.to_owned(), |pin| format!("{path} of {}", pin.repo))
}

/// The directory of `place`'s repository the local source names, `local` as
/// read (`\` as `/`). `Err` is why the call is refused.
pub(super) fn local_target(
    base: &Path,
    place: &Place,
    source: &str,
    local: &str,
) -> Result<Place, String> {
    let target = match walk(base, &place.dir, local) {
        Ok(target) => target,
        Err(Walk::Leaves) => {
            return Err(format!(
                "has the source \"{source}\", which leaves the repository"
            ));
        }
        Err(Walk::NoDirectory) => {
            return Err(format!(
                "has the source \"{source}\", which names no directory of the repository"
            ));
        }
    };
    Ok(Place {
        pin: place.pin.clone(),
        dir: target,
    })
}

/// A module file read: `(path, name, test, blocks)`.
pub(super) type ReadFile = (String, String, bool, Vec<Block>);

/// The blocks of each module file of `place` (its test files too with
/// `tests`), each file named with the call `by` that reached it: `(path,
/// name, test, blocks)`. A file that cannot be read is a refusal kept in
/// `all`; `Err` is the directory's refusal, or the end of the read.
pub(super) fn read_place(
    base: &Path,
    place: &Place,
    by: Option<&Call>,
    tests: bool,
    reader: Reader,
    all: &mut Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<Vec<ReadFile>> {
    let mut read_files = Vec::new();
    for (path, test) in tofu_files(base, &place.dir, tests, reader)? {
        // a module's file is named with the call that reached it
        let file = by.map_or_else(
            || named(place, &path),
            |call| format!("{} ({call})", named(place, &path)),
        );
        match read_blocks(base, &path, test) {
            Ok(blocks) => read_files.push((path, file, test, blocks)),
            Err(e) => {
                let diagnostic = format!("{e:#}");
                keep(
                    all,
                    anyhow::anyhow!(
                        "{file} cannot be read as {}: {}",
                        reader.name(),
                        diagnostic.trim_start()
                    ),
                )?;
            }
        }
    }
    Ok(read_files)
}

/// Every declared source is in the closure; the one the binary takes (the
/// last override file's by name, else the primary file's) is what the
/// bundle's override points at its copy when it is remote.
pub(super) fn remote_calls(
    place: &Place,
    declared: BTreeMap<String, Vec<(bool, Option<Place>)>>,
    calls: &mut BTreeSet<RemoteCall>,
) {
    for (block, sets) in declared {
        let last = sets.iter().rev().find(|(o, _)| *o);
        let effective = last.or_else(|| sets.iter().find(|(o, _)| !o));
        if let Some((_, Some(to))) = effective {
            calls.insert(RemoteCall {
                from: place.clone(),
                block,
                to: to.clone(),
            });
        }
    }
}

/// The remote modules' directories and files, by their commit.
pub(super) type RemoteFiles = BTreeMap<Pin, (Vec<String>, BTreeMap<String, File>)>;

/// The files of every reached directory, by path: the entry repository's
/// (of `owner`), and each remote module's with its directories. A directory
/// that cannot be walked is a refusal kept in `all`.
pub(super) fn reached_files(
    root: &Path,
    owner: &str,
    reached: &BTreeMap<Place, Option<Call>>,
    roots: &BTreeMap<Pin, PathBuf>,
    reader: Reader,
    all: &mut Option<&mut Vec<anyhow::Error>>,
) -> anyhow::Result<(BTreeMap<String, File>, RemoteFiles)> {
    let mut files = BTreeMap::new();
    let mut remote = RemoteFiles::new();
    for place in reached.keys() {
        let mut found = Vec::new();
        let dir = &place.dir;
        let into = match &place.pin {
            None => {
                if let Err(e) = bundles::walk(&root.join(dir), &prefix(dir), &mut found, owner) {
                    keep(all, e)?;
                    continue;
                }
                found.retain(|f| reader.keeps(&f.path));
                &mut files
            }
            Some(pin) => {
                let owner = format!("{} at {}", pin.repo, pin.sha);
                if let Err(e) =
                    bundles::walk(&roots[pin].join(dir), &prefix(dir), &mut found, &owner)
                {
                    keep(all, e)?;
                    continue;
                }
                found.retain(|f| reader.keeps(&f.path));
                let (dirs, files) = remote.entry(pin.clone()).or_default();
                dirs.push(dir.clone());
                files
            }
        };
        into.extend(found.into_iter().map(|f| (f.path.clone(), f)));
    }
    Ok((files, remote))
}
