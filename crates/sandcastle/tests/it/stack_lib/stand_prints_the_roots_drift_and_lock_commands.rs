//! Beside each roots example PR's commands, `stack-up` prints, in each
//! output mode (stack.env, and the block of both stands, `gcp_block`): the
//! request that merges it by hand, an approver's unlock of each root with
//! the CLI and by comment, the drift plan run now and the reading of a
//! root's output in it, and the stand's scripts that make an apply slow,
//! interrupt one and make a root drift. The PRs are found by their branches,
//! whatever numbers were taken before them. `gcp-up` prints none of it.

use std::{os::unix::fs::PermissionsExt, sync::Arc};

use axum::{body::Body, extract::Request};

use super::approval::approving_bin;
use super::stand_opens_the_roots_example::printed_in;
use super::stand_prints_the_roots_example::{Github, IDS, value_in};
use super::stand_walks_the_roots_example::Walk;
use super::*;
use crate::common::send;

#[test]
fn stand_prints_the_roots_drift_and_lock_commands() {
    let marks = tempfile::tempdir().unwrap();
    let (port, _) = stand_double_approving(Some(marks.path().join("approved")));
    // a drift issue took #1, someone's PR #2
    let github = Arc::new(Github::after(2));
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
    let path = |name: &str| s.lib(&format!("script_path {name}")).1;
    let repo = "demo/platform";
    let mut expected: Vec<(String, String)> = [
        (
            "UNLOCK_NETWORK",
            format!("{cli} unlock-root {repo} network"),
        ),
        (
            "UNLOCK_NETWORK_COMMENT",
            format!("sandcastle unlock-root {repo} network"),
        ),
        ("UNLOCK_APP", format!("{cli} unlock-root {repo} app")),
        (
            "UNLOCK_APP_COMMENT",
            format!("sandcastle unlock-root {repo} app"),
        ),
        ("DRIFT_NETWORK", format!("{} network", path("roots-drift"))),
        ("DRIFT_APP", format!("{} app", path("roots-drift"))),
        ("SLOW_APPLY", path("roots-slow")),
        ("INTERRUPT", path("roots-interrupt")),
        ("DRIFT_PLAN", format!("{cli} drift-plan")),
        ("DRIFT_OUTPUT", format!("{cli} drift-plan <run> <root>")),
    ]
    .map(|(key, value)| (key.to_owned(), value))
    .to_vec();
    for (n, stem) in [(3, "NETWORK"), (4, "BOTH")] {
        let stand = format!("curl -sS -X POST {gh}/_stand/repos/{repo}/pulls/{n}");
        for (key, value) in [
            ("PAGE", format!("{gh}/{repo}/pull/{n}")),
            ("STATUS", format!("{cli} roots {repo}#{n}")),
            ("APPROVE", format!("{cli} approve {}", IDS[n - 3])),
            ("PUSH", format!("{stand}/push")),
            (
                "HAND_MERGE",
                format!("{stand}/merge -d merge_method=squash"),
            ),
            (
                "MOVE_BASE_TO_HEAD",
                format!("{} head {n}", path("base-move")),
            ),
        ] {
            expected.push((format!("{stem}_{key}"), value));
        }
    }
    let shows = || {
        let (code, _, err) = s.lib(&format!(
            r#"source scripts/stack-lib/gcp.sh && gcp_block "{env}" "{gcp}" >"{block}""#
        ));
        assert_eq!(code, 0, "{err}");
        for file in [&env, &block] {
            for (key, value) in &expected {
                let printed = value_in(&s, file, &format!("SANDCASTLE_ROOTS_{key}"));
                assert_eq!(printed, *value, "{key}");
            }
        }
    };
    shows();

    // a later start of the stand finds the same PRs, opening none
    let first = std::fs::read_to_string(&env).unwrap();
    let (code, _, err) = s.up("cli_lines; roots_env \"$SANDCASTLE_GITHUB_URL\"");
    assert_eq!(code, 0, "{err}");
    shows();
    assert_eq!(std::fs::read_to_string(&env).unwrap(), first);
    assert_eq!(github.seen("POST /repos/demo/platform/pulls"), 2);

    // every script named is one the stand writes
    for name in ["roots-slow", "roots-interrupt", "roots-drift"] {
        let mode = std::fs::metadata(s.dir().join(name)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o100, 0o100, "{name}");
    }
    let gcp_up = std::fs::read_to_string(format!("{ROOT}/scripts/gcp-up.sh")).unwrap();
    for roots in ["ROOTS_", "roots_env", "roots_example", "roots_commands"] {
        assert!(!gcp_up.contains(roots), "{roots}");
    }
}

