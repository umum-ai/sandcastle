//! The built xtask's `ci` on a workspace of its own, with doubles for `git`, `cargo`, `prek` (the
//! commit hooks) and a test binary: what one run tells, in which order it checks, what it leaves out.

use std::fs;
use std::path::Path;
use std::process::Command;

use super::{SHA, git_double, output, script};

/// What the doubles of a run do, each a piece of shell, and what the run is given. By default every
/// check passes. `$TREE` is a file of the tree, `given` when the run starts.
struct World<'a> {
    /// The files `git` lists as the repository's.
    tracked: &'a [&'a str],
    /// Of `cargo`, before its answer by default.
    cargo: &'a str,
    handbook: &'a str,
    prek: &'a str,
    /// Of the one test of the workspace, `it::reads`.
    test: &'a str,
    /// The member `b`'s manifest after its package.
    lints: &'a str,
    /// The entries of the packages with a suite the gate never runs, in the members query's answer.
    suites: [serde_json::Value; 2],
    /// `SANDCASTLE_CI_START`.
    start: Option<&'a str>,
}

impl Default for World<'_> {
    fn default() -> Self {
        Self {
            tracked: &[],
            cargo: "",
            handbook: "",
            prek: "",
            test: "",
            lints: "[lints]\nworkspace = true\n",
            suites: [("sandcastle-gcp", "contract"), ("sandcastle-cli", "e2e")]
                .map(|(package, suite)| suite_of(package, suite, "example", false)),
            start: None,
        }
    }
}

/// The members query's entry of `package` with its target `suite`; it passes the runner's check as
/// an example the tests do not run.
fn suite_of(package: &str, suite: &str, kind: &str, test: bool) -> serde_json::Value {
    let path = format!("/w/examples/{suite}/main.rs");
    serde_json::json!({"name": package, "manifest_path": "a/Cargo.toml", "targets": [
        {"kind": [kind], "name": suite, "test": test, "src_path": path},
    ]})
}

impl World<'_> {
    /// `xtask ci` in the workspace at `root`, of the members `a` and `b`: its exit code, its stdout
    /// and the calls of `cargo`, `prek` and the test binary.
    fn ci(self, root: &Path) -> (Option<i32>, String, String) {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let mut packages = Vec::from(self.suites);
        for (name, lints) in [("a", "[lints]\nworkspace = true\n"), ("b", self.lints)] {
            fs::create_dir_all(root.join(name)).unwrap();
            let manifest = format!("{name}/Cargo.toml");
            let package = format!("[package]\nname = \"{name}\"\n\n{lints}");
            fs::write(root.join(&manifest), package).unwrap();
            packages.push(serde_json::json!({"name": name, "manifest_path": manifest}));
        }
        let metadata = serde_json::json!({ "packages": packages });
        let artifact = serde_json::json!({
            "reason": "compiler-artifact",
            "profile": {"test": true},
            "executable": bin.join("it"),
            "manifest_path": root.join("a/Cargo.toml"),
            "target": {"name": "it"},
        });
        for (file, text) in [
            ("metadata", metadata.to_string()),
            ("artifact", artifact.to_string()),
            ("tracked", self.tracked.join("\0")),
            ("tree", "given\n".into()),
            ("log", String::new()),
        ] {
            fs::write(root.join(file), text).unwrap();
        }
        let cargo = format!(
            "{}\ncase \"$*\" in metadata*) cat metadata ;; *--no-run*) cat artifact ;; esac",
            self.cargo
        );
        let test = format!(
            "if [ \"$1\" = --list ]; then echo 'reads: test'; exit; fi\n{}",
            self.test
        );
        for (name, does) in [
            ("cargo", &*cargo),
            ("mise", self.handbook),
            ("prek", self.prek),
            ("it", &test),
        ] {
            let does = format!("echo \"{name} $*\" >> \"$LOG\"\n{does}\n");
            script(&bin, name, &does);
        }
        git_double(&bin);
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut xtask = Command::new(env!("CARGO_BIN_EXE_xtask"));
        xtask
            .arg("ci")
            .current_dir(root)
            .env("PATH", path)
            .env("CARGO", bin.join("cargo"))
            .env("LOG", root.join("log"))
            .env("TREE", root.join("tree"))
            .env("TRACKED", root.join("tracked"))
            // the tree's one file stands for its diff
            .env("DIFF", root.join("tree"))
            .env_remove("SANDCASTLE_CI_START")
            .env_remove("CI_BUDGET_SECONDS")
            .env_remove("TEST_BUDGET_SECONDS")
            .envs(self.start.map(|start| ("SANDCASTLE_CI_START", start)));
        let out = output(&mut xtask);
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            fs::read_to_string(root.join("log")).unwrap(),
        )
    }
}

/// Writes `n` lines to `path` under `root`, its directories created.
fn lines(root: &Path, path: &str, n: usize) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "line\n".repeat(n)).unwrap();
}

