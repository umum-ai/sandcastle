//! The acceptance harness: the real MCP handler and core on an in-memory
//! Store, a clock the test moves, the fault-injection points, and recording
//! doubles for GitHub, the Executor (with liveness), the Builder, the IaC
//! runner with its state backend, the migration jobs, the remnant check and
//! the probes' targets, and the image store the sweeper untags. The IaC runner, the jobs, the remnant check,
//! the images and the targets share a Docker daemon double, which two harnesses (two instances) may share too. Each
//! double does what its real counterpart is documented to do, and nothing more.
#![allow(dead_code)] // the tests of each crate that includes it use part of it

pub mod browser;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::{
    binaries::{self, Binaries},
    clock::{Clock, ManualClock},
    closure::{self, Closure},
    config::{Config, Output, Settings},
    faults::Faults,
    ops::{Converge, Ops, Providers},
    process::{Cmd, ToolFailed},
    providers::{
        ApplyRequest, Attempt, BuildRequest, Builder, Collected, Documents, Executor, GitHub,
        IacRunner, Image, Images, IssueComment, IssueComments, JobRun, Jobs, Labelled, Launch,
        Logged, Probe, ProbeResponse, Prober, PullHead, Recorder, Registry, Remnants, Scan,
        StackOutput, StateBackend, StateLock, Took,
    },
    staging::{Component, Outside, ResultBlock, Status},
    store::{MemStore, Store, StoreError, Versioned},
    trust::{self, Trust},
};
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::sync::{Notify, oneshot};
use tower::ServiceExt;

/// The URL the router is reached at (the config's `public_url`): links
/// start with it, and it is the issuer and audience of its tokens.
pub const BASE: &str = "http://sandcastle.test:8080";

/// The harness's signing key.
pub const KEY: &[u8] = b"the harness's own signing key 32";

/// The webhook secret the harness's `serve` and its GitHub share.
pub const WEBHOOK_SECRET: &str = "the harness's webhook secret";

/// A token of the instance for `sub` with the audience `aud`, expiring at
/// `exp` (seconds since the epoch), signed with `key`.
pub fn token_for(key: &[u8], sub: &str, aud: &str, exp: u64) -> String {
    let claims = json!({"iss": BASE, "aud": aud, "sub": sub, "iat": 0, "exp": exp, "jti": "test"});
    let key = jsonwebtoken::EncodingKey::from_secret(key).unwrap();
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), &claims, &key).unwrap()
}

/// The bearer of `demo-agent` the tool calls send: signed with [`KEY`] and
/// valid as long as any test's clock runs.
pub static TOKEN: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| token_for(KEY, "demo-agent", BASE, 4_000_000_000));

/// The harness's one approver (as `SANDCASTLE_APPROVERS` names them for
/// `serve`): an allowed account other than demo-agent, which is no approver.
pub const APPROVER: &str = "second-agent";

/// The GitHub tokens the GitHub double knows, and the account each names:
/// two allowed accounts and one outside `allow`.
pub const GITHUB_USERS: [(&str, &str); 3] = [
    ("gho_demo_agent_secret", "demo-agent"),
    ("gho_second_agent_secret", "second-agent"),
    ("gho_outsider_secret", "outsider"),
];

/// The config of instance `{instance}`: two services, a TTL of 2m, an
/// expiry check every 30s and a limit of 3 live stagings, as on the stand.
pub const CONFIG: &str = r#"
version: 1
allow: [demo-agent, second-agent]
env: {TF_VAR_instance: {instance}, TF_VAR_host: localhost}
repos: [demo/infra, demo/hello, demo/web, demo/site]
stack: {repo: demo/infra, path: stack}
services:
  hello: {repo: demo/hello, build: {dockerfile: Dockerfile}}
  web: {repo: demo/web, build: {dockerfile: Dockerfile}}
limits: {ttl: 2m, expiry_interval: 30s, stagings: 3}
"#;

/// The instance settings of instance `{instance}`: reached at [`BASE`], two
/// pre-registered clients, the control repository [`CONTROL_REPO`] whose
/// file [`CONTROL_PATH`] the GitHub double serves the config as.
pub const SETTINGS: &str = r#"
version: 1
cloud: {adapter: local, local: {instance: {instance}, data: /nonexistent}}
public_url: "http://sandcastle.test:8080/"
github: {url: "http://127.0.0.1:1"}
clients:
  - {id: demo-client, name: "Demo <client> & co", redirect_uris: ["http://client.test/callback?app=1", "http://client.test/other"]}
  - {id: other-client, name: Other client, redirect_uris: ["http://client.test/callback?app=1"]}
control: {repo: demo/control, path: sandcastle.yaml}
"#;

/// The control repository of [`SETTINGS`] and the path of its config file.
pub const CONTROL_REPO: &str = "demo/control";
pub const CONTROL_PATH: &str = "sandcastle.yaml";

/// [`CONFIG`] with a third service, `site`, built into an asset bundle from
/// the stage `assets` with the build args `args` (a YAML map).
pub fn assets_config(args: &str) -> String {
    CONFIG.replace(
        "limits:",
        &format!(
            "  site: {{repo: demo/site, build: {{dockerfile: Dockerfile, target: assets, output: assets, args: {args}}}}}\nlimits:"
        ),
    )
}

/// The registry the [`FakeRegistry`] answers as.
pub const REGISTRY: &str = "registry.test:5000";

pub const TTL: u64 = 120;
pub const INTERVAL: u64 = 30;

pub fn sha(seed: &str) -> String {
    let hex: String = seed.bytes().map(|b| format!("{b:02x}")).collect();
    format!("{hex:0<40}")[..40].into()
}

/// A pull request of the double: head SHA, fork, state, head branch.
type Pull = (String, bool, &'static str, String);

/// GitHub: repositories with branches (default `main`) pointing at commits;
/// a ref is a branch or a full SHA of a commit that exists. A resolve can be
/// held by `gates` (step `resolve`, the repository); with `down` every call
/// fails, as when GitHub does not answer.
#[derive(Default)]
pub struct FakeGitHub {
    pub gates: Arc<Gates>,
    pub down: Mutex<Option<String>>,
    branches: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
    /// The default branch of a repository, where it is not `main`.
    defaults: Mutex<BTreeMap<String, String>>,
    /// Each repository's pull requests: number → head SHA, whether the
    /// head lives in a fork, and its state (`open`, `closed`, `merged`).
    pulls: Mutex<BTreeMap<(String, u64), Pull>>,
    /// The branch lookups that fail (repository, branch), as when GitHub
    /// errors on that call alone.
    pub branch_fails: Mutex<BTreeSet<(String, String)>>,
    /// Every commit set: its repository and SHA.
    commits: Mutex<Vec<(String, String)>>,
    /// Each commit's tree: path → contents and exec bit.
    trees: Mutex<BTreeMap<String, Tree>>,
    pub fetches: Mutex<Vec<(String, String)>>,
    /// Every resolve asked: the repository and the ref.
    pub resolves: Mutex<Vec<(String, String)>>,
    /// Every fetch fails with this message, as a dropped connection does.
    pub fetch_fails: Mutex<Option<String>>,
    /// Every call made, answered or failed, but the reads of the control
    /// repository's config, which every reconciler pass makes.
    pub calls: Mutex<usize>,
    /// The tokens `GET /user` answers for, and their accounts.
    pub users: BTreeMap<String, String>,
    /// The tokens `GET /user` was asked about.
    pub asked: Mutex<Vec<String>>,
    /// The codes of the App's user authorization not redeemed yet.
    pub codes: Mutex<BTreeMap<String, Grant>>,
    /// The user tokens the code exchange issued, and their accounts.
    pub user_tokens: Mutex<BTreeMap<String, String>>,
    /// Every code and user token the double issued.
    pub issued: Mutex<Vec<String>>,
}

/// The login of [`FakeComments`]' bot.
pub const BOT: &str = "sandcastle[bot]";

/// GitHub's issue comments and collaborator permissions as the bot sees
/// them: a permission per repository and login (`none` for any other), the
/// comments posted, oldest first, the edits asked, and the switches a test
/// turns: every permission read fails, every post and edit is refused, an
/// edit's answer is withheld, the next post waits for the test.
#[derive(Default)]
pub struct FakeComments {
    /// `"{repo} {login}"` → `admin`, `write`, `read` or `none`.
    pub permissions: Mutex<BTreeMap<String, String>>,
    pub permission_fails: Mutex<bool>,
    /// Every comment posted: its repository, its issue and itself.
    pub posted: Mutex<Vec<(String, u64, IssueComment)>>,
    pub refuse: Mutex<bool>,
    /// Every post asked, refused or not.
    pub posts: Mutex<usize>,
    /// Every edit asked, refused or not: the comment's id and the body.
    pub edits: Mutex<Vec<(u64, String)>>,
    /// While set, an edit is applied and its answer withheld (an error, as
    /// when GitHub's answer is lost).
    pub withhold: Mutex<bool>,
    held: Mutex<Option<oneshot::Receiver<()>>>,
    /// Told when a held post waits.
    pub holding: Notify,
}

impl FakeComments {
    pub fn permit(&self, repo: &str, login: &str, permission: &str) {
        let key = format!("{repo} {login}");
        self.permissions
            .lock()
            .unwrap()
            .insert(key, permission.into());
    }

    /// The comments posted on `repo`'s issue `number`.
    pub fn on(&self, repo: &str, number: u64) -> Vec<IssueComment> {
        let posted = self.posted.lock().unwrap();
        let on = posted.iter().filter(|(r, n, _)| r == repo && *n == number);
        on.map(|(_, _, c)| c.clone()).collect()
    }

    /// Holds the next post until the sender is used or dropped.
    pub fn hold(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.held.lock().unwrap() = Some(rx);
        tx
    }
}

#[async_trait]
impl IssueComments for FakeComments {
    fn login(&self) -> &str {
        BOT
    }

    async fn permission(&self, repo: &str, login: &str) -> anyhow::Result<String> {
        if *self.permission_fails.lock().unwrap() {
            anyhow::bail!("GET /repos/{repo}/collaborators/{login}/permission: 502 Bad Gateway");
        }
        let key = format!("{repo} {login}");
        let permissions = self.permissions.lock().unwrap();
        Ok(permissions
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "none".into()))
    }

    async fn comments(&self, repo: &str, number: u64) -> anyhow::Result<Vec<IssueComment>> {
        Ok(self.on(repo, number))
    }

    async fn post(&self, repo: &str, number: u64, body: &str) -> anyhow::Result<u64> {
        *self.posts.lock().unwrap() += 1;
        let held = self.held.lock().unwrap().take();
        if let Some(held) = held {
            self.holding.notify_one();
            let _ = held.await;
        }
        if *self.refuse.lock().unwrap() {
            anyhow::bail!("POST /repos/{repo}/issues/{number}/comments: 503 Service Unavailable");
        }
        let mut posted = self.posted.lock().unwrap();
        let id = 9_000_000 + posted.len() as u64;
        let comment = IssueComment {
            id,
            login: BOT.into(),
            bot: true,
            body: body.into(),
        };
        posted.push((repo.into(), number, comment));
        Ok(id)
    }

    /// As GitHub's `PATCH /repos/{repo}/issues/comments/{id}`: only an
    /// existing comment of `repo`, and only the bot's own (403 for another's).
    async fn edit(&self, repo: &str, id: u64, body: &str) -> anyhow::Result<()> {
        self.edits.lock().unwrap().push((id, body.into()));
        let call = format!("PATCH /repos/{repo}/issues/comments/{id}");
        if *self.refuse.lock().unwrap() {
            anyhow::bail!("{call}: 503 Service Unavailable");
        }
        let mut posted = self.posted.lock().unwrap();
        let found = posted.iter_mut().find(|(r, _, c)| r == repo && c.id == id);
        let Some((_, _, comment)) = found else {
            anyhow::bail!("{call}: 404 Not Found");
        };
        if comment.login != BOT {
            anyhow::bail!("{call}: 403 Forbidden");
        }
        comment.body = body.into();
        if *self.withhold.lock().unwrap() {
            anyhow::bail!("{call}: no answer");
        }
        Ok(())
    }
}

/// What the fetch of a client's metadata document answers.
#[derive(Debug, Clone)]
pub enum Fetched {
    Body(Vec<u8>),
    Fails(String),
    /// No answer, ever: the fetch stays pending.
    Pending,
}

/// The fetcher of client metadata documents: what each URL answers, as the
/// trait defines it (the body of a 200 within the limit, or a fetch error);
/// a URL it does not know fails as an address where nothing listens.
#[derive(Default)]
pub struct FakeDocuments {
    pub answers: Mutex<BTreeMap<String, Fetched>>,
    /// Every URL fetched.
    pub fetched: Mutex<Vec<String>>,
}

impl FakeDocuments {
    pub fn serve(&self, url: &str, answer: Fetched) {
        self.answers.lock().unwrap().insert(url.into(), answer);
    }
}

#[async_trait]
impl Documents for FakeDocuments {
    async fn fetch(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.fetched.lock().unwrap().push(url.into());
        let answer = self.answers.lock().unwrap().get(url).cloned();
        match answer {
            Some(Fetched::Body(body)) => Ok(body),
            Some(Fetched::Fails(why)) => anyhow::bail!("GET {url}: {why}"),
            Some(Fetched::Pending) => std::future::pending().await,
            None => anyhow::bail!("GET {url}: connection refused"),
        }
    }
}

/// GitHub's web base the double answers as, and its App's client id and
/// client secret (the secret stays in the adapter: the core never gets it).
pub const GITHUB_WEB: &str = "https://github.test";
pub const GITHUB_APP_ID: &str = "Iv23.test-app";
pub const GITHUB_APP_SECRET: &str = "the-test-apps-client-secret-0123";

/// What a code of the user authorization was issued for.
#[derive(Debug, Clone)]
pub struct Grant {
    pub login: String,
    pub redirect_uri: String,
    pub challenge: String,
}

/// A source tree: path → contents and exec bit.
pub type Tree = BTreeMap<String, (String, bool)>;

impl FakeGitHub {
    /// Points `branch` at the commit `sha`, whose tree is the demo's for that
    /// branch: in the stack repository the root module under `stack/`
    /// (naming the commit), which calls the module `modules/web` beside
    /// it, and a README outside the stack's closure; in a service's, a
    /// Dockerfile, the greeting `<service> from <branch>` and an executable
    /// migration script.
    pub fn set_branch(&self, repo: &str, branch: &str, sha: &str) {
        let tree = if repo.ends_with("/infra") {
            Tree::from([
                ("stack/main.tf".into(), (format!("# {repo}@{sha}"), false)),
                (
                    "stack/modules.tf".into(),
                    (
                        "module \"web\" {\n  source = \"../modules/web\"\n}\n".into(),
                        false,
                    ),
                ),
                (
                    "modules/web/main.tf".into(),
                    ("# the web module\n".into(), false),
                ),
                (
                    "README.md".into(),
                    (format!("{repo} from {branch}\n"), false),
                ),
            ])
        } else {
            let svc = repo.rsplit('/').next().unwrap();
            Tree::from([
                (
                    "Dockerfile".into(),
                    ("FROM busybox:1.37\nCOPY . /\n".into(), false),
                ),
                (
                    "greeting.txt".into(),
                    (format!("{svc} from {branch}\n"), false),
                ),
                ("migrate.sh".into(), ("echo migrated\n".into(), true)),
            ])
        };
        self.set_commit(repo, branch, sha, tree);
    }

    /// Points `branch` of `demo/site` at the commit `sha`: a Dockerfile whose
    /// `assets` stage exports `public/`, the page `public/index.html`
    /// templated with `@STAGING@` and naming the branch, and
    /// `public/site.css`; the branch `broken` has no `public/`, so its asset
    /// stage fails to build.
    pub fn set_site(&self, branch: &str, sha: &str) {
        let mut tree = Tree::from([
            (
                "Dockerfile".into(),
                ("FROM scratch AS assets\nCOPY public/ /\n".into(), false),
            ),
            (
                "public/index.html".into(),
                (format!("<h1>@STAGING@</h1> site from {branch}\n"), false),
            ),
            (
                "public/site.css".into(),
                ("h1 { color: teal }\n".into(), false),
            ),
        ]);
        if branch == "broken" {
            tree.retain(|path, _| !path.starts_with("public/"));
        }
        self.set_commit("demo/site", branch, sha, tree);
    }

    /// Points `branch` at the commit `sha` with the tree `tree`.
    pub fn set_commit(&self, repo: &str, branch: &str, sha: &str, tree: Tree) {
        let mut branches = self.branches.lock().unwrap();
        let branches = branches.entry(repo.into()).or_default();
        branches.insert(branch.into(), sha.into());
        self.commits.lock().unwrap().push((repo.into(), sha.into()));
        self.trees.lock().unwrap().insert(sha.into(), tree);
    }

