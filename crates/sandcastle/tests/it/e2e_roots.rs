//! What the end-to-end tests of roots put back (`examples/e2e/restore.rs`),
//! on the fake GitHub and the states of both stands: the example's branches,
//! the roots' states and an open pull request, after a test that merged,
//! after one that failed past its first apply, and after one killed midway;
//! and what they leave alone: the roots while someone else holds one.

#[path = "../../examples/e2e/github.rs"]
mod github;
#[path = "../../examples/e2e/restore.rs"]
mod restore;

use std::{
    collections::BTreeMap,
    future::ready,
    path::Path,
    sync::{Arc, Mutex},
};

use reqwest::Method;
use sandcastle_core::clock::SystemClock;
use sandcastle_gcp::{credentials::Credentials, double::Google, storage::GcsStore};
use sandcastle_local::fake_github::{Repos, USERS, router};
use serde_json::{Value, json};

use crate::gcp_world::{
    AGENT, APPROVER,
    roots::{NETWORK as NETWORK_ONLY, Roots},
};
use github::GitHub;
use restore::{BRANCH, Example, REPO, Sandcastle, States, open, open_pull, push, unmergeable};

const NETWORK: &str = "roots/network/main.tf";
const APP: &str = "roots/app/main.tf";

/// The fake GitHub serving the example as a stand writes it: `linked`, each
/// file a link to one beside the repositories, as the Google Cloud stand's
/// image links them to mounted secrets.
async fn served(dir: &Path, linked: bool) -> GitHub {
    let repo = dir.join(REPO);
    for (branch, change) in [("main", ""), (BRANCH, ", changed")] {
        for file in [NETWORK, APP] {
            let secret = dir.with_file_name(format!("{branch}-{}", file.replace('/', "-")));
            let file = repo.join(branch).join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let written = if linked { &secret } else { &file };
            std::fs::write(written, format!("a root{change}\n")).unwrap();
            if linked {
                std::os::unix::fs::symlink(&secret, &file).unwrap();
            }
        }
    }
    std::fs::write(repo.join(BRANCH).join(".base"), "main\n").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = router(Repos::load(dir).unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    GitHub {
        http: reqwest::Client::new(),
        url,
        token: USERS[0].1.into(),
        credential: None,
    }
}

/// A pull request's hold of `network` until it is released, and its head when
/// its apply was admitted.
struct Hold {
    number: u64,
    head: Value,
}

/// Sandcastle beside a fake GitHub alone.
struct Held<'a> {
    github: &'a GitHub,
    hold: Mutex<Option<Hold>>,
    /// What the apply writes as it ends.
    ends: &'a (dyn Fn() + Sync),
}

impl Sandcastle for Held<'_> {
    fn status(&self, number: u64) -> impl Future<Output = anyhow::Result<Option<Value>>> + Send {
        let hold = self.hold.lock().unwrap().as_ref().map(|h| h.number);
        ready(Ok((hold == Some(number)).then(|| {
            json!({"roots": [
                {"root": "network", "holder": format!("{REPO}#{number}")},
                {"root": "app", "holder": null},
            ]})
        })))
    }

    async fn release(&self, root: &str) -> anyhow::Result<()> {
        assert_eq!(root, "network");
        let hold = self.hold.lock().unwrap().take().expect("a hold");
        // after the push that voids what was approved
        let now = pull(self.github, hold.number).await;
        assert_ne!(now["head"]["sha"], hold.head);
        (self.ends)();
        Ok(())
    }
}

/// The product on its doubles, whose holds nobody may end.
impl Sandcastle for Roots {
    async fn status(&self, number: u64) -> anyhow::Result<Option<Value>> {
        let path = format!("/v1/roots/{REPO}/{number}");
        let (status, body) = self.asked("GET", &path, APPROVER).await;
        Ok((status == 200).then_some(body))
    }

    fn release(&self, root: &str) -> impl Future<Output = anyhow::Result<()>> + Send {
        ready(Err(anyhow::anyhow!("{root} was to be released")))
    }
}

/// The texts of `main` and of the pull request's branch.
async fn branches(github: &GitHub) -> Vec<Option<String>> {
    let mut texts = Vec::new();
    for branch in ["main", BRANCH] {
        for file in [NETWORK, APP, "greeting.txt"] {
            texts.push(github.file(REPO, branch, file).await.unwrap());
        }
    }
    texts
}