/// The printed hand merge puts a commit on `main` that the next pass turns
/// red, with the repository's pinned drift issue; the next start prints it
/// no more for that PR, whose roots are still to approve and apply, and
/// still for the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_prints_the_roots_drift_and_lock_commands_after_a_hand_merge() {
    let mut w = Walk::started().await;
    let before = w.main().await;
    let merge = w.e.printed("SANDCASTLE_ROOTS_NETWORK_HAND_MERGE");
    let url = merge.strip_prefix("curl -sS -X POST ").expect(&merge);
    let (url, form) = url.split_once(" -d ").expect(url);
    let request = Request::post(url.strip_prefix(&w.e.f.base).expect(url))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form.to_owned()))
        .unwrap();
    let (status, answer) = send(w.e.f.fake.clone(), request).await;
    assert_eq!(status, 200, "{answer}");
    let merged = w.main().await;
    assert_ne!(merged, before);
    while !w.red(&merged).await {
        w.e.f.answers.recv().await.unwrap();
        w.pass().await;
    }
    let (_, issues) = w.e.f.read("/repos/demo/platform/issues").await;
    let drift = issues.as_array().unwrap().iter();
    let drift: Vec<_> = drift.filter(|i| i.get("pull_request").is_none()).collect();
    assert_eq!(drift.len(), 1, "{issues}");
    let body = drift[0]["body"].as_str().unwrap();
    assert!(body.contains("`network` of demo/platform#1"), "{body}");

    let out = w.e.step("").await;
    let merge = |stem: &str| printed_in(&out, &format!("SANDCASTLE_ROOTS_{stem}_HAND_MERGE"));
    assert_eq!(merge("NETWORK"), None);
    assert!(merge("BOTH").is_some(), "{out}");
    let approve = printed_in(&out, "SANDCASTLE_ROOTS_NETWORK_APPROVE").expect(&out);
    let id = w.e.record(1).approval.unwrap();
    assert!(approve.ends_with(&format!(" approve {id}")), "{out}");
}

/// The printed CLI commands are ones the CLI and `serve` take: a root made to
/// drift shows in the drift plan's output, and an unlock of a root releases
/// the PR holding it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_prints_the_roots_drift_and_lock_commands_the_cli_takes() {
    let mut w = Walk::started().await;
    w.plans.drifted.lock().unwrap().push("roots/app".into());
    let (code, out) = w.cli("SANDCASTLE_ROOTS_DRIFT_PLAN", "").await;
    assert_eq!(code, 0, "{out}");
    let planned: serde_json::Value = serde_yaml::from_str(&out).unwrap();
    assert_eq!(planned["roots"], serde_json::json!(["network", "app"]));
    let start = w.e.h.executor.drifts.lock().unwrap()[0].clone();
    assert_eq!(planned["run"], start.run.as_str());
    let run = w.e.f.drift_run(&w.e.h, &start, &w.plans);
    assert!(run.run(&start.run).await.unwrap());
    let read = w.e.printed("SANDCASTLE_ROOTS_DRIFT_OUTPUT");
    let read = read.replace("<run>", &start.run).replace("<root>", "app");
    let args: Vec<&str> = read.split(' ').skip(1).collect();
    let (code, out) = w.run_cli(&args).await;
    assert_eq!(code, 0, "{out}");
    let output: serde_json::Value = serde_yaml::from_str(&out).unwrap();
    assert_eq!(output["state"], "drifted", "{output}");

    w.app_offered().await; // PR #2 holds both roots' repository: network, applied
    let (code, out) = w.cli("SANDCASTLE_ROOTS_UNLOCK_NETWORK", "").await;
    assert_eq!(code, 0, "{out}");
    let unlocked: serde_json::Value = serde_yaml::from_str(&out).unwrap();
    assert_eq!(unlocked["root"], "network");
    assert_eq!(unlocked["pr"], "demo/platform#2");
}

