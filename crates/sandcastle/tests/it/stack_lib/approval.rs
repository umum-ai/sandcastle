//! The approval of the pending config by the fresh start of the stand, and
//! what a restart of serve approves.

use super::*;

/// The id of the config the [`approving_bin`] shows as pending: YAML
/// quotes an id of digits alone, as `config` prints it.
const PENDING: &str = "1234567890123456";

/// The stand's binary as a double of the CLI against the stand: each call
/// is a line of `<bin>.calls` (its arguments, then `SANDCASTLE_URL`,
/// `SANDCASTLE_TOKEN_DIR` and `SANDCASTLE_TOKEN`, `|`-separated), `login`'s
/// standard input goes to `<bin>.login`; `config` answers no pending config
/// `nulls` times, then [`PENDING`]; `approve-config` of that id writes the
/// file `approved` and prints `{id, commit}`, of any other id refuses it
/// (`unknown_config`, exit 1); `serve` listens.
fn approving_bin(s: &Stand, approved: &Path, nulls: usize) {
    s.bin(&format!(
        r#"printf '%s|%s|%s|%s\n' "$*" "${{SANDCASTLE_URL-}}" "${{SANDCASTLE_TOKEN_DIR-}}" "${{SANDCASTLE_TOKEN-unset}}" >>"$0.calls"
case $1 in
  serve) echo "listening on ${{*: -1}}"; exec sleep 60 ;;
  login) cat >"$0.login"; echo "logged in to $SANDCASTLE_URL" >&2 ;;
  config)
    if (($(grep -c '^config|' "$0.calls") <= {nulls})); then printf 'current: null\npending: null\n'
    else printf "current: null\npending:\n  commit: abc\n  id: '{PENDING}'\n  link: http://gh/demo/control/blob/abc/sandcastle.yaml\n  problems: []\n"; fi ;;
  approve-config)
    [[ $2 == {PENDING} ]] || {{ echo "unknown_config: $2 was never a pending config" >&2; exit 1; }}
    touch "{}"; printf 'commit: abc\nid: %s\n' "$2" ;;
  *) exit 1 ;;
esac"#,
        approved.display()
    ));
}

/// The calls the [`approving_bin`] got, each a line.
fn calls(s: &Stand) -> Vec<String> {
    let calls = std::fs::read_to_string(s.dir().join("bin/sandcastle.calls"));
    calls
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A fresh start approves the first config as the stand's approver, through
/// the CLI as `SANDCASTLE_APPROVER_CLI` runs it (the stand's URL, the
/// approver's token directory, no `SANDCASTLE_TOKEN)`: its login by exchange
/// of the approver's GitHub token, `config` until a config shows as pending
/// (the reconciler pass at serve's start reads it), `approve-config` of that
/// id. Only then does it exchange demo-agent's GitHub token, which the
/// double refuses before the approval as serve does, and prints that token,
/// judging the stand ready without any token.
#[test]
fn the_fresh_start_approves_the_pending_config_as_the_approver_then_prints_demo_agents_token() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let s = Stand::new();
    approving_bin(&s, &approved, 2);
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} http://127.0.0.1:{port} reg:5000 >"$STACK_DIR/stack.env""#
    ));
    assert_eq!(code, 0, "{err}");
    assert!(approved.exists());
    assert!(
        err.contains(&format!(
            "demo-approver approved the config {PENDING} of demo/control"
        )),
        "{err}"
    );
    let tokens = s.dir().join("approver-cli-tokens");
    let as_approver = format!("|http://127.0.0.1:{port}|{}|unset", tokens.display());
    let config = format!("config{as_approver}");
    assert_eq!(
        calls(&s),
        [
            format!("login --github-token{as_approver}"),
            config.clone(),
            config.clone(),
            config,
            format!("approve-config {PENDING}{as_approver}"),
        ]
    );
    let [(_, allowed), _, (_, approver_github), _] = sandcastle_local::fake_github::USERS;
    let login = std::fs::read_to_string(s.dir().join("bin/sandcastle.login")).unwrap();
    assert_eq!(login, approver_github);
    // the environment holds demo-agent's token, issued after the approval
    assert_eq!(evaluated(&s, "SANDCASTLE_TOKEN"), ISSUED);
    assert_eq!(evaluated(&s, "SANDCASTLE_APPROVER_TOKEN"), ISSUED_APPROVER);
    let seen = seen.lock().unwrap().clone();
    let exchanges = seen
        .iter()
        .filter(|r| r.starts_with("POST /oauth/token") && r.contains(allowed));
    assert_eq!(exchanges.count(), 1, "{seen:?}");
    // the readiness checks sent no token
    assert!(
        seen.iter()
            .all(|r| r.starts_with("POST /oauth/token") || !r.contains("Bearer")),
        "{seen:?}"
    );
}

