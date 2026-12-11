//! The demo repositories, read from a directory: their branches, trees and
//! commit SHAs, the refs derived from a base or from `slow-build`, and the
//! demo accounts.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

mod history;

pub const DEFAULT_BRANCH: &str = "main";

/// The demo accounts and their GitHub tokens.
///
/// The demo accounts and their GitHub tokens: `demo-agent` is the agent the
/// stand allows, `demo-outsider` an account it does not, `demo-approver`
/// the human it allows and names an approver, `demo-reader` an account it
/// allows that has no write access to [`ISSUE_REPO`](super::ISSUE_REPO) (`stack-lib.sh` prints
/// each).
pub const USERS: [(&str, &str); 4] = [
    ("demo-agent", "gho_fake_demo_agent_0123456789abcdef"),
    ("demo-outsider", "gho_fake_demo_outsider_0123456789abc"),
    ("demo-approver", "gho_fake_demo_approver_0123456789abc"),
    ("demo-reader", "gho_fake_demo_reader_0123456789abcde"),
];

#[derive(Default)]
pub struct Repos {
    pub(super) by_name: BTreeMap<String, BTreeMap<String, Branch>>,
    /// The branch each branch derives from (its directory's `.base`), by
    /// repository: their history, as far as the fake has one.
    bases: BTreeMap<String, BTreeMap<String, String>>,
    /// The `slow-build-<x>` branches served so far, by repository.
    derived: Mutex<BTreeMap<String, BTreeMap<String, Branch>>>,
    /// The file of default branches, if any.
    default_branches: Option<PathBuf>,
    /// The default branches moved by `/_stand/…/default-branch`, by
    /// repository: over the file's, in memory (and in the kept state).
    pub(super) moved: Mutex<BTreeMap<String, String>>,
    /// The commits pushed to a branch (`/_stand/…/push`), oldest first, by
    /// repository and branch: the last is the branch's head.
    pub(super) pushes: Mutex<BTreeMap<(String, String), Vec<Branch>>>,
    /// The branch each branch was fast-forwarded to last
    /// ([`Repos::fast_forward`]), by repository and branch.
    pub(super) forwarded: Mutex<BTreeMap<(String, String), String>>,
    /// Which issues and PRs were closed, reopened or merged
    /// (`/_stand/…`); shared with the comments' routes.
    pub(super) states: std::sync::Arc<super::states::States>,
    /// The commit statuses created, oldest first.
    pub(super) statuses: Mutex<Vec<super::statuses::CommitStatus>>,
    /// Where the fake keeps what it records across a restart, if anywhere
    /// ([`Repos::with_state`]).
    pub(super) state: Option<std::sync::Arc<dyn sandcastle_core::store::Store>>,
    /// The test merges, the commits created and the holds (`git`).
    pub(super) git: Mutex<super::git::Git>,
    /// The ref updates received, and the moves armed for the next one.
    pub(super) refs: Mutex<super::refs::Refs>,
    /// The roots example's slow apply (`slow`).
    pub(super) slow: Mutex<super::slow::Slow>,
    /// Held by each move of a branch from its read to its write, so that a
    /// move judged on a tip is made on that tip (`refs`).
    pub(super) moving: Mutex<()>,
}

