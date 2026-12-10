//! The kept state: what the fake recorded, the same after a restart and
//! through instances that overlap.

use std::sync::Arc;

use std::sync::atomic::Ordering::SeqCst;

use sandcastle_core::{
    clock::ManualClock,
    store::{MemStore, Store, StoreError, Versioned},
};
use serde_json::Value;

use super::super::persist::BACKOFF;
use super::hooks::{comment, log};
use super::*;

fn fake(dir: &std::path::Path) -> Router {
    kept(demo().with_state_dir(dir).unwrap())
}

pub(super) fn kept(repos: Repos) -> Router {
    let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
    router_with_app(repos, None, installed, Arc::new(ManualClock::new(START)))
}

/// `GET path` with `token`: its status and its JSON.
async fn read(router: &Router, path: &str, token: &str) -> (StatusCode, Value) {
    let request = api("GET", path, token).header(header::ACCEPT, "application/json");
    let (status, _, body) = call(router, request, "").await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

/// What a restart must keep, read as a demo account (whose reads the fake
/// does not record): the tokens' record, the delivery log, the PRs, the
/// comments, the moved default branch and a pushed PR head.
async fn seen(router: &Router) -> Vec<Value> {
    let mut seen = Vec::new();
    for path in [
        "/_stand/tokens",
        "/_stand/hook-deliveries",
        "/repos/demo/hello/pulls?state=all",
        "/repos/demo/hello/issues/1/comments",
        "/repos/demo/infra-gcp",
        "/repos/demo/hello/branches/pr-greeting",
    ] {
        let (status, json) = read(router, path, USERS[0].1).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
        seen.push(json);
    }
    seen
}

/// A scoped token minted by `router` on the App's installation.
async fn mint(router: &Router) -> String {
    let mint = axum::http::Request::post("/app/installations/1/access_tokens").header(
        header::AUTHORIZATION,
        format!("Bearer {}", jwt(APP_ID, &APP_KEY.0, START)),
    );
    let scope = r#"{"repositories": ["infra-gcp"], "permissions": {"contents": "read"}}"#;
    let (status, _, minted) = call(router, mint, scope).await;
    assert_eq!(status, StatusCode::CREATED, "{minted}");
    let minted: Value = serde_json::from_str(&minted).unwrap();
    minted["token"].as_str().unwrap().to_owned()
}

/// Over one state directory, a scoped installation token reads (and is
/// refused outside its scope), a comment is delivered, the stand moves a
/// default branch, reopens a PR and pushes to another, revokes a second
/// token and arms the revocation of the next; a new fake on the same
/// directory serves all of it the same, the token still reads, the revoked
/// one does not, and the next scoped token it mints is revoked.
#[tokio::test]
async fn a_restarted_fake_keeps_what_it_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let first = fake(dir.path());
    let token = &mint(&first).await;
    let infra = "/repos/demo/infra-gcp/commits/main";
    assert_eq!(read(&first, infra, token).await.0, StatusCode::OK);
    let outside = "/repos/demo/hello/commits/main";
    assert_eq!(read(&first, outside, token).await.0, StatusCode::NOT_FOUND);
    comment(&first, "sandcastle list").await;
    log(&first, 1).await;
    for (path, form) in [
        (
            "/_stand/repos/demo/infra-gcp/default-branch",
            "branch=module-change",
        ),
        ("/_stand/repos/demo/hello/issues/4/reopen", ""),
        ("/_stand/repos/demo/hello/pulls/3/push", ""),
    ] {
        let (status, _, body) = call(&first, post(path), form).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    // a second token revoked, and the next one's revocation armed
    let revoked = &mint(&first).await;
    for path in ["/_stand/tokens/2/revoke", "/_stand/tokens/revoke-next"] {
        assert_eq!(
            call(&first, post(path), "").await.0,
            StatusCode::OK,
            "{path}"
        );
    }
    let before = seen(&first).await;
    let [tokens, deliveries, pulls, comments, infra_gcp, pushed] = &before[..] else {
        unreachable!()
    };
    assert_eq!(tokens["tokens"][0]["reads"].as_array().unwrap().len(), 1);
    assert_eq!(tokens["tokens"][0]["refused"].as_array().unwrap().len(), 1);
    assert_eq!(tokens["tokens"][1]["revoked"], true);
    assert_eq!(tokens["revoke_next"], true);
    assert_eq!(deliveries.as_array().unwrap().len(), 1);
    let reopened = pulls.as_array().unwrap().iter().find(|p| p["number"] == 4);
    assert_eq!(reopened.unwrap()["state"], "open");
    assert_eq!(comments.as_array().unwrap().len(), 1);
    assert_eq!(infra_gcp["default_branch"], "module-change");
    let main = read(
        &fake(tempfile::tempdir().unwrap().path()),
        "/repos/demo/hello/branches/pr-greeting",
        USERS[0].1,
    )
    .await
    .1;
    assert_ne!(pushed["commit"]["sha"], main["commit"]["sha"], "pushed");
    drop(first);

    let second = fake(dir.path());
    assert_eq!(seen(&second).await, before);
    assert_eq!(read(&second, infra, token).await.0, StatusCode::OK);
    let refused = StatusCode::UNAUTHORIZED;
    assert_eq!(read(&second, infra, revoked).await.0, refused);
    assert_eq!(read(&second, infra, &mint(&second).await).await.0, refused);
    let id = comment(&second, "sandcastle list").await;
    assert_ne!(Some(id), comments[0]["id"].as_u64(), "a new id");
}

/// Cloud Run may start a replacement while the old instance still serves:
/// a token the old one mints after the new one started is known to the new
/// one, whose writes keep it, as do the old one's later writes keep the new
/// one's reads; a third fake on the directory knows the token and both reads.
#[tokio::test]
async fn overlapping_fakes_keep_each_others_changes() {
    let dir = tempfile::tempdir().unwrap();
    let old = fake(dir.path());
    let new = fake(dir.path());
    let token = &mint(&old).await;
    let infra = "/repos/demo/infra-gcp/commits/main";
    assert_eq!(read(&new, infra, token).await.0, StatusCode::OK, "new");
    comment(&new, "sandcastle list").await;
    assert_eq!(read(&old, infra, token).await.0, StatusCode::OK, "old");
    drop((old, new));

    let third = fake(dir.path());
    assert_eq!(read(&third, infra, token).await.0, StatusCode::OK, "third");
    let tokens = read(&third, "/_stand/tokens", USERS[0].1).await.1;
    let reads = tokens["tokens"][0]["reads"].as_array().unwrap().len();
    assert_eq!(reads, 3, "{tokens}");
    let comments = "/repos/demo/hello/issues/1/comments";
    assert_eq!(
        read(&third, comments, USERS[0].1)
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// A Store whose next read, once armed, gives the record as it was when
/// armed: the process that reads it answers on a state another one
/// replaced meanwhile, as a replacement does whose request read the state
/// just before the retiring instance wrote its own.
pub(super) struct Late {
    store: Arc<MemStore>,
    armed: std::sync::Mutex<Option<Versioned>>,
}

impl Late {
    pub(super) fn over(store: Arc<MemStore>) -> Self {
        Self {
            store,
            armed: std::sync::Mutex::default(),
        }
    }

    pub(super) fn arm(&self) {
        *self.armed.lock().unwrap() = self.store.get(super::super::persist::KEY).unwrap();
    }
}

impl Store for Late {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        let armed = self.armed.lock().unwrap().take();
        armed.map_or_else(|| self.store.get(key), |read| Ok(Some(read)))
    }
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        self.store.put(key, value, if_generation)
    }
    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        self.store.delete(key, if_generation)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.store.list(prefix)
    }
}