// What each check of a run calls.
const MEMBERS: &str = "cargo metadata --format-version 1 --no-deps --locked\n";
const CLIPPY: &str = "cargo clippy --quiet --workspace --all-targets --locked -- -D warnings\n";
const BUILD: &str = "cargo test --workspace --locked --quiet --no-run --message-format=json\n";
const TESTS: &str = "it --list --format terse\n\
                     it --exact reads --test-threads=1\n\
                     cargo test --workspace --locked --doc\n";
const HANDBOOK: &str = "mise run docs:check\n";
const HOOKS: &str = "prek run --all-files\n";
const FIXES: &str = "cargo clippy --quiet --workspace --all-targets --locked \
                     --message-format short --fix --allow-dirty --allow-staged\n";

/// A clippy that finds: its check stops at `a`, its fix writes into the tree and lists the rest.
const CLIPPY_FINDS: &str = "case \"$*\" in clippy*--fix*) echo 'clippy fixed' >> \"$TREE\"; \
                            echo 'b/src/lib.rs:1:1: warning: a finding in b' >&2 ;; \
                            clippy*) echo 'error: a finding in a'; exit 101 ;; esac";
/// A hook that finds, and fixes the file.
const HOOK_FINDS: &str =
    "echo 'a hook fixed' >> \"$TREE\"; echo 'trailing-whitespace: Failed'; exit 1";

#[test]
fn a_tree_without_a_finding_passes_every_check_once() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, log) = World::default().ci(dir.path());
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("\nci: 2 passed, 0 failed in "), "{out}");
    assert!(
        out.ends_with(&format!("s\nci: commit {SHA}, exit 0\n")),
        "{out}"
    );
    // clippy's fix, which checks every crate again, is no part of it
    assert_eq!(
        log,
        [MEMBERS, CLIPPY, HANDBOOK, BUILD, TESTS, HOOKS].concat()
    );
}

#[test]
fn one_run_tells_every_kind_of_finding_and_its_tests_judge_the_tree_it_was_given() {
    let dir = tempfile::tempdir().unwrap();
    lines(dir.path(), "a/src/lib.rs", 501);
    let (code, out, log) = World {
        tracked: &["a/src/lib.rs"],
        cargo: CLIPPY_FINDS,
        prek: HOOK_FINDS,
        test: "echo \"the tree: $(cat \"$TREE\").\"; exit 1",
        ..World::default()
    }
    .ci(dir.path());
    assert_eq!(code, Some(1), "{out}");
    for told in [
        "ci: a/src/lib.rs has 501 lines, over the limit of 500\n",
        // neither the hooks nor clippy had written into it
        "FAIL it::reads\nthe tree: given.\n",
        "ci: 1 passed, 1 failed in ",
        "trailing-whitespace: Failed\n",
    ] {
        assert!(out.contains(told), "{told}: {out}");
    }
    // clippy's whole list, in place of its check's
    let end = format!(
        "b/src/lib.rs:1:1: warning: a finding in b\n\
         ci: clippy fixed what it could by itself; its fixes are to be committed\n\
         ci: clippy found the warnings above\n\
         ci: refused by: the file lengths, clippy, the tests, the commit hooks\n\
         ci: commit {SHA}, exit 1\n"
    );
    assert!(
        out.ends_with(&end) && !out.contains("a finding in a"),
        "{out}"
    );
    assert_eq!(
        log,
        [MEMBERS, CLIPPY, HANDBOOK, BUILD, TESTS, HOOKS, FIXES].concat()
    );
}

#[test]
fn no_test_is_run_where_a_suite_that_reaches_outside_would_be_one() {
    let [contract, e2e] = World::default().suites;
    for suites in [
        [suite_of("sandcastle-gcp", "contract", "test", true), e2e],
        [contract, suite_of("sandcastle-cli", "e2e", "example", true)],
    ] {
        let dir = tempfile::tempdir().unwrap();
        lines(dir.path(), "a/src/lib.rs", 501);
        let (code, out, log) = World {
            tracked: &["a/src/lib.rs"],
            cargo: CLIPPY_FINDS,
            prek: HOOK_FINDS,
            suites,
            ..World::default()
        }
        .ci(dir.path());
        assert_eq!(code, Some(1), "{out}");
        // neither the tests' build nor a test binary was started
        assert_eq!(log, [MEMBERS, CLIPPY, HANDBOOK, HOOKS, FIXES].concat());
        for told in [
            "is a target the gate's tests run: it must be an example with test = false\n",
            "ci: a/src/lib.rs has 501 lines, over the limit of 500\n",
            "ci: no test is run: one might reach Google or a stand\n",
            "trailing-whitespace: Failed\n",
            "a finding in b\n",
        ] {
            assert!(out.contains(told), "{told}: {out}");
        }
        let end = format!(
            "ci: refused by: the members, the file lengths, clippy, the commit hooks\n\
             ci: not judged in full: the tests\n\
             ci: commit {SHA}, exit 1\n"
        );
        assert!(out.ends_with(&end), "{out}");
    }
}

