//! What the end-to-end tests of roots put back (`examples/e2e/restore.rs`),
//! on the fake GitHub and the states of both stands: the example's branches,
//! the roots' states and an open pull request, after a test that merged,
//! after one that failed past its first apply, and after one killed midway.

#[path = "../../examples/e2e/github.rs"]
mod github;
#[path = "../../examples/e2e/restore.rs"]
mod restore;

use std::{collections::BTreeMap, path::Path, sync::Arc};

use reqwest::Method;
use sandcastle_core::clock::SystemClock;
use sandcastle_gcp::{credentials::Credentials, double::Google, storage::GcsStore};
use sandcastle_local::fake_github::{Repos, USERS, router};
use serde_json::Value;

use github::GitHub;
use restore::{BRANCH, Example, REPO, States, open, open_pull, push};

const NETWORK: &str = "roots/network/main.tf";
const APP: &str = "roots/app/main.tf";

/// The fake GitHub serving the example as a stand writes it.
async fn served(dir: &Path) -> GitHub {
    let repo = dir.join(REPO);
    for (branch, change) in [("main", ""), (BRANCH, ", changed")] {
        for file in [NETWORK, APP] {
            let file = repo.join(branch).join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, format!("a root{change}\n")).unwrap();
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
    let dir = tempfile::tempdir().unwrap();
    let github = served(&dir.path().join("repos")).await;
    let states = dir.path().join("states");
    std::fs::create_dir(&states).unwrap();
    std::fs::write(states.join("network.tfstate"), "applied before").unwrap();
    open(&github).await.unwrap();
    let before = branches(&github).await;
    let example = Example {
        github: &github,
        states: States::Files(states.clone()),
        kept: dir.path().join("kept.json"),
    };

    example.keep().await.unwrap();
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
    example.put_back(async { Ok(()) }).await.unwrap();

    assert_eq!(branches(&github).await, before);
    let left: Vec<_> = std::fs::read_dir(&states).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
    let state = std::fs::read_to_string(states.join("network.tfstate")).unwrap();
    assert_eq!(state, "applied before");
    assert_eq!(pull(&github, merged).await["merged"], true);
    let next = open_pull(&github).await.unwrap().unwrap();
    assert_ne!(next, merged);

    // a later run goes the same way on the same stand
    example.keep().await.unwrap();
    assert_eq!(changed(&github).await, next);
    assert_eq!(pull(&github, next).await["mergeable"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_roots_put_back_what_a_failed_or_killed_run_changed() {
    let dir = tempfile::tempdir().unwrap();
    let github = served(&dir.path().join("repos")).await;
    let google = Arc::new(Google::default());
    google.accept("ya29.e2e");
    google.bucket("states");
    let base = google.clone().serve().await;
    let credentials = Credentials::fixed("ya29.e2e", Arc::new(SystemClock));
    // each run is a process of its own: only the file outlives it
    let credentials = Arc::new(credentials);
    let run = || Example {
        github: &github,
        states: States::Bucket(GcsStore::new(&base, "states", credentials.clone())),
        kept: dir.path().join("kept.json"),
    };
    let used = open(&github).await.unwrap();
    let before = branches(&github).await;
    run()
        .put_back(async { panic!("nothing is kept") })
        .await
        .unwrap();

    run().keep().await.unwrap();
    assert_eq!(changed(&github).await, used);
    let state = "network/default.tfstate";
    google.put("states", state, b"applied by the run", None);
    google.put("states", "network/default.tflock", b"a dead run's", None);

    // the applies end between the push that voids them and the states
    let head = pull(&github, used).await["head"]["sha"].clone();
    let end = async {
        assert_ne!(pull(&github, used).await["head"]["sha"], head);
        assert!(google.object("states", state).is_some());
        Ok(())
    };
    run().put_back(end).await.unwrap();

    assert_eq!(branches(&github).await, before);
    for name in [state, "network/default.tflock"] {
        assert_eq!(google.object("states", name), None, "{name}");
    }
    assert_eq!(pull(&github, used).await["state"], "closed");
    let next = open_pull(&github).await.unwrap().unwrap();
    assert_ne!(next, used);
    assert_eq!(pull(&github, next).await["mergeable"], true);
}
