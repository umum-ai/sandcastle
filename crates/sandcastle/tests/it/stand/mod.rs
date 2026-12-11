//! The stand's demo repositories (`demo/repos`) as a create's trust check
//! reads them: the config `stack_control` writes (and the instance settings
//! `stack_settings` writes), parsed as `serve` parses them, and each ref's tree and SHA as the stand's fake GitHub serves them
//! (its own loader: a derived ref is its base's tree plus its own files),
//! with no process of the product started.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex, OnceLock},
};

use sandcastle_core::{
    closure::{self, Checkout, Closure},
    config::Config,
};
use sandcastle_local::fake_github::Repos;

pub const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The state directory (`XDG_STATE_HOME`) of the stand's config and settings.
pub const STATE: &str = "/state";

/// The output of `stack-lib.sh`'s `script` for the instance `epic-a`, with
/// the default limits.
fn lib(script: &str) -> String {
    lib_in(Path::new(STATE), script)
}

/// The stand's shared state file (`SHARED_STATE_FILE`) under the state
/// directory `state`.
pub fn shared_state(state: &Path) -> PathBuf {
    state.join("sandcastle/stacks/epic-a/shared-state/terraform.tfstate")
}

/// The same with the state directory `state` (`XDG_STATE_HOME`).
pub fn lib_in(state: &Path, script: &str) -> String {
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "set -euo pipefail; source scripts/stack-lib.sh; check_limits && {script}"
        ))
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", state)
        .env("EPIC_ID", "epic-a")
        .env_remove("SANDCASTLE_TTL")
        .env_remove("SANDCASTLE_EXPIRY_INTERVAL")
        .env_remove("SANDCASTLE_STAGINGS")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The stand's package's URL, as `package_up` makes it for the publish
/// host `host`.
pub const PACKAGE_URL: &str = "http://host:4250/package.txt";

static YAML: LazyLock<String> = LazyLock::new(|| lib(&format!("stack_control host {PACKAGE_URL}")));

static SETTINGS: LazyLock<String> = LazyLock::new(|| lib("stack_settings 4242 http://gh reg:5000"));

static CONFIG: LazyLock<Config> = LazyLock::new(|| Config::from_yaml(&YAML).unwrap());

/// The stand's config, the control repository's file `stack_control`
/// writes, parsed as `serve` parses it.
pub fn config() -> Config {
    CONFIG.clone()
}

/// The stand's config (`OpenTofu`'s shipped `tofu`) and its variant
/// `terraform`: a config of each binary, whose closures may differ.
pub fn configs() -> [Config; 2] {
    static TERRAFORM: LazyLock<Config> =
        LazyLock::new(|| Config::from_yaml(&variant("terraform")).unwrap());
    [config(), TERRAFORM.clone()]
}

/// The stand's config as `stack_control` writes it.
pub fn yaml() -> String {
    YAML.clone()
}

/// The config `variant` of the stand's control repository: the file of
/// that branch in the control repository `control_repo` writes for a stand,
/// its shared state at [`STATE`]'s path as [`yaml`]'s.
pub fn variant(variant: &str) -> String {
    let state = tempfile::tempdir().unwrap();
    lib_in(state.path(), &format!("control_repo host {PACKAGE_URL}"));
    let branch = state
        .path()
        .join("sandcastle/stacks/epic-a/control/demo/control");
    let text = std::fs::read_to_string(branch.join(variant).join("sandcastle.yaml")).unwrap();
    // its shared state at the stand's path, as in [`yaml`]
    let at = |state: &Path| shared_state(state).display().to_string();
    text.replace(&at(state.path()), &at(Path::new(STATE)))
}

/// The stand's instance settings as `stack_settings` writes them.
pub fn settings() -> String {
    SETTINGS.clone()
}

/// The refs of `repo` (`owner/name`), sorted: the directories of
/// `demo/repos/<repo>`, but a pull request's deleted head branch.
pub fn refs(repo: &str) -> Vec<String> {
    let dir = Path::new(ROOT).join("demo/repos").join(repo);
    let deleted = |name: &str| {
        let pulls = sandcastle_local::fake_github::PULLS.iter();
        pulls
            .filter(|p| p.repo == repo && p.head_deleted)
            .any(|p| p.head == name)
    };
    let mut refs: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| !deleted(name))
        .collect();
    refs.sort();
    refs
}

/// The stand's fake GitHub, loaded from `demo/repos` by its own loader.
pub struct Fake {
    pub repos: Repos,
    /// Where [`Fake::tree`] puts its trees, when given to [`Fake::load_in`].
    kept: Option<PathBuf>,
    /// Otherwise a new directory of its own, made at its first tree and
    /// removed with the fake.
    owned: OnceLock<tempfile::TempDir>,
    /// The trees this fake wrote.
    written: Mutex<BTreeSet<PathBuf>>,
}

impl Fake {
    /// The fake, its trees in a new directory of its own: no other test,
    /// process or earlier run writes or leaves anything there.
    pub fn load() -> Self {
        Self::loaded(None)
    }

    /// The fake, its trees in `trees`, whatever lies there already.
    pub fn load_in(trees: PathBuf) -> Self {
        Self::loaded(Some(trees))
    }

    fn loaded(kept: Option<PathBuf>) -> Self {
        let repos = Repos::load(&Path::new(ROOT).join("demo/repos")).unwrap();
        Self {
            repos,
            kept,
            owned: OnceLock::new(),
            written: Mutex::default(),
        }
    }