/// The retiring fake posts a comment while the replacement answers one on
/// the state read before it: the replacement's write conflicts, and its
/// comment is made again on the new state. The two have their own ids, each
/// delivered once, and a third fake edits each on its own.
#[tokio::test]
async fn overlapping_comments_get_their_own_ids() {
    let store = Arc::new(MemStore::default());
    let retiring = kept(demo().with_state(store.clone()));
    let late = Arc::new(Late::over(store.clone()));
    let replacement = kept(demo().with_state(late.clone()));
    comment(&retiring, "a first").await;
    late.arm();
    let first = comment(&retiring, "the retiring's").await;
    let second = comment(&replacement, "the replacement's").await;
    assert_ne!(first, second);
    assert_eq!(log(&replacement, 3).await.len(), 3);

    let third = kept(demo().with_state(store));
    for (id, body) in [(first, "a"), (second, "b")] {
        let path = format!("/repos/demo/hello/issues/comments/{id}");
        let edit = serde_json::json!({ "body": body }).to_string();
        let (status, _, answer) = call(&third, api("PATCH", &path, USERS[0].1), &edit).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let comments = read(&third, "/repos/demo/hello/issues/1/comments", USERS[0].1)
        .await
        .1;
    let bodies: Vec<_> = comments
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_u64().unwrap(), c["body"].clone()))
        .collect();
    assert_eq!(bodies[1..], [(first, "a".into()), (second, "b".into())]);
    let deliveries = read(&third, "/_stand/hook-deliveries", USERS[0].1).await.1;
    assert_eq!(deliveries.as_array().unwrap().len(), 3, "{deliveries}");
}