/// `roots-interrupt` kills this stand's apply run with every process under
/// it, and nothing else: not `serve`, in whose process group it is, nor this
/// stand's plan run, nor another stand's apply run. Each process here is a
/// copy of bash under the binary's path, its subcommand a script of the
/// test's.
#[test]
fn stand_prints_the_roots_drift_and_lock_commands_interrupt_this_stands_apply_alone() {
    let mut s = Stand::new();
    let work = s.state.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let bin = s.dir().join("bin/sandcastle").display().to_string();
    let other = s.dir().with_file_name("t2").join("bin/sandcastle");
    let (code, _, err) = s.lib(&format!(
        r#"mkdir -p "{}" && cp "$(type -P bash)" "$BIN" && cp "$BIN" "{}" && platform_repo && roots_slow"#,
        other.parent().unwrap().display(),
        other.display()
    ));
    assert_eq!(code, 0, "{err}");
    let script = |name: &str, text: &str| std::fs::write(work.join(name), text).unwrap();
    // as tofu and its provisioner are under the run
    script(
        "root-apply",
        "echo \"apply-$4 $$\" >>up\nbash tofu \"$4\" &\nwait\n",
    );
    script("tofu", "echo \"tofu-$1 $$\" >>up\nsleep 300\n:\n");
    script("root-run", "echo \"plan $$\" >>up\nexec sleep 300\n");
    script(
        "serve",
        &format!(
            "'{bin}' root-apply --settings s --run mine --launch k &\n\
             '{}' root-apply --settings s --run other --launch k &\n\
             '{bin}' root-run --settings s --run mine --launch k &\nwait\n",
            other.display()
        ),
    );
    let serve = s.spawn(
        "serve",
        &format!("cd '{}' && exec '{bin}' serve", work.display()),
    );
    let state = s.dir().join("roots-state");
    for file in ["network.tfstate", ".network.tfstate.lock.info"] {
        std::fs::write(state.join(file), "{}").unwrap();
    }
    let (code, _, err) = s.up(&format!(
        r#"until (( $(wc -l <"{0}" 2>/dev/null || echo 0) == 5 )) && pgrep -P "$(sed -n 's/^tofu-mine //p' "{0}")" >/dev/null; do ((SECONDS < deadline)); done"#,
        work.join("up").display()
    ));
    assert_eq!(code, 0, "{err}");
    let up = std::fs::read_to_string(work.join("up")).unwrap();
    let pid = |name: &str| {
        let line = up.lines().find_map(|l| l.strip_prefix(&format!("{name} ")));
        line.unwrap().to_owned()
    };
    let runs = |s: &Stand, pid: &str| !s.lib(&format!("started {pid}")).1.is_empty();
    let sleep = s.lib(&format!("pgrep -P {}", pid("tofu-mine"))).1;

    let (code, _, err) = s.up("roots_interrupt");
    assert_eq!(code, 0, "{err}");
    for gone in [pid("apply-mine"), pid("tofu-mine"), sleep] {
        assert!(!runs(&s, &gone), "{gone} in {up}");
    }
    for lives in [
        pid("apply-other"),
        pid("tofu-other"),
        pid("plan"),
        serve.to_string(),
    ] {
        assert!(runs(&s, &lives), "{lives} in {up}");
    }
    // no slow apply is left armed, no lock's file; the state stays
    assert!(!s.dir().join("roots-slow-armed").exists());
    assert!(!state.join(".network.tfstate.lock.info").exists());
    assert!(state.join("network.tfstate").exists());

    let (code, _, err) = s.up("roots_interrupt");
    assert_eq!(code, 1, "{err}");
    let path = |name: &str| s.dir().join(name).display().to_string();
    let refusal = format!(
        "roots-interrupt: no apply run of t runs: first arm the slow apply ({}), then apply a \
         plan set that has changes ({} apply <plan-set-id>, the id from the PR's reply), then \
         interrupt it",
        path("roots-slow"),
        path("approver-cli")
    );
    assert_eq!(err, refusal);
}