    /// The fake's SHA of the ref `r` of `repo`.
    pub fn sha(&self, repo: &str, r: &str) -> String {
        self.repos.resolve(repo, r).unwrap()
    }

    /// Every file of the ref `r` of `repo` as the fake serves it, by path.
    pub fn files(&self, repo: &str, r: &str) -> BTreeMap<String, Vec<u8>> {
        self.repos.tree(repo, r).unwrap()
    }

    /// The tree of the ref `r` of `repo` as the fake serves it, checked
    /// out in a directory of the fake's trees named by its SHA. This fake
    /// writes it there once, before it gives it, in place of whatever lay
    /// there: a skeleton (directories whose files are gone, as a restored
    /// cache leaves them) or another tree is never read or trusted.
    pub fn tree(&self, repo: &str, r: &str) -> PathBuf {
        let trees = self.kept.as_deref().unwrap_or_else(|| {
            let owned = self.owned.get_or_init(|| tempfile::tempdir().unwrap());
            owned.path()
        });
        let dest = trees.join(repo).join(self.sha(repo, r));
        // a test that panicked holding it wrote nothing it recorded
        let mut written = self
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !written.contains(&dest) {
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            let fresh = tempfile::tempdir_in(dest.parent().unwrap()).unwrap();
            for (path, contents) in self.files(repo, r) {
                let file = fresh.path().join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, contents).unwrap();
            }
            if let Err(e) = std::fs::remove_dir_all(&dest)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                panic!("{}: {e}", dest.display());
            }
            std::fs::rename(fresh.keep(), &dest).unwrap();
            written.insert(dest.clone());
        }
        dest
    }
}

/// Every file under `dir` by its path relative to it, as text.
fn read_tree(dir: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_str().unwrap().to_owned();
                files.insert(name, std::fs::read_to_string(path).unwrap());
            }
        }
    }
    files
}

/// Where trees are kept, an earlier run may have left a skeleton (a cache
/// restored with its directories and without their files) or a tree of
/// other content under a ref's SHA: the tree given is the fake's all the same.
#[test]
fn a_tree_is_the_fakes_whatever_an_earlier_run_left_where_trees_are_kept() {
    let kept = tempfile::tempdir().unwrap();
    let fake = Fake::load_in(kept.path().to_owned());
    let (repo, skeleton, stale) = ("demo/infra", "main", "module-change");
    let at = |r: &str| kept.path().join(repo).join(fake.sha(repo, r));
    for path in fake.files(repo, skeleton).keys() {
        std::fs::create_dir_all(at(skeleton).join(path).parent().unwrap()).unwrap();
    }
    for path in fake
        .files(repo, stale)
        .keys()
        .chain([&"left-over.tf".into()])
    {
        let file = at(stale).join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "stale").unwrap();
    }
    for r in [skeleton, stale] {
        let served = fake.files(repo, r).into_iter();
        let served: BTreeMap<_, _> = served
            .map(|(path, bytes)| (path, String::from_utf8(bytes).unwrap()))
            .collect();
        assert_eq!(read_tree(&fake.tree(repo, r)), served, "{r}");
    }
}

/// A commit counts when the fake resolves it to itself, as Sandcastle's
/// GitHub client checks it; its tree is the fake's.
#[async_trait::async_trait]
impl Checkout for Fake {
    async fn checkout(&self, repo: &str, sha: &str) -> anyhow::Result<Option<PathBuf>> {
        if self.repos.resolve(repo, sha).as_deref() != Some(sha) {
            return Ok(None);
        }
        Ok(Some(self.tree(repo, sha)))
    }
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(f)
}

/// The stack's closure of the config `c` at the ref `r` of its repository.
pub fn stack(c: &Config, fake: &Fake, r: &str) -> anyhow::Result<Closure> {
    let remotes = closure::Remotes {
        repos: &c.repos,
        checkout: Some(fake),
    };
    let modules = c.modules();
    let root = fake.tree(&c.stack.repo, r);
    let reader = closure::Reader::of(c.iac.as_ref());
    block(closure::stack(
        &root,
        &c.stack.path,
        &modules,
        &remotes,
        reader,
    ))
}

/// The closure of the module `module` of `repo` at its ref `r`.
pub fn service(
    c: &Config,
    fake: &Fake,
    repo: &str,
    r: &str,
    module: &str,
) -> anyhow::Result<Closure> {
    let remotes = closure::Remotes {
        repos: &c.repos,
        checkout: Some(fake),
    };
    let reader = closure::Reader::of(c.iac.as_ref());
    block(closure::service(
        &fake.tree(repo, r),
        module,
        &remotes,
        reader,
    ))
}

/// The text of `demo/stacks.md`, the walk of the stack and its modules.
pub fn stacks_doc() -> String {
    std::fs::read_to_string(Path::new(ROOT).join("demo/stacks.md")).unwrap()
}

/// The trust message `demo/stacks.md` states for the ref `r` in its table
/// under the heading `section`: the text quoted after "fails at the step
/// `trust`: ".
pub fn trust_message(section: &str, r: &str) -> String {
    let doc = stacks_doc();
    let (_, rest) = doc.split_once(&format!("{section}\n")).expect(section);
    let rest = rest.split("\n## ").next().unwrap();
    let row = rest.lines().find(|l| l.starts_with(&format!("| `{r}` |")));
    let row = row.unwrap_or_else(|| panic!("{section}: no row of {r}"));
    let (_, message) = row.split_once("fails at the step `trust`: `").expect(row);
    message.split('`').next().unwrap().to_owned()
}
