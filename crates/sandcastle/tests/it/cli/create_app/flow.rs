//! An App created on the fake GitHub, from the stands' printed commands: the
//! creation page in the Google Cloud stand's mode, what the manifest asks of
//! GitHub, and the manifests and codes GitHub takes.

use super::*;

/// Runs `printed` for a personal account and for an organisation, each on a
/// fake GitHub of its own.
async fn creates(gcp: bool, printed: fn(&str) -> Printed) {
    for org in [None, Some("demo")] {
        let fake = Fake::new(gcp).await;
        let mut printed = printed(&fake.base);
        assert_eq!(printed.args[0], "create-app");
        let mut web = Web::new(&fake.base);
        if let Some(page) = &printed.page {
            assert_eq!(web.open(page).await.status, 200);
        }
        if let Some(org) = org {
            printed.args.extend(["--org".into(), org.into()]);
        }
        let before = fake.asked().len();
        // the name is the person's to change
        let name = org.map_or("sandcastle-demo", |_| "The demo's App");
        let (out, code) = created(&fake, &mut web, &printed.args, &[("name", name)]).await;
        assert_eq!((out.code, out.stderr.as_str()), (0, ""), "{out:?}");
        let apps = org.map_or_else(
            || "/settings/apps".to_owned(),
            |org| format!("/organizations/{org}/settings/apps"),
        );
        assert_eq!(
            fake.asked()[before..],
            [
                format!("POST {apps}/new"),
                format!("POST {apps}"),
                format!("POST /app-manifests/{code}/conversions"),
            ]
        );
        let slug = org.map_or("sandcastle-demo", |_| "the-demo-s-app");
        let said = format!("created the GitHub App {slug}, its bot {slug}[bot]\n");
        assert!(out.stdout.contains(&said), "{out:?}");
        let install = format!("\n{}/apps/{slug}/installations/new\n", fake.base);
        assert!(out.stdout.ends_with(&install), "{out:?}");
        let listed = web.open(&format!("{}{apps}", fake.base)).await;
        assert!(
            listed.body.contains(&format!("<code>{slug}</code>")),
            "{listed:?}"
        );
    }
}

#[tokio::test]
async fn the_local_stands_printed_command_creates_an_app() {
    creates(false, crate::stack_lib::create_app::local).await;
}

/// The same on the Google Cloud stand, the browser let into its fake GitHub
/// by the printed page link.
#[tokio::test]
async fn the_google_cloud_stands_printed_command_creates_an_app() {
    creates(true, crate::stack_lib::create_app::gcp).await;
}

/// The creation page of the Google Cloud stand's fake GitHub is reached by a
/// form another site posts: the cookie of the printed link goes with it, one
/// that were `Lax`, or named no `SameSite` or no `Secure`, would not, and a
/// browser that did not enter finds the page closed.
#[tokio::test]
async fn the_creation_page_opens_to_the_entrys_cookie_posted_from_another_site() {
    let fake = Fake::new(true).await;
    let printed = crate::stack_lib::create_app::gcp(&fake.base);
    let mut command = Running::start(&printed.args, &fake.clock);
    let mut web = Web::new(&fake.base);
    let local = web.open(&command.address().await).await;
    assert_eq!(web.submit(&local, &[]).await.status, 403);
    web.open(&printed.page.unwrap()).await;
    let entered = web.cookie.clone().expect("the entry's cookie");
    let with = |attributes: &[&str]| {
        let mut web = web.clone();
        let cookie = web.cookie.as_mut().unwrap();
        cookie.attributes = attributes.iter().map(|a| (*a).to_owned()).collect();
        let local = &local;
        async move { web.submit(local, &[]).await.status }
    };
    assert_eq!(with(&["secure", "samesite=lax"]).await, 403);
    assert_eq!(with(&["secure"]).await, 403);
    assert_eq!(with(&["samesite=none"]).await, 403);
    let attributes: Vec<_> = entered.attributes.iter().map(String::as_str).collect();
    assert_eq!(with(&attributes).await, 200);
    command.ended.abort();
}

