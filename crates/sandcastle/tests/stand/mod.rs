//! The stand's demo repositories (`demo/repos`) as a create's trust check
//! reads them: the config `stack_control` writes (and the instance settings
//! `stack_settings` writes), parsed as `serve` parses them, and each ref's tree and SHA as the stand's fake GitHub serves them
//! (its own loader: a derived ref is its base's tree plus its own files),
//! with no process of the product started.

#![allow(dead_code)] // each test file uses part of it

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

use sandcastle_core::{
    closure::{self, Checkout, Closure},
    config::Config,
};
use sandcastle_local::fake_github::Repos;

pub const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// The output of `stack-lib.sh`'s `script` for the instance `epic-a`, with
/// the default limits.
fn lib(script: &str) -> String {
    lib_in(Path::new("/state"), script)
}

/// The same with the state directory `state` (XDG_STATE_HOME).
fn lib_in(state: &Path, script: &str) -> String {
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "source scripts/stack-lib.sh; check_limits && {script}"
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

static YAML: LazyLock<String> = LazyLock::new(|| lib("stack_control host"));

static SETTINGS: LazyLock<String> = LazyLock::new(|| lib("stack_settings 4242 http://gh reg:5000"));

static CONFIG: LazyLock<Config> = LazyLock::new(|| Config::from_yaml(&YAML).unwrap());

/// The stand's config, the control repository's file `stack_control`
/// writes, parsed as `serve` parses it.
pub fn config() -> Config {
    CONFIG.clone()
}

/// The stand's config (OpenTofu's shipped `tofu`) and its variant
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
/// that branch in the control repository `control_repo` writes for a stand.
pub fn variant(variant: &str) -> String {
    let state = tempfile::tempdir().unwrap();
    lib_in(state.path(), "control_repo host");
    let branch = state
        .path()
        .join("sandcastle/stacks/epic-a/control/demo/control");
    std::fs::read_to_string(branch.join(variant).join("sandcastle.yaml")).unwrap()
}

/// The stand's instance settings as `stack_settings` writes them.
pub fn settings() -> String {
    SETTINGS.clone()
}

/// The refs of `repo` (`owner/name`), sorted: the directories of
/// `demo/repos/<repo>`.
pub fn refs(repo: &str) -> Vec<String> {
    let dir = Path::new(ROOT).join("demo/repos").join(repo);
    let mut refs: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    refs.sort();
    refs
}

/// The stand's fake GitHub, loaded from `demo/repos` by its own loader.
pub struct Fake {
    pub repos: Repos,
}

impl Fake {
    pub fn load() -> Self {
        let repos = Repos::load(&Path::new(ROOT).join("demo/repos")).unwrap();
        Self { repos }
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
    /// out in a directory of Cargo's temporary directory named by its SHA
    /// (which covers the tree), written once and renamed into place, so
    /// tests running at once never see half of it.
    pub fn tree(&self, repo: &str, r: &str) -> PathBuf {
        let trees = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stand-trees");
        let dest = trees.join(repo).join(self.sha(repo, r));
        if !dest.exists() {
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            let fresh = tempfile::tempdir_in(dest.parent().unwrap()).unwrap();
            for (path, contents) in self.files(repo, r) {
                let file = fresh.path().join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, contents).unwrap();
            }
            // another test may have put the same tree in place meanwhile
            let fresh = fresh.keep();
            if std::fs::rename(&fresh, &dest).is_err() {
                std::fs::remove_dir_all(fresh).unwrap();
            }
        }
        dest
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

/// The text of `demo/README.md`.
pub fn readme() -> String {
    std::fs::read_to_string(Path::new(ROOT).join("demo/README.md")).unwrap()
}

/// The trust message `demo/README.md` states for the ref `r` in its table
/// under the heading `section`: the text quoted after "fails at the step
/// `trust`: ".
pub fn trust_message(section: &str, r: &str) -> String {
    let readme = readme();
    let (_, rest) = readme.split_once(&format!("{section}\n")).expect(section);
    let rest = rest.split("\n## ").next().unwrap();
    let row = rest.lines().find(|l| l.starts_with(&format!("| `{r}` |")));
    let row = row.unwrap_or_else(|| panic!("{section}: no row of {r}"));
    let (_, message) = row.split_once("fails at the step `trust`: `").expect(row);
    message.split('`').next().unwrap().to_owned()
}
