//! The problems of a config's `read_state` on the local adapter (PRD §12,
//! criteria 1–4): judged on the pending config at every pass and at
//! `approve-config`, which refuses it, also when the reach changes and the
//! config's bytes do not.

use super::*;

use crate::read_state::{Shared, chmod, reading, state};

/// Pushes `config` and runs a pass: its id.
async fn pending(h: &Harness, config: &str) -> String {
    push_config(&h.github, &h.settings, config);
    pass(&h.ops).await;
    config_id(config.as_bytes())
}

/// Asserts the pending config's problems are exactly `want` (each one
/// prefixed `read_state: `), and that its approval is refused naming each.
async fn judged(h: &Harness, id: &str, want: &[String]) {
    let want: Vec<_> = want.iter().map(|p| format!("read_state: {p}")).collect();
    assert_eq!(secrets::problems(h).await, want);
    let refused = approve(&h.router, id).await.error(422, "config_problems");
    for problem in &want {
        assert!(refused.contains(problem.as_str()), "{refused}");
    }
}

fn one(state: &[u8]) -> Shared {
    let shared = Shared::new();
    shared.write("a.tfstate", state);
    shared
}

/// Criterion 1: a source the settings do not list is a problem naming it,
/// at every pass and at approval; listing it clears it, unlisting it
/// brings it back while the config's bytes stay; `validate`'s offline check
/// of the bytes takes the entry's form only.
#[tokio::test]
async fn read_state_unlisted() {
    let shared = one(&state(&[("greeting", json!("hi"))], false));
    let a = shared.path("a.tfstate");
    let mut h = Harness::new();
    let id = pending(&h, &reading(&[&a])).await;
    let unlisted = format!("{a} is not listed in the instance settings' cloud.local.read_state");
    judged(&h, &id, std::slice::from_ref(&unlisted)).await;
    assert_eq!(
        control::problems(reading(&[&a]).as_bytes()),
        [] as [String; 0]
    );

    h.list_states(&[&a]);
    pass(&h.ops).await;
    assert_eq!(secrets::problems(&h).await, [] as [String; 0]);
    h.list_states(&[]);
    pass(&h.ops).await;
    judged(&h, &id, &[unlisted]).await;
    // the reach of the approval is the settings' now: listed again, approved
    h.list_states(&[&a]);
    approve(&h.router, &id).await.ok();
    assert_eq!(current(&h).id, id);

    // the form, offline: neither a relative path nor a bucket's prefix with ..
    for bad in ["shared/a.tfstate", "gs://b/x/../y", "gs://B/x"] {
        let found = control::problems(reading(&[bad]).as_bytes());
        assert!(
            found.len() == 1 && found[0].contains("is no state's source"),
            "{found:?}"
        );
    }
    let twice = control::problems(reading(&[&a, &a]).as_bytes());
    assert_eq!(twice, [format!("read_state: {a} is listed twice")]);
}

/// Criterion 2: a listed path into the stagings' state directory, directly,
/// through `..` or through a symbolic link (also one changed while the
/// config's bytes stay) is an alias problem naming it.
#[tokio::test]
async fn read_state_alias() {
    let shared = one(&state(&[("greeting", json!("hi"))], false));
    let mut h = Harness::new();
    let data = h.data.path().to_path_buf();
    std::fs::create_dir_all(data.join("state")).unwrap();
    std::fs::write(data.join("state/demo.tfstate"), state(&[], false)).unwrap();
    let direct = data.join("state/demo.tfstate").display().to_string();
    let dotted = data
        .join("work/../state/demo.tfstate")
        .display()
        .to_string();
    let link = shared.path("link.tfstate");
    shared.changing(|dir| {
        std::os::unix::fs::symlink(dir.join("a.tfstate"), dir.join("link.tfstate")).unwrap();
    });
    let sources = [direct.as_str(), &dotted, &link];
    h.list_states(&sources);
    let id = pending(&h, &reading(&sources)).await;
    let state_dir = data.join("state").display().to_string();
    let alias = |s: &str| format!("{s} aliases into the stagings' own state, {state_dir}");
    judged(&h, &id, &[alias(&direct), alias(&dotted)]).await;

    // the link pointed into the state now: the next pass finds it
    shared.changing(|dir| {
        std::fs::remove_file(dir.join("link.tfstate")).unwrap();
        std::os::unix::fs::symlink(data.join("state/demo.tfstate"), dir.join("link.tfstate"))
            .unwrap();
    });
    pass(&h.ops).await;
    judged(&h, &id, &[alias(&direct), alias(&dotted), alias(&link)]).await;
}