    /// Makes `branch` the default branch of `repo`.
    pub fn set_default_branch(&self, repo: &str, branch: &str) {
        let mut defaults = self.defaults.lock().unwrap();
        defaults.insert(repo.into(), branch.into());
    }

    /// Opens pull request `number` of `repo`, or moves its head, to the
    /// commit `sha` (a fork's head need be no commit of `repo`).
    pub fn set_pull(&self, repo: &str, number: u64, sha: &str, fork: bool) {
        let mut pulls = self.pulls.lock().unwrap();
        let key = (repo.to_owned(), number);
        let branch = pulls.get(&key).map(|p| p.3.clone());
        let branch = branch.unwrap_or_else(|| format!("pull-{number}"));
        pulls.insert(key, (sha.into(), fork, "open", branch));
    }

    /// Opens pull request `number` of `repo` from its branch `branch`: its
    /// head is that branch's commit, and follows the branch as it moves.
    pub fn set_pull_from(&self, repo: &str, number: u64, branch: &str) {
        let sha = self.branch(repo, branch);
        let mut pulls = self.pulls.lock().unwrap();
        pulls.insert((repo.into(), number), (sha, false, "open", branch.into()));
    }

    /// Ends pull request `number` of `repo` as `state` (`closed` or
    /// `merged`), its head where it last was.
    pub fn end_pull(&self, repo: &str, number: u64, state: &'static str) {
        let mut pulls = self.pulls.lock().unwrap();
        pulls.get_mut(&(repo.into(), number)).unwrap().2 = state;
    }

    /// The tree of the commit `sha`.
    pub fn tree(&self, sha: &str) -> Tree {
        self.trees.lock().unwrap()[sha].clone()
    }

    /// Deletes a branch; its commits stay.
    pub fn remove_branch(&self, repo: &str, branch: &str) {
        let mut branches = self.branches.lock().unwrap();
        branches.get_mut(repo).unwrap().remove(branch);
    }

    pub fn branch(&self, repo: &str, branch: &str) -> String {
        self.branches.lock().unwrap()[repo][branch].clone()
    }

    /// The person at GitHub's user authorization page `url` (one the double
    /// made) signs in as `login`: the URL GitHub sends the browser back to,
    /// with a code and the state.
    pub fn approve(&self, url: &str, login: &str) -> String {
        let params = query_of(url);
        assert_eq!(params["client_id"], GITHUB_APP_ID);
        assert_eq!(params["code_challenge_method"], "S256");
        let code = format!("ghcode_{}", sandcastle_core::pkce::random());
        let grant = Grant {
            login: login.into(),
            redirect_uri: params["redirect_uri"].clone(),
            challenge: params["code_challenge"].clone(),
        };
        self.codes.lock().unwrap().insert(code.clone(), grant);
        self.issued.lock().unwrap().push(code.clone());
        let mut back = url::Url::parse(&params["redirect_uri"]).unwrap();
        back.query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &params["state"]);
        back.into()
    }

    /// The person cancels at `url`: back with `error=access_denied` and the
    /// state, as GitHub sends it.
    pub fn deny(&self, url: &str) -> String {
        let params = query_of(url);
        let mut back = url::Url::parse(&params["redirect_uri"]).unwrap();
        back.query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair(
                "error_description",
                "The user has denied your application access.",
            )
            .append_pair("state", &params["state"]);
        back.into()
    }
}

/// The tree of the commit `sha`, written into a directory.
pub fn checkout(github: &FakeGitHub, sha: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, (contents, _)) in github.tree(sha) {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
    dir
}

/// `f` run to its end on a runtime of its own, so a synchronous helper
/// can read a closure from within a test's runtime.
pub fn blocking<T: Send>(f: impl std::future::Future<Output = T> + Send) -> T {
    std::thread::scope(|s| {
        s.spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.unwrap().block_on(f)
        })
        .join()
        .unwrap()
    })
}

/// The remote modules' trees as the trust check fetches them (a commit
/// counts when the double resolves it to itself), written under `dir`;
/// it counts no call of the double.
pub struct Trees<'a> {
    pub github: &'a FakeGitHub,
    pub dir: &'a Path,
}

#[async_trait]
impl closure::Checkout for Trees<'_> {
    async fn checkout(&self, repo: &str, sha: &str) -> anyhow::Result<Option<PathBuf>> {
        let branches = self.github.branches.lock().unwrap().get(repo).cloned();
        let Some(branches) = branches else {
            return Ok(None);
        };
        let known = self
            .github
            .commits
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.1 == sha);
        if branches.get(sha).is_some_and(|b| b != sha) || !known {
            return Ok(None);
        }
        let dest = self.dir.join(repo).join(sha);
        for (path, (contents, _)) in self.github.tree(sha) {
            let file = dest.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, contents)?;
        }
        Ok(Some(dest))
    }
}

/// The module closure of the config's stack of the commit `sha`, as the
/// trust check reads it from the fetched tree, with its remote modules.
pub fn stack_closure(github: &FakeGitHub, config: &Config, sha: &str) -> Closure {
    let dir = checkout(github, sha);
    let remote = tempfile::tempdir().unwrap();
    let trees = Trees {
        github,
        dir: remote.path(),
    };
    let remotes = closure::Remotes {
        repos: &config.repos,
        checkout: Some(&trees),
    };
    let modules = config.modules();
    let reader = closure::Reader::of(config.iac.as_ref());
    let read = closure::stack(dir.path(), &config.stack.path, &modules, &remotes, reader);
    blocking(read).unwrap()
}

/// The closure of the module of the service `svc` at its commit `sha`.
pub fn service_closure(github: &FakeGitHub, config: &Config, svc: &str, sha: &str) -> Closure {
    let module = config.services[svc].module.as_deref().expect("a module");
    let dir = checkout(github, sha);
    let remote = tempfile::tempdir().unwrap();
    let trees = Trees {
        github,
        dir: remote.path(),
    };
    let remotes = closure::Remotes {
        repos: &config.repos,
        checkout: Some(&trees),
    };
    let reader = closure::Reader::of(config.iac.as_ref());
    blocking(closure::service(dir.path(), module, &remotes, reader)).unwrap()
}

/// The digest of the stack component of the commit `sha`, as the trust
/// check computes it.
pub fn stack_digest(github: &FakeGitHub, config: &Config, sha: &str) -> String {
    trust::digest(trust::STACK, &stack_closure(github, config, sha))
}

/// The digest of the module of the service `svc` at its commit `sha`.
pub fn service_digest(github: &FakeGitHub, config: &Config, svc: &str, sha: &str) -> String {
    trust::digest(trust::SERVICE, &service_closure(github, config, svc, sha))
}

fn record_trust(store: &dyn Store, role: &str, digest: &str, component: Component) {
    let trust = Trust {
        role: role.into(),
        component,
        approval: "harness".into(),
        by: "harness".into(),
        at: "2027-01-15T08:00:00Z".into(),
    };
    trust::record(store, digest, &trust).unwrap();
}

/// Writes the trust record of the config's stack content at `sha`, linked
/// at the settings' GitHub.
pub fn trust_stack(
    store: &dyn Store,
    github: &FakeGitHub,
    settings: &Settings,
    config: &Config,
    sha: &str,
) {
    let closure = stack_closure(github, config, sha);
    let stack = &config.stack;
    let component = Component::at(
        &settings.github,
        &stack.repo,
        sha,
        &stack.path,
        &closure.directories,
    )
    .with_remotes(&settings.github, &closure.remotes);
    record_trust(
        store,
        trust::STACK,
        &trust::digest(trust::STACK, &closure),
        component,
    );
}

/// Writes the trust record of the module of the service `svc` at `sha`.
pub fn trust_service(
    store: &dyn Store,
    github: &FakeGitHub,
    settings: &Settings,
    config: &Config,
    svc: &str,
    sha: &str,
) {
    let closure = service_closure(github, config, svc, sha);
    let repo = &config.services[svc].repo;
    let component = Component::at(
        &settings.github,
        repo,
        sha,
        &closure.entry,
        &closure.directories,
    )
    .with_remotes(&settings.github, &closure.remotes);
    record_trust(
        store,
        trust::SERVICE,
        &trust::digest(trust::SERVICE, &closure),
        component,
    );
}

/// The query parameters of `url`.
pub fn query_of(url: &str) -> BTreeMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

impl FakeGitHub {
    fn count(&self, repo: &str) {
        if repo != CONTROL_REPO {
            *self.calls.lock().unwrap() += 1;
        }
    }
}

#[async_trait]
impl GitHub for FakeGitHub {
    async fn default_branch(&self, repo: &str) -> anyhow::Result<String> {
        self.count(repo);
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        anyhow::ensure!(
            self.branches.lock().unwrap().contains_key(repo),
            "404 {repo}"
        );
        let default = self.defaults.lock().unwrap().get(repo).cloned();
        Ok(default.unwrap_or_else(|| "main".into()))
    }

    /// The head of a PR set, whatever its state, as GitHub answers it;
    /// none, as GitHub's 404, for any other number (an issue's too).
    async fn pull_request(&self, repo: &str, number: u64) -> anyhow::Result<Option<PullHead>> {
        self.count(repo);
        self.resolves
            .lock()
            .unwrap()
            .push((repo.to_owned(), format!("#{number}")));
        self.gates.pass("resolve", repo).await;
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let pulls = self.pulls.lock().unwrap();
        let pull = pulls.get(&(repo.to_owned(), number)).cloned();
        let branches = self.branches.lock().unwrap();
        Ok(pull.map(|(sha, fork, _state, branch)| {
            // a same-repository head is its branch as it is now
            let tip = branches.get(repo).and_then(|b| b.get(&branch));
            let sha = tip.filter(|_| !fork).cloned().unwrap_or(sha);
            PullHead { sha, fork, branch }
        }))
    }

    /// A branch only: never a commit SHA, nor a prefix of one.
    async fn branch(&self, repo: &str, name: &str) -> anyhow::Result<Option<String>> {
        self.count(repo);
        let asked = (repo.to_owned(), format!("branch {name}"));
        self.resolves.lock().unwrap().push(asked);
        self.gates.pass("resolve", repo).await;
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let failing = (repo.to_owned(), name.to_owned());
        if self.branch_fails.lock().unwrap().contains(&failing) {
            anyhow::bail!("502 Bad Gateway: GET {repo} branches/{name}");
        }
        let branches = self.branches.lock().unwrap();
        Ok(branches.get(repo).and_then(|b| b.get(name)).cloned())
    }

    async fn resolve(&self, repo: &str, reference: &str) -> anyhow::Result<Option<String>> {
        self.count(repo);
        let asked = (repo.to_owned(), reference.to_owned());
        self.resolves.lock().unwrap().push(asked);
        self.gates.pass("resolve", repo).await;
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let branches = self.branches.lock().unwrap();
        let Some(branches) = branches.get(repo) else {
            return Ok(None);
        };
        if let Some(sha) = branches.get(reference) {
            return Ok(Some(sha.clone()));
        }
        let known = self
            .commits
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.1 == reference);
        Ok(known.then(|| reference.to_owned()))
    }

    /// Writes the tree at a SHA, each file with its exec bit.
    async fn fetch(&self, repo: &str, sha: &str, dest: &Path) -> anyhow::Result<()> {
        self.count(repo);
        use std::os::unix::fs::PermissionsExt;
        if let Some(message) = self.fetch_fails.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let tree = self.trees.lock().unwrap().get(sha).cloned();
        let tree = tree.ok_or_else(|| anyhow::anyhow!("404 {sha}"))?;
        self.fetches.lock().unwrap().push((repo.into(), sha.into()));
        for (path, (contents, exec)) in tree {
            let file = dest.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(&file, contents)?;
            let mode = if exec { 0o755 } else { 0o644 };
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    /// The file `path` of the tree at a commit of `repo` (any commit set
    /// there, a branch's head or not); `None`, as GitHub's 404, when the
    /// repository has no such commit or the tree no such file.
    async fn file(&self, repo: &str, sha: &str, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.count(repo);
        // held as a slow answer of GitHub, after the commit was resolved
        self.gates.pass("file", repo).await;
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let commits = self.commits.lock().unwrap();
        if !commits.iter().any(|(r, c)| r == repo && c == sha) {
            return Ok(None);
        }
        let trees = self.trees.lock().unwrap();
        let file = trees.get(sha).and_then(|tree| tree.get(path));
        Ok(file.map(|(text, _)| text.clone().into_bytes()))
    }

    /// The account of a known token; GitHub refuses any other (401).
    async fn user(&self, token: &str) -> anyhow::Result<Option<String>> {
        *self.calls.lock().unwrap() += 1;
        self.asked.lock().unwrap().push(token.into());
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let issued = self.user_tokens.lock().unwrap().get(token).cloned();
        Ok(issued.or_else(|| self.users.get(token).cloned()))
    }

    fn authorize_url(
        &self,
        state: &str,
        challenge: &str,
        redirect_uri: &str,
    ) -> anyhow::Result<String> {
        let url = url::Url::parse_with_params(
            &format!("{GITHUB_WEB}/login/oauth/authorize"),
            [
                ("client_id", GITHUB_APP_ID),
                ("redirect_uri", redirect_uri),
                ("state", state),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256"),
            ],
        )?;
        Ok(url.into())
    }

    /// Redeems a code once, as GitHub's `login/oauth/access_token` does: its
    /// `redirect_uri` and verifier must match; a refusal (GitHub's 200 with
    /// an `error`) is an error naming GitHub's error code alone. It can be
    /// held by `gates` (step `exchange_code`), as an answer not yet sent.
    async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> anyhow::Result<String> {
        *self.calls.lock().unwrap() += 1;
        self.gates.pass("exchange_code", "").await;
        if let Some(message) = self.down.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let grant = self.codes.lock().unwrap().remove(code);
        let grant = grant
            .ok_or_else(|| anyhow::anyhow!("GitHub refused the code: bad_verification_code"))?;
        anyhow::ensure!(
            grant.redirect_uri == redirect_uri,
            "GitHub refused the code: redirect_uri_mismatch"
        );
        anyhow::ensure!(
            sandcastle_core::pkce::s256(verifier) == grant.challenge,
            "GitHub refused the code: bad_verification_code"
        );
        let token = format!("ghu_{}", sandcastle_core::pkce::random());
        self.user_tokens
            .lock()
            .unwrap()
            .insert(token.clone(), grant.login);
        self.issued.lock().unwrap().push(token.clone());
        Ok(token)
    }
}

/// A start to hold (name, seq) and the channel that releases it: `Ok` lets
/// it succeed, `Err` makes it fail with that message.
pub type Hold = ((String, u64), oneshot::Receiver<Result<(), String>>);

/// Records each start and gives it the id `exec-<n>`; an execution lives
/// from its launch until the test ends or kills it (the harness ends it when
/// its run returns). Like `LocalExecutor`, a start marks its key as begun,
/// spawns its child (found by its key while it lives) and records the
/// child's id by its key (found alive or dead); a test that kills a launcher
/// between those takes the record back ([`FakeExecutor::lose`]) and kills
/// the child, each on its own. The
/// processes of `serve` (`serve-<n>`) live in the same table. A start can be held: the start of `hold`'s name and seq
/// is launched, signals `held` and returns only once the test sends on its
/// channel (an `Err` kills it and fails the start).
#[derive(Default)]
pub struct FakeExecutor {
    pub starts: Mutex<Vec<(String, u64)>>,
    pub ids: Mutex<Vec<String>>,
    pub alive: Mutex<BTreeSet<String>>,
    /// The keys whose launch began (the mark).
    pub begun: Mutex<BTreeSet<String>>,
    /// The child spawned with each key, found by it while it lives (its argv).
    pub spawned: Mutex<BTreeMap<String, String>>,
    /// The execution's id recorded by each key.
    pub keys: Mutex<BTreeMap<String, String>>,
    pub processes: Mutex<u32>,
    pub fail: Mutex<Option<String>>,
    pub hold: Mutex<Option<Hold>>,
    pub held: Notify,
    /// A liveness check to hold: the next one of that id waits until the
    /// test sends, then answers as of then.
    pub alive_hold: Mutex<Option<(String, oneshot::Receiver<()>)>>,
    /// Signalled when a held liveness check starts waiting.
    pub alive_held: Notify,
    /// Ids whose next liveness check cannot tell (fails), once each.
    pub alive_fails: Mutex<BTreeSet<String>>,
}

impl FakeExecutor {
    pub fn starts(&self) -> Vec<(String, u64)> {
        self.starts.lock().unwrap().clone()
    }

    /// The id of the latest start of `name`.
    pub fn last(&self, name: &str) -> String {
        let starts = self.starts.lock().unwrap();
        let i = starts.iter().rposition(|(n, _)| n == name);
        let i = i.unwrap_or_else(|| panic!("no execution of {name} was started"));
        self.ids.lock().unwrap()[i].clone()
    }

    /// A new live process of `serve` (or `sandcastle reconcile`): its id.
    pub fn process(&self) -> String {
        let mut n = self.processes.lock().unwrap();
        *n += 1;
        let id = format!("serve-{n}");
        self.alive.lock().unwrap().insert(id.clone());
        id
    }

    /// The record of the launch `key` is lost, as when its launcher dies
    /// before writing it: the mark and the child stay as they are.
    pub fn lose(&self, key: &str) {
        self.keys.lock().unwrap().remove(key);
    }

    /// The execution ends or is killed: it lives no more.
    pub fn kill(&self, id: &str) {
        self.alive.lock().unwrap().remove(id);
    }

    pub fn lives(&self, id: &str) -> bool {
        self.alive.lock().unwrap().contains(id)
    }

    /// Holds the next liveness check of `id`; sending on the returned
    /// channel lets it answer.
    pub fn hold_alive(&self, id: &str) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.alive_hold.lock().unwrap() = Some((id.into(), wait));
        release
    }

    /// Holds the next start of `name` at `seq`; sending on the returned
    /// channel lets it return.
    pub fn hold(&self, name: &str, seq: u64) -> oneshot::Sender<Result<(), String>> {
        let (release, wait) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(((name.into(), seq), wait));
        release
    }
}

