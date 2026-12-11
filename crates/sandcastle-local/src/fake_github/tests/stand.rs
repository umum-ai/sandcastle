//! The Google Cloud stand's mode: its credential and its demo tokens.

use base64::Engine;

use super::*;

const CREDENTIAL: &str = "the stand's credential";
const AGENT_TOKEN: &str = "gho_random_agent_token";

fn on_stand() -> Router {
    let app = App {
        client_id: "Iv23.x".into(),
        client_secret: "the-secret".into(),
    };
    let tokens = format!("demo-agent {AGENT_TOKEN}\ndemo-approver gho_random_approver");
    let stand = Stand::new(CREDENTIAL.into(), &tokens).unwrap();
    let clock = std::sync::Arc::new(sandcastle_core::clock::ManualClock::new(START));
    let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
    router_with_stand(demo(), Some(app), installed, clock, Some(stand))
}

/// `Authorization: Basic` of `user:password`.
fn basic(user_password: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(user_password);
    format!("Basic {encoded}")
}

/// The stand's controls, its sign-in form and its comment form, read and
/// posted: refused without the credential (or with another password),
/// served with it under any user name; the API stays open.
#[tokio::test]
async fn the_stands_controls_and_forms_require_its_credential() {
    let router = on_stand();
    let authorize = "/login/oauth/authorize?client_id=Iv23.x&redirect_uri=http%3A%2F%2Fx%2Fcb";
    let gated = [
        ("GET", "/_stand/api-reads", "", StatusCode::OK),
        ("POST", "/_stand/api-reads", "refused=false", StatusCode::OK),
        ("GET", authorize, "", StatusCode::OK),
        (
            "POST",
            "/login/oauth/authorize",
            "client_id=Iv23.x&redirect_uri=http%3A%2F%2Fx%2Fcb&login=demo-agent",
            StatusCode::FOUND,
        ),
        ("GET", "/demo/hello/issues", "", StatusCode::OK),
        ("GET", "/demo/hello/issues/1", "", StatusCode::OK),
        (
            "POST",
            "/demo/hello/issues/1",
            "login=demo-agent&body=hi",
            StatusCode::SEE_OTHER,
        ),
    ];
    for (method, path, form, served) in gated {
        let request = || post(path).method(method);
        for auth in [None, Some(basic("any:not it"))] {
            let mut refused = request();
            if let Some(auth) = auth {
                refused = refused.header(header::AUTHORIZATION, auth);
            }
            let response = router
                .clone()
                .oneshot(refused.body(Body::from(form)).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
            assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        }
        let with = request().header(
            header::AUTHORIZATION,
            basic(&format!("anyone:{CREDENTIAL}")),
        );
        let (status, _, body) = call(&router, with, form).await;
        assert_eq!(status, served, "{method} {path}: {body}");
    }
    let (status, _) = get_from(router, "/repos/demo/hello").await;
    assert_eq!(status, StatusCode::OK);
}

/// The link the stand's start prints lets a browser in: the page's address
/// without the credential and a cookie, sent from another site's form too
/// (the App's creation page), which opens the pages it follows and their
/// forms; a wrong link and a made-up cookie open nothing.
#[tokio::test]
async fn a_browser_comes_in_by_the_printed_link_and_stays_in() {
    let router = on_stand();
    let link = "/demo/hello/issues/1?stand=the%20stand%27s%20credential&a=b%26c";
    let get = |path: &str| {
        let request = post(path).method("GET").body(Body::empty()).unwrap();
        router.clone().oneshot(request)
    };
    let response = get(link).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let headers = response.headers();
    assert_eq!(headers[header::LOCATION], "/demo/hello/issues/1?a=b%26c");
    let set = headers[header::SET_COOKIE].to_str().unwrap();
    let (cookie, attributes) = set.split_once("; ").unwrap();
    assert_eq!(attributes, "Path=/; Secure; HttpOnly; SameSite=None");
    assert!(!set.contains("credential"), "{set}");
    let with = |cookie: &str| {
        let (router, cookie) = (router.clone(), format!("other=1; {cookie}"));
        async move {
            let mut answers = vec![];
            for (method, path, form) in [
                ("GET", "/demo/hello/issues", ""),
                ("GET", "/demo/hello/issues/1", ""),
                ("POST", "/demo/hello/issues/1", "login=demo-agent&body=hi"),
                ("GET", "/_stand/api-reads", ""),
            ] {
                let request = post(path).method(method).header(header::COOKIE, &cookie);
                answers.push(call(&router, request, form).await.0.as_u16());
            }
            answers
        }
    };
    assert_eq!(with(cookie).await, [200, 200, 303, 200]);
    assert_eq!(with("stand=").await, [403; 4]);
    assert_eq!(with("stand=the stand's credential").await, [403; 4]);
    for wrong in ["", "?stand=", "?stand=other", "?stand=other&stand=x"] {
        let response = get(&format!("/demo/hello/issues/1{wrong}")).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{wrong}");
        let headers = response.headers();
        assert!(!headers.contains_key(header::WWW_AUTHENTICATE));
        assert!(!headers.contains_key(header::SET_COOKIE));
    }
}

/// On the stand, a demo account's token is the tokens file's: it
/// authenticates and writes as that account; the fixed one is unknown.
#[tokio::test]
async fn the_stands_tokens_replace_the_fixed_ones() {
    let router = on_stand();
    let (status, _, body) = call(&router, api("GET", "/user", AGENT_TOKEN), "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""login":"demo-agent""#), "{body}");
    let comments = "/repos/demo/hello/issues/1/comments";
    let (status, _, body) = call(
        &router,
        api("POST", comments, AGENT_TOKEN),
        r#"{"body":"a"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body.contains(r#""login":"demo-agent""#), "{body}");
    for path in ["/user", comments] {
        let (status, ..) = call(&router, api("GET", path, USERS[0].1), "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    for wrong in ["demo-agent", "someone gho_x", "demo-agent "] {
        assert!(Stand::new(CREDENTIAL.into(), wrong).is_err(), "{wrong}");
    }
}

/// The stand moves `demo/infra-gcp`'s default branch, with its credential,
/// to `module-change`, whose tree differs from `main`'s in the stack's
/// local module alone; another name is 422, another repository 404.
#[tokio::test]
async fn the_stand_moves_a_default_branch_to_a_changed_local_module() {
    let router = on_stand();
    let move_to = |repo: &str, branch: &str, auth: Option<String>| {
        let mut request = post(&format!("/_stand/repos/{repo}/default-branch"));
        if let Some(auth) = auth {
            request = request.header(header::AUTHORIZATION, auth);
        }
        let router = router.clone();
        let form = format!("branch={branch}");
        async move { call(&router, request, &form).await }
    };
    let (status, ..) = move_to("demo/infra-gcp", "module-change", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let auth = || Some(basic(&format!("stand:{CREDENTIAL}")));
    let (status, _, body) = move_to("demo/infra-gcp", "module-change", auth()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let moved: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(moved["full_name"], "demo/infra-gcp");
    assert_eq!(moved["default_branch"], "module-change");
    let (_, repo) = get_from(router.clone(), "/repos/demo/infra-gcp").await;
    let repo: serde_json::Value = serde_json::from_slice(&repo).unwrap();
    assert_eq!(repo["default_branch"], "module-change");
    let (_, branch) = get_from(
        router.clone(),
        "/repos/demo/infra-gcp/branches/module-change",
    )
    .await;
    let branch: serde_json::Value = serde_json::from_slice(&branch).unwrap();
    assert_eq!(branch["commit"]["sha"], moved["sha"]);
    let main = tarball(router.clone(), "demo/infra-gcp", "main").await;
    let changed = tarball(router.clone(), "demo/infra-gcp", "module-change").await;
    let paths: std::collections::BTreeSet<_> = changed.keys().chain(main.keys()).collect();
    let differing: Vec<_> = paths
        .into_iter()
        .filter(|path| main.get(*path) != changed.get(*path))
        .collect();
    assert_eq!(differing, ["modules/run/main.tf"]);
    let (status, ..) = move_to("demo/infra-gcp", "nowhere", auth()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, ..) = move_to("demo/nowhere", "main", auth()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, body) = move_to("demo/infra-gcp", "main", auth()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
