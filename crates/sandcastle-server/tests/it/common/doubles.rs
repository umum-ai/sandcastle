//! What only this crate's tests use of the doubles of the harness: the
//! constants and helpers of their stagings, and the doubles' controls the CLI's
//! tests never touch.

use std::collections::BTreeMap;

use sandcastle_core::{
    binaries, config::Config, providers::Attempt, staging::ResultBlock, store::Versioned, trust,
};
use serde_json::Value;
use tokio::sync::oneshot;

use super::shared::{
    Built, CONFIG, Call, FakeBuilder, FakeComments, FakeDocker, FakeDocuments, FakeExecutor,
    FakeGitHub, FakeJobs, FakeRegistry, FakeReleases, FakeTargets, Fetched, GatedStore, Gates,
    Harness, Trap, query_of, stack_closure,
};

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

pub const TTL: u64 = 120;

pub const INTERVAL: u64 = 30;

pub const GITHUB_APP_SECRET: &str = "the-test-apps-client-secret-0123";

/// The digest of the stack component of the commit `sha`, as the trust
/// check computes it.
pub fn stack_digest(github: &FakeGitHub, config: &Config, sha: &str) -> String {
    trust::digest(trust::STACK, &stack_closure(github, config, sha))
}

/// Where a fresh daemon double publishes the first staging's services.
pub const HELLO_URL: &str = "http://localhost:49153";

pub const HELLO_PROBE: &str = "http://localhost:49153/";

pub const WEB_URL: &str = "http://localhost:49154";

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

impl FakeComments {
    /// Holds the next post until the sender is used or dropped.
    pub fn hold(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.held.lock().unwrap() = Some(rx);
        tx
    }

    /// GitHub makes the held post whose caller stopped waiting for its
    /// answer: its comment shows now. Its id.
    pub fn land(&self) -> u64 {
        let (repo, number, body) = self.waiting.lock().unwrap().take().expect("a held post");
        self.add(&repo, number, &body)
    }
}

impl FakeDocuments {
    pub fn serve(&self, url: &str, answer: Fetched) {
        self.answers.lock().unwrap().insert(url.into(), answer);
    }
}

impl FakeGitHub {
    /// Makes `branch` the default branch of `repo`.
    pub fn set_default_branch(&self, repo: &str, branch: &str) {
        let mut defaults = self.defaults.lock().unwrap();
        defaults.insert(repo.into(), branch.into());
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

    /// Deletes a branch; its commits stay.
    pub fn remove_branch(&self, repo: &str, branch: &str) {
        let mut branches = self.branches.lock().unwrap();
        branches.get_mut(repo).unwrap().remove(branch);
    }

    pub fn branch(&self, repo: &str, branch: &str) -> String {
        self.branches.lock().unwrap()[repo][branch].clone()
    }

    /// The person cancels at `url`: back with `error=access_denied` and the
    /// state, as GitHub sends it.
    pub fn deny(url: &str) -> String {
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

impl FakeExecutor {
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

impl Gates {
    /// Holds the next run of `step` for `name`; sending on the returned
    /// channel lets it go on.
    pub fn hold(&self, step: &str, name: &str) -> oneshot::Sender<()> {
        let (release, wait) = oneshot::channel();
        let key = (step.to_owned(), name.to_owned());
        self.holds.lock().unwrap().insert(key, wait);
        release
    }
}

impl GatedStore {
    /// Every call on a key (or a listed prefix) `when` accepts fails from
    /// now on, until [`GatedStore::heal`].
    pub fn fail(&self, when: impl Fn(&str) -> bool + Send + Sync + 'static) {
        *self.failing.lock().unwrap() = Some(Box::new(when));
    }

    pub fn heal(&self) {
        *self.failing.lock().unwrap() = None;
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
        let Some(Attempt::Finished { log, .. }) = attempts.get_mut(attempt) else {
            panic!("{attempt} is not finished");
        };
        *log = None;
        drop(attempts);
    }

    fn built(&self, attempt: &str) -> Built {
        let builds = self.builds.lock().unwrap();
        let built = builds.iter().find(|b| b.request.attempt == attempt);
        let built = built
            .unwrap_or_else(|| panic!("no attempt {attempt}"))
            .clone();
        drop(builds);
        built
    }
}

impl FakeRegistry {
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
        drop(stored);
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

    /// The manifest deletes landed so far, as logged.
    pub fn deletes(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        let deletes = log
            .iter()
            .filter(|l| {
                !l.starts_with("pushed ") && !l.starts_with("refused ") && !l.contains(" blob ")
            })
            .cloned()
            .collect();
        drop(log);
        deletes
    }

    /// The blob deletes landed so far, as logged.
    pub fn blob_deletes(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.iter()
            .filter(|l| l.contains(" blob "))
            .cloned()
            .collect()
    }

    /// Whether the blob `digest` is fetchable in the repository of `inc`.
    pub fn has_blob(&self, inc: &str, digest: &str) -> bool {
        self.repo(inc).blobs.contains(digest)
    }

    /// The blobs, layer and config, the manifest `digest` of `inc` names.
    pub fn blobs_of(&self, inc: &str, digest: &str) -> [String; 2] {
        self.repo(inc).manifests[digest].clone()
    }
}

impl FakeDocker {
    /// Whether the daemon holds the image `id`.
    pub fn holds(&self, id: &str) -> bool {
        self.images.lock().unwrap().contains_key(id)
    }

    pub fn remove(&self, name: &str) {
        self.containers.lock().unwrap().retain(|c| c.name != name);
    }

    /// `docker rename`: the container keeps its id.
    pub fn rename(&self, name: &str, to: &str) {
        let mut containers = self.containers.lock().unwrap();
        let c = containers.iter_mut().find(|c| c.name == name).unwrap();
        c.name = to.into();
        drop(containers);
    }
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

impl FakeTargets {
    pub fn answer(&self, url: &str, status: u16, body: &str) {
        let answer = (status, body.to_owned());
        self.answers.lock().unwrap().insert(url.into(), answer);
    }
}
