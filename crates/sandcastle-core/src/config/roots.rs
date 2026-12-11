//! Configuration and validation of long-lived infrastructure roots.
//!
//! `roots` is a list; each entry names a root (`name`), its repository
//! (`repo`, one of `repos`), its directory in it (`path`), the include
//! patterns of its code (`include`: globs counted from the repository's
//! root, which may lie outside the directory; none means the directory
//! alone) and the roots it follows (`depends_on`). A malformed entry, an
//! unlisted repository, a `depends_on` naming no root and a cycle are
//! problems of the config ([`problems`]); a malformed entry is left out of
//! [`Roots::all`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};

/// One root of the config.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    pub name: String,
    /// `owner/name`, one of the config's `repos`.
    pub repo: String,
    /// Its directory, relative to the repository's root.
    pub path: String,
    /// Globs of paths from the repository's root that count as its code
    /// too: `*` and `?` within a part, `**` for any number of parts.
    #[serde(default)]
    pub include: Vec<String>,
    /// The roots it follows.
    #[serde(default)]
    pub depends_on: Vec<String>,
}

/// The config's roots: the well-formed ones, in the config's order, and
/// what is wrong with the others.
#[derive(Debug, Clone, Default)]
pub struct Roots {
    all: Vec<Root>,
    malformed: Vec<String>,
}

impl<'de> Deserialize<'de> for Roots {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut roots = Self::default();
        let serde_yaml::Value::Sequence(entries) = serde_yaml::Value::deserialize(d)? else {
            roots.malformed.push(
                "roots: a list of roots, each {name, repo, path, include, depends_on}".into(),
            );
            return Ok(roots);
        };
        for (i, entry) in entries.into_iter().enumerate() {
            match serde_yaml::from_value::<Root>(entry) {
                Ok(root) => match malformed(&root, &roots.all) {
                    Some(wrong) => roots.malformed.push(format!("roots[{i}]: {wrong}")),
                    None => roots.all.push(root),
                },
                Err(e) => roots.malformed.push(format!("roots[{i}]: {e}")),
            }
        }
        Ok(roots)
    }
}

/// What is wrong with the form of `root`, given the roots before it.
fn malformed(root: &Root, before: &[Root]) -> Option<String> {
    let name = &root.name;
    let named = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !named {
        return Some(format!(
            "name {name:?} is not a root's name: letters, digits, - and _"
        ));
    }
    if before.iter().any(|r| r.name == *name) {
        return Some(format!("the name {name} is given to another root before"));
    }
    if root.repo.split('/').count() != 2 || root.repo.split('/').any(str::is_empty) {
        return Some(format!("repo {:?} is not owner/name", root.repo));
    }
    if !relative(&root.path) {
        return Some(format!(
            "path {:?} is not a directory relative to the repository's root",
            root.path
        ));
    }
    let wrong = root.include.iter().find(|p| !relative(p));
    if let Some(pattern) = wrong {
        return Some(format!(
            "include {pattern:?} is not a pattern relative to the repository's root"
        ));
    }
    None
}

/// Whether `path` is relative, of non-empty parts, none `.` or `..`.
fn relative(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

impl Roots {
    /// The well-formed roots, in the config's order.
    #[must_use]
    pub fn all(&self) -> &[Root] {
        &self.all
    }

    /// `names` in `depends_on` order: a root after every root it follows,
    /// else in the config's order.
    #[must_use]
    pub fn ordered(&self, names: &BTreeSet<String>) -> Vec<String> {
        order(&self.all)
            .into_iter()
            .filter(|n| names.contains(n))
            .collect()
    }

    /// The roots of `repo` that `paths` (changed paths, from the
    /// repository's root) select, in `depends_on` order: a root is selected
    /// when a path is under its directory or matches one of its patterns.
    /// With `cut` (the list fell short of what changed), every root of
    /// `repo`.
    #[must_use]
    pub fn select(&self, repo: &str, paths: &[String], cut: bool) -> Vec<String> {
        let selected = self
            .all
            .iter()
            .filter(|r| r.repo == repo)
            .filter(|r| cut || paths.iter().any(|p| r.covers(p)))
            .map(|r| r.name.clone())
            .collect();
        self.ordered(&selected)
    }
}

impl Root {
    /// Whether `path` is under the root's directory or matches one of its
    /// patterns.
    #[must_use]
    pub fn covers(&self, path: &str) -> bool {
        let under = path
            .strip_prefix(self.path.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        under || self.include.iter().any(|p| glob(p, path))
    }
}

/// Whether `path` matches the glob `pattern`, part by part: `**` matches
/// any number of parts (none too), `*` any characters within a part, `?`
/// one.
#[must_use]
pub fn glob(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    parts(&pattern, &path)
}

fn parts(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            parts(&pattern[1..], path) || (!path.is_empty() && parts(pattern, &path[1..]))
        }
        (Some(p), Some(part)) => {
            part_matches(p.as_bytes(), part.as_bytes()) && parts(&pattern[1..], &path[1..])
        }
        _ => false,
    }
}

fn part_matches(pattern: &[u8], text: &[u8]) -> bool {
    match (pattern.first(), text.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            part_matches(&pattern[1..], text)
                || (!text.is_empty() && part_matches(pattern, &text[1..]))
        }
        (Some(b'?'), Some(_)) => part_matches(&pattern[1..], &text[1..]),
        (Some(p), Some(t)) => p == t && part_matches(&pattern[1..], &text[1..]),
        _ => false,
    }
}