/// What a test does first: its own texts pushed, and the push delivered.
async fn changed(github: &GitHub) -> u64 {
    let text = |root: &str| Some(format!("{root}, changed by a run\n"));
    let files = BTreeMap::from([(NETWORK.into(), text("a")), (APP.into(), text("b"))]);
    push(github, BRANCH, &files).await.unwrap();
    let number = open_pull(github).await.unwrap().unwrap();
    let path = format!("/_stand/repos/{REPO}/pulls/{number}/push");
    github.call(Method::POST, &path, None).await.unwrap();
    number
}

async fn pull(github: &GitHub, number: u64) -> Value {
    let path = format!("/repos/{REPO}/pulls/{number}");
    github.call(Method::GET, &path, None).await.unwrap().json()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_roots_put_back_what_a_merge_changed() {
    for linked in [false, true] {
        puts_back_a_merge(linked).await;
    }
}

async fn puts_back_a_merge(linked: bool) {
    let dir = tempfile::tempdir().unwrap();
    let github = served(&dir.path().join("repos"), linked).await;
    let states = dir.path().join("states");
    std::fs::create_dir(&states).unwrap();
    std::fs::write(states.join("network.tfstate"), "applied before").unwrap();
    open(&github).await.unwrap();
    let before = branches(&github).await;
    let example = Example {
        github: &github,
        sandcastle: &Held {
            github: &github,
            hold: Mutex::default(),
            ends: &|| {},
        },
        states: States::Files(states.clone()),
        armed: Some(dir.path().join("armed")),
        kept: dir.path().join("kept.json"),
    };

    example.begin().await.unwrap();
    let merged = changed(&github).await;
    let path = format!("/_stand/repos/{REPO}/pulls/{merged}/merge");
    let body = r#"{"merge_method": "merge"}"#.to_owned();
    let body = Some(("application/json", body));
    github.call(Method::POST, &path, body).await.unwrap();
    for file in ["network.tfstate", "network.tfstate.backup", "app.tfstate"] {
        std::fs::write(states.join(file), "applied by the run").unwrap();
    }
    let after = branches(&github).await;
    assert!(after.iter().zip(&before).all(|(a, b)| a != b), "{after:?}");
    example.put_back().await.unwrap();

    assert_eq!(branches(&github).await, before);
    let left: Vec<_> = std::fs::read_dir(&states).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
    let state = std::fs::read_to_string(states.join("network.tfstate")).unwrap();
    assert_eq!(state, "applied before");
    assert_eq!(pull(&github, merged).await["merged"], true);
    let next = open_pull(&github).await.unwrap().unwrap();
    assert_ne!(next, merged);

    // a later run goes the same way on the same stand
    example.begin().await.unwrap();
    assert_eq!(changed(&github).await, next);
    let again = pull(&github, next).await;
    assert_eq!(again["mergeable"], true, "linked: {linked}");
    example.put_back().await.unwrap();

    // a slow apply someone armed is not the test's to take
    std::fs::write(dir.path().join("armed"), "").unwrap();
    let refused = example.begin().await.unwrap_err().to_string();
    assert!(refused.contains("armed the slow apply"), "{refused}");
    assert!(dir.path().join("armed").exists() && !example.kept.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_roots_put_back_what_a_failed_or_killed_run_changed() {
    let dir = tempfile::tempdir().unwrap();
    let github = served(&dir.path().join("repos"), false).await;
    let google = Arc::new(Google::default());
    google.accept("ya29.e2e");
    google.bucket("states");
    let base = google.clone().serve().await;
    let credentials = Credentials::fixed("ya29.e2e", Arc::new(SystemClock));
    // each run is a process of its own: only the file outlives it
    let credentials = Arc::new(credentials);
    let state = "network/default.tfstate";
    let held = Held {
        github: &github,
        hold: Mutex::default(),
        // before the states are put back, or this one would stay
        ends: &|| {
            google.put("states", state, b"applied by the run", None);
        },
    };
    let run = || Example {
        github: &github,
        sandcastle: &held,
        states: States::Bucket(GcsStore::new(&base, "states", credentials.clone())),
        armed: None,
        kept: dir.path().join("kept.json"),
    };
    let used = open(&github).await.unwrap();
    let before = branches(&github).await;
    run().put_back().await.unwrap();
    assert_eq!(open_pull(&github).await.unwrap(), Some(used));

    run().begin().await.unwrap();
    assert_eq!(changed(&github).await, used);
    google.put("states", "network/default.tflock", b"a dead run's", None);
    *held.hold.lock().unwrap() = Some(Hold {
        number: used,
        head: pull(&github, used).await["head"]["sha"].clone(),
    });
    run().put_back().await.unwrap();
    assert!(held.hold.lock().unwrap().is_none());

    assert_eq!(branches(&github).await, before);
    for name in [state, "network/default.tflock"] {
        assert_eq!(google.object("states", name), None, "{name}");
    }
    assert_eq!(pull(&github, used).await["state"], "closed");
    let next = open_pull(&github).await.unwrap().unwrap();
    assert_ne!(next, used);
    assert_eq!(pull(&github, next).await["mergeable"], true);
}

/// Someone's pull request of `network` alone, applied on the stand before the
/// test or while what it found is kept: no test ends that apply or takes that
/// hold, or writes under them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_roots_leave_alone_what_someone_else_holds() {
    let roots = Roots::quiet().await;
    let dir = tempfile::tempdir().unwrap();
    let github = GitHub {
        http: reqwest::Client::new(),
        url: roots.stand.settings.github.url.clone(),
        token: AGENT.into(),
        credential: None,
    };
    let example = Example {
        github: &github,
        sandcastle: &roots,
        states: States::Files(dir.path().into()),
        armed: None,
        kept: dir.path().join("kept.json"),
    };
    example.begin().await.unwrap();
    let kept = std::fs::read(&example.kept).unwrap();
    let n = roots.open(NETWORK_ONLY).await;
    let set = roots.planned(n).await;
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;

    let before = branches(&github).await;
    for state in ["applying", "apply_interrupted"] {
        if state == "apply_interrupted" {
            roots.killed_in(&apply, "apply").await;
            roots.stale();
            roots.pass().await;
        }
        std::fs::write(&example.kept, &kept).unwrap();
        let cleanup = example.put_back().await.unwrap_err();
        assert!(example.kept.exists());
        std::fs::remove_file(&example.kept).unwrap();
        let startup = example.begin().await.unwrap_err();
        assert!(!example.kept.exists());

        let holder = format!("{REPO}#{n}");
        for refused in [cleanup, startup] {
            let refused = refused.to_string();
            assert!(
                refused.contains(&format!("{holder} holds network")),
                "{refused}"
            );
        }
        assert_eq!(roots.states(n).await, [format!("network: {state}")]);
        assert_eq!(roots.status(n).await["roots"][0]["holder"], holder);
        assert_eq!(branches(&github).await, before);
    }
}

/// The reply that ends a wait for a plan: of a pull request whose approval
/// Sandcastle found unmergeable, not of one that waits for its approval or
/// whose reply an earlier approval left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_roots_read_from_the_reply_that_a_pull_request_cannot_be_merged() {
    let roots = Roots::quiet().await;
    let github = GitHub {
        http: reqwest::Client::new(),
        url: roots.stand.settings.github.url.clone(),
        token: AGENT.into(),
        credential: None,
    };
    let other = BTreeMap::from([(NETWORK.into(), Some("otherwise\n".into()))]);
    push(&github, "main", &other).await.unwrap();
    let n = roots.open(NETWORK_ONLY).await;
    let waiting = roots.status(n).await;
    assert_eq!(unmergeable(&roots.reply(n).await, &waiting), None);

    roots.approve(n).await;
    roots.pass().await;
    let (reply, status) = (roots.reply(n).await, roots.status(n).await);
    assert_eq!(status["roots"][0]["state"], "waiting_for_plan", "{reply}");
    let said = unmergeable(&reply, &status).expect(&reply);
    assert!(said.contains("GitHub reports a conflict"), "{said}");
    assert_eq!(
        unmergeable(&reply, &json!({"approval": "0123456789abcdef"})),
        None
    );
}