#[async_trait]
impl Executor for FakeExecutor {
    async fn start(&self, name: &str, seq: u64, key: &str) -> anyhow::Result<String> {
        self.begun.lock().unwrap().insert(key.into());
        if let Some(message) = self.fail.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let id = {
            let mut ids = self.ids.lock().unwrap();
            let id = format!("exec-{}", ids.len() + 1);
            ids.push(id);
            ids.last().unwrap().clone()
        };
        self.alive.lock().unwrap().insert(id.clone());
        self.spawned.lock().unwrap().insert(key.into(), id.clone());
        self.keys.lock().unwrap().insert(key.into(), id.clone());
        self.starts.lock().unwrap().push((name.into(), seq));
        let held = {
            let mut hold = self.hold.lock().unwrap();
            match hold.take() {
                Some((key, wait)) if key == (name.to_owned(), seq) => Some(wait),
                other => {
                    *hold = other;
                    None
                }
            }
        };
        if let Some(wait) = held {
            self.held.notify_one();
            if let Ok(Err(message)) = wait.await {
                self.kill(&id);
                anyhow::bail!(message);
            }
        }
        Ok(id)
    }

    async fn alive(&self, id: &str) -> anyhow::Result<bool> {
        let held = {
            let mut hold = self.alive_hold.lock().unwrap();
            match hold.take() {
                Some((held, wait)) if held == id => Some(wait),
                other => {
                    *hold = other;
                    None
                }
            }
        };
        if let Some(wait) = held {
            self.alive_held.notify_one();
            let _ = wait.await;
        }
        if self.alive_fails.lock().unwrap().remove(id) {
            anyhow::bail!("reading the process table: permission denied");
        }
        Ok(self.lives(id))
    }

    async fn launched(&self, key: &str) -> anyhow::Result<Launch> {
        if let Some(id) = self.keys.lock().unwrap().get(key) {
            return Ok(Launch::Execution(id.clone()));
        }
        let child = self.spawned.lock().unwrap().get(key).cloned();
        Ok(match child.filter(|id| self.lives(id)) {
            Some(id) => Launch::Execution(id),
            None if self.begun.lock().unwrap().contains(key) => Launch::Lost,
            None => Launch::NotBegun,
        })
    }
}

/// Holds a tool run of a step in flight: `build`, `apply`, `migrate` or `destroy` of a
/// staging (or GitHub's `resolve` or `file` of a repository), held at its start until the test releases it, as a long run of
/// the real tool would be.
#[derive(Default)]
pub struct Gates {
    holds: Mutex<BTreeMap<(String, String), oneshot::Receiver<()>>>,
    /// Signalled each time a held run starts waiting.
    pub entered: Notify,
}

impl Gates {
    /// Holds the next run of `step` for `name`; sending on the returned
    /// channel lets it go on.
    pub fn hold(&self, step: &str, name: &str) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        let key = (step.to_owned(), name.to_owned());
        self.holds.lock().unwrap().insert(key, wait);
        release
    }

    async fn pass(&self, step: &str, name: &str) {
        let key = (step.to_owned(), name.to_owned());
        let held = self.holds.lock().unwrap().remove(&key);
        if let Some(wait) = held {
            self.entered.notify_one();
            let _ = wait.await;
        }
    }
}

/// The in-memory Store with one gate: a put that matches the gate's
/// predicate signals `entered` and blocks its thread (as a slow write
/// would) until the test releases it, then writes as asked. Dropping the
/// sender instead discards the write: it fails and never lands, as the
/// write of a `serve` killed meanwhile. Tests that use it run on a
/// multi-thread runtime.
#[derive(Default)]
pub struct GatedStore {
    inner: MemStore,
    gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    delete_gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    list_gate: Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
    pub entered: Notify,
}

type PutFilter = Box<dyn Fn(&str, &[u8]) -> bool + Send + Sync>;

impl GatedStore {
    pub fn dump(&self) -> BTreeMap<String, Versioned> {
        self.inner.dump()
    }

    /// Every record but the receipts, which every command writes first;
    /// `config/current` by its value alone, since every pass that reads the
    /// control repository writes it (its generation fences older reads).
    pub fn records(&self) -> BTreeMap<String, Versioned> {
        let mut records = self.inner.dump();
        records.retain(|key, _| !key.starts_with("receipts/"));
        if let Some(current) = records.get_mut(sandcastle_core::control::CURRENT) {
            current.generation = 0;
        }
        records
    }

    /// Holds the next put for which `when(key, value)` holds.
    pub fn hold(
        &self,
        when: impl Fn(&str, &[u8]) -> bool + Send + Sync + 'static,
    ) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        *self.gate.lock().unwrap() = Some((Box::new(when), wait));
        release
    }

    /// Holds the next delete of a key `when` accepts, as [`Self::hold`].
    pub fn hold_delete(
        &self,
        when: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        *self.delete_gate.lock().unwrap() = Some((Box::new(move |k, _| when(k)), wait));
        release
    }

    /// Holds the next list of a prefix `when` accepts, before it reads, as
    /// [`Self::hold`]; dropping the sender fails the list.
    pub fn hold_list(
        &self,
        when: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        *self.list_gate.lock().unwrap() = Some((Box::new(move |p, _| when(p)), wait));
        release
    }

    /// Waits at `gate` when its filter accepts the write; `false` when the
    /// write is to be discarded.
    fn pass(
        &self,
        gate: &Mutex<Option<(PutFilter, std::sync::mpsc::Receiver<()>)>>,
        key: &str,
        value: &[u8],
    ) -> bool {
        let held = {
            let mut gate = gate.lock().unwrap();
            match gate.take() {
                Some((when, wait)) if when(key, value) => Some(wait),
                other => {
                    *gate = other;
                    None
                }
            }
        };
        let Some(wait) = held else {
            return true;
        };
        self.entered.notify_one();
        wait.recv().is_ok()
    }
}

impl Store for GatedStore {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        self.inner.get(key)
    }

    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        if !self.pass(&self.gate, key, value) {
            return Err(StoreError::Io(format!("{key}: the write was discarded")));
        }
        self.inner.put(key, value, if_generation)
    }

    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        if !self.pass(&self.delete_gate, key, &[]) {
            return Err(StoreError::Io(format!("{key}: the delete was discarded")));
        }
        self.inner.delete(key, if_generation)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        if !self.pass(&self.list_gate, prefix, &[]) {
            return Err(StoreError::Io(format!("{prefix}: the list was discarded")));
        }
        self.inner.list(prefix)
    }

    fn changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        self.inner.changes()
    }
}

/// What a build saw: the request, the staging whose run directory held its
/// context, and the image it makes of that context.
#[derive(Debug, Clone)]
pub struct Built {
    pub request: BuildRequest,
    pub staging: String,
    pub digest: String,
    pub greeting: String,
}

/// The builder: `buildx build` prints its steps; with `fail` it fails
/// printing that output instead; with `launch` it cannot be started at all
/// and prints nothing. The image's digest derives from the context it reads
/// when the build starts (its files, the Dockerfile, target and args) and
/// the instance label, as BuildKit's does: a key built again gives the same
/// ID; a greeting in `ids` gives the ID named there instead, so two keys can
/// give one ID. The image answers with the context's `greeting.txt`, and is
/// loaded into the Docker double when the build finishes, tagged with its
/// attempt and labelled with the instance. Each attempt is recorded under its
/// tag: running from its submission, finished with its digest and output,
/// absent once it failed. A local build (the default) dies with its
/// execution: an attempt whose caller is gone mid-build is absent. With
/// `remote` it runs on in the builder until the test [`FakeBuilder::finish`]es
/// it, as Cloud Build does. An `assets` build makes no image: it exports
/// the context's `public/` into [`BuildRequest::exported`], each `@<ARG>@`
/// replaced by that build arg's value (as the demo's asset stage templates
/// its page), and gives that directory; without `public/` it fails, as the
/// stage's `COPY public/ /` does.
pub struct FakeBuilder {
    instance: String,
    clock: Arc<ManualClock>,
    gates: Arc<Gates>,
    docker: Arc<FakeDocker>,
    work: PathBuf,
    pub builds: Mutex<Vec<Built>>,
    pub attempts: Mutex<BTreeMap<String, Attempt>>,
    pub fail: Mutex<Option<String>>,
    pub launch: Mutex<Option<String>>,
    pub remote: Mutex<bool>,
    pub version: Mutex<String>,
    /// Every `find`, by attempt.
    pub finds: Mutex<Vec<String>>,
    /// Greeting → the image ID its builds give.
    pub ids: Mutex<BTreeMap<String, String>>,
}

impl FakeBuilder {
    /// The attempts submitted with the greeting `greeting`.
    pub fn of(&self, greeting: &str) -> Vec<Built> {
        let builds = self.builds.lock().unwrap();
        builds
            .iter()
            .filter(|b| b.greeting == greeting)
            .cloned()
            .collect()
    }

    /// The greetings built, in order of submission.
    pub fn greetings(&self) -> Vec<String> {
        let builds = self.builds.lock().unwrap();
        builds.iter().map(|b| b.greeting.clone()).collect()
    }

    /// The remote attempt `attempt`, still running, finishes: its image is
    /// loaded, and its output held.
    pub fn finish(&self, attempt: &str) -> String {
        let built = self.built(attempt);
        assert_eq!(self.attempts.lock().unwrap()[attempt], Attempt::Running);
        self.finished(&built)
    }

    /// The builder no longer holds the output of the finished `attempt`.
    pub fn forget_output(&self, attempt: &str) {
        let mut attempts = self.attempts.lock().unwrap();
        let Some(Attempt::Finished { output, .. }) = attempts.get_mut(attempt) else {
            panic!("{attempt} is not finished");
        };
        *output = None;
    }

    fn built(&self, attempt: &str) -> Built {
        let builds = self.builds.lock().unwrap();
        let built = builds.iter().find(|b| b.request.attempt == attempt);
        built
            .unwrap_or_else(|| panic!("no attempt {attempt}"))
            .clone()
    }

    fn output(built: &Built) -> String {
        format!("#1 building {}#2 DONE {}\n", built.greeting, built.digest)
    }

    fn finished(&self, built: &Built) -> String {
        let output = Self::output(built);
        let tag = self.tag(&built.request.attempt);
        let docker = &self.docker;
        docker.build(&built.digest, &built.greeting, &tag, &self.instance);
        self.attempts.lock().unwrap().insert(
            built.request.attempt.clone(),
            Attempt::Finished {
                digest: built.digest.clone(),
                output: Some(output.clone()),
            },
        );
        output
    }
}

/// Ends a local attempt whose build was dropped mid-way with its execution.
struct Dies<'a>(&'a FakeBuilder, Option<String>);

impl Drop for Dies<'_> {
    fn drop(&mut self) {
        if let Some(attempt) = self.1.take()
            && !*self.0.remote.lock().unwrap()
        {
            self.0.attempts.lock().unwrap().remove(&attempt);
        }
    }
}

#[async_trait]
impl Builder for FakeBuilder {
    async fn build(&self, request: &BuildRequest) -> anyhow::Result<Logged<String>> {
        if let Some(message) = self.launch.lock().unwrap().clone() {
            anyhow::bail!(message);
        }
        let staging = request.context.strip_prefix(&self.work)?;
        let staging = staging
            .iter()
            .next()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let label = format!("sandcastle-instance={}", self.instance);
        let hash = sandcastle_core::builds::key(request, &label)?;
        let greeting =
            std::fs::read_to_string(request.context.join("greeting.txt")).unwrap_or_default();
        let ids = self.ids.lock().unwrap().get(&greeting).cloned();
        let built = Built {
            request: request.clone(),
            staging: staging.clone(),
            digest: ids.unwrap_or_else(|| format!("sha256:{hash}")),
            greeting,
        };
        self.builds.lock().unwrap().push(built.clone());
        let attempt = request.attempt.clone();
        self.attempts
            .lock()
            .unwrap()
            .insert(attempt.clone(), Attempt::Running);
        let mut dies = Dies(self, Some(attempt.clone()));
        self.gates.pass("build", &staging).await;
        // The build runs: an execution killed now is killed mid-build.
        tokio::task::yield_now().await;
        self.clock.advance(Duration::from_secs(5));
        dies.1 = None;
        if let Some(output) = self.fail.lock().unwrap().clone() {
            self.attempts
                .lock()
                .unwrap()
                .insert(attempt, Attempt::Absent);
            return Err(ToolFailed {
                message: "buildx build failed".into(),
                output,
            }
            .into());
        }
        if request.output == Output::Assets {
            self.attempts.lock().unwrap().remove(&attempt);
            if !request.context.join("public").is_dir() {
                return Err(ToolFailed {
                    message: "buildx build failed".into(),
                    output: format!(
                        "{}#3 [assets 1/1] COPY public/ /\n#3 ERROR: failed to calculate checksum of ref: \"/public\": not found\n",
                        Self::output(&built)
                    ),
                }
                .into());
            }
            let dest = request.exported();
            export(&request.context.join("public"), &dest, &request.args)?;
            return Ok(Logged {
                value: dest.display().to_string(),
                output: Self::output(&built),
            });
        }
        let output = self.finished(&built);
        Ok(Logged {
            value: built.digest,
            output,
        })
    }

    async fn find(&self, attempt: &str) -> anyhow::Result<Attempt> {
        self.finds.lock().unwrap().push(attempt.into());
        let attempts = self.attempts.lock().unwrap();
        Ok(attempts.get(attempt).cloned().unwrap_or(Attempt::Absent))
    }

    async fn version(&self) -> anyhow::Result<String> {
        Ok(self.version.lock().unwrap().clone())
    }

    fn tag(&self, attempt: &str) -> String {
        format!("sandcastle/{}-i/build:{attempt}", self.instance)
    }
}

/// Copies the files under `from` to `to`, each `@<ARG>@` replaced by `args`.
fn export(from: &Path, to: &Path, args: &BTreeMap<String, String>) -> anyhow::Result<()> {
    for (path, bytes) in files(from)? {
        let mut text = String::from_utf8(bytes)?;
        for (arg, value) in args {
            text = text.replace(&format!("@{arg}@"), value);
        }
        let file = to.join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(file, text)?;
    }
    Ok(())
}

/// The quoted strings assigned to `key` in `text` (`key = "…"` in HCL,
/// `"key": "…"` in JSON): a double's reading of a module's sources, not a
/// parser.
pub fn quoted_after(text: &str, key: &str) -> Vec<String> {
    text.match_indices(key)
        .filter_map(|(at, _)| {
            let rest = text[at + key.len()..].trim_start_matches('"').trim_start();
            let rest = rest
                .strip_prefix(['=', ':'])?
                .trim_start()
                .strip_prefix('"')?;
            Some(rest.split('"').next()?.to_owned())
        })
        .collect()
}

