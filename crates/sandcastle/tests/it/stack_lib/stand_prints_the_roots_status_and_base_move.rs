//! Criterion 18 on the local stand's roots example: the start's step prints,
//! for each example PR, its roots' status command beside its page, approve,
//! apply and push commands, and the stand's script `base-move` that arms a
//! move of `demo/platform`'s base by someone else, to a new commit or to the
//! PR's current head, which the fake GitHub makes when the next ref update
//! of that base arrives.

use super::stand_opens_the_roots_example::{Example, REPO};

/// The armed moves the fake GitHub holds.
async fn armed(e: &Example) -> serde_json::Value {
    let (status, seen) = e.f.read("/_stand/update-refs").await;
    assert_eq!(status, 200, "{seen}");
    seen["armed"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_prints_the_roots_status_and_base_move() {
    let e = Example::started().await;
    let path = |name: &str| {
        let (code, out, err) = e.lib(&format!("script_path {name}"));
        assert_eq!(code, 0, "{err}");
        out.trim().to_owned()
    };
    let (cli, mover) = (path("approver-cli"), path("base-move"));
    let (code, scripts, _) = e.lib("echo $STAND_SCRIPTS");
    assert_eq!(code, 0);
    assert!(
        scripts.split_whitespace().any(|s| s == "base-move"),
        "{scripts}"
    );
    for (n, stem) in [(1, "NETWORK"), (2, "BOTH")] {
        let printed = |what: &str| e.printed(&format!("SANDCASTLE_ROOTS_{stem}_{what}"));
        for what in ["PAGE", "APPROVE", "APPLY", "APPLY_COMMENT", "PUSH"] {
            assert!(!printed(what).is_empty(), "{what}");
        }
        assert_eq!(printed("STATUS"), format!("{cli} roots {REPO}#{n}"));
        assert_eq!(printed("MOVE_BASE"), format!("{mover} commit"));
        assert_eq!(printed("MOVE_BASE_TO_HEAD"), format!("{mover} head {n}"));
    }

    // what base-move sends arms the move, nothing moved yet
    let github = e.f.base.clone();
    let main_before = e.f.read(&format!("/repos/{REPO}/branches/main")).await.1;
    for (to, shown) in [
        ("head 2", serde_json::json!({"head_of": 2})),
        ("commit", serde_json::json!("files")),
    ] {
        let (code, _, err) = tokio::task::block_in_place(|| {
            e.lib(&format!("SANDCASTLE_GITHUB_URL={github} base_move {to}"))
        });
        assert_eq!(code, 0, "{err}");
        let armed = armed(&e).await;
        let [one] = armed.as_array().unwrap().as_slice() else {
            panic!("{armed}")
        };
        assert_eq!(
            (one["repo"].as_str(), one["branch"].as_str()),
            (Some(REPO), Some("main")),
            "{one}"
        );
        match shown {
            serde_json::Value::String(_) => assert!(one["move"].get("files").is_some(), "{one}"),
            head => assert_eq!(one["move"], head, "{one}"),
        }
    }
    let main_after = e.f.read(&format!("/repos/{REPO}/branches/main")).await.1;
    assert_eq!(main_after, main_before);
    let (code, _, err) = e.lib(&format!(
        "SANDCASTLE_GITHUB_URL={github} base_move sideways"
    ));
    assert_eq!(code, 2, "{err}");
}