/// Criterion 3: a listed path inside the data directory, a state file, its
/// directory or an existing lock of it writable by the instance's account
/// by their mode bits is an overlap problem naming it; a mode changed while
/// the config's bytes stay changes the problems.
#[tokio::test]
async fn read_state_overlap() {
    let shared = one(&state(&[("greeting", json!("hi"))], false));
    let mut h = Harness::new();
    let inside = h.data.path().join("shared.tfstate");
    std::fs::write(&inside, state(&[], false)).unwrap();
    chmod(&inside, 0o444);
    let inside = inside.display().to_string();
    let a = shared.path("a.tfstate");
    h.list_states(&[&inside, &a]);
    let id = pending(&h, &reading(&[&inside, &a])).await;
    let data = h.data.path().display().to_string();
    let in_data =
        format!("{inside} overlaps the instance's data directory {data}, which its runs write");
    judged(&h, &id, std::slice::from_ref(&in_data)).await;

    let writable = |what: &str, at: &str| {
        format!(
            "{a} overlaps what a run could write: {what} {at} is writable by the instance's account"
        )
    };
    chmod(Path::new(&a), 0o644);
    pass(&h.ops).await;
    let file = writable("the state file", &a);
    judged(&h, &id, &[in_data.clone(), file.clone()]).await;
    chmod(Path::new(&a), 0o444);
    chmod(&shared.dir(), 0o755);
    pass(&h.ops).await;
    let dir = writable("its directory", &shared.dir().display().to_string());
    judged(&h, &id, &[in_data.clone(), dir]).await;
    chmod(&shared.dir(), 0o555);
    let lock = shared.dir().join(".a.tfstate.lock.info");
    shared.changing(|_| std::fs::write(&lock, "{}").unwrap());
    pass(&h.ops).await;
    let held = writable("its lock", &lock.display().to_string());
    judged(&h, &id, &[in_data.clone(), held]).await;
    // a lock read-only by mode is no overlap
    chmod(&lock, 0o444);
    pass(&h.ops).await;
    judged(&h, &id, &[in_data]).await;
}

/// Criterion 4: a listed state that does not exist is a problem naming it,
/// though no stack reads it; it comes and goes with the file.
#[tokio::test]
async fn read_state_missing() {
    let shared = one(&state(&[("greeting", json!("hi"))], false));
    let (a, gone) = (shared.path("a.tfstate"), shared.path("gone.tfstate"));
    let mut h = Harness::new();
    h.list_states(&[&a, &gone]);
    let id = pending(&h, &reading(&[&a, &gone])).await;
    let missing = |s: &str| format!("{s} does not exist");
    judged(&h, &id, &[missing(&gone)]).await;
    shared.write("gone.tfstate", &state(&[], false));
    pass(&h.ops).await;
    assert_eq!(secrets::problems(&h).await, [] as [String; 0]);
    shared.changing(|dir| std::fs::remove_file(dir.join("a.tfstate")).unwrap());
    pass(&h.ops).await;
    judged(&h, &id, &[missing(&a)]).await;
    // restored after the last pass: the approval judges it now
    shared.write("a.tfstate", &state(&[], false));
    approve(&h.router, &id).await.ok();
    assert_eq!(current(&h).id, id);
}