/// The path of `to` from the directory `from`, both canonical.
pub fn relative(from: &Path, to: &Path) -> String {
    let (from, to): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..".to_owned(), from.len() - common);
    let down = to[common..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    up.chain(down).collect::<Vec<_>>().join("/")
}

/// The effective `source` of each `module` block of a directory's
/// configuration files `found` (by path in it), as the executable `binary`
/// (`tofu`, `terraform`) merges them: OpenTofu skips a `.tf` (`.tf.json`)
/// beside a `.tofu` (`.tofu.json`) of the same name, Terraform reads no
/// `.tofu` file; hidden files skipped, the primary files' blocks first, then
/// the override files (`override.*`, `*_override.*`) in the order of their
/// names, a `source` of a block there replacing the block's, the last
/// winning.
fn effective_sources(
    found: &BTreeMap<String, Vec<u8>>,
    binary: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let extensions: &[&str] = match binary {
        "terraform" => &[".tf.json", ".tf"],
        _ => &[".tofu.json", ".tf.json", ".tofu", ".tf"],
    };
    let configuration = |name: &String| -> Option<(String, String)> {
        let ext = extensions.iter().find(|e| name.ends_with(*e))?;
        let tofu = format!(
            "{}{}",
            &name[..name.len() - ext.len()],
            ext.replace(".tf", ".tofu")
        );
        let shadowed = tofu != *name && found.contains_key(&tofu);
        let read = !name.contains('/') && !name.starts_with('.') && !shadowed;
        read.then(|| (name.clone(), name[..name.len() - ext.len()].to_owned()))
    };
    let files: Vec<_> = found.keys().filter_map(configuration).collect();
    let is_override = |base: &str| base == "override" || base.ends_with("_override");
    let primary = files.iter().filter(|(_, base)| !is_override(base));
    let overrides = files.iter().filter(|(_, base)| is_override(base));
    let mut sources = BTreeMap::new();
    for (name, _) in primary.chain(overrides) {
        let text = String::from_utf8_lossy(&found[name]);
        let invalid = |e: &dyn std::fmt::Display| {
            tool_failed(
                &format!("{binary} init failed"),
                format!("Error: Invalid configuration in {name}: {e}\n"),
            )
        };
        let blocks: Vec<(String, Option<String>)> = if name.ends_with(".json") {
            // HCL's JSON syntax: the file, `module` and each label's block
            // are an object or an array of objects
            let objects = |v: &Value| match v {
                Value::Array(items) => items.iter().filter_map(Value::as_object).cloned().collect(),
                Value::Object(o) => vec![o.clone()],
                _ => Vec::new(),
            };
            let value: Value = serde_json::from_str(&text).map_err(|e| invalid(&e))?;
            let mut blocks = Vec::new();
            for body in objects(&value) {
                for labels in body.get("module").map(objects).unwrap_or_default() {
                    for (label, value) in labels {
                        for b in objects(&value) {
                            blocks.push((label.clone(), b["source"].as_str().map(str::to_owned)));
                        }
                    }
                }
            }
            blocks
        } else {
            let body = hcl::parse(&text).map_err(|e| invalid(&e))?;
            body.blocks()
                .filter(|b| b.identifier.as_str() == "module")
                .map(|b| {
                    let label = b.labels.first().map(|l| l.as_str().to_owned());
                    let source = b.body.attributes().find(|a| a.key.as_str() == "source");
                    let source = source.and_then(|a| match &a.expr {
                        hcl::Expression::String(s) => Some(s.clone()),
                        _ => None,
                    });
                    (label.unwrap_or_default(), source)
                })
                .collect()
        };
        for (label, source) in blocks {
            if let Some(source) = source {
                sources.insert(label, source.replace('\\', "/"));
            }
        }
    }
    Ok(sources)
}

/// `path` with its `.` segments dropped and each `..` taking the segment
/// before it, where there is one.
pub fn lexical(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." if out.last().is_some_and(|l| *l != "..") => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Every file under `dir` (which must be a directory), by its path
/// relative to it.
pub fn files(dir: &Path) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d)? {
            let path = entry?.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir)?.display().to_string();
                out.insert(name, std::fs::read(path)?);
            }
        }
    }
    Ok(out)
}

/// The instance's OCI registry, answering as [`REGISTRY`], as `registry:3`
/// does: an artifact is a manifest naming two blobs, a layer (the files of a
/// pushed directory, addressed by a digest of them) and the empty config
/// every artifact shares, in the repository of an incarnation
/// (`sandcastle/<instance>-i/<inc>`); a tag of that repository names one.
/// A push links its blobs in the repository, then stores the manifest and
/// its tag, then answers: an execution killed in between (at `mid-push`)
/// leaves the artifact pushed and its answer lost. A manifest delete drops
/// the manifest with every tag naming it and leaves its blobs linked
/// (fetchable by digest); a blob delete unlinks the blob in that repository
/// only (another repository's link of the same digest stays), also under a
/// live manifest, which then fails to pull; one not linked answers 404,
/// which counts as done. A pull of a manifest the repository does not hold
/// fails as `MANIFEST_UNKNOWN`, one whose layer it no longer links as
/// `BLOB_UNKNOWN`. With `down` it does not answer: every call fails, a push
/// or a pull naming the artifact's reference (with its digest) and the
/// registry. With `push_error`, a push fails while the other calls are
/// answered: [`PushError::Lost`] after it stored the artifact and its tag
/// (the connection closed before the answer), [`PushError::Refused`] before
/// any upload, [`PushError::Interrupted`] after its blobs were uploaded and
/// before its manifest. Before its first upload a push gives its blob
/// digests to the caller. One call can be trapped ([`FakeRegistry::trap`]):
/// delayed on the clock or paused, as a request sent and not yet answered (a
/// delete lands when it is answered, also once its sender is gone), or
/// failed.
///
/// Its storage keeps each digest's data (blob or manifest, with its bytes)
/// apart from the links: an upload or a manifest put stores the data, a
/// delete only unlinks, and only [`Registry::free`] deletes data. A digest is
/// linked while any repository (an incarnation's, or a foreign one a test
/// adds) links it as a blob or a manifest. `free` runs the local adapter's
/// collection as the docker double sees it ([`FakeRegistry::docker`]): the
/// gate taken (or an earlier run's kept, once its collector ended), the
/// registry stopped (every call fails as with `down`), a collector that
/// outlives its caller (pausable, [`FakeRegistry::pause_collector`]) checks
/// again and deletes the data still unlinked, the registry started and
/// what it deleted given to `free`'s record, the registry started and
/// probed, the gate released. Its points: `reclaim-after-stop`,
/// `reclaim-after-collect` (the last deletion done, nothing recorded),
/// `reclaim-before-start` (recorded) and `reclaim-after-start` (the registry
/// accepting pushes, nothing reported).
pub struct FakeRegistry {
    pub instance: String,
    pub clock: Arc<ManualClock>,
    pub repos: Arc<Mutex<BTreeMap<String, Repo>>>,
    /// Every blob uploaded, by digest: a layer's files (the config's none).
    pub contents: Mutex<BTreeMap<String, Files>>,
    pub down: Mutex<bool>,
    pub push_error: Mutex<Option<PushError>>,
    /// Every push, by tag, and every pull, by digest.
    pub pushes: Mutex<Vec<String>>,
    pub pulls: Mutex<Vec<String>>,
    /// In order: `pushed <digest>` and, as each delete lands, `deleted
    /// <reference>` or `absent <reference>` (answered 404), and for a blob
    /// `deleted blob <reference>` or `absent blob <reference>`.
    pub log: Arc<Mutex<Vec<String>>>,
    pub trap: Mutex<Option<(Call, Trap)>>,
    /// Signalled when a delayed or paused call starts waiting.
    pub trapped: Arc<Notify>,
    /// The data the storage holds, by digest: its bytes.
    pub stored: Arc<Mutex<BTreeMap<String, u64>>>,
    /// Stopped by a collection: every call fails as with `down`.
    pub stopped: Mutex<bool>,
    /// What the docker double saw of collections, in order: `gate`, `gate
    /// kept`, `stop`, `collector <digests>`, `start`, `probe`, `released`.
    pub docker: Mutex<Vec<String>>,
    /// The kind of the instance's registry gate, while one exists.
    pub gate: Mutex<Option<String>>,
    /// Whether a collector runs.
    pub collecting: Arc<Mutex<bool>>,
    /// The next collector waits for this before it reads anything.
    pub collector_pause: Mutex<Option<oneshot::Receiver<()>>>,
    /// Signalled when a paused collector starts waiting.
    pub collector_paused: Arc<Notify>,
    /// Digests whose links cannot be read, with why; `fail_scan` fails
    /// every scan, `fail_free` the next collection (before anything stops).
    pub unreadable: Mutex<BTreeMap<String, String>>,
    pub fail_scan: Mutex<bool>,
    pub fail_free: Mutex<bool>,
    pub faults: Mutex<Faults>,
    /// The next collection waits for this once it holds the gate, before
    /// it stops anything.
    pub free_pause: Mutex<Option<oneshot::Receiver<()>>>,
    /// Signalled when a paused collection starts waiting.
    pub free_paused: Arc<Notify>,
    /// Every stop so far: a stop cuts the requests in flight, so a trapped
    /// presence check that a stop overtook fails as a reset connection.
    pub stops: Mutex<u64>,
}

/// A trapped call's wait for its answer, if it is trapped.
type Waiting = Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>;

/// One repository of the registry.
#[derive(Debug, Clone, Default)]
pub struct Repo {
    /// Each manifest by digest: the blobs it names, layer and config.
    pub manifests: BTreeMap<String, [String; 2]>,
    pub tags: BTreeMap<String, String>,
    /// The blobs linked here, fetchable by digest.
    pub blobs: BTreeSet<String>,
}

/// An artifact's files: path → contents.
pub type Files = BTreeMap<String, Vec<u8>>;

/// The digest of the empty config every artifact shares, `{}`.
pub fn empty_config() -> String {
    format!("sha256:{}", hex(&sha2::Sha256::digest(b"{}")))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Copy)]
pub enum PushError {
    Lost,
    Refused,
    Interrupted,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Call {
    Delete,
    DeleteBlob,
    Contains,
    Pull,
}

pub enum Trap {
    /// Answered (and, for a delete, landed) this long after it was sent,
    /// on the clock.
    Delay(Duration),
    /// Answered once the test sends (or drops the sender).
    Pause(oneshot::Receiver<()>),
    /// Fails, as a registry answering 500.
    Fail,
}

impl FakeRegistry {
    pub fn new(instance: &str, clock: Arc<ManualClock>) -> Self {
        Self {
            instance: instance.into(),
            clock,
            repos: Default::default(),
            contents: Default::default(),
            down: Default::default(),
            push_error: Default::default(),
            pushes: Default::default(),
            pulls: Default::default(),
            log: Default::default(),
            trap: Default::default(),
            trapped: Default::default(),
            stored: Default::default(),
            stopped: Default::default(),
            docker: Default::default(),
            gate: Default::default(),
            collecting: Default::default(),
            collector_pause: Default::default(),
            collector_paused: Default::default(),
            unreadable: Default::default(),
            fail_scan: Default::default(),
            fail_free: Default::default(),
            faults: Default::default(),
            free_pause: Default::default(),
            free_paused: Default::default(),
            stops: Default::default(),
        }
    }

    /// Pauses the next collection once it holds the gate: sending on the
    /// returned channel lets it go on.
    pub fn pause_free(&self) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.free_pause.lock().unwrap() = Some(wait);
        release
    }

    /// Pauses the next collector before it reads anything: sending on the
    /// returned channel (or dropping it) lets it go on.
    pub fn pause_collector(&self) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        *self.collector_pause.lock().unwrap() = Some(wait);
        release
    }

    /// Whether the storage holds the data of `digest`.
    pub fn stores(&self, digest: &str) -> bool {
        self.stored.lock().unwrap().contains_key(digest)
    }

    /// The bytes of the data of `digest`, as stored.
    pub fn size(&self, digest: &str) -> u64 {
        self.stored.lock().unwrap()[digest]
    }

    /// Links `digests` as blobs in the repository `inc` (a foreign one, say),
    /// their data stored.
    pub fn link(&self, inc: &str, digests: &[String]) {
        let mut stored = self.stored.lock().unwrap();
        for d in digests {
            stored.entry(d.clone()).or_insert(1);
        }
        self.change(inc, |r| r.blobs.extend(digests.iter().cloned()));
    }

    /// Copies the artifact `digest` of `from` into the repository `to`, as
    /// by hand: its manifest and both blobs linked there too.
    pub fn copy(&self, from: &str, digest: &str, to: &str) {
        let blobs = self.blobs_of(from, digest);
        self.change(to, |r| {
            r.blobs.extend(blobs.iter().cloned());
            r.manifests.insert(digest.into(), blobs);
        });
    }

    /// The docker double's record of collections.
    pub fn docker(&self) -> Vec<String> {
        self.docker.lock().unwrap().clone()
    }

    fn saw(&self, what: impl Into<String>) {
        self.docker.lock().unwrap().push(what.into());
    }

    /// What the storage holds of `digests`, every link of every repository
    /// read.
    fn scan(
        repos: &BTreeMap<String, Repo>,
        stored: &BTreeMap<String, u64>,
        digests: &[String],
    ) -> Scan {
        let mut scan = Scan::default();
        for d in digests {
            let linked = repos
                .values()
                .any(|r| r.blobs.contains(d) || r.manifests.contains_key(d));
            if linked {
                scan.linked.insert(d.clone());
            } else if let Some(bytes) = stored.get(d) {
                scan.unlinked.insert(d.clone(), *bytes);
            }
        }
        scan
    }

    fn unresolved(&self, scan: &mut Scan) -> anyhow::Result<()> {
        if *self.fail_scan.lock().unwrap() {
            anyhow::bail!("the collector's check: find: permission denied");
        }
        for (d, why) in self.unreadable.lock().unwrap().iter() {
            if scan.unlinked.remove(d).is_some() | scan.linked.remove(d) {
                scan.unresolved.insert(d.clone(), why.clone());
            }
        }
        Ok(())
    }

    /// The collector: waits while paused, then checks again and deletes the
    /// data of what is still unlinked. It outlives its caller.
    fn collector(&self, digests: &[String]) -> tokio::task::JoinHandle<Scan> {
        let pause = self.collector_pause.lock().unwrap().take();
        let (paused, collecting) = (self.collector_paused.clone(), self.collecting.clone());
        let (repos, stored) = (self.repos.clone(), self.stored.clone());
        let unreadable = self.unreadable.lock().unwrap().clone();
        let digests = digests.to_vec();
        *collecting.lock().unwrap() = true;
        tokio::spawn(async move {
            if let Some(pause) = pause {
                paused.notify_one();
                let _ = pause.await;
            }
            let repos = repos.lock().unwrap().clone();
            let mut stored = stored.lock().unwrap();
            let mut scan = Self::scan(&repos, &stored, &digests);
            for d in unreadable.keys() {
                if scan.unlinked.remove(d).is_some() | scan.linked.remove(d) {
                    scan.unresolved.insert(d.clone(), "unreadable".into());
                }
            }
            for d in scan.unlinked.keys() {
                stored.remove(d);
            }
            *collecting.lock().unwrap() = false;
            scan
        })
    }

    fn store_data(&self, digest: &str, bytes: usize) {
        let mut stored = self.stored.lock().unwrap();
        stored.insert(digest.into(), bytes as u64);
    }

    /// Traps the next `call`.
    pub fn trap(&self, call: Call, trap: Trap) {
        *self.trap.lock().unwrap() = Some((call, trap));
    }

    /// Pauses the next `call`: sending on the returned channel answers it.
    pub fn pause(&self, call: Call) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        self.trap(call, Trap::Pause(wait));
        release
    }

    fn trapped(&self, call: Call) -> Option<Trap> {
        let mut trap = self.trap.lock().unwrap();
        match trap.take() {
            Some((c, t)) if c == call => Some(t),
            other => {
                *trap = other;
                None
            }
        }
    }

    /// The manifest deletes landed so far, as logged.
    pub fn deletes(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        let deletes = log
            .iter()
            .filter(|l| !l.starts_with("pushed ") && !l.contains(" blob "));
        deletes.cloned().collect()
    }

    /// The blob deletes landed so far, as logged.
    pub fn blob_deletes(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.iter()
            .filter(|l| l.contains(" blob "))
            .cloned()
            .collect()
    }

    /// The repository of `inc`, as it is now.
    pub fn repo(&self, inc: &str) -> Repo {
        let repos = self.repos.lock().unwrap();
        repos.get(inc).cloned().unwrap_or_default()
    }

    /// Whether the repository of `inc` holds the manifest `digest`.
    pub fn holds(&self, inc: &str, digest: &str) -> bool {
        self.repo(inc).manifests.contains_key(digest)
    }

    /// Whether the blob `digest` is fetchable in the repository of `inc`.
    pub fn has_blob(&self, inc: &str, digest: &str) -> bool {
        self.repo(inc).blobs.contains(digest)
    }

    /// The blobs, layer and config, the manifest `digest` of `inc` names.
    pub fn blobs_of(&self, inc: &str, digest: &str) -> [String; 2] {
        self.repo(inc).manifests[digest].clone()
    }

    /// The files of the artifact `digest` of `inc`, when it pulls whole.
    pub fn files(&self, inc: &str, digest: &str) -> Option<Files> {
        let repo = self.repo(inc);
        let [layer, config] = repo.manifests.get(digest)?;
        if !(repo.blobs.contains(layer) && repo.blobs.contains(config)) {
            return None;
        }
        self.contents.lock().unwrap().get(layer).cloned()
    }

    /// The digest the tag `tag` of `inc` names.
    pub fn tagged(&self, inc: &str, tag: &str) -> Option<String> {
        self.repo(inc).tags.get(tag).cloned()
    }

    fn refused(&self, what: String) -> anyhow::Result<()> {
        if *self.down.lock().unwrap() || *self.stopped.lock().unwrap() {
            anyhow::bail!(
                "{what} the registry {REGISTRY}: error sending request: Connection refused (os error 111)"
            );
        }
        Ok(())
    }

    fn repository(&self, inc: &str) -> String {
        format!("sandcastle/{}-i/{inc}", self.instance)
    }

    /// Waits as `call`'s trap says; `Err` when it is to fail.
    fn wait(&self, call: Call) -> Result<Waiting, ()> {
        Ok(match self.trapped(call) {
            Some(Trap::Fail) => return Err(()),
            Some(Trap::Delay(by)) => {
                let clock = self.clock.clone();
                Some(Box::pin(async move { clock.sleep(by).await }))
            }
            Some(Trap::Pause(wait)) => Some(Box::pin(async move {
                let _ = wait.await;
            })),
            None => None,
        })
    }

    /// A delete sent: it lands when answered, its sender alive or not.
    async fn land(
        &self,
        call: Call,
        at: &str,
        change: impl FnOnce() -> bool + Send + 'static,
        logged: String,
    ) -> anyhow::Result<()> {
        let Ok(wait) = self.wait(call) else {
            anyhow::bail!("{at} the registry {REGISTRY}: 500 Internal Server Error");
        };
        let (log, trapped) = (self.log.clone(), self.trapped.clone());
        let land = async move {
            if let Some(wait) = wait {
                trapped.notify_one();
                wait.await;
            }
            let found = change();
            let what = if found { "deleted" } else { "absent" };
            log.lock().unwrap().push(format!("{what} {logged}"));
        };
        tokio::spawn(land).await?;
        Ok(())
    }

    fn change<T>(&self, inc: &str, change: impl FnOnce(&mut Repo) -> T) -> T {
        change(self.repos.lock().unwrap().entry(inc.into()).or_default())
    }
}

