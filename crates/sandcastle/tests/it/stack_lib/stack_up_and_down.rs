//! The entry scripts themselves, `scripts/stack-up.sh` and
//! `scripts/stack-down.sh`, each run as the stand runs it (its own shell
//! options and wiring), on a stand that is up: serve, the fake GitHub and the
//! registry are doubles, Docker a double holding nothing. A fresh start is
//! not run here: it builds the product, starts it and Docker's containers,
//! which no test in `ci` does (engineering/system/rules.md).

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    os::unix::process::ExitStatusExt,
    sync::Arc,
};

use super::stand_prints_the_roots_example::{Github, IDS};
use super::*;

/// A registry double answering every request 200: the `GET /v2/` stack-up
/// waits for.
fn registry() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let mut conn = conn.unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
        }
    });
    port
}

/// Runs the entry script `script` as `EPIC_ID` `t` of the stand `s`: its
/// code, stdout and stderr.
fn entry(s: &Stand, script: &str) -> (i32, String, String) {
    let out = Command::new(format!("{ROOT}/scripts/{script}"))
        .current_dir("/")
        .env("XDG_STATE_HOME", &s.home)
        .env("TMPDIR", s.state.path())
        .env("EPIC_ID", "t")
        .env_remove("SANDCASTLE_GCP_TEST_PROJECT")
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (
        out.status.code().unwrap(),
        text(out.stdout),
        text(out.stderr),
    )
}

/// stack-up on a stand that is up prints its doors (stack.env: its URLs,
/// tokens and scripts, and the roots example's lines with the approval id
/// each PR's reply shows), starting nothing; stack-down then ends the
/// stand's processes and removes its directory.
#[test]
fn stack_up_prints_a_running_stands_doors_and_stack_down_removes_it() {
    let (serve, _) = stand_double_approving(None);
    let github = Arc::new(Github::default());
    *github.ids.lock().unwrap() = IDS.map(str::to_owned).to_vec();
    // a later start: the fresh one opened the example's PRs
    *github.opened.lock().unwrap() = vec!["network-change".into(), "network-app-change".into()];
    let gh = format!("http://127.0.0.1:{}", github.serve());
    let s = Stand::with(serve, &gh);
    let docker = s.state.path().join("fake/docker");
    std::fs::create_dir_all(docker.parent().unwrap()).unwrap();
    // the stand's registry runs; nothing else of it is in Docker
    std::fs::write(
        &docker,
        "#!/usr/bin/env bash\n[[ \"$1 ${3-}\" != 'inspect {{.State.Running}}' ]] || echo true\n",
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let registry = format!("127.0.0.1:{}", registry());
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={:?}:"$PATH"; stack_scripts && stack_env {serve} {gh} tok {registry} >"$STACK_DIR/stack.env""#,
        docker.parent().unwrap()
    ));
    assert_eq!(code, 0, "{err}");
    // serve's and the fake GitHub's groups, recorded as stack-up's start
    // records them, each reaped once it ends: stack-down waits for no zombie
    let mut ends = Vec::new();
    for role in ["serve", "github"] {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let (code, _, err) = s.lib(&format!(
            r#"echo "{pid} $(started {pid})" | tee "$STACK_DIR/{role}.id" >>"$STACK_DIR/pids""#
        ));
        assert_eq!(code, 0, "{err}");
        ends.push(std::thread::spawn(move || child.wait().unwrap()));
    }

    let (code, out, err) = entry(&s, "stack-up.sh");
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        std::fs::read_to_string(s.dir().join("stack.env")).unwrap()
    );
    for line in [
        format!("SANDCASTLE_MCP_URL=http://127.0.0.1:{serve}/mcp"),
        format!("SANDCASTLE_GITHUB_URL={gh}"),
        format!("SANDCASTLE_REGISTRY={registry}"),
        format!("SANDCASTLE_ROOTS_NETWORK_PAGE={gh}/demo/platform/pull/1"),
        format!("SANDCASTLE_ROOTS_BOTH_PAGE={gh}/demo/platform/pull/2"),
    ] {
        assert!(out.lines().any(|l| l == line), "{line} in {out}");
    }
    let cli = evaluated(&s, "SANDCASTLE_APPROVER_CLI");
    for (stem, id) in ["NETWORK", "BOTH"].into_iter().zip(IDS) {
        let approve = format!("SANDCASTLE_ROOTS_{stem}_APPROVE='{cli} approve {id}'");
        assert!(out.lines().any(|l| l == approve), "{approve} in {out}");
    }
    assert!(err.contains("demo-agent's CLI"), "{err}");
    assert_eq!(github.seen("POST /repos/demo/platform/pulls"), 0);
    assert!(ends.iter().all(|end| !end.is_finished()));

    let (code, _, err) = entry(&s, "stack-down.sh");
    assert_eq!(code, 0, "{err}");
    assert!(err.ends_with("stack-down: t removed\n"), "{err}");
    assert!(!s.dir().exists());
    for end in ends {
        assert_eq!(end.join().unwrap().signal(), Some(libc::SIGTERM));
    }
}
