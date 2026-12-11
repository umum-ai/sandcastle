//! A GitHub git source of a module, recognised and pinned, and the checkout
//! of the directory it names.

use std::{collections::BTreeMap, path::PathBuf};

use super::{
    Pin, Place, Remotes,
    files::{Walk, resolve, walk},
};

/// What the refusal of a source that is neither local nor recognised says
/// is accepted.
pub(super) const ACCEPTED: &str = "only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>";

/// A GitHub git source, `git::https://github.com/<owner>/<repo>[.git]`
/// or `github.com/<owner>/<repo>[.git]`, then `//<dir>` (none: the
/// repository's root) and any query; checked in order: recognised, its
/// repository in `repos`, its query exactly `ref=<40 hex digits>`. The
/// pin (lowercased) and the directory as written; else why not, as the
/// end of a refusal after `has the source "<source>"`.
pub(super) fn github_source(source: &str, repos: &[String]) -> Result<(Pin, String), String> {
    let not = || format!(": {ACCEPTED}");
    let rest = source
        .strip_prefix("git::https://github.com/")
        .or_else(|| source.strip_prefix("github.com/"))
        .ok_or_else(not)?;
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let (repo, dir) = path.split_once("//").unwrap_or((path, ""));
    let (owner, name) = repo.split_once('/').ok_or_else(not)?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    let valid = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if !(valid(owner) && valid(name)) {
        return Err(not());
    }
    let repo = format!("{owner}/{name}");
    if !repos.contains(&repo) {
        return Err(format!(
            ": the repository {repo} is not in repos, so no module is fetched from it"
        ));
    }
    let sha = query
        .and_then(|q| q.strip_prefix("ref="))
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            ": its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA".to_owned()
        })?;
    let sha = sha.to_ascii_lowercase();
    Ok((Pin { repo, sha }, dir.to_owned()))
}

/// The directory the remote `source` names, its commit checked out into
/// `roots` once. `Ok(None)` offline, where the source is checked and its
/// content never read; `Err` is the refusal of the call.
pub(super) async fn remote_target(
    source: &str,
    remotes: &Remotes<'_>,
    roots: &mut BTreeMap<Pin, PathBuf>,
    refuse: impl Fn(String) -> anyhow::Error + Send + Sync,
) -> anyhow::Result<Option<Place>> {
    let (pin, selected) = github_source(source, remotes.repos)
        .map_err(|why| refuse(format!("has the source \"{source}\"{why}")))?;
    let leaves = || {
        refuse(format!(
            "has the source \"{source}\": its directory \"{selected}\" leaves the repository {}",
            pin.repo
        ))
    };
    let Some(checkout) = remotes.checkout else {
        return match resolve("", &selected) {
            None => Err(leaves()),
            Some(_) => Ok(None),
        };
    };
    if !roots.contains_key(&pin) {
        let at = match checkout.checkout(&pin.repo, &pin.sha).await {
            Ok(Some(at)) => at,
            Ok(None) => {
                return Err(refuse(format!(
                    "has the source \"{source}\": the commit {} does not exist in {}",
                    pin.sha, pin.repo
                )));
            }
            Err(e) => return Err(refuse(format!("has the source \"{source}\": {e:#}"))),
        };
        roots.insert(pin.clone(), at);
    }
    let target = match walk(&roots[&pin], "", &selected) {
        Ok(target) => target,
        Err(Walk::Leaves) => return Err(leaves()),
        Err(Walk::NoDirectory) => {
            return Err(refuse(format!(
                "has the source \"{source}\": its directory \"{selected}\" names no directory of {} at {}",
                pin.repo, pin.sha
            )));
        }
    };
    Ok(Some(Place {
        pin: Some(pin),
        dir: target,
    }))
}