#[async_trait]
impl Registry for FakeRegistry {
    async fn push(
        &self,
        inc: &str,
        dir: &Path,
        tag: &str,
        record: &Recorder<'_>,
    ) -> anyhow::Result<String> {
        let files = files(dir)?;
        let layer_bytes = serde_json::to_vec(&files)?;
        let layer = format!("sha256:{}", hex(&sha2::Sha256::digest(&layer_bytes)));
        let config = empty_config();
        let manifest = format!("{layer} {config}");
        let digest = format!("sha256:{}", hex(&sha2::Sha256::digest(&manifest)));
        let at = format!("pushing {} (tag {tag}) to", self.reference(inc, &digest));
        record(&[layer.clone(), config.clone()], &digest)?;
        self.refused(at.clone())?;
        let error = *self.push_error.lock().unwrap();
        let failed = |why: &str| Err(anyhow::anyhow!("{at} the registry {REGISTRY}: {why}"));
        if let Some(PushError::Refused) = error {
            return failed("500 Internal Server Error");
        }
        {
            let mut contents = self.contents.lock().unwrap();
            contents.insert(layer.clone(), files);
            contents.insert(config.clone(), Files::new());
        }
        self.store_data(&layer, layer_bytes.len());
        self.store_data(&config, 2);
        self.change(inc, |r| r.blobs.extend([layer.clone(), config.clone()]));
        if let Some(PushError::Interrupted) = error {
            return failed("connection reset by peer");
        }
        self.store_data(&digest, manifest.len());
        self.change(inc, |r| {
            r.manifests.insert(digest.clone(), [layer, config]);
            r.tags.insert(tag.into(), digest.clone());
        });
        self.pushes.lock().unwrap().push(tag.into());
        self.log.lock().unwrap().push(format!("pushed {digest}"));
        tokio::task::yield_now().await;
        if let Some(PushError::Lost) = error {
            return failed("connection closed before message completed");
        }
        Ok(digest)
    }

    async fn find(&self, inc: &str, tag: &str) -> anyhow::Result<Option<String>> {
        self.refused(format!("finding the tag {tag} in"))?;
        Ok(self.tagged(inc, tag))
    }

    async fn pull(&self, inc: &str, digest: &str, dest: &Path) -> anyhow::Result<()> {
        let at = format!("pulling {} from", self.reference(inc, digest));
        self.refused(at.clone())?;
        if let Some(Trap::Fail) = self.trapped(Call::Pull) {
            anyhow::bail!("{at} the registry {REGISTRY}: 500 Internal Server Error");
        }
        self.pulls.lock().unwrap().push(digest.into());
        if !self.holds(inc, digest) {
            anyhow::bail!("{at} the registry {REGISTRY}: MANIFEST_UNKNOWN");
        }
        let artifact = self.files(inc, digest);
        let artifact = artifact
            .ok_or_else(|| anyhow::anyhow!("{at} the registry {REGISTRY}: BLOB_UNKNOWN"))?;
        for (path, bytes) in artifact {
            let file = dest.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, bytes)?;
        }
        Ok(())
    }

    async fn delete(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let reference = self.reference(inc, digest);
        let at = format!("deleting {reference} from");
        self.refused(at.clone())?;
        let (inc, digest) = (inc.to_owned(), digest.to_owned());
        let repos = self.repos.clone();
        let change = move || {
            let mut repos = repos.lock().unwrap();
            let repo = repos.entry(inc).or_default();
            repo.tags.retain(|_, d| *d != digest);
            repo.manifests.remove(&digest).is_some()
        };
        self.land(Call::Delete, &at, change, reference).await
    }

    async fn delete_blob(&self, inc: &str, digest: &str) -> anyhow::Result<()> {
        let reference = self.reference(inc, digest);
        let at = format!("deleting the blob {reference} from");
        self.refused(at.clone())?;
        let (inc, digest) = (inc.to_owned(), digest.to_owned());
        let repos = self.repos.clone();
        let change = move || {
            let mut repos = repos.lock().unwrap();
            repos.entry(inc).or_default().blobs.remove(&digest)
        };
        self.land(Call::DeleteBlob, &at, change, format!("blob {reference}"))
            .await
    }

    async fn contains(&self, inc: &str, digest: &str) -> anyhow::Result<bool> {
        let at = format!("checking {} in", self.reference(inc, digest));
        self.refused(at.clone())?;
        let stops = *self.stops.lock().unwrap();
        match self.wait(Call::Contains) {
            Err(()) => anyhow::bail!("{at} the registry {REGISTRY}: 500 Internal Server Error"),
            Ok(Some(wait)) => {
                self.trapped.notify_one();
                wait.await;
            }
            Ok(None) => {}
        }
        if *self.stops.lock().unwrap() != stops {
            anyhow::bail!("{at} the registry {REGISTRY}: connection reset by peer");
        }
        Ok(self.holds(inc, digest))
    }

    fn reference(&self, inc: &str, digest: &str) -> String {
        format!("{REGISTRY}/{}@{digest}", self.repository(inc))
    }

    async fn eligible(&self, digests: &[String]) -> anyhow::Result<Scan> {
        let mut scan = {
            let (repos, stored) = (self.repos.lock().unwrap(), self.stored.lock().unwrap());
            Self::scan(&repos, &stored, digests)
        };
        self.unresolved(&mut scan)?;
        Ok(scan)
    }

    async fn free(&self, digests: &[String], record: &Collected<'_>) -> anyhow::Result<Scan> {
        let faults = self.faults.lock().unwrap().clone();
        let kept = self.gate.lock().unwrap().clone();
        match kept.as_deref() {
            None => {
                *self.gate.lock().unwrap() = Some("reclaim".into());
                self.saw("gate");
            }
            Some("reclaim") => self.saw("gate kept"),
            Some(other) => anyhow::bail!("the registry gate is held by {other}"),
        }
        let pause = self.free_pause.lock().unwrap().take();
        if let Some(pause) = pause {
            self.free_paused.notify_one();
            let _ = pause.await;
        }
        if std::mem::take(&mut *self.fail_free.lock().unwrap()) {
            anyhow::bail!("docker stop (the registry): Cannot connect to the Docker daemon");
        }
        *self.stopped.lock().unwrap() = true;
        *self.stops.lock().unwrap() += 1;
        self.saw("stop");
        faults.at("reclaim-after-stop").await;
        // A collector an earlier run left ends first.
        while *self.collecting.lock().unwrap() {
            self.clock.sleep(Duration::from_secs(1)).await;
        }
        self.saw(format!("collector {}", digests.join(" ")));
        let scan = self.collector(digests).await?;
        faults.at("reclaim-after-collect").await;
        record(&scan)?;
        self.saw("recorded");
        faults.at("reclaim-before-start").await;
        *self.stopped.lock().unwrap() = false;
        self.saw("start");
        faults.at("reclaim-after-start").await;
        self.saw("probe");
        *self.gate.lock().unwrap() = None;
        self.saw("released");
        Ok(scan)
    }
}

/// A container of the Docker daemon double.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Its full id, 64 lowercase hex, as `docker inspect` gives it: a new
    /// one for every container created.
    pub id: String,
    /// Its labels `sandcastle` and `sandcastle-instance`.
    pub staging: String,
    pub instance: String,
    pub service: String,
    /// What its page shows as `sha:` (the stack's `SANDCASTLE_SHA`).
    pub sha: String,
    /// The image reference it was created with (Docker's `Config.Image`).
    pub image: String,
    /// 0 for a container created stopped (a migration job), which publishes
    /// nothing.
    pub port: u16,
}

/// One Docker daemon: containers with labels, each publishing a port from
/// 49153 up that answers its page on `http://localhost:<port>/`.
#[derive(Default)]
pub struct FakeDocker {
    pub containers: Mutex<Vec<Container>>,
    ports: Mutex<u16>,
    created: Mutex<u64>,
    /// Service → a SHA its containers show instead of their own.
    pub shows: Mutex<BTreeMap<String, String>>,
    /// The daemon does not answer: listing its containers fails.
    pub down: Mutex<bool>,
    /// The images loaded: image ID → the greeting it answers with.
    pub images: Mutex<BTreeMap<String, String>>,
    /// Each tag and the image ID it names.
    pub tags: Mutex<BTreeMap<String, String>>,
    /// The `sandcastle-instance` label of each image that has one.
    pub labels: Mutex<BTreeMap<String, String>>,
    /// Tags whose removal the daemon refuses.
    pub refused: Mutex<BTreeSet<String>>,
}

impl FakeDocker {
    /// A new container id.
    fn new_id(&self) -> String {
        let mut created = self.created.lock().unwrap();
        *created += 1;
        format!("{:016x}", 0x5ca1_ab1e_0000_0000 + *created).repeat(4)
    }

    /// Loads an image under its ID.
    pub fn load(&self, id: &str, greeting: &str) {
        let mut images = self.images.lock().unwrap();
        images.insert(id.into(), greeting.into());
    }

    /// Loads a build's image labelled with `instance` and tags it `tag`
    /// (an image of that ID already there gains the tag).
    pub fn build(&self, id: &str, greeting: &str, tag: &str, instance: &str) {
        self.load(id, greeting);
        self.labels
            .lock()
            .unwrap()
            .insert(id.into(), instance.into());
        self.tag(id, tag);
    }

    /// `docker tag`: `tag` names the image `id` (moved from another one).
    pub fn tag(&self, id: &str, tag: &str) {
        self.tags.lock().unwrap().insert(tag.into(), id.into());
    }

    /// Whether the daemon holds the image `id`.
    pub fn holds(&self, id: &str) -> bool {
        self.images.lock().unwrap().contains_key(id)
    }

    /// The tags of the image `id`.
    pub fn tags_of(&self, id: &str) -> Vec<String> {
        let tags = self.tags.lock().unwrap();
        tags.iter()
            .filter(|(_, i)| *i == id)
            .map(|(t, _)| t.clone())
            .collect()
    }

    /// `docker image ls --filter label=sandcastle-instance=<instance>`.
    pub fn image_ls(&self, instance: &str) -> Vec<Image> {
        let labels = self.labels.lock().unwrap().clone();
        let images = self.images.lock().unwrap().clone();
        images
            .into_keys()
            .filter(|id| labels.get(id).map(String::as_str) == Some(instance))
            .map(|id| Image {
                tags: self.tags_of(&id),
                id,
            })
            .collect()
    }

    /// `docker image rm <tag>`: the tag goes, and the image with its last
    /// tag, unless a container uses it (Docker refuses then, as for a tag in
    /// `refused`). `false` for a tag no image carries ("No such image").
    pub fn image_rm(&self, tag: &str) -> anyhow::Result<bool> {
        let Some(id) = self.tags.lock().unwrap().get(tag).cloned() else {
            return Ok(false);
        };
        let used = self.all().iter().any(|c| c.image == id);
        let last = self.tags_of(&id).len() == 1;
        if self.refused.lock().unwrap().contains(tag) || (last && used) {
            anyhow::bail!(
                "Error response from daemon: conflict: unable to remove repository reference \"{tag}\" (must force)"
            );
        }
        self.tags.lock().unwrap().remove(tag);
        if last {
            self.images.lock().unwrap().remove(&id);
            self.labels.lock().unwrap().remove(&id);
        }
        Ok(true)
    }

    /// Runs a container of the image `image` (replacing one of the same
    /// name); returns its URL. Only an image the daemon holds runs.
    pub fn run(
        &self,
        name: &str,
        staging: &str,
        instance: &str,
        service: &str,
        sha: &str,
        image: &str,
    ) -> Option<String> {
        self.images.lock().unwrap().get(image)?;
        let mut ports = self.ports.lock().unwrap();
        let port = 49153 + *ports;
        *ports += 1;
        let id = self.new_id();
        let mut containers = self.containers.lock().unwrap();
        containers.retain(|c| c.name != name);
        containers.push(Container {
            name: name.into(),
            id,
            staging: staging.into(),
            instance: instance.into(),
            service: service.into(),
            sha: sha.into(),
            image: image.into(),
            port,
        });
        Some(format!("http://localhost:{port}"))
    }

    /// Creates a container stopped, labelled for a staging and an instance.
    pub fn create(&self, name: &str, staging: &str, instance: &str) {
        let id = self.new_id();
        let mut containers = self.containers.lock().unwrap();
        containers.retain(|c| c.name != name);
        containers.push(Container {
            name: name.into(),
            id,
            staging: staging.into(),
            instance: instance.into(),
            service: "job".into(),
            sha: String::new(),
            image: String::new(),
            port: 0,
        });
    }

    pub fn has(&self, name: &str, staging: &str, instance: &str) -> bool {
        self.labelled(staging, instance).iter().any(|c| c == name)
    }

    pub fn remove(&self, name: &str) {
        self.containers.lock().unwrap().retain(|c| c.name != name);
    }

    /// `docker rm -f <id>`.
    pub fn remove_id(&self, id: &str) {
        self.containers.lock().unwrap().retain(|c| c.id != id);
    }

    /// `docker rename`: the container keeps its id.
    pub fn rename(&self, name: &str, to: &str) {
        let mut containers = self.containers.lock().unwrap();
        let c = containers.iter_mut().find(|c| c.name == name).unwrap();
        c.name = to.into();
    }

    /// The id of the container `name`.
    pub fn id_of(&self, name: &str) -> String {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .id
            .clone()
    }

    /// `docker ps -a --no-trunc` filtered on both labels: each container's
    /// full id and name.
    pub fn listed(&self, staging: &str, instance: &str) -> Vec<Labelled> {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .filter(|c| c.staging == staging && c.instance == instance)
            .map(|c| Labelled {
                name: c.name.clone(),
                id: c.id.clone(),
            })
            .collect()
    }

    /// `docker ps -a` filtered on both labels: the containers' names.
    pub fn labelled(&self, staging: &str, instance: &str) -> Vec<String> {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .filter(|c| c.staging == staging && c.instance == instance)
            .map(|c| c.name.clone())
            .collect()
    }

    pub fn all(&self) -> Vec<Container> {
        self.containers.lock().unwrap().clone()
    }