impl std::fmt::Debug for Repos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repos")
            .field("by_name", &self.by_name.keys())
            .field("moved", &self.moved)
            .field("kept", &self.state.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Branch {
    pub(super) sha: String,
    /// Path (with `/`) → contents and exec bit, sorted by path.
    pub(super) files: BTreeMap<String, File>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct File {
    #[serde(with = "super::persist::bytes")]
    pub(super) contents: Vec<u8>,
    pub(super) exec: bool,
}

/// The branch a `slow-build-<x>` ref derives from.
const SLOW_BUILD: &str = "slow-build";

impl Repos {
    /// Reads `<dir>/<owner>/<repo>/<branch>/…`, and each repository whose
    /// directory holds a [`VARIANT`] file as a variant of the one it names.
    ///
    /// # Errors
    ///
    /// When a directory of the layout cannot be read, a branch's base is unknown or
    /// loops, a repository has no `main` branch, or a variant's repository
    /// is not among them.
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let mut repos = BTreeMap::new();
        let mut bases = BTreeMap::new();
        let mut variants = Vec::new();
        for owner in subdirs(dir)? {
            for repo in subdirs(&dir.join(&owner))? {
                let full_name = format!("{owner}/{repo}");
                let variant = dir.join(&owner).join(&repo).join(VARIANT);
                if variant.is_file() {
                    let of = fs::read_to_string(&variant)
                        .with_context(|| format!("reading {}", variant.display()))?;
                    let of = of.lines().next().unwrap_or_default().trim().to_owned();
                    variants.push((full_name, of));
                    continue;
                }
                let mut trees = BTreeMap::new();
                for branch in subdirs(&dir.join(&owner).join(&repo))? {
                    let mut files = BTreeMap::new();
                    read_tree(&dir.join(&owner).join(&repo).join(&branch), "", &mut files)?;
                    let base = files.remove(BASE).map(|f| {
                        let text = String::from_utf8_lossy(&f.contents).into_owned();
                        text.lines().next().unwrap_or_default().trim().to_owned()
                    });
                    trees.insert(branch, (base, files));
                }
                let mut branches = BTreeMap::new();
                for branch in trees.keys() {
                    let files = based(&full_name, &trees, branch, 0)?;
                    let sha = commit_sha(&full_name, branch, &files);
                    branches.insert(branch.clone(), Branch { sha, files });
                }
                if !branches.contains_key(DEFAULT_BRANCH) {
                    bail!("{full_name} has no branch {DEFAULT_BRANCH}");
                }
                let derived = trees
                    .into_iter()
                    .filter_map(|(b, (base, _))| Some((b, base?)));
                bases.insert(full_name.clone(), derived.collect());
                repos.insert(full_name, branches);
            }
        }
        for (full_name, of) in variants {
            let Some(source) = repos.get(&of) else {
                bail!("{full_name} is a variant of {of}, which is not served");
            };
            let branches = (source.iter())
                .map(|(name, branch)| {
                    let sha = commit_sha(&full_name, name, &branch.files);
                    let files = branch.files.clone();
                    (name.clone(), Branch { sha, files })
                })
                .collect();
            let derived = bases.get(&of).cloned().unwrap_or_default();
            bases.insert(full_name.clone(), derived);
            repos.insert(full_name, branches);
        }
        Ok(Self {
            by_name: repos,
            bases,
            derived: Mutex::default(),
            default_branches: None,
            moved: Mutex::default(),
            pushes: Mutex::default(),
            forwarded: Mutex::default(),
            states: std::sync::Arc::default(),
            statuses: Mutex::default(),
            state: None,
            git: Mutex::default(),
            refs: Mutex::default(),
            slow: Mutex::default(),
            moving: Mutex::default(),
        })
    }

    /// The repositories of `self` and of `other` together (a stand serves
    /// `demo/repos` and its generated control repository); a repository in
    /// both is refused.
    ///
    /// # Errors
    ///
    /// When a repository is in both.
    pub fn with(mut self, other: Self) -> anyhow::Result<Self> {
        self.bases.extend(other.bases);
        for (name, branches) in other.by_name {
            if self.by_name.insert(name.clone(), branches).is_some() {
                bail!("{name} is in more than one directory of repositories");
            }
        }
        Ok(self)
    }

    /// The same, the default branch of a repository read at every request
    /// from `file`: lines `<owner>/<repo> <branch>`, the last line of a
    /// repository naming one of its branches winning; `main` for a
    /// repository it does not name, or when the file is missing.
    #[must_use]
    pub fn with_default_branches(self, file: PathBuf) -> Self {
        Self {
            default_branches: Some(file),
            ..self
        }
    }

    /// The same, keeping what the fake records in `store` (see
    /// [`super`]'s kept state): read before each change, written after it.
    #[must_use]
    pub fn with_state(self, store: std::sync::Arc<dyn sandcastle_core::store::Store>) -> Self {
        Self {
            state: Some(store),
            ..self
        }
    }

    /// [`Self::with_state`] in the directory `dir` ([`crate::store::FsStore`]).
    ///
    /// # Errors
    ///
    /// When the directory cannot be made.
    pub fn with_state_dir(self, dir: &std::path::Path) -> anyhow::Result<Self> {
        let store = crate::store::FsStore::open(dir)
            .map_err(|e| anyhow::anyhow!("the state under {}: {e}", dir.display()))?;
        Ok(self.with_state(std::sync::Arc::new(store)))
    }

    /// The default branch of a known repository.
    pub(super) fn default_branch(&self, full_name: &str) -> String {
        if let Some(branch) = self.moved.lock().unwrap().get(full_name) {
            return branch.clone();
        }
        let text = self
            .default_branches
            .as_ref()
            .and_then(|file| fs::read_to_string(file).ok())
            .unwrap_or_default();
        text.lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(repo, branch)| {
                *repo == full_name && self.by_name[full_name].contains_key(*branch)
            })
            .map(|(_, branch)| branch.to_owned())
            .last()
            .unwrap_or_else(|| DEFAULT_BRANCH.into())
    }

    /// Makes `branch`, a branch directory of the known repository
    /// `full_name`, its default branch: the branch's head SHA now, or
    /// `None` for another name.
    pub(super) fn move_default(&self, full_name: &str, branch: &str) -> Option<String> {
        if !self.by_name[full_name].contains_key(branch) {
            return None;
        }
        let sha = self.branch(full_name, branch)?.sha;
        let mut moved = self.moved.lock().unwrap();
        moved.insert(full_name.to_owned(), branch.to_owned());
        drop(moved);
        Some(sha)
    }

    /// The tree a ref of `owner/repo` resolves to, as its tarball serves
    /// it: each file's path and contents.
    pub fn tree(&self, full_name: &str, reference: &str) -> Option<BTreeMap<String, Vec<u8>>> {
        let branch = self.find(full_name, reference)?;
        Some(
            branch
                .files
                .into_iter()
                .map(|(p, f)| (p, f.contents))
                .collect(),
        )
    }

    /// The SHA a ref of `owner/repo` resolves to.
    pub fn resolve(&self, full_name: &str, reference: &str) -> Option<String> {
        self.find(full_name, reference).map(|b| b.sha)
    }

    /// The branch `name`: one of the directory, or a `slow-build-<x>`
    /// derived now or earlier; never a pull request's deleted head branch,
    /// whose commit only its SHA finds.
    pub(super) fn branch(&self, full_name: &str, name: &str) -> Option<Branch> {
        let branches = self.by_name.get(full_name)?;
        let deleted = super::PULLS
            .iter()
            .any(|p| p.repo == full_name && p.head == name && p.head_deleted);
        if deleted {
            return None;
        }
        let key = (full_name.to_owned(), name.to_owned());
        if let Some(head) = self.pushes.lock().unwrap().get(&key).and_then(|p| p.last()) {
            return Some(head.clone());
        }
        if let Some(branch) = branches.get(name) {
            return Some(branch.clone());
        }
        let mut guard = self.derived.lock().unwrap();
        let derived = guard.entry(full_name.into()).or_default();
        if !derived.contains_key(name) {
            derived.insert(name.into(), derive(full_name, branches, name)?);
        }
        let found = derived.get(name).cloned();
        drop(guard);
        found
    }

    /// A branch, or the commit a full SHA or a unique prefix of 7+ names.
    pub(super) fn find(&self, full_name: &str, reference: &str) -> Option<Branch> {
        if let Some(branch) = self.branch(full_name, reference) {
            return Some(branch);
        }
        if reference.len() < 7 || !reference.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let created = self.created_commits(full_name, reference);
        let derived_guard = self.derived.lock().unwrap();
        let derived = derived_guard
            .get(full_name)
            .into_iter()
            .flat_map(BTreeMap::values);
        let pushes = self.pushes.lock().unwrap();
        let from_pushes = pushes
            .iter()
            .filter(|((repo, _), _)| repo == full_name)
            .flat_map(|(_, commits)| commits);
        let mut found = self.by_name[full_name]
            .values()
            .chain(derived)
            .chain(from_pushes)
            .chain(&created)
            .filter(|b| b.sha.starts_with(reference));
        let branch = found.next()?;
        let unique = found
            .all(|other| other.sha == branch.sha)
            .then(|| branch.clone());
        drop(pushes);
        drop(derived_guard);
        unique
    }
}