/// A Store whose next `failures` writes fail, as Cloud Storage's 429 does.
struct Failing {
    store: Arc<MemStore>,
    failures: std::sync::atomic::AtomicU32,
}

impl Store for Failing {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        self.store.get(key)
    }
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        let failures = &self.failures;
        match failures.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)) {
            Ok(_) => Err(StoreError::Io("429 Too Many Requests".into())),
            Err(_) => self.store.put(key, value, if_generation),
        }
    }
    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        self.store.delete(key, if_generation)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.store.list(prefix)
    }
}

/// A write the Store refuses is tried again after a wait on the fake's
/// clock, doubled each time, and the comment is answered once it is kept;
/// a Store that keeps refusing past the last try is a 503, and nothing kept.
#[tokio::test]
async fn a_failed_write_is_tried_again() {
    let store = Arc::new(MemStore::default());
    let failing = Arc::new(Failing {
        store: store.clone(),
        failures: 2.into(),
    });
    let clock = Arc::new(ManualClock::new(START));
    // no installation: no delivery waits on the clock
    let fake = router_with_app(
        demo().with_state(failing.clone()),
        None,
        None,
        clock.clone(),
    );
    let posted = tokio::spawn({
        let fake = fake.clone();
        async move { comment(&fake, "kept").await }
    });
    for wait in [BACKOFF, BACKOFF * 2] {
        clock.until_sleeping(1).await;
        clock.advance(wait);
    }
    let id = posted.await.unwrap();
    let comments = "/repos/demo/hello/issues/1/comments";
    let listed = read(
        &kept(demo().with_state(store.clone())),
        comments,
        USERS[0].1,
    )
    .await
    .1;
    assert_eq!(listed[0]["id"].as_u64(), Some(id), "{listed}");

    failing.failures.store(6, SeqCst);
    let refused = tokio::spawn(async move {
        let json = serde_json::json!({ "body": "lost" }).to_string();
        call(&fake, api("POST", comments, USERS[0].1), &json)
            .await
            .0
    });
    for n in 0..5 {
        clock.until_sleeping(1).await;
        clock.advance(BACKOFF * 2u32.pow(n));
    }
    assert_eq!(refused.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    let listed = read(&kept(demo().with_state(store)), comments, USERS[0].1)
        .await
        .1;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}