    /// The page a published port answers, as the demo services write it:
    /// the greeting of the container's image and its SHA.
    fn page(&self, url: &str) -> Option<String> {
        let port: u16 = url
            .strip_prefix("http://localhost:")?
            .trim_end_matches('/')
            .parse()
            .ok()?;
        let containers = self.containers.lock().unwrap();
        let c = containers.iter().find(|c| c.port == port)?;
        let shows = self.shows.lock().unwrap();
        let sha = shows.get(&c.service).unwrap_or(&c.sha);
        let greeting = self.images.lock().unwrap()[&c.image].clone();
        Some(format!("{greeting}sha: {sha}\n"))
    }
}

/// What an apply or a destroy saw: the request, the root module it was
/// given (`main.tf`) and every file of the module's directory (bytes and
/// exec bit, by path).
#[derive(Debug, Clone)]
pub struct Applied {
    pub request: ApplyRequest,
    /// The binary the executable run is (`tofu`, `terraform`), as its first
    /// line says.
    pub binary: String,
    pub module: String,
    pub files: BTreeMap<String, (Vec<u8>, bool)>,
    /// The files of each local module the stack calls, transitively, as
    /// `tofu init` loads them: by the module's directory relative to the
    /// root module's (`../modules/web`), each file by its path in it.
    pub modules: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    /// The files of each `assets{svc}` directory, as the run found them.
    pub assets: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

/// The IaC runner on the local backend, running the demo stack against the
/// Docker double: apply runs one container per service, named and labelled
/// from the staging name and the instance (`TF_VAR_instance` of its env),
/// then creates each job of `jobs` as a stopped labelled container named the
/// same way and declares it in `migrate`, and records each in
/// `<state>/<name>.tfstate`, a state of format version 4 as OpenTofu writes
/// it (each `docker_container` resource with its container's id); a
/// container its state holds is replaced, the old one removed by its id;
/// destroy removes the containers its state holds, by id, and empties it.
/// With `unrecorded` the next apply stops running after it created its
/// first container and before its state holds it. Each prints a line per
/// resource. With `fail` the apply stops after its first container, failing
/// with that line. With `leave` destroy leaves that address in the state;
/// with `destroy_fails` destroy removes everything and still fails. With
/// `init` both fail before they touch anything, as `tofu init` does when a
/// provider cannot be installed; with `invalid` they fail so only for the
/// module of that stack SHA, as `tofu init` does on a configuration it
/// cannot parse.
///
/// The state backend: the record of each staging's state lock (`locks`),
/// which the core takes before an apply or a destroy and releases after it;
/// the runs themselves do not read it, as tofu does not read Sandcastle's
/// record. Each write of a record takes the next generation (a test's
/// [`FakeIac::take`] too, also one repeating an id); with `relock` the next
/// release finds the record written again at a newer generation (same id
/// and holder) and releases nothing. A container
/// that runs under a service's name but is not in the state fails the apply
/// with the Docker provider's name conflict, after the services before it.
///
/// The executables: each run names the one it runs (`binary`, a path), as a
/// launcher runs it; an executable is a file whose first line is `tofu
/// <version>` ([`exe`]) or `terraform <version>` ([`exe_of`]), the binary it
/// is (whose files its runs read) and the version it reports, and a path
/// with no such
/// file fails to start, as a missing file does. `invoked` records every
/// executable run, in order (a state listing runs only where a state file
/// exists, as `tofu state list` is skipped then).
pub struct FakeIac {
    clock: Arc<ManualClock>,
    gates: Arc<Gates>,
    docker: Arc<FakeDocker>,
    pub state_dir: PathBuf,
    pub applies: Mutex<Vec<Applied>>,
    pub destroys: Mutex<Vec<Applied>>,
    pub fail: Mutex<Option<String>>,
    pub leave: Mutex<Option<String>>,
    pub destroy_fails: Mutex<Option<String>>,
    pub init: Mutex<Option<String>>,
    pub invalid: Mutex<Option<String>>,
    /// The migration jobs, by resource name; the demo stack has one.
    pub jobs: Mutex<Vec<String>>,
    pub locks: Mutex<BTreeMap<String, StateLock>>,
    generations: Mutex<u64>,
    pub relock: Mutex<bool>,
    pub invoked: Mutex<Vec<String>>,
    pub unrecorded: Mutex<bool>,
}

/// The bytes of a fake `tofu` executable that reports `version`; `build`
/// tells builds of one version apart.
pub fn exe(version: &str, build: &str) -> Vec<u8> {
    exe_of("tofu", version, build)
}

/// The bytes of a fake executable of `binary` (`tofu`, `terraform`) that
/// reports `<binary> <version>`.
pub fn exe_of(binary: &str, version: &str, build: &str) -> Vec<u8> {
    format!("{binary} {version}\n{build}\n").into_bytes()
}

/// The release source of IaC binaries: its answer to each URL fetched (none:
/// a 404, as GitHub answers for a release or file that does not exist);
/// with `refused` every fetch fails as a refused connection, with `hang`
/// none answers. `asked` records every URL fetched.
#[derive(Default)]
pub struct FakeReleases {
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    pub refused: Mutex<bool>,
    pub hang: Mutex<bool>,
    pub asked: Mutex<Vec<String>>,
}

impl FakeReleases {
    /// Publishes `tofu` `version` for `linux_amd64` under `source`: an
    /// archive holding `exe`, and the release's SHA256SUMS listing `listed`
    /// for it (`None`: the archive's own SHA-256). The archive's URL.
    pub fn publish(&self, source: &str, version: &str, exe: &[u8], listed: Option<&str>) -> String {
        self.publish_of("tofu", source, version, exe, listed)
    }

    /// The same for `binary`, laid out as its publisher lays it out
    /// ([`binaries::urls`]), the archive holding `exe` as `binary`.
    pub fn publish_of(
        &self,
        binary: &str,
        source: &str,
        version: &str,
        exe: &[u8],
        listed: Option<&str>,
    ) -> String {
        let (url, sums, file) = binaries::urls(binary, source, version, "linux_amd64");
        let archive = binaries::zip(&[("LICENSE", b"MPL-2.0"), (binary, exe)]);
        let sum = listed.map_or_else(|| binaries::sha256(&archive), str::to_owned);
        let mut files = self.files.lock().unwrap();
        files.insert(sums, format!("{sum}  {file}\n").into_bytes());
        files.insert(url.clone(), archive);
        url
    }

    /// The SHA-256 of the archive at `url`.
    pub fn sha256(&self, url: &str) -> String {
        binaries::sha256(&self.files.lock().unwrap()[url])
    }
}

#[async_trait]
impl sandcastle_core::providers::Fetch for FakeReleases {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.asked.lock().unwrap().push(url.into());
        if *self.hang.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        anyhow::ensure!(
            !*self.refused.lock().unwrap(),
            "error sending request for url ({url}): client error (Connect): Connection refused (os error 111)"
        );
        let file = self.files.lock().unwrap().get(url).cloned();
        file.ok_or_else(|| {
            anyhow::anyhow!("HTTP status client error (404 Not Found) for url ({url})")
        })
    }
}

fn tool_failed(message: &str, output: String) -> anyhow::Error {
    ToolFailed {
        message: message.into(),
        output,
    }
    .into()
}