/// The manifest names each address of the instance and of this run, and
/// asks for what the tokens ask, no more.
#[tokio::test]
async fn the_manifest_names_the_instance_and_asks_what_the_tokens_ask() {
    let fake = Fake::new(false).await;
    let dir = tempfile::tempdir().unwrap();
    let args = target(&fake, "--bootstrap", dir.path());
    let mut command = Running::start(&args, &fake.clock);
    let address = command.address().await;
    let mut web = Web::new(&fake.base);
    let local = web.open(&address).await;
    // the page is the person's alone: no other address of the listener shows it
    let here = local.url.origin().ascii_serialization();
    assert_eq!(web.open(&format!("{here}/")).await.status, 404);
    let manifest: Value = serde_json::from_str(&local.field("manifest")).unwrap();
    assert_eq!(
        manifest,
        json!({
            "name": "an App",
            "url": GCP_URL,
            "hook_attributes": {"url": format!("{GCP_URL}/github/webhook"), "active": true},
            "redirect_url": format!("{here}/callback"),
            "callback_urls": [format!("{GCP_URL}/oauth/callback")],
            "public": false,
            "default_events": ["issue_comment", "pull_request"],
            "default_permissions": {
                "contents": "write",
                "issues": "write",
                "pull_requests": "read",
                "statuses": "write",
            },
        })
    );
    // the page says what it asks for
    for asked in [
        "contents: write",
        "issues: write",
        "pull_requests: read",
        "statuses: write",
    ] {
        assert!(local.body.contains(asked), "{}", local.body);
    }
    command.ended.abort();
}

/// GitHub refuses a manifest without the homepage or the webhook's address,
/// on its creation page and at the confirmation, and creates nothing.
#[tokio::test]
async fn the_fake_refuses_a_manifest_without_the_homepage_or_the_webhook() {
    let fake = Fake::new(false).await;
    let whole = json!({
        "name": "an App",
        "url": GCP_URL,
        "hook_attributes": {"url": format!("{GCP_URL}/github/webhook")},
        "redirect_url": "http://127.0.0.1:1/callback",
    });
    let mut homeless = whole.clone();
    homeless.as_object_mut().unwrap().remove("url");
    let mut deaf = whole;
    deaf["hook_attributes"] = json!({"active": true});
    for (manifest, named) in [(homeless, "url"), (deaf, "hook_attributes.url")] {
        for path in ["/settings/apps/new", "/settings/apps"] {
            let form = [
                ("manifest", manifest.to_string()),
                ("name", "an App".into()),
            ];
            let request = http().post(format!("{}{path}", fake.base)).form(&form);
            let answer = request.send().await.unwrap();
            assert_eq!(answer.status(), 422, "{path}");
            let page = answer.text().await.unwrap();
            let said = format!("&quot;{named}&quot; wasn&#39;t supplied");
            assert!(page.contains(&said), "{page}");
        }
    }
    let listed = http().get(format!("{}/settings/apps", fake.base)).send();
    let listed = listed.await.unwrap().text().await.unwrap();
    assert!(!listed.contains("Delete GitHub App"), "{listed}");
}

/// A code is exchanged once, and within an hour.
#[tokio::test]
async fn the_fake_exchanges_a_code_once_within_an_hour() {
    let fake = Fake::new(false).await;
    let mut codes = Vec::new();
    for name in ["one", "another"] {
        let manifest = json!({
            "url": GCP_URL,
            "hook_attributes": {"url": GCP_URL},
            "redirect_url": "http://127.0.0.1:1/callback",
        });
        let form = [("manifest", manifest.to_string()), ("name", name.into())];
        let request = http().post(format!("{}/settings/apps", fake.base));
        let answer = request.form(&form).send().await.unwrap();
        assert_eq!(answer.status(), 302);
        let back = answer.headers()["location"].to_str().unwrap().to_owned();
        codes.push(query_of(&back)["code"].clone());
    }
    let exchange = async |code: &str| {
        let url = format!("{}/app-manifests/{code}/conversions", fake.base);
        http().post(url).send().await.unwrap().status()
    };
    assert_eq!(exchange(&codes[0]).await, 201);
    assert_eq!(exchange(&codes[0]).await, 404);
    fake.clock.advance(Duration::from_hours(1));
    assert_eq!(exchange(&codes[1]).await, 404);
}