/// A root's apply ends at once, but the one after `roots-slow`, alone: the
/// command its resource runs, as a root's code holds it, with a double of
/// `sleep`.
#[test]
fn stand_prints_the_roots_drift_and_lock_commands_slow_one_apply() {
    let s = Stand::new();
    let shim = shim(&s, "sleep", "echo \"slept $*\"");
    assert_eq!(s.lib("platform_repo").0, 0);
    let main = s.dir().join("platform/demo/platform/network-change");
    let main = std::fs::read_to_string(main.join("roots/network/main.tf")).unwrap();
    let value = |key: &str| {
        let after = main.split(key).nth(1).expect(&main);
        let line = after.lines().next().unwrap().split_once('"').unwrap().1;
        line.rsplit_once('"').unwrap().0.replace("\\\"", "\"")
    };
    let applied = || {
        let out = Command::new("sh")
            .args(["-c", &value("command ")])
            .env("SLOW", value("SLOW ="))
            .env("PATH", &shim)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(applied(), "");
    assert_eq!(s.lib("roots_slow").0, 0);
    assert_eq!(applied(), "slept 300\n");
    assert_eq!(applied(), "");
}

/// `roots-drift` applies other code of the root it is given on that root's
/// own state, with the stand's `tofu` (a double here), never waiting for an
/// armed slow apply; it says so when `tofu` fails, and refuses any other
/// root.
#[test]
fn stand_prints_the_roots_drift_and_lock_commands_make_a_root_drift() {
    let s = Stand::new();
    let seen = s.state.path().join("seen").display().to_string();
    let shim = shim(
        &s,
        "tofu",
        &format!(
            "echo \"$2 $*\" >>'{seen}'; cp \"${{1#-chdir=}}/main.tf\" '{seen}.tf'; [[ ! -e '{seen}.fail' ]]"
        ),
    );
    let (code, _, err) = s.lib(&format!("export PATH='{shim}'; stack_scripts"));
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = s.lib("roots_drift app");
    assert_eq!(code, 0, "{err}");
    let calls = std::fs::read_to_string(&seen).unwrap();
    let verbs: Vec<&str> = (calls.lines().map(|l| l.split(' ').next().unwrap())).collect();
    assert_eq!(verbs, ["init", "apply"]);
    let code = std::fs::read_to_string(format!("{seen}.tf")).unwrap();
    let state = s.dir().join("roots-state/app.tfstate");
    assert!(
        code.contains(&format!("path = \"{}\"", state.display())),
        "{code}"
    );
    assert!(
        code.contains("\"the app of t, changed by hand outside Sandcastle\""),
        "{code}"
    );
    assert!(!code.contains("provisioner"), "{code}");

    std::fs::write(format!("{seen}.fail"), "").unwrap();
    let (code, _, err) = s.lib("roots_drift network");
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("network was not changed"), "{err}");
    for wrong in ["", "dns", "network app"] {
        assert_eq!(s.lib(&format!("roots_drift {wrong}")).0, 2, "{wrong}");
    }
}

/// A `PATH` whose `name` is the bash script `script`, before the caller's.
fn shim(s: &Stand, name: &str, script: &str) -> String {
    let dir = s.state.path().join("shims");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(name);
    std::fs::write(&file, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap())
}
