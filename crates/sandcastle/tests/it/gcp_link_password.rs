//! The optional link password on `gcp` settings (docs/concepts/security.md): `serve` reads it at its start from
//! the instance's secret area, whose file the released image links to the volume Cloud Run mounts.

use std::{os::unix::fs::symlink, path::Path};

use axum::body::Body;
use base64::Engine as _;
use sandcastle_core::faults::Faults;
use sandcastle_local::secrets::LINK_PASSWORD;
use serde_json::json;
use tower::ServiceExt;

use crate::{
    gcp_migrations::{NAME, opened, stand},
    gcp_world::{
        Serve,
        executions::MIGRATED,
        walk::{events, get, pass, ready},
        world::write_secret,
    },
    release::secret_links,
};

const PASSWORD: &str = "gcp link pass-0123";

/// `GET` of the link with HTTP Basic's `password`: the status, the challenge and the whole answer.
async fn open(serve: &Serve, link: &str, password: Option<&str>) -> (u16, Option<String>, String) {
    let path = link.strip_prefix("https://serve.test").unwrap();
    let mut request = axum::http::Request::get(path);
    if let Some(password) = password {
        request = request.header("authorization", basic(password));
    }
    let request = request.body(Body::empty()).unwrap();
    let answer = serve.router.clone().oneshot(request).await.unwrap();
    let status = answer.status().as_u16();
    let challenge = answer.headers().get("www-authenticate");
    let challenge = challenge.map(|v| v.to_str().unwrap().to_owned());
    let headers = format!("{:?}", answer.headers());
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    (status, challenge, format!("{headers}\n{body}"))
}

fn basic(password: &str) -> String {
    let credentials = base64::engine::general_purpose::STANDARD.encode(format!("any:{password}"));
    format!("Basic {credentials}")
}

/// Unset, the image's link leads to a file that is not there: `serve` starts and a link to full
/// output opens. Set, the next start asks for it: 401 without it or with another, the output with it,
/// and its value is in no setting, record, line or answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_password_guards_full_output_on_gcp_only_when_it_is_set() {
    let (stand, serve) = stand(1).await;
    // the link of the image, its volume under the stand's directory
    let target = secret_links().1.remove(LINK_PASSWORD).unwrap();
    let mounted = stand.dir.path().join("mounted");
    let volume = mounted.join(target.trim_start_matches('/'));
    let area = &stand.settings.cloud.gcp.as_ref().unwrap().secrets;
    symlink(&volume, Path::new(area).join(LINK_PASSWORD)).unwrap();

    drop(serve);
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, NAME, json!({})).await;
    let ended = events(&serve, NAME, 1).await;
    let ended = ended
        .iter()
        .find(|e| e["event"] == "ended" && e["step"] == "migrate");
    let link = ended.unwrap()["links"][0].as_str().unwrap().to_owned();
    let output = opened(&serve, &link).await;
    assert!(output.contains(MIGRATED[0]), "{output}");
    let answered = get(&serve, NAME).await;
    drop(serve);

    let mount = volume.parent().unwrap();
    std::fs::create_dir_all(mount).unwrap();
    write_secret(mount, LINK_PASSWORD, PASSWORD);
    let serve = stand.serve(Faults::default());
    let mut seen = Vec::new();
    for wrong in [None, Some("not it"), Some("")] {
        let (status, challenge, answer) = open(&serve, &link, wrong).await;
        assert_eq!(status, 401, "{wrong:?}: {answer}");
        let challenge = challenge.unwrap();
        assert!(challenge.starts_with("Basic realm="), "{challenge}");
        assert!(!answer.contains(MIGRATED[0]), "{answer}");
        seen.push(answer);
    }
    let (status, _, answer) = open(&serve, &link, Some(PASSWORD)).await;
    assert_eq!(status, 200, "{answer}");
    assert!(answer.ends_with(&output), "{answer}");
    seen.push(answer);

    assert_eq!(get(&serve, NAME).await, answered, "links look the same");
    seen.push(answered.to_string());
    seen.push(format!("{:?}", events(&serve, NAME, 1).await));
    seen.extend(pass(&stand).await);
    seen.push(format!("{:?}", stand.settings));
    for name in stand.google.names("store") {
        let (_, bytes) = stand.google.object("store", &name).unwrap();
        seen.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    for text in &seen {
        assert!(!text.contains(PASSWORD), "{text}");
        assert!(!text.contains(&basic(PASSWORD)[6..]), "{text}");
    }
}