/// Every root's name, each after the roots it follows, else in the
/// config's order; the roots of a cycle are left out ([`cycle`] names it).
fn order(all: &[Root]) -> Vec<String> {
    let mut placed: Vec<String> = Vec::new();
    loop {
        let next = all.iter().find(|r| {
            !placed.contains(&r.name)
                && r.depends_on
                    .iter()
                    .all(|d| placed.contains(d) || !all.iter().any(|r| r.name == *d))
        });
        match next {
            Some(root) => placed.push(root.name.clone()),
            None => return placed,
        }
    }
}

/// A cycle of `depends_on`, as the names along it back to its first.
fn cycle(all: &[Root]) -> Option<Vec<String>> {
    let follows: BTreeMap<&str, &[String]> = all
        .iter()
        .map(|r| (r.name.as_str(), r.depends_on.as_slice()))
        .collect();
    let placed = order(all);
    // a root left unplaced follows another unplaced one: walk until one repeats
    let mut at = all
        .iter()
        .find(|r| !placed.contains(&r.name))?
        .name
        .as_str();
    let mut path: Vec<&str> = Vec::new();
    while !path.contains(&at) {
        path.push(at);
        at = follows[at]
            .iter()
            .map(String::as_str)
            .find(|d| follows.contains_key(d) && !placed.iter().any(|p| p == d))?;
    }
    let from = path.iter().position(|n| *n == at)?;
    let mut cycle: Vec<String> = path[from..].iter().map(|n| (*n).to_owned()).collect();
    cycle.push(at.to_owned());
    Some(cycle)
}

/// The problems of the config's roots: each malformed entry, each root in
/// a repository `repos` does not list, each `depends_on` naming no root,
/// and a cycle of `depends_on`.
#[must_use]
pub fn problems(roots: &Roots, repos: &[String]) -> Vec<String> {
    let mut problems = roots.malformed.clone();
    for root in &roots.all {
        if !repos.contains(&root.repo) {
            problems.push(format!(
                "roots.{}: repo {} is not listed in repos",
                root.name, root.repo
            ));
        }
        for name in &root.depends_on {
            if !roots.all.iter().any(|r| r.name == *name) {
                problems.push(format!(
                    "roots.{}.depends_on: {name} names no root",
                    root.name
                ));
            }
        }
    }
    if let Some(cycle) = cycle(&roots.all) {
        problems.push(format!(
            "roots: depends_on makes a cycle: {}",
            cycle.join(" → ")
        ));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(yaml: &str) -> Roots {
        serde_yaml::from_str(yaml).unwrap()
    }

    #[test]
    fn globs_match_by_parts() {
        assert!(glob("modules/**", "modules/vpc/main.tf"));
        assert!(glob("modules/**/*.tf", "modules/main.tf"));
        assert!(glob("**/*.tf", "a/b/c.tf"));
        assert!(glob("shared/v?c.tf", "shared/vpc.tf"));
        assert!(!glob("modules/*", "modules/vpc/main.tf"));
        assert!(!glob("modules/*.tf", "modules/main.tfvars"));
        assert!(!glob("shared", "shared/vpc.tf"));
    }

    #[test]
    fn a_root_covers_its_directory_and_its_patterns() {
        let r = &roots("[{name: a, repo: o/r, path: roots/a, include: ['mod/**']}]").all[0].clone();
        assert!(r.covers("roots/a/main.tf"));
        assert!(r.covers("mod/x/y.tf"));
        assert!(!r.covers("roots/ab/main.tf"));
        assert!(!r.covers("roots/b/main.tf"));
    }

    #[test]
    fn selection_is_in_depends_on_order_and_a_cut_list_selects_every_root() {
        let r = roots(
            "[{name: app, repo: o/r, path: app, depends_on: [net]}, {name: net, repo: o/r, path: net}, {name: x, repo: o/x, path: net}]",
        );
        let paths = ["app/a.tf".to_owned(), "net/n.tf".to_owned()];
        assert_eq!(r.select("o/r", &paths, false), ["net", "app"]);
        assert_eq!(r.select("o/r", &paths[..1], false), ["app"]);
        assert_eq!(r.select("o/r", &[], true), ["net", "app"]);
        assert_eq!(r.select("o/r", &[], false), Vec::<String>::new());
    }

    #[test]
    fn each_problem_is_named() {
        let r = roots(
            "[{name: a, repo: o/r, path: a, depends_on: [b, ghost]}, {name: b, repo: o/x, path: b, depends_on: [a]}, {name: c, path: c}, {name: 'bad name', repo: o/r, path: d}, {name: e, repo: o/r, path: ../e}]",
        );
        let problems = problems(&r, &["o/r".to_owned()]);
        assert_eq!(problems.len(), 6, "{problems:#?}");
        assert!(
            problems[0].starts_with("roots[2]: missing field `repo`"),
            "{problems:#?}"
        );
        assert!(problems[1].starts_with("roots[3]: name"));
        assert!(problems[2].starts_with("roots[4]: path"));
        assert_eq!(problems[3], "roots.a.depends_on: ghost names no root");
        assert_eq!(problems[4], "roots.b: repo o/x is not listed in repos");
        assert_eq!(problems[5], "roots: depends_on makes a cycle: a → b → a");
        let fine = roots(
            "[{name: a, repo: o/r, path: a}, {name: b, repo: o/r, path: b, depends_on: [a]}]",
        );
        assert_eq!(
            super::problems(&fine, &["o/r".to_owned()]),
            Vec::<String>::new()
        );
        assert_eq!(super::problems(&roots("5"), &[]).len(), 1);
    }
}
