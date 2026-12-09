//! Criterion 13: each root of the stand's roots example keeps its state
//! between runs. Its code, as the stand's fake GitHub serves it, declares
//! its own backend: a state file of its own in the directory the start
//! prepares inside the stand's directory, outside its data directory and
//! any checkout, at an absolute path, so a run plans against the same state
//! wherever it checks the root out. A later start keeps that state, and
//! `stack-down` removes the directory.

use std::{collections::BTreeSet, os::unix::fs::PermissionsExt};

use axum::{body::Body, extract::Request, http::StatusCode};
use http_body_util::BodyExt;
use sandcastle_local::fake_github::{Repos, router};
use tower::ServiceExt;

use super::*;

/// The state file the backend of `code` (a root's `main.tf`) declares.
fn backend_path(code: &str) -> String {
    let backend = code.split("backend \"local\"").nth(1).expect(code);
    let path = backend.split("path = \"").nth(1).expect(code);
    path.split('"').next().unwrap().to_owned()
}

#[tokio::test]
async fn stand_roots_state_lasts_between_runs() {
    let s = Stand::new();
    let (code, _, err) = s.lib("platform_repo");
    assert_eq!(code, 0, "{err}");
    let fake = router(Repos::load(&s.dir().join("platform")).unwrap());
    let served = |root: &str, branch: &str| {
        let path = format!("/repos/demo/platform/contents/roots/{root}/main.tf?ref={branch}");
        let request = Request::get(path)
            .header("accept", "application/vnd.github.raw+json")
            .body(Body::empty())
            .unwrap();
        let fake = fake.clone();
        async move {
            let answer = fake.oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::OK);
            let body = answer.into_body().collect().await.unwrap().to_bytes();
            String::from_utf8(body.to_vec()).unwrap()
        }
    };
    let prepared = s.dir().join("roots-state");
    assert!(prepared.is_dir());
    let mut files = Vec::new();
    for root in ["network", "app"] {
        let mut declared = BTreeSet::new();
        // main and the head of each example PR that changes the root
        let branches = if root == "app" {
            &["main", "network-app-change"][..]
        } else {
            &["main", "network-change", "network-app-change"][..]
        };
        for branch in branches {
            declared.insert(backend_path(&served(root, branch).await));
        }
        let [file] = <[String; 1]>::try_from(declared.into_iter().collect::<Vec<_>>())
            .unwrap_or_else(|d| panic!("{root}: {d:?}"));
        let file = std::path::PathBuf::from(file);
        // absolute: the same file whichever directory a run checks it out to
        assert!(file.is_absolute(), "{}", file.display());
        for checkout in ["/work/a/roots", "/elsewhere/b"] {
            assert_eq!(Path::new(checkout).join(&file), file);
        }
        assert_eq!(file.parent(), Some(prepared.as_path()));
        assert!(!file.starts_with(s.dir().join("data")));
        assert!(!file.starts_with(s.dir().join("platform")));
        files.push(file);
    }
    assert_ne!(files[0], files[1]);

    // a later start writes the code again and keeps the state
    std::fs::write(&files[0], "{\"version\": 4}").unwrap();
    assert_eq!(s.lib("platform_repo").0, 0);
    assert_eq!(
        std::fs::read_to_string(&files[0]).unwrap(),
        "{\"version\": 4}"
    );

    // stack-down, on a docker double that holds nothing of the stand
    let bin = s.state.path().join("fake");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("docker"), "#!/usr/bin/env bash\n").unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let out = Command::new("bash")
        .arg("scripts/stack-down.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!prepared.exists(), "{err}");
}
