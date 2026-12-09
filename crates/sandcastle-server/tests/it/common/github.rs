//! The GitHub double: repositories, branches, commits and pull requests,
//! the App's user authorization, and the `GitHub` trait as it answers it.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::providers::{GitHub, Issue, OpenPull, PullFile, PullHead, PullRevision};

use super::{CONTROL_REPO, Gates};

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
    pub branches: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
    /// The default branch of a repository, where it is not `main`.
    pub defaults: Mutex<BTreeMap<String, String>>,
    /// Each repository's pull requests: number → head SHA, whether the
    /// head lives in a fork, and its state (`open`, `closed`, `merged`).
    pub pulls: Mutex<BTreeMap<(String, u64), Pull>>,
    /// Each repository's issues (PRs are issues too: [`Self::pulls`]).
    pub issues: Mutex<BTreeSet<(String, u64)>>,
    /// The issues closed (a PR's state is its own, [`Self::pulls`]).
    pub closed: Mutex<BTreeSet<(String, u64)>>,
    /// Each PR's body, where it has one.
    pub bodies: Mutex<BTreeMap<(String, u64), String>>,
    /// The repositories whose open PRs cannot be listed, and the issues
    /// that cannot be read, as when GitHub errors on that call alone.
    pub list_fails: Mutex<BTreeSet<String>>,
    pub issue_fails: Mutex<BTreeSet<(String, u64)>>,
    /// The branch lookups that fail (repository, branch), as when GitHub
    /// errors on that call alone.
    pub branch_fails: Mutex<BTreeSet<(String, String)>>,
    /// Every commit set: its repository and SHA.
    pub(super) commits: Mutex<Vec<(String, String)>>,
    /// Each commit's tree: path → contents and exec bit.
    pub(super) trees: Mutex<BTreeMap<String, Tree>>,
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
    /// The repositories it may read, as a client holding a token minted for
    /// them; none: every one, as the App.
    pub covered: Mutex<Option<Vec<String>>>,
    /// Heads a PR moves to while its files are read, one per read: the
    /// repository, the PR and the new head's SHA (a push meanwhile).
    pub moves: Mutex<Vec<(String, u64, String)>>,
    /// Commits a repository's default branch moves to while a PR's files
    /// are read, one per read: the repository and the commit's SHA.
    pub base_moves: Mutex<Vec<(String, String)>>,
    /// Each commit set on another branch: the default branch's commit then,
    /// where it forked from (a PR's files are counted from it).
    pub(super) forked: Mutex<BTreeMap<String, String>>,
}