/// The branch `slow-build-<x>` of a repository that has `slow-build`.
fn derive(full_name: &str, branches: &BTreeMap<String, Branch>, reference: &str) -> Option<Branch> {
    let x = reference.strip_prefix(SLOW_BUILD)?.strip_prefix('-')?;
    let valid = x.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && x.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    if !valid {
        return None;
    }
    let mut files = branches.get(SLOW_BUILD)?.files.clone();
    let repo = full_name.rsplit('/').next().unwrap_or(full_name);
    files.insert(
        "greeting.txt".into(),
        File {
            contents: format!("{repo} from {reference}\n").into_bytes(),
            exec: false,
        },
    );
    let sha = commit_sha(full_name, reference, &files);
    Some(Branch { sha, files })
}

/// The file of a branch directory naming the branch it derives from.
const BASE: &str = ".base";

/// The file of a repository directory that makes it a variant of another
/// repository (`<owner>/<repo>`, its first line): that repository's branches
/// and trees under its own name, so under SHAs of its own; the directory
/// holds no branch.
const VARIANT: &str = ".variant";

/// The files of `branch` among `trees` (each with its base, if any, and its
/// own files): its base's, recursively, with its own over them.
fn based(
    full_name: &str,
    trees: &BTreeMap<String, (Option<String>, BTreeMap<String, File>)>,
    branch: &str,
    depth: usize,
) -> anyhow::Result<BTreeMap<String, File>> {
    let Some((base, own)) = trees.get(branch) else {
        bail!("{full_name}: no branch {branch} to derive from");
    };
    if depth > trees.len() {
        bail!("{full_name}: the bases of {branch} form a cycle");
    }
    let mut files = match base {
        Some(base) => based(full_name, trees, base, depth + 1)?,
        None => BTreeMap::new(),
    };
    files.extend(own.clone());
    Ok(files)
}

fn subdirs(dir: &Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

fn read_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, File>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            read_tree(&entry.path(), &format!("{path}/"), files)?;
        } else {
            let exec = {
                use std::os::unix::fs::PermissionsExt;
                // through a link, to the file: a link's own mode is 0777
                fs::metadata(entry.path())?.permissions().mode() & 0o111 != 0
            };
            let contents = fs::read(entry.path())?;
            files.insert(path, File { contents, exec });
        }
    }
    Ok(())
}

pub(super) fn commit_sha(full_name: &str, branch: &str, files: &BTreeMap<String, File>) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("{full_name}\0{branch}\0"));
    for (path, file) in files {
        let mode = if file.exec { "755" } else { "644" };
        hash.update(format!("{path}\0{mode}\0{}\0", file.contents.len()));
        hash.update(&file.contents);
    }
    hash.finalize().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