impl FakeIac {
    fn file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    /// Writes the state of `name`: each resource by its address, with the
    /// id of its one instance.
    pub fn write_state(&self, name: &str, resources: &[(String, String)]) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.state_dir)?;
        let resources: Vec<Value> = resources
            .iter()
            .map(|(address, id)| {
                let mut parts: Vec<&str> = address.split('.').collect();
                let (name, kind) = (parts.pop().unwrap(), parts.pop().unwrap());
                let mode = match parts.last() {
                    Some(&"data") => {
                        parts.pop();
                        "data"
                    }
                    _ => "managed",
                };
                let mut resource = json!({
                    "mode": mode,
                    "type": kind,
                    "name": name,
                    "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                    "instances": [{"schema_version": 2, "attributes": {"id": id}, "sensitive_attributes": []}],
                });
                if !parts.is_empty() {
                    resource["module"] = json!(parts.join("."));
                }
                resource
            })
            .collect();
        let state = json!({
            "version": 4,
            "terraform_version": "1.13.11",
            "serial": 1,
            "lineage": "5ca1ab1e-0000-4000-8000-000000000000",
            "outputs": {},
            "resources": resources,
        });
        Ok(std::fs::write(self.file(name), state.to_string())?)
    }

    /// The resources the state of `name` holds: each address, with the id of
    /// its instance.
    pub fn resources(&self, name: &str) -> anyhow::Result<Vec<(String, String)>> {
        let text = match std::fs::read_to_string(self.file(name)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let state: Value = serde_json::from_str(&text)?;
        let resources = state["resources"].as_array().cloned().unwrap_or_default();
        Ok(resources
            .iter()
            .map(|r| {
                let mut address = Vec::new();
                if let Some(module) = r["module"].as_str() {
                    address.push(module.to_owned());
                }
                if r["mode"] == "data" {
                    address.push("data".into());
                }
                address.push(r["type"].as_str().unwrap().into());
                address.push(r["name"].as_str().unwrap().into());
                let id = r["instances"][0]["attributes"]["id"].as_str();
                (address.join("."), id.unwrap_or_default().to_owned())
            })
            .collect())
    }

    /// Takes the resource `address` out of the state of `name`, as `state
    /// rm` does: what it manages stays.
    pub fn state_rm(&self, name: &str, address: &str) {
        let mut resources = self.resources(name).unwrap();
        resources.retain(|(a, _)| a != address);
        self.write_state(name, &resources).unwrap();
    }

    fn container(request: &ApplyRequest, svc: &str) -> String {
        let instance = &request.env["TF_VAR_instance"];
        format!("sandcastle_{instance}_{}_{svc}", request.inputs.name)
    }

    fn init(&self, applied: &Applied) -> anyhow::Result<()> {
        let failed = format!("{} init failed", applied.binary);
        let invalid = self.invalid.lock().unwrap().clone();
        if let Some(sha) = invalid.filter(|sha| applied.module.contains(sha.as_str())) {
            return Err(tool_failed(
                &failed,
                format!(
                    "Initializing the backend...\nError: Invalid block definition in main.tf ({sha})\n"
                ),
            ));
        }
        match self.init.lock().unwrap().clone() {
            Some(message) => Err(tool_failed(
                &failed,
                format!("Initializing provider plugins...\n{message}\n"),
            )),
            None => Ok(()),
        }
    }

    fn saw(request: &ApplyRequest, binary: &str) -> anyhow::Result<Applied> {
        use std::os::unix::fs::PermissionsExt;
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(&request.dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                continue;
            }
            let exec = entry.metadata()?.permissions().mode() & 0o111 != 0;
            let name = entry.file_name().into_string().unwrap();
            files.insert(name, (std::fs::read(entry.path())?, exec));
        }
        // `init` loads each module a local source names, relative to the
        // calling module's directory as links resolve it (the binary
        // evaluates a module directory's links first); one not there fails
        // it.
        let mut modules = BTreeMap::new();
        let mut todo = vec![String::new()];
        let root = request.dir.canonicalize()?;
        while let Some(dir) = todo.pop() {
            let unreadable = |e: &dyn std::fmt::Display| {
                tool_failed(
                    &format!("{binary} init failed"),
                    format!(
                        "Error: Unreadable module directory\n\nThe directory {dir} does not exist or cannot be read: {e}\n"
                    ),
                )
            };
            let real = request
                .dir
                .join(&dir)
                .canonicalize()
                .map_err(|e| unreadable(&e))?;
            let found = self::files(&real).map_err(|e| unreadable(&e))?;
            let at = relative(&root, &real);
            for (label, source) in effective_sources(&found, binary)? {
                if source.starts_with("./") || source.starts_with("../") {
                    let called = lexical(&format!("{at}/{source}"));
                    if !modules.contains_key(&called) && !todo.contains(&called) {
                        todo.push(called);
                    }
                } else {
                    // init downloads any other source: the run has no network
                    return Err(tool_failed(
                        &format!("{binary} init failed"),
                        format!(
                            "Initializing modules...\n\nError: Failed to download module\n\nCould not download module \"{label}\" source code from \"{source}\": dial tcp: lookup github.com: no such host\n"
                        ),
                    ));
                }
            }
            if !dir.is_empty() {
                modules.insert(dir, found);
            }
        }
        // The stack reads each asset directory (an asset service's files are
        // uploaded into its container): one that is not there fails the run.
        let mut assets = BTreeMap::new();
        for (svc, dir) in &request.inputs.assets {
            let found = self::files(Path::new(dir))
                .map_err(|e| anyhow::anyhow!("Error: assets.{svc}: {dir}: {e}"))?;
            assets.insert(svc.clone(), found);
        }
        Ok(Applied {
            request: request.clone(),
            binary: binary.into(),
            module: std::fs::read_to_string(request.dir.join("main.tf"))?,
            files,
            modules,
            assets,
        })
    }

    /// Each file the root module reads with `file("<path>")`, relative to
    /// the directory the binary runs in (the request's), as it evaluates it:
    /// one that is not there fails the run.
    fn reads(applied: &Applied) -> anyhow::Result<()> {
        for (name, (text, _)) in &applied.files {
            let text = String::from_utf8_lossy(text);
            for path in text
                .split("file(\"")
                .skip(1)
                .filter_map(|t| t.split('"').next())
            {
                if !applied.request.dir.join(path).is_file() {
                    return Err(tool_failed(
                        &format!("{} apply failed", applied.binary),
                        format!(
                            "Error: Invalid function argument\n\n  on {name}:\n\nInvalid value for \"path\" parameter: no file exists at \"{path}\"; this function works only with files that are distributed as part of the configuration source code, so if this file will be created by a resource in this configuration you must instead obtain this result from an attribute of that resource.\n"
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Which binary the request's executable is, as its first line says
    /// (`tofu` when it says none): what its messages name.
    fn which(request: &ApplyRequest) -> String {
        let text = std::fs::read_to_string(&request.binary).unwrap_or_default();
        let first = text.split(' ').next().unwrap_or_default();
        match first {
            "terraform" => "terraform".into(),
            _ => "tofu".into(),
        }
    }

    /// Starts the executable `binary`, as a launcher does: recorded, and an
    /// error when the machine has none of that name. Returns which binary it
    /// is (`tofu`, `terraform`) and its version.
    fn invoke(&self, binary: &str) -> anyhow::Result<(String, String)> {
        self.invoked.lock().unwrap().push(binary.into());
        let text = std::fs::read_to_string(binary).unwrap_or_default();
        let first = text.lines().next().and_then(|l| l.split_once(' '));
        let found = first.filter(|(which, _)| ["tofu", "terraform"].contains(which));
        found
            .map(|(which, version)| (which.to_owned(), version.to_owned()))
            .ok_or_else(|| {
                anyhow::anyhow!("spawning {binary}: No such file or directory (os error 2)")
            })
    }

    /// The addresses the state of `name` holds.
    pub fn addresses(&self, name: &str) -> anyhow::Result<Vec<String>> {
        Ok(self.resources(name)?.into_iter().map(|(a, _)| a).collect())
    }

    /// Writes the record of `name` for `holder` at the next generation,
    /// over any record there (as a person writing it by hand may).
    pub fn take(&self, name: &str, holder: &str) -> StateLock {
        let id = format!("lock-{}", *self.generations.lock().unwrap() + 1);
        self.write_lock(name, &id, holder)
    }

    /// Writes the record of `name` with `id` and `holder` at the next
    /// generation, over any record there.
    pub fn write_lock(&self, name: &str, id: &str, holder: &str) -> StateLock {
        let mut generations = self.generations.lock().unwrap();
        *generations += 1;
        let lock = StateLock {
            id: id.into(),
            generation: *generations,
            holder: holder.into(),
        };
        self.locks.lock().unwrap().insert(name.into(), lock.clone());
        lock
    }

    /// The apply.
    async fn apply_as(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.gates.pass("apply", &request.inputs.name).await;
        let (binary, _) = self.invoke(&request.binary)?;
        let saw = Self::saw(request, &binary)?;
        self.applies.lock().unwrap().push(saw.clone());
        self.init(&saw)?;
        Self::reads(&saw)?;
        self.locked_apply(request).await
    }

    async fn locked_apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.clock.advance(Duration::from_secs(7));
        let inputs = &request.inputs;
        let instance = &request.env["TF_VAR_instance"];
        let mut state = self.resources(&inputs.name)?;
        let mut output = StackOutput::default();
        let mut log = String::from("Initializing provider plugins...\n");
        let mut add = |state: &mut Vec<(String, String)>,
                       address: String,
                       id: String|
         -> anyhow::Result<()> {
            log.push_str(&format!("{address}: Creation complete\n"));
            state.retain(|(a, _)| *a != address);
            state.push((address, id));
            self.write_state(&inputs.name, state)
        };
        let held = |state: &[(String, String)], address: &str| {
            state
                .iter()
                .find(|(a, _)| a == address)
                .map(|(_, id)| id.clone())
        };
        for (svc, sha) in &inputs.refs {
            let container = Self::container(request, svc);
            let address = format!("docker_container.{svc}");
            // the container the state holds is replaced: removed by its id
            if let Some(id) = held(&state, &address) {
                self.docker.remove_id(&id);
            }
            if held(&state, &address).is_none()
                && self.docker.has(&container, &inputs.name, instance)
            {
                log.push_str(&format!(
                    "Error: Unable to create container: Error response from daemon: Conflict. The container name \"/{container}\" is already in use\n"
                ));
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            }
            // An asset service runs a static server of its uploaded files,
            // which answers its page.
            let image = match inputs.assets.get(svc) {
                Some(dir) => {
                    let page = std::fs::read_to_string(Path::new(dir).join("index.html"))?;
                    let image = format!("static/{container}");
                    self.docker.load(&image, &page);
                    image
                }
                None => inputs.images[svc].clone(),
            };
            let image = &image;
            let Some(url) = self
                .docker
                .run(&container, &inputs.name, instance, svc, sha, image)
            else {
                log.push_str(&format!(
                    "Error: Unable to create container: No such image: {image}\n"
                ));
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            };
            if std::mem::take(&mut *self.unrecorded.lock().unwrap()) {
                // created, not yet in the state: an execution killed now
                // (`mid-apply`) leaves it outside
                tokio::task::yield_now().await;
            }
            add(&mut state, address, self.docker.id_of(&container))?;
            // The apply runs on: an execution killed now is killed mid-apply.
            tokio::task::yield_now().await;
            if let Some(message) = self.fail.lock().unwrap().clone() {
                log.push_str(&format!("{message}\n"));
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            }
            output.probes.push(Probe {
                url: format!("{url}/"),
                status: vec![200],
                contains: Some(sha.clone()),
                timeout: Duration::from_secs(30),
            });
            output.urls.insert(svc.clone(), url);
        }
        for job in self.jobs.lock().unwrap().clone() {
            let container = Self::container(request, &job);
            let address = format!("docker_container.{job}");
            if let Some(id) = held(&state, &address) {
                self.docker.remove_id(&id);
            }
            self.docker.create(&container, &inputs.name, instance);
            add(&mut state, address, self.docker.id_of(&container))?;
            output.migrate.push(container);
        }
        log.push_str("Apply complete!\n");
        Ok(Logged {
            value: output,
            output: log,
        })
    }

    /// The destroy.
    async fn destroy_as(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.gates.pass("destroy", &request.inputs.name).await;
        let (binary, _) = self.invoke(&request.binary)?;
        let saw = Self::saw(request, &binary)?;
        self.destroys.lock().unwrap().push(saw.clone());
        self.init(&saw)?;
        self.locked_destroy(request).await
    }

    async fn locked_destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        // The destroy runs on: an execution killed now is killed mid-destroy.
        tokio::task::yield_now().await;
        let mut log = String::new();
        for (address, id) in self.resources(&request.inputs.name)? {
            if address.contains("docker_container.") {
                self.docker.remove_id(&id);
                log.push_str(&format!("{address}: Destruction complete\n"));
            }
        }
        let left: Vec<(String, String)> = self
            .leave
            .lock()
            .unwrap()
            .iter()
            .map(|a| (a.clone(), "data".into()))
            .collect();
        self.write_state(&request.inputs.name, &left)?;
        if let Some(message) = self.destroy_fails.lock().unwrap().clone() {
            log.push_str(&format!("{message}\n"));
            return Err(tool_failed(
                &format!("{} destroy failed", Self::which(request)),
                log,
            ));
        }
        log.push_str("Destroy complete!\n");
        Ok(log)
    }
}

#[async_trait]
impl StateBackend for FakeIac {
    async fn lock(&self, name: &str) -> anyhow::Result<Option<StateLock>> {
        Ok(self.locks.lock().unwrap().get(name).cloned())
    }

    async fn take(&self, name: &str, holder: &str) -> anyhow::Result<Took> {
        if let Some(found) = self.locks.lock().unwrap().get(name) {
            return Ok(Took::Held(found.clone()));
        }
        Ok(Took::Mine(self.take(name, holder)))
    }

    async fn release(&self, name: &str, generation: u64) -> anyhow::Result<bool> {
        if std::mem::take(&mut *self.relock.lock().unwrap()) {
            let found = self.locks.lock().unwrap()[name].clone();
            self.write_lock(name, &found.id, &found.holder);
        }
        let mut locks = self.locks.lock().unwrap();
        if locks.get(name).is_none_or(|l| l.generation != generation) {
            return Ok(false);
        }
        locks.remove(name);
        Ok(true)
    }
}

/// A launcher that runs nothing: a run is an error.
struct NoRuns;

#[async_trait]
impl sandcastle_core::process::Launcher for NoRuns {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<sandcastle_core::process::Output> {
        anyhow::bail!("no command runs here: {cmd:?}")
    }

    async fn spawn(&self, cmd: &Cmd, _: &Path) -> anyhow::Result<String> {
        anyhow::bail!("no command runs here: {cmd:?}")
    }
}

/// The IaC runner as one execution runs it.
pub struct IacAs {
    pub iac: Arc<FakeIac>,
}

#[async_trait]
impl IacRunner for IacAs {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.iac.apply_as(request).await
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.iac.destroy_as(request).await
    }

    async fn state(&self, name: &str, binary: &str, _: &str) -> anyhow::Result<Vec<String>> {
        if self.iac.file(name).exists() {
            self.iac.invoke(binary)?;
        }
        self.iac.addresses(name)
    }

    /// The product's own reader of the state file and maker of import
    /// commands (`sandcastle-iac`), on the double's state: it runs no
    /// command.
    async fn outside(
        &self,
        request: &ApplyRequest,
        labelled: &[Labelled],
    ) -> anyhow::Result<Vec<Outside>> {
        let tofu = sandcastle_iac::Tofu {
            launcher: Arc::new(NoRuns),
            state_dir: self.iac.state_dir.clone(),
            plugin_cache: self.iac.state_dir.with_file_name("plugins"),
        };
        tofu.outside(request, labelled).await
    }

    async fn version(&self, binary: &str) -> anyhow::Result<String> {
        self.iac.invoke(binary).map(|(_, version)| version)
    }

    async fn remove_state(&self, name: &str) -> anyhow::Result<()> {
        match std::fs::remove_file(self.iac.file(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// `docker start --attach` of a job's container on the daemon double: only a
/// container of the staging and instance; it prints `outputs[job]` (by
/// default a line saying what it migrated) and exits as given there. A run
/// takes 2s on the clock and records how many probe requests came before it.
pub struct FakeJobs {
    clock: Arc<ManualClock>,
    gates: Arc<Gates>,
    docker: Arc<FakeDocker>,
    targets: Arc<FakeTargets>,
    instance: String,
    pub runs: Mutex<Vec<(String, usize)>>,
    pub outputs: Mutex<BTreeMap<String, (i32, String)>>,
}

impl FakeJobs {
    pub fn jobs(&self) -> Vec<String> {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.0.clone())
            .collect()
    }
}

#[async_trait]
impl Jobs for FakeJobs {
    async fn run(&self, name: &str, job: &str) -> anyhow::Result<JobRun> {
        self.gates.pass("migrate", name).await;
        anyhow::ensure!(
            self.docker.has(job, name, &self.instance),
            "migration job {job}: no container of that name labelled sandcastle={name}"
        );
        let probes = self.targets.calls.lock().unwrap().len();
        self.runs.lock().unwrap().push((job.into(), probes));
        // The job runs: an execution killed now is killed mid-migration.
        tokio::task::yield_now().await;
        self.clock.advance(Duration::from_secs(2));
        let (code, output) = self
            .outputs
            .lock()
            .unwrap()
            .get(job)
            .cloned()
            .unwrap_or_else(|| (0, format!("migrated {job}: 1 applied\n")));
        Ok(JobRun {
            code: Some(code),
            output,
        })
    }
}

/// `docker ps -a` on the daemon double, filtered on both labels.
pub struct FakeRemnants {
    docker: Arc<FakeDocker>,
    instance: String,
}

#[async_trait]
impl Remnants for FakeRemnants {
    async fn containers(&self, name: &str) -> anyhow::Result<Vec<Labelled>> {
        anyhow::ensure!(
            !*self.docker.down.lock().unwrap(),
            "docker ps failed: Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"
        );
        Ok(self.docker.listed(name, &self.instance))
    }
}

/// The probes' targets: a URL the test set answers that; else the Docker
/// double's container publishing its port answers its page; else the
/// connection is refused. An answer takes `takes` on the clock; with `hang`
/// no answer ever comes.
pub struct FakeTargets {
    pub clock: Arc<ManualClock>,
    docker: Arc<FakeDocker>,
    pub answers: Mutex<BTreeMap<String, (u16, String)>>,
    pub calls: Mutex<Vec<String>>,
    pub takes: Mutex<Duration>,
    pub hang: Mutex<bool>,
}

impl FakeTargets {
    pub fn answer(&self, url: &str, status: u16, body: &str) {
        let answer = (status, body.to_owned());
        self.answers.lock().unwrap().insert(url.into(), answer);
    }
}

#[async_trait]
impl Prober for FakeTargets {
    async fn get(&self, url: &str) -> anyhow::Result<ProbeResponse> {
        self.calls.lock().unwrap().push(url.into());
        if *self.hang.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        self.clock.advance(*self.takes.lock().unwrap());
        if let Some((status, body)) = self.answers.lock().unwrap().get(url) {
            return Ok(ProbeResponse {
                status: *status,
                body: body.clone(),
            });
        }
        match self.docker.page(url) {
            Some(body) => Ok(ProbeResponse { status: 200, body }),
            None => anyhow::bail!("connection refused: {url}"),
        }
    }
}

/// The image store of the Docker double, as this instance sees it. An
/// untag can be held (step `untag`, the tag) by `gates`.
pub struct FakeImages {
    pub docker: Arc<FakeDocker>,
    pub instance: String,
    pub gates: Arc<Gates>,
    /// Every tag asked to be removed.
    pub untagged: Mutex<Vec<String>>,
}

#[async_trait]
impl Images for FakeImages {
    async fn list(&self) -> anyhow::Result<Vec<Image>> {
        Ok(self.docker.image_ls(&self.instance))
    }

    async fn untag(&self, tag: &str) -> anyhow::Result<bool> {
        self.gates.pass("untag", tag).await;
        self.untagged.lock().unwrap().push(tag.into());
        self.docker.image_rm(tag)
    }
}

/// Where a fresh daemon double publishes the first staging's services.
pub const HELLO_URL: &str = "http://localhost:49153";
pub const HELLO_PROBE: &str = "http://localhost:49153/";
pub const WEB_URL: &str = "http://localhost:49154";

pub struct Harness {
    pub instance: String,
    pub clock: Arc<ManualClock>,
    pub store: Arc<GatedStore>,
    pub gates: Arc<Gates>,
    pub github: Arc<FakeGitHub>,
    pub executor: Arc<FakeExecutor>,
    pub builder: Arc<FakeBuilder>,
    pub registry: Arc<FakeRegistry>,
    pub iac: Arc<FakeIac>,
    pub releases: Arc<FakeReleases>,
    pub jobs: Arc<FakeJobs>,
    pub docker: Arc<FakeDocker>,
    pub images: Arc<FakeImages>,
    pub targets: Arc<FakeTargets>,
    pub documents: Arc<FakeDocuments>,
    /// GitHub's comments and permissions as `serve`'s bot reads and writes
    /// them; demo-agent and second-agent may write to `demo/hello`.
    pub comments: Arc<FakeComments>,
    /// The instance settings `serve` starts from.
    pub settings: Arc<Settings>,
    /// The config the harness started on: the file of the control
    /// repository the GitHub double serves at the head of its default
    /// branch, approved (`config/current`).
    pub config: Arc<Config>,
    pub faults: Faults,
    /// Every line a reclamation wrote, as it wrote it, of every Ops here.
    pub said: Arc<Mutex<Vec<String>>>,
    pub ops: Arc<Ops>,
    pub router: Router,
    /// The data directory: `work/`, `state/`, `iac/` (kept binaries) and
    /// `bin/tofu` (the shipped `tofu`, 1.13.11).
    pub data: tempfile::TempDir,
}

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

impl Harness {
    /// Instance `test` on a Docker double of its own.
    pub fn new() -> Self {
        Self::with("test", Arc::default())
    }

    /// `demo/hello` with `main` and `feature`, `demo/web` with `main`,
    /// `feature` and `broken`, `demo/infra` with `main`; the demo stack on
    /// the IaC double runs each service in a container of `docker`.
    pub fn with(instance: &str, docker: Arc<FakeDocker>) -> Self {
        Self::with_config(instance, docker, CONFIG)
    }

    /// A fresh instance `test`: the config `config` (`{instance}` replaced)
    /// is the head of the control repository and nothing is approved (no
    /// `config/current`, nothing pending yet).
    pub fn fresh(config: &str) -> Self {
        let h = Self::with_config("test", Arc::default(), config);
        let current = sandcastle_core::control::CURRENT;
        let generation = h.store.get(current).unwrap().unwrap().generation;
        h.store.delete(current, generation).unwrap();
        h
    }

    /// The same with the config `config` (`{instance}` replaced).
    pub fn with_config(instance: &str, docker: Arc<FakeDocker>, config: &str) -> Self {
        Self::with_sources(instance, docker, SETTINGS, config)
    }

    /// The same with the instance settings `settings` and the config
    /// `config` (`{instance}` replaced in both): the config is the file of
    /// the settings' control repository at its default branch, which the
    /// GitHub double serves, read as `serve` reads it at its start.
    pub fn with_sources(
        instance: &str,
        docker: Arc<FakeDocker>,
        settings: &str,
        config: &str,
    ) -> Self {
        let clock = Arc::new(ManualClock::new(Duration::from_secs(1_800_000_000)));
        let gates = Arc::new(Gates::default());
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
        let settings = Settings::from_yaml(&settings.replace("{instance}", instance)).unwrap();
        let settings = Arc::new(settings);
        let store = Arc::new(GatedStore::default());
        let config = config.replace("{instance}", instance);
        let config = serve_config(&github, &*store, &settings, &config);
        // The demo stack is trusted, as if approved once; the trust tests use
        // other stack content.
        trust_stack(&*store, &github, &settings, &config, &sha("infra-main"));
        let executor = Arc::new(FakeExecutor::default());
        let faults = Faults::new();
        let images = Arc::new(FakeImages {
            docker: docker.clone(),
            instance: instance.into(),
            gates: gates.clone(),
            untagged: Default::default(),
        });
        let registry = Arc::new(FakeRegistry::new(instance, clock.clone()));
        *registry.faults.lock().unwrap() = faults.clone();
        let said = Arc::new(Mutex::new(Vec::new()));
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("bin")).unwrap();
        std::fs::write(data.path().join("bin/tofu"), exe("1.13.11", "shipped")).unwrap();
        let builder = Arc::new(FakeBuilder {
            instance: instance.into(),
            clock: clock.clone(),
            gates: gates.clone(),
            docker: docker.clone(),
            work: data.path().join("work"),
            builds: Default::default(),
            attempts: Default::default(),
            fail: Default::default(),
            launch: Default::default(),
            remote: Default::default(),
            version: Mutex::new("fake-builder 1".into()),
            finds: Default::default(),
            ids: Default::default(),
        });
        let iac = Arc::new(FakeIac {
            clock: clock.clone(),
            gates: gates.clone(),
            docker: docker.clone(),
            state_dir: data.path().join("state"),
            applies: Default::default(),
            destroys: Default::default(),
            fail: Default::default(),
            leave: Default::default(),
            destroy_fails: Default::default(),
            init: Default::default(),
            invalid: Default::default(),
            jobs: Mutex::new(vec!["hello_migrate".into()]),
            locks: Default::default(),
            generations: Default::default(),
            relock: Default::default(),
            invoked: Default::default(),
            unrecorded: Default::default(),
        });
        let ops = Ops::new(
            Providers {
                settings: settings.clone(),
                store: store.clone(),
                github: github.clone(),
                executor: executor.clone(),
                images: images.clone(),
                builder: builder.clone(),
                registry: registry.clone(),
                state: iac.clone(),
                clock: clock.clone(),
            },
            executor.process(),
        );
        let documents = Arc::new(FakeDocuments::default());
        let comments = Arc::new(FakeComments::default());
        comments.permit("demo/hello", "demo-agent", "write");
        comments.permit("demo/hello", "second-agent", "admin");
        let ops = ops
            .with_faults(faults.clone())
            .with_documents(documents.clone())
            .with_comments(comments.clone())
            .with_approvers(vec![APPROVER.into()]);
        let ops = Arc::new(ops.saying(saying(&said)));
        let targets = Arc::new(FakeTargets {
            clock: clock.clone(),
            docker: docker.clone(),
            answers: Default::default(),
            calls: Default::default(),
            takes: Default::default(),
            hang: Default::default(),
        });
        Self {
            instance: instance.into(),
            router: sandcastle_server::router(ops.clone(), KEY, None, Some(WEBHOOK_SECRET)),
            ops,
            builder,
            registry,
            jobs: Arc::new(FakeJobs {
                clock: clock.clone(),
                gates: gates.clone(),
                docker: docker.clone(),
                targets: targets.clone(),
                instance: instance.into(),
                runs: Default::default(),
                outputs: Default::default(),
            }),
            iac,
            releases: Default::default(),
            targets,
            documents,
            comments,
            docker,
            images,
            clock,
            store,
            gates,
            github,
            executor,
            settings,
            config,
            faults,
            said,
            data,
        }
    }

    /// Trusts the stack content of the commit `sha` of `demo/infra`, as an
    /// approval of it would.
    pub fn trust_stack(&self, sha: &str) {
        trust_stack(
            &*self.store,
            &self.github,
            &self.settings,
            &self.config,
            sha,
        );
    }

    /// Trusts the module of the service `svc` at its commit `sha`, as an
    /// approval of it would.
    pub fn trust_service(&self, svc: &str, sha: &str) {
        let (settings, config) = (&self.settings, &self.config);
        trust_service(&*self.store, &self.github, settings, config, svc, sha);
    }

    /// The config `config` (`{instance}` replaced) pushed and made current,
    /// as if approved: the next admission and the executions started from
    /// now on run on it.
    pub fn reconfigure(&self, config: &str) {
        let config = config.replace("{instance}", &self.instance);
        serve_config(&self.github, &*self.store, &self.settings, &config);
    }

    /// The shipped `tofu` the instance finds.
    pub fn shipped(&self) -> PathBuf {
        self.data.path().join("bin/tofu")
    }

    pub fn work(&self) -> PathBuf {
        self.data.path().join("work")
    }

    /// The execution `id` the Executor double started, run in the test's
    /// process.
    pub fn converge_as(&self, id: &str) -> Converge {
        Converge {
            settings: self.settings.clone(),
            store: self.store.clone(),
            github: self.github.clone(),
            builder: self.builder.clone(),
            registry: self.registry.clone(),
            iac: Arc::new(IacAs {
                iac: self.iac.clone(),
            }),
            binaries: Arc::new(Binaries {
                dir: self.data.path().join("iac"),
                source: self.settings.iac_releases.clone(),
                terraform_source: self.settings.terraform_releases.clone(),
                platform: "linux_amd64".into(),
                shipped: Some(self.shipped()),
                fetch: self.releases.clone(),
                clock: self.clock.clone(),
            }),
            jobs: self.jobs.clone(),
            remnants: Arc::new(FakeRemnants {
                docker: self.docker.clone(),
                instance: self.instance.clone(),
            }),
            prober: self.targets.clone(),
            clock: self.clock.clone(),
            work: self.work(),
            execution: id.into(),
            executor: self.executor.clone(),
            state: self.iac.clone(),
            faults: self.faults.clone(),
        }
    }

    /// The execution of the latest start, whatever its staging.
    pub fn converge(&self) -> Converge {
        let ids = self.executor.ids.lock().unwrap();
        self.converge_as(ids.last().expect("no execution was started"))
    }

    /// Runs the execution of the latest start of `name` to its end; then its
    /// process is gone.
    pub async fn run(&self, name: &str, seq: u64) -> ResultBlock {
        let id = self.executor.last(name);
        let result = self.converge_as(&id).run(name, seq).await;
        self.executor.kill(&id);
        result.unwrap()
    }

    /// Runs the execution of the latest start of `name` until it reaches the
    /// fault-injection `point`, and kills it there, as SIGKILL would. Returns
    /// its id.
    pub async fn crash_at(&self, point: &str, name: &str, seq: u64) -> String {
        let id = self.executor.last(name);
        let reached = self.faults.arm(point);
        let converge = self.converge_as(&id);
        tokio::select! {
            biased;
            _ = reached => {}
            r = converge.run(name, seq) => panic!("{name} ran to its end before {point}: {r:?}"),
        }
        self.executor.kill(&id);
        id
    }

    /// Runs `launch` (a command's admission or a reconciler pass) until it
    /// has launched an execution and before it records it, and stops it
    /// there for good (`after-launch`).
    pub async fn stop_after_launch<F: std::future::Future>(&self, launch: F) {
        let reached = self.faults.arm("after-launch");
        tokio::select! {
            biased;
            _ = reached => {}
            _ = launch => panic!("the launch was recorded before after-launch"),
        }
    }

    /// After [`Harness::stop_after_launch`]: its launcher (this `serve`) and
    /// the execution it launched of `name` die before either records it, as
    /// when `serve` is killed between the spawn and the rename of the launch
    /// record: the launch's mark stays, its record and its child are gone.
    pub fn lose_launch(&mut self, name: &str) {
        let journal = &self.store.dump()[&format!("journal/{name}")];
        let journal: Value = serde_json::from_slice(&journal.value).unwrap();
        assert_eq!(journal["lease"]["holder"], Value::Null, "{journal}");
        self.restart();
        self.executor
            .lose(journal["lease"]["key"].as_str().unwrap());
        self.executor.kill(&self.executor.last(name));
    }

    /// The execution of the latest start of `name`, run as a task of its
    /// own (to its end; then its process is gone): its id and its task.
    pub fn spawn_run(
        &self,
        name: &str,
        seq: u64,
    ) -> (String, tokio::task::JoinHandle<anyhow::Result<ResultBlock>>) {
        let id = self.executor.last(name);
        let (converge, executor) = (self.converge_as(&id), self.executor.clone());
        let (name, dead) = (name.to_owned(), id.clone());
        let task = tokio::spawn(async move {
            let result = converge.run(&name, seq).await;
            executor.kill(&dead);
            result
        });
        (id, task)
    }

    /// Runs `run` to its end, moving the clock a second on whenever a task
    /// sleeps on it (a waiting execution polls the Store on the clock).
    pub async fn driven<F: std::future::Future>(&self, run: F) -> F::Output {
        let mut run = std::pin::pin!(run);
        loop {
            tokio::select! {
                biased;
                out = &mut run => return out,
                () = self.clock.until_sleeping(1) => self.advance(1),
            }
        }
    }

    /// Starts the background work `serve` runs (the receipts pass at its
    /// start, then the tick of receipts and expiry), on this harness's clock.
    pub fn serve_background(&self) -> tokio::task::JoinHandle<()> {
        let ops = self.ops.clone();
        tokio::spawn(async move { ops.background().await })
    }

    /// A new `serve` over the same Store, GitHub, Executor and clock: the
    /// harness's Ops and router are replaced, the old process is dead (its
    /// Ops live on only where a test kept them).
    pub fn restart(&mut self) {
        self.executor.kill(&self.ops.me);
        self.ops = Arc::new(self.new_ops());
        self.router = sandcastle_server::router(self.ops.clone(), KEY, None, Some(WEBHOOK_SECRET));
    }

    /// The router of a `serve` on the same Store, GitHub, Executor and clock
    /// with the harness's settings, the config `config` (`{instance}`
    /// replaced) made current for every `serve` of the Store, and the key
    /// `key`; its lines go to `said` too.
    pub fn router_with(&self, config: &str, key: &[u8]) -> Router {
        let config = config.replace("{instance}", &self.instance);
        serve_config(&self.github, &*self.store, &self.settings, &config);
        self.router_from(&self.settings, key)
    }

    /// The router of a `serve` with the instance settings `settings`
    /// (`{instance}` replaced) and the key `key`, on the config current in
    /// the Store.
    pub fn settings_with(&self, settings: &str, key: &[u8]) -> Router {
        let settings = settings.replace("{instance}", &self.instance);
        let settings = Settings::from_yaml(&settings).unwrap();
        self.router_from(&settings, key)
    }

    fn router_from(&self, settings: &Settings, key: &[u8]) -> Router {
        let ops = Ops::new(
            Providers {
                settings: Arc::new(settings.clone()),
                store: self.store.clone(),
                github: self.github.clone(),
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.builder.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        let ops = ops
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .saying(saying(&self.said));
        sandcastle_server::router(Arc::new(ops), key, None, Some(WEBHOOK_SECRET))
    }

    /// Another `serve` (or `sandcastle reconcile`) on the same Store, GitHub,
    /// Executor and clock, with the same fault-injection points.
    pub fn new_ops(&self) -> Ops {
        let ops = Ops::new(
            Providers {
                settings: self.settings.clone(),
                store: self.store.clone(),
                github: self.github.clone(),
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.builder.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        ops.with_faults(self.faults.clone())
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .saying(saying(&self.said))
    }

    /// The lines reclamations wrote so far.
    pub fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }

    /// With the background work sleeping: one interval passes, and the tick
    /// runs and sleeps again.
    pub async fn tick(&self) {
        self.clock.until_sleeping(1).await;
        self.advance(INTERVAL);
        self.clock.until_sleeping(1).await;
    }

    /// Creates a staging and runs its execution to `ready`.
    pub async fn ready(&self, name: &str, overrides: Value) -> ResultBlock {
        let handle = self.create(name, overrides).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        let result = self.run(name, seq).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        result
    }

    /// Destroys a staging over MCP and runs the `down` to its end.
    pub async fn destroyed(&self, name: &str) -> ResultBlock {
        let handle = self.destroy(name).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        self.run(name, seq).await;
        block(self.wait(name, seq, 0).await.unwrap())
    }

    pub async fn send(&self, request: Request<Body>) -> (u16, String) {
        send(self.router.clone(), request).await
    }

    /// A tool call over MCP: `Ok(structured result)` or `Err(error text)`.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        call(self.router.clone(), tool, arguments).await
    }

    pub async fn create(&self, name: &str, overrides: Value) -> Result<Value, String> {
        self.call(
            "create_staging",
            json!({"name": name, "overrides": overrides}),
        )
        .await
    }

    /// A create with a request id, over MCP.
    pub async fn create_with(
        &self,
        id: &str,
        name: &str,
        overrides: Value,
    ) -> Result<Value, String> {
        let arguments = json!({"name": name, "overrides": overrides, "request_id": id});
        self.call("create_staging", arguments).await
    }

    /// A destroy with a request id, over MCP.
    pub async fn destroy_with(&self, id: &str, name: &str) -> Result<Value, String> {
        let arguments = json!({"name": name, "request_id": id});
        self.call("destroy_staging", arguments).await
    }

    /// The record `receipts/<id>`.
    pub fn receipt(&self, id: &str) -> Value {
        let record = &self.store.dump()[&format!("receipts/{id}")];
        serde_json::from_slice(&record.value).unwrap()
    }

    pub async fn get(&self, name: &str) -> Result<Value, String> {
        self.call("get_staging", json!({"name": name})).await
    }

    pub async fn destroy(&self, name: &str) -> Result<Value, String> {
        self.call("destroy_staging", json!({"name": name})).await
    }

    pub async fn list(&self) -> Result<Value, String> {
        self.call("list_stagings", json!({})).await
    }

    /// The current seq of a staging, from `get_staging`.
    pub async fn seq(&self, name: &str) -> u64 {
        block(self.get(name).await.unwrap()).seq
    }

    pub async fn wait(&self, name: &str, seq: u64, timeout: u64) -> Result<Value, String> {
        self.call(
            "wait_staging",
            json!({"name": name, "seq": seq, "timeout_seconds": timeout}),
        )
        .await
    }

    pub async fn logs(&self, name: &str, seq: u64) -> Result<Value, String> {
        self.call("get_staging_logs", json!({"name": name, "seq": seq}))
            .await
    }

    /// `POST /v1/approvals/{id}` with a token of `login`: the status and
    /// the JSON answer.
    pub async fn approve_as(&self, login: &str, id: &str) -> (u16, Value) {
        let token = token_for(KEY, login, BASE, 4_000_000_000);
        let request = Request::post(format!("/v1/approvals/{id}"))
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let (status, body) = self.send(request).await;
        (status, serde_json::from_str(&body).unwrap())
    }

    /// Points `demo/infra`'s `main` at the commit `sha(seed)`, whose stack
    /// content (naming the commit) no approval has trusted; its SHA.
    pub fn change_stack(&self, seed: &str) -> String {
        let commit = sha(seed);
        self.github.set_branch("demo/infra", "main", &commit);
        commit
    }

    /// GETs a link without a token: its status, content type and body.
    pub async fn open(&self, link: &str) -> (u16, String, String) {
        let path = link
            .strip_prefix(BASE)
            .unwrap_or_else(|| panic!("{link} is not under {BASE}"));
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .map_or(String::new(), |v| v.to_str().unwrap().to_owned());
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            content_type,
            String::from_utf8(body.to_vec()).unwrap(),
        )
    }

    pub fn advance(&self, secs: u64) {
        self.clock.advance(Duration::from_secs(secs));
    }

    pub fn now(&self) -> Duration {
        self.clock.now()
    }
}

pub async fn send(router: Router, request: Request<Body>) -> (u16, String) {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// A tool call over MCP on `router`, for a task of its own: `Ok(structured
/// result)` or `Err(error text)`.
pub async fn call(router: Router, tool: &str, arguments: Value) -> Result<Value, String> {
    call_as(router, &TOKEN, tool, arguments).await
}

/// A tool call over MCP on `router` with the bearer `token`.
pub async fn call_as(
    router: Router,
    token: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value, String> {
    let params = json!({"name": tool, "arguments": arguments});
    let (status, body) = send(router, mcp(Some(token), "tools/call", params)).await;
    assert_eq!(status, 200, "{body}");
    let result = &rpc_result(&body)["result"];
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    if result["isError"] == true {
        Err(text.to_owned())
    } else {
        Ok(result["structuredContent"].clone())
    }
}

/// The JSON-RPC message of an MCP answer, sent as JSON or as one SSE event.
pub fn rpc_result(body: &str) -> Value {
    let json = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .rfind(|data| data.starts_with('{'))
        .unwrap_or(body);
    serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}: {body}"))
}

/// A request of an MCP 2026-07-28 client: stateless, with the protocol
/// version, client info and method in `_meta` and the headers.
pub fn mcp(token: Option<&str>, method: &str, params: Value) -> Request<Body> {
    let mut params = params;
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mut request = Request::post("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params["name"].as_str() {
        request = request.header("mcp-name", name);
    }
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    request.body(Body::from(body.to_string())).unwrap()
}

/// A handle without its request id, which the server made.
pub fn without_id(mut handle: Value) -> Value {
    handle.as_object_mut().unwrap().remove("request_id");
    handle
}

pub fn block(value: Value) -> ResultBlock {
    serde_json::from_value(value).unwrap()
}

/// Ticks the expiry check until the clock reaches `at`, asserting before each
/// tick that `name` is still at `seq` and nothing else started.
pub async fn ticks_until(h: &Harness, at: u64, name: &str, seq: u64) {
    let starts = h.executor.starts().len();
    while h.now().as_secs() < at {
        assert_eq!(h.seq(name).await, seq);
        assert_eq!(h.executor.starts().len(), starts);
        h.tick().await;
    }
}

/// The last event of a seq's events log.
pub async fn last_event(h: &Harness, name: &str, seq: u64) -> Value {
    let logs = h.logs(name, seq).await.unwrap();
    logs["events"].as_array().unwrap().last().unwrap().clone()
}

/// An `issue_comment` `created` of comment `id` by demo-agent with `body` on
/// issue `number` of `repo`, in GitHub's shape.
pub fn comment_event(id: u64, repo: &str, number: u64, body: &str) -> Value {
    let user = json!({"login": "demo-agent", "id": 1, "type": "User"});
    json!({
        "action": "created",
        "issue": {"number": number, "title": "An issue", "state": "open", "user": user},
        "comment": {"id": id, "body": body, "user": user},
        "repository": {"full_name": repo, "name": repo.split('/').nth(1)},
        "sender": user,
        "installation": {"id": 1},
    })
}

/// Delivers `event` to `router`'s webhook signed with the harness's
/// secret, as GitHub does: the status.
pub async fn deliver_to(router: Router, event: &Value) -> u16 {
    let body = serde_json::to_vec(event).unwrap();
    let signed = sandcastle_core::webhook::signature(WEBHOOK_SECRET.as_bytes(), &body);
    let request = Request::post(sandcastle_server::WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "issue_comment")
        .header("x-hub-signature-256", signed)
        .body(Body::from(body))
        .unwrap();
    send(router, request).await.0
}
