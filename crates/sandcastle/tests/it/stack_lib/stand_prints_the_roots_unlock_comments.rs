//! `stack-up` prints, in each output mode (stack.env, and the block of both
//! stands, `gcp_block`): the command of one reconciler pass; per root of the
//! example, the command that posts an approver's `unlock-root` on an example
//! PR, and the one that posts it as `demo-outsider`, who is no approver; and,
//! right before the commands they are about, the notes on the slow apply's
//! order and on the plan sets a drift makes stale. The printed comment
//! commands, run as copied, post what they promise.

use std::sync::Arc;

use sandcastle_local::fake_github::USERS;

use super::approval::approving_bin;
use super::stand_prints_the_roots_example::{Github, IDS, value_in};
use super::*;

#[test]
fn stand_prints_the_roots_unlock_comments() {
    let marks = tempfile::tempdir().unwrap();
    let (port, _) = stand_double_approving(Some(marks.path().join("approved")));
    // a drift issue took #1, someone's PR #2: the example's are #3 and #4
    let github = Arc::new(Github::after(2));
    *github.ids.lock().unwrap() = IDS.map(str::to_owned).to_vec();
    let gh = format!("http://127.0.0.1:{}", github.serve());
    let s = Stand::new();
    approving_bin(&s, &marks.path().join("approved"), 0);
    let file = |name: &str| s.dir().join(name).display().to_string();
    let (env, block, gcp) = (file("stack.env"), file("block"), file("gcp.env"));
    std::fs::write(&gcp, "SANDCASTLE_GCP_URL=https://gcp\n").unwrap();
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} {gh} reg:5000 >"{env}" && roots_env {gh} &&
           source scripts/stack-lib/gcp.sh && gcp_block "{env}" "{gcp}" >"{block}""#
    ));
    assert_eq!(code, 0, "{err}");

    for printed in [&env, &block] {
        assert_eq!(
            value_in(&s, printed, "SANDCASTLE_RECONCILE"),
            file("reconcile")
        );
        let text = std::fs::read_to_string(printed).unwrap();
        let note_before = |key: &str| {
            let at = text.find(&format!("\n{key}=")).expect(key);
            let line = text[..at].lines().last().unwrap();
            let note = line.strip_prefix(&format!("# {key}: ")).expect(line);
            note.to_owned()
        };
        assert_eq!(
            note_before("SANDCASTLE_ROOTS_SLOW_APPLY"),
            "arm the slow apply first, then apply the plan set, then interrupt it; a set without \
             changes is not slowed"
        );
        for (root, stem) in [("network", "NETWORK"), ("app", "APP")] {
            assert_eq!(
                note_before(&format!("SANDCASTLE_ROOTS_DRIFT_{stem}")),
                format!("a plan set of {root} made before the drift is stale")
            );
            let unlock = format!("sandcastle unlock-root demo/platform {root}");
            for (what, (login, token)) in [
                ("POST_COMMENT", USERS[2]),
                ("POST_COMMENT_OUTSIDER", USERS[1]),
            ] {
                let key = format!("SANDCASTLE_ROOTS_UNLOCK_{stem}_{what}");
                let command = value_in(&s, printed, &key);
                let script = file("comment");
                assert_eq!(
                    command,
                    format!(r#"{script} {login} "demo/platform#4" "{unlock}""#)
                );
                let out = Command::new("sh")
                    .args(["-c", &command])
                    .current_dir("/")
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{out:?}");
                let body = format!(r#"{{"body":"{unlock}"}}"#);
                let posted = std::mem::take(&mut *github.posted.lock().unwrap());
                assert_eq!(posted, [("4".to_owned(), token.to_owned(), body)], "{key}");
            }
        }
    }
    assert_eq!((USERS[1].0, USERS[2].0), ("demo-outsider", "demo-approver"));
}