#[test]
fn tests_that_do_not_build_are_left_out_and_the_hooks_still_told() {
    let dir = tempfile::tempdir().unwrap();
    let error = serde_json::json!({"message": {"rendered": "error: no such name\n"}});
    let (code, out, log) = World {
        cargo: &format!("if [ \"$1\" = test ]; then cat <<'END'\n{error}\nEND\nexit 101; fi"),
        prek: HOOK_FINDS,
        ..World::default()
    }
    .ci(dir.path());
    assert_eq!(code, Some(1), "{out}");
    for told in ["error: no such name\n", "trailing-whitespace: Failed\n"] {
        assert!(out.contains(told), "{told}: {out}");
    }
    let end = format!(
        "ci: refused by: the commit hooks\nci: not judged in full: the tests\n\
         ci: commit {SHA}, exit 1\n"
    );
    assert!(out.ends_with(&end), "{out}");
    assert_eq!(log, [MEMBERS, CLIPPY, HANDBOOK, BUILD, HOOKS].concat());
}

#[test]
fn past_the_run_deadline_no_check_is_started_and_the_run_names_them() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, log) = World {
        start: Some("0"),
        ..World::default()
    }
    .ci(dir.path());
    assert_eq!((code, &*log), (Some(1), ""), "{out}");
    let end = format!(
        "ci: not judged in full: the members, the file lengths, clippy, the handbook, the tests, \
         the commit hooks\n\
         ci: stopped at CI_BUDGET_SECONDS=300\nci: commit {SHA}, exit 1\n"
    );
    assert!(out.ends_with(&end), "{out}");
}

#[test]
fn a_member_without_the_workspace_lints_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, _) = World {
        // the text is there, but under another table: not the member's lints
        lints: "[package.metadata]\nlints.workspace = true\n",
        ..World::default()
    }
    .ci(dir.path());
    assert_eq!(code, Some(1), "{out}");
    assert!(
        out.starts_with("ci: member `b` (b/Cargo.toml) does not set lints.workspace = true\n"),
        "{out}"
    );
    assert!(out.contains("\nci: refused by: the members\n"), "{out}");
}

#[test]
fn every_tracked_file_over_500_lines_is_named_except_the_workspace_lockfile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, n) in [
        ("a/src/lib.rs", 501),
        ("docs/long.md", 700),
        ("scripts/stack.sh", 500),
        ("Cargo.lock", 4000),
        ("engineering/system/overview.md", 912),
        ("untracked.log", 900),
    ] {
        lines(root, path, n);
    }
    let (code, out, _) = World {
        tracked: &[
            "docs/long.md",
            "a/src/lib.rs",
            "scripts/stack.sh",
            "Cargo.lock",
            "engineering/system/overview.md",
        ],
        ..World::default()
    }
    .ci(root);
    assert_eq!(code, Some(1), "{out}");
    let named = "ci: a/src/lib.rs has 501 lines, over the limit of 500\n\
                 ci: docs/long.md has 700 lines, over the limit of 500\n\
                 ci: engineering/system/overview.md has 912 lines, over the limit of 500\n";
    assert!(
        out.starts_with(named) && out.matches("over the limit").count() == 3,
        "{out}"
    );
}

#[test]
fn the_findings_of_clippy_s_check_are_told_when_its_fix_lists_none() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, _) = World {
        cargo: "case \"$*\" in clippy*--fix*) exit 1 ;; \
                clippy*) echo 'error: a finding in a'; exit 101 ;; esac",
        ..World::default()
    }
    .ci(dir.path());
    assert_eq!(code, Some(1), "{out}");
    let end = format!(
        "error: a finding in a\nci: clippy found the warnings above\n\
         ci: refused by: clippy\nci: not judged in full: clippy's fixes\n\
         ci: commit {SHA}, exit 1\n"
    );
    assert!(out.ends_with(&end), "{out}");
}

#[test]
fn the_handbook_reports_style_warnings_but_only_fails_on_errors() {
    for exit in [0, 1] {
        let dir = tempfile::tempdir().unwrap();
        let (code, out, log) = World {
            handbook: &format!("echo 'Vale warning'; exit {exit}"),
            ..World::default()
        }
        .ci(dir.path());
        assert_eq!(code, Some(exit), "{out}");
        assert!(out.contains("Vale warning"), "{out}");
        assert_eq!(out.contains("ci: refused by: the handbook"), exit == 1);
        assert_eq!(
            log,
            [MEMBERS, CLIPPY, HANDBOOK, BUILD, TESTS, HOOKS].concat()
        );
    }
}
