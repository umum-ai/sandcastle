//! The history of the demo repositories' branches, as far as the fake keeps
//! one: what each derives from (`.base`), a branch fast-forwarded to
//! another, the merge base of two and a commit's parents.

use super::{Branch, Repos, SLOW_BUILD};

impl Repos {
    /// The branches `branch` of `repo` derives from (`.base`, followed by
    /// name), nearest first, itself the first: those of the branch it was
    /// fast-forwarded to, if it was.
    fn chain(&self, repo: &str, branch: &str) -> Vec<String> {
        let key = (repo.to_owned(), branch.to_owned());
        let start = self.forwarded.lock().unwrap().get(&key).cloned();
        let bases = self.bases.get(repo);
        let mut chain = vec![start.unwrap_or_else(|| branch.to_owned())];
        while let Some(next) = bases.and_then(|b| b.get(chain.last()?)) {
            if chain.contains(next) {
                break;
            }
            chain.push(next.clone());
        }
        chain
    }

    /// The commit `head` of `head_repo` forked from on its way from
    /// `base` of `base_repo`, as GitHub's merge base: the nearest branch
    /// both derive from ([`Self::chain`]), as loaded, before any push;
    /// `None` when they share none.
    pub(in crate::fake_github) fn merge_base(
        &self,
        base_repo: &str,
        base: &str,
        head_repo: &str,
        head: &str,
    ) -> Option<Branch> {
        let ours = self.chain(base_repo, base);
        let shared = (self.chain(head_repo, head).into_iter()).find(|b| ours.contains(b))?;
        self.by_name.get(base_repo)?.get(&shared).cloned()
    }

    /// Moves `branch` of `full_name` to the commit of the branch `to` as
    /// loaded, which derives from its head now ([`Self::chain`]): its SHA;
    /// `Err` when either is missing or `to` is no descendant.
    pub(in crate::fake_github) fn fast_forward(
        &self,
        full_name: &str,
        branch: &str,
        to: &str,
    ) -> Result<String, &'static str> {
        let head = self.branch(full_name, branch).ok_or("Branch not found")?;
        let target = (self.by_name.get(full_name))
            .and_then(|b| b.get(to))
            .ok_or("Branch not found")?
            .clone();
        let loaded = |name: &String| self.by_name[full_name].get(name).map(|b| &b.sha);
        if !self
            .chain(full_name, to)
            .iter()
            .any(|n| loaded(n) == Some(&head.sha))
        {
            return Err("not a fast-forward: the branch's head is no ancestor of that branch");
        }
        let key = (full_name.to_owned(), branch.to_owned());
        let sha = target.sha.clone();
        self.pushes
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_default()
            .push(target);
        self.forwarded.lock().unwrap().insert(key, to.to_owned());
        Ok(sha)
    }

    /// The parents of the commit `sha` of a branch of `full_name`: a loaded
    /// branch's, the commit of the branch it derives from (`.base`), none
    /// when it derives from none; a pushed one's, the commit its branch had
    /// before; a `slow-build-<x>`'s, `slow-build`'s.
    pub(in crate::fake_github) fn parents(&self, full_name: &str, sha: &str) -> Vec<String> {
        let Some(branches) = self.by_name.get(full_name) else {
            return Vec::new();
        };
        if let Some((name, _)) = branches.iter().find(|(_, b)| b.sha == sha) {
            let base = self.bases.get(full_name).and_then(|b| b.get(name));
            return (base.and_then(|b| branches.get(b)).iter())
                .map(|b| b.sha.clone())
                .collect();
        }
        let pushes = self.pushes.lock().unwrap();
        let on_branch = pushes.iter().find_map(|((repo, branch), commits)| {
            let i = (repo == full_name).then(|| commits.iter().position(|c| c.sha == sha))??;
            Some(i.checked_sub(1).map_or_else(
                || Err(branch.clone()),
                |before| Ok(commits[before].sha.clone()),
            ))
        });
        drop(pushes);
        let first = match on_branch {
            Some(Ok(before)) => return vec![before],
            // the first push of `branch`: its commit as loaded or derived
            Some(Err(branch)) => branches.get(&branch).cloned().or_else(|| {
                let derived = self.derived.lock().unwrap();
                derived.get(full_name)?.get(&branch).cloned()
            }),
            None => {
                let derived = self.derived.lock().unwrap();
                let slow = derived
                    .get(full_name)
                    .is_some_and(|d| d.values().any(|b| b.sha == sha));
                drop(derived);
                slow.then(|| branches.get(SLOW_BUILD).cloned()).flatten()
            }
        };
        first.map(|b| b.sha).into_iter().collect()
    }

    /// `sha` of `full_name` and every commit it contains.
    pub(in crate::fake_github) fn ancestors(
        &self,
        full_name: &str,
        sha: &str,
    ) -> std::collections::BTreeSet<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut next = vec![sha.to_owned()];
        while let Some(at) = next.pop() {
            if seen.insert(at.clone()) {
                next.extend(
                    (self.git_parents(full_name, &at))
                        .unwrap_or_else(|| self.parents(full_name, &at)),
                );
            }
        }
        seen
    }

    /// Whether the commit `tip` of `full_name` contains `sha`: it is `sha`,
    /// or `sha` is among its ancestors, by the parents a commit of the Git
    /// database names (a test merge, a commit created) and else
    /// [`Self::parents`].
    pub(in crate::fake_github) fn contains(&self, full_name: &str, tip: &str, sha: &str) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut next = vec![tip.to_owned()];
        while let Some(at) = next.pop() {
            if at == sha {
                return true;
            }
            if !seen.insert(at.clone()) {
                continue;
            }
            let parents =
                (self.git_parents(full_name, &at)).unwrap_or_else(|| self.parents(full_name, &at));
            next.extend(parents);
        }
        false
    }
}