/// With `SANDCASTLE_UNAPPROVED=1` a fresh start approves nothing and asks
/// nothing of the CLI: `SANDCASTLE_TOKEN` is printed empty, demo-agent's
/// exchange never sent, the approver's token printed as always. Any value
/// but 1 (or unset) is refused.
#[test]
fn a_fresh_start_with_nothing_approved_prints_no_agent_token() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let s = Stand::new();
    approving_bin(&s, &approved, 0);
    let (code, env, err) = s.up(&format!(
        "SANDCASTLE_UNAPPROVED=1 source scripts/stack-lib.sh; pause() {{ :; }}; check_limits && fresh_env {port} http://127.0.0.1:{port} reg:5000"
    ));
    assert_eq!(code, 0, "{err}");
    assert!(env.lines().any(|l| l == "SANDCASTLE_TOKEN=''"), "{env}");
    assert!(
        env.lines()
            .any(|l| l == format!("SANDCASTLE_APPROVER_TOKEN={ISSUED_APPROVER}")),
        "{env}"
    );
    assert!(err.contains("SANDCASTLE_UNAPPROVED=1"), "{err}");
    assert_eq!(calls(&s), Vec::<String>::new());
    assert!(!approved.exists());
    let allowed = sandcastle_local::fake_github::USERS[0].1;
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.contains(allowed)), "{seen:?}");
    for wrong in ["0", "yes", "true"] {
        let (code, _, err) = s.lib(&format!(
            "SANDCASTLE_UNAPPROVED={wrong} source scripts/stack-lib.sh; check_limits"
        ));
        assert_eq!(code, 2, "{wrong}");
        assert!(err.contains("SANDCASTLE_UNAPPROVED"), "{err}");
    }
}

/// The wait for a pending config is bounded by stack-up's deadline: past
/// it, the start fails saying what `config` answered, approving nothing.
#[test]
fn a_config_never_pending_fails_the_fresh_start_at_its_deadline() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let s = Stand::new();
    approving_bin(&s, &approved, usize::MAX >> 1);
    std::fs::write(s.dir().join("pids"), "").unwrap();
    let (code, _, err) = s.up("TEARDOWN=; deadline=$SECONDS; approve_first_config 4242");
    assert_eq!(code, 1);
    assert!(
        err.contains("no config of demo/control showed as pending in 60s")
            && err.contains("pending: null"),
        "{err}"
    );
    assert!(!calls(&s).iter().any(|c| c.starts_with("approve-config")));
    assert!(!approved.exists());
}

/// A restart of serve (stack-up's restore of a stand whose serve died)
/// approves nothing, though the control repository's head shows as pending:
/// serve alone runs again, no login, `config` or `approve-config`, no
/// exchange; the approver sees the head's config still pending.
#[test]
fn a_restart_of_serve_approves_nothing_with_another_config_pending() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, seen) = stand_double_approving(Some(approved.clone()));
    let mut s = Stand::with(port, &format!("http://127.0.0.1:{port}"));
    approving_bin(&s, &approved, 0);
    s.spawn("github", "exec sleep 60");
    let (code, _, err) = s.up("restore");
    assert_eq!(code, 0, "{err}");
    assert!(s.alive("serve"));
    let calls = calls(&s);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("serve --settings "), "{calls:?}");
    assert!(!approved.exists());
    let seen = seen.lock().unwrap().clone();
    assert!(
        !seen.iter().any(|r| r.starts_with("POST /oauth/token")),
        "{seen:?}"
    );
    let out = Command::new("sh")
        .args([
            "-c",
            &format!("{} config", printed(&s, "SANDCASTLE_APPROVER_CLI")),
        ])
        .output()
        .unwrap();
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains(&format!("id: '{PENDING}'")), "{shown}");
    assert!(!approved.exists());
}