/// GitHub's web base the double answers as, and its App's client id and
/// client secret (the secret stays in the adapter: the core never gets it).
pub const GITHUB_WEB: &str = "https://github.test";
pub const GITHUB_APP_ID: &str = "Iv23.test-app";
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
        let default = self.default_of(repo);
        let mut all = self.branches.lock().unwrap();
        let branches = all.entry(repo.into()).or_default();
        if let Some(tip) = branches.get(&default).filter(|_| branch != default) {
            self.forked.lock().unwrap().insert(sha.into(), tip.clone());
        }
        branches.insert(branch.into(), sha.into());
        self.commits.lock().unwrap().push((repo.into(), sha.into()));
        self.trees.lock().unwrap().insert(sha.into(), tree);
        drop(all);
    }

    /// Opens pull request `number` of `repo`, or moves its head, to the
    /// commit `sha` (a fork's head need be no commit of `repo`).
    pub fn set_pull(&self, repo: &str, number: u64, sha: &str, fork: bool) {
        let mut pulls = self.pulls.lock().unwrap();
        let key = (repo.to_owned(), number);
        let branch = pulls.get(&key).map(|p| p.3.clone());
        let branch = branch.unwrap_or_else(|| format!("pull-{number}"));
        pulls.insert(key, (sha.into(), fork, "open", branch));
        drop(pulls);
    }

    /// The default branch of `repo`, as `default_branch` answers it.
    pub fn default_of(&self, repo: &str) -> String {
        let default = self.defaults.lock().unwrap().get(repo).cloned();
        default.unwrap_or_else(|| "main".into())
    }

    /// The tree of the commit `sha`.
    pub fn tree(&self, sha: &str) -> Tree {
        self.trees.lock().unwrap()[sha].clone()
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
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        anyhow::ensure!(
            self.branches.lock().unwrap().contains_key(repo),
            "404 {repo}"
        );
        Ok(self.default_of(repo))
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
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        let pulls = self.pulls.lock().unwrap();
        let pull = pulls.get(&(repo.to_owned(), number)).cloned();
        let branches = self.branches.lock().unwrap();
        let head = pull.map(|(sha, fork, _state, branch)| {
            // a same-repository head is its branch as it is now
            let tip = branches.get(repo).and_then(|b| b.get(&branch));
            let sha = tip.filter(|_| !fork).cloned().unwrap_or(sha);
            PullHead { sha, fork, branch }
        });
        drop(pulls);
        drop(branches);
        Ok(head)
    }

    async fn pull_revision(&self, repo: &str, n: u64) -> anyhow::Result<Option<PullRevision>> {
        let head = self.pull_request(repo, n).await?;
        Ok(head.map(|head| self.revision(repo, &head)))
    }

    async fn pull_files(&self, repo: &str, number: u64) -> anyhow::Result<Vec<PullFile>> {
        let head = self.pull_request(repo, number).await?;
        let head = head.ok_or_else(|| anyhow::anyhow!("404 {repo} pulls/{number}"))?;
        Ok(self.files(repo, number, &head))
    }

    /// An issue set, or a PR's number (a PR is an issue too), as GitHub's
    /// `issues/{n}` answers, open unless closed (a merged PR is closed);
    /// none for any other number. Held by `gates` at (`issue`,
    /// `<repo>#<number>`).
    async fn issue(&self, repo: &str, number: u64) -> anyhow::Result<Option<Issue>> {
        self.count(repo);
        self.gates.pass("issue", &format!("{repo}#{number}")).await;
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        let key = (repo.to_owned(), number);
        if self.issue_fails.lock().unwrap().contains(&key) {
            anyhow::bail!("502 Bad Gateway: GET {repo} issues/{number}");
        }
        if let Some(pull) = self.pulls.lock().unwrap().get(&key) {
            let open = pull.2 == "open";
            return Ok(Some(Issue { pull: true, open }));
        }
        let open = !self.closed.lock().unwrap().contains(&key);
        let issue = self.issues.lock().unwrap().contains(&key);
        Ok(issue.then_some(Issue { pull: false, open }))
    }

    /// The open PRs of `repo`, as GitHub lists them (every page), heads as
    /// [`Self::pull_request`] reads them. Held by `gates` at (`pulls`,
    /// `repo`).
    async fn open_pulls(&self, repo: &str) -> anyhow::Result<Vec<OpenPull>> {
        self.count(repo);
        self.gates.pass("pulls", repo).await;
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        if self.list_fails.lock().unwrap().contains(repo) {
            anyhow::bail!("502 Bad Gateway: GET {repo} pulls");
        }
        Ok(self.listed(repo))
    }

    /// A branch only: never a commit SHA, nor a prefix of one.
    async fn branch(&self, repo: &str, name: &str) -> anyhow::Result<Option<String>> {
        self.count(repo);
        let asked = (repo.to_owned(), format!("branch {name}"));
        self.resolves.lock().unwrap().push(asked);
        self.gates.pass("resolve", repo).await;
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        let failing = (repo.to_owned(), name.to_owned());
        if self.branch_fails.lock().unwrap().contains(&failing) {
            anyhow::bail!("502 Bad Gateway: GET {repo} branches/{name}");
        }
        let branches = self.branches.lock().unwrap();
        let found = branches.get(repo).and_then(|b| b.get(name)).cloned();
        drop(branches);
        Ok(found)
    }

    async fn resolve(&self, repo: &str, reference: &str) -> anyhow::Result<Option<String>> {
        self.count(repo);
        let asked = (repo.to_owned(), reference.to_owned());
        self.resolves.lock().unwrap().push(asked);
        self.gates.pass("resolve", repo).await;
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        let branches = self.branches.lock().unwrap();
        let Some(tips) = branches.get(repo) else {
            return Ok(None);
        };
        let tip = tips.get(reference).cloned();
        drop(branches);
        if tip.is_some() {
            return Ok(tip);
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
        use std::os::unix::fs::PermissionsExt;
        self.count(repo);
        let fetch_fails = self.fetch_fails.lock().unwrap().clone();
        if let Some(message) = fetch_fails {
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
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
            anyhow::bail!(message);
        }
        let commits = self.commits.lock().unwrap();
        if !commits.iter().any(|(r, c)| r == repo && c == sha) {
            return Ok(None);
        }
        let trees = self.trees.lock().unwrap();
        let file = trees.get(sha).and_then(|tree| tree.get(path));
        let bytes = file.map(|(text, _)| text.clone().into_bytes());
        drop(trees);
        drop(commits);
        Ok(bytes)
    }

    /// The account of a known token; GitHub refuses any other (401).
    async fn user(&self, token: &str) -> anyhow::Result<Option<String>> {
        *self.calls.lock().unwrap() += 1;
        self.asked.lock().unwrap().push(token.into());
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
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
        let down = self.down.lock().unwrap().clone();
        if let Some(message) = down {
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

    fn covers(&self, repos: &[String]) -> bool {
        let covered = self.covered.lock().unwrap();
        covered
            .as_ref()
            .is_none_or(|c| repos.iter().all(|r| c.contains(r)))
    }
}
