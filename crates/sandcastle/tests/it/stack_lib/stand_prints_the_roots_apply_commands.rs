//! Criterion 18: `stack-up` prints, in each output mode (stack.env, and the
//! block of both stands, `gcp_block`), each roots example PR's apply command,
//! by comment and with the approver's CLI. With a plan set its roots reply
//! offers they carry its id, read again at every start; with none (no plan
//! set exists before the PR is approved and planned) they carry the
//! placeholder `<plan-set-id>`, beside a note that the id is taken from the
//! reply. On the doubles of `stand_prints_the_roots_example`.

use std::sync::Arc;

use super::approval::approving_bin;
use super::stand_prints_the_roots_example::{Github, IDS, value_in};
use super::*;

const SETS: [&str; 2] = ["aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"];

#[test]
fn stand_prints_the_roots_apply_commands() {
    let marks = tempfile::tempdir().unwrap();
    let (port, _) = stand_double_approving(Some(marks.path().join("approved")));
    let github = Arc::new(Github::default());
    *github.ids.lock().unwrap() = IDS.map(str::to_owned).to_vec();
    let gh = format!("http://127.0.0.1:{}", github.serve());
    let s = Stand::new();
    approving_bin(&s, &marks.path().join("approved"), 0);
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} {gh} reg:5000 >"$STACK_DIR/stack.env" && roots_env {gh}"#
    ));
    assert_eq!(code, 0, "{err}");
    let cli = evaluated(&s, "SANDCASTLE_APPROVER_CLI");
    let env = s.dir().join("stack.env").display().to_string();
    let block = s.dir().join("block").display().to_string();
    let gcp = s.dir().join("gcp.env").display().to_string();
    std::fs::write(&gcp, "SANDCASTLE_GCP_URL=https://gcp\n").unwrap();
    let write_block = || {
        let (code, _, err) = s.lib(&format!(
            r#"source scripts/stack-lib/gcp.sh && gcp_block "{env}" "{gcp}" >"{block}""#
        ));
        assert_eq!(code, 0, "{err}");
    };
    let shows = |sets: [&str; 2]| {
        for file in [&env, &block] {
            for (stem, set) in ["NETWORK", "BOTH"].into_iter().zip(sets) {
                let value =
                    |what: &str| value_in(&s, file, &format!("SANDCASTLE_ROOTS_{stem}_{what}"));
                assert_eq!(value("APPLY"), format!("{cli} apply {set}"));
                assert_eq!(value("APPLY_COMMENT"), format!("sandcastle apply {set}"));
            }
        }
    };

    // no plan set offered: the placeholder, with its note
    write_block();
    shows(["<plan-set-id>"; 2]);
    for file in [&env, &block] {
        let text = std::fs::read_to_string(file).unwrap();
        for stem in ["NETWORK", "BOTH"] {
            let note = format!("# SANDCASTLE_ROOTS_{stem}_APPLY: ");
            assert_eq!(text.matches(&note).count(), 1, "{text}");
        }
        assert!(text.contains("taken from the PR's reply"), "{text}");
    }

    // the replies offer plan sets: a later start prints their ids, and the
    // notes of the start before are gone
    *github.sets.lock().unwrap() = SETS.map(str::to_owned).to_vec();
    let (code, _, err) = s.up("cli_lines; roots_env \"$SANDCASTLE_GITHUB_URL\"");
    assert_eq!(code, 0, "{err}");
    write_block();
    shows(SETS);
    for file in [&env, &block] {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("<plan-set-id>"), "{text}");
    }
}
