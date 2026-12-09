//! Each stand's start prints the approver's step on a staging that waits
//! for approval as an exact command with the stand's approver login: the
//! local stand `SANDCASTLE_APPROVE`, `<SANDCASTLE_APPROVER_CLI> approve
//! <id>` (the CLI demo-approver's login is in), the Google Cloud stand
//! `SANDCASTLE_GCP_APPROVE`, REST's `POST /v1/approvals/<id>` with
//! demo-approver's token; each says it on stderr as the step once the
//! example's first staging waits for approval.

use super::approval::{PENDING, approving_bin};
use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};
use super::*;

/// The stderr line that gives the step `step`.
fn step_line(step: &str) -> String {
    format!(
        "once the example's first staging waits for approval (awaiting_approval), demo-approver approves it, <id> its approval.id: {step}"
    )
}

/// The local stand's fresh start: stack.env's `SANDCASTLE_APPROVE` is the
/// approver's CLI, which the start logged in as demo-approver, with
/// `approve <id>`; stderr says it after naming the CLIs, and the stand's
/// later starts say it again.
#[test]
fn stand_prints_approval_local() {
    let marks = tempfile::tempdir().unwrap();
    let approved = marks.path().join("approved");
    let (port, _) = stand_double_approving(Some(approved.clone()));
    let s = Stand::new();
    approving_bin(&s, &approved, 0);
    let (code, _, err) = s.up(&format!(
        r#"fresh_env {port} http://127.0.0.1:{port} reg:5000 >"$STACK_DIR/stack.env""#
    ));
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains(&format!("approved the config {PENDING}")),
        "{err}"
    );
    let cli = evaluated(&s, "SANDCASTLE_APPROVER_CLI");
    let step = evaluated(&s, "SANDCASTLE_APPROVE");
    assert_eq!(step, format!("{cli} approve <id>"));
    let lines: Vec<_> = err.lines().collect();
    let at = |line: &str| {
        lines
            .iter()
            .position(|l| *l == line)
            .unwrap_or_else(|| panic!("{line}\n{err}"))
    };
    let logged_in = r#"stack-up: demo-approver's CLI ("$SANDCASTLE_APPROVER_CLI") is logged in; "$SANDCASTLE_APPROVER_LOGIN" logs it in again"#;
    let said = format!("stack-up: {}", step_line(&step));
    assert!(at(logged_in) < at(&said), "{err}");
    // the CLI runs as the approver: its login is the approver's token directory's
    let tokens = s.dir().join("approver-cli-tokens");
    assert!(std::fs::read_dir(tokens).unwrap().next().is_some());

    // a later start of the live stand says it too
    let (code, _, err) = s.up("cli_lines");
    assert_eq!(code, 0, "{err}");
    assert!(err.lines().any(|l| l == said), "{err}");
}

/// The Google Cloud stand: gcp.env's `SANDCASTLE_GCP_APPROVE` is the POST
/// of `/v1/approvals/<id>` on serve's URL with the approver's token
/// (`SANDCASTLE_GCP_APPROVER_TOKEN`, which gcp-up exchanged for
/// demo-approver's GitHub token), the last thing gcp-up says; stack-up's
/// block of both stands carries both steps.
#[test]
fn stand_prints_approval_gcp() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, out, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let env = shims.stand("fixmate-r0", A).join("gcp.env");
    let value = |key: &str| {
        shims.lib(
            A,
            &format!("source {}; printf %s \"${key}\"", env.display()),
        )
    };
    let step = value("SANDCASTLE_GCP_APPROVE");
    let serve = output("public_url");
    assert_eq!(
        step,
        format!(
            "curl -sS -X POST --data-binary '' \"{serve}/v1/approvals/<id>\" -H \"Authorization: Bearer $SANDCASTLE_GCP_APPROVER_TOKEN\""
        )
    );
    assert!(out.contains("SANDCASTLE_GCP_APPROVE="), "{out}");
    assert_eq!(
        err.lines().last().unwrap(),
        format!("gcp-up: {}", step_line(&step))
    );
    // the token it names is demo-approver's
    let approver = value("SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN");
    assert_eq!(
        value("SANDCASTLE_GCP_APPROVER_TOKEN"),
        format!("sc-{approver}")
    );
    let approver_token = value("SANDCASTLE_GCP_APPROVER_TOKEN");
    let tokens = read(shims.stand("fixmate-r0", A).join("secrets/github-tokens"));
    assert!(
        tokens
            .lines()
            .any(|l| l == format!("demo-approver {approver}")),
        "{tokens}"
    );
    assert!(!step.contains(&approver_token), "{step}");

    // the block of both stands carries both steps
    let local = shims.dir.path().join("stack.env");
    let lines = shims.lib(
        A,
        "check_limits && stack_env 8080 http://127.0.0.1:9 tok reg:5000",
    );
    std::fs::write(&local, lines).unwrap();
    let local_step = shims.lib(
        A,
        &format!(
            "source {}; printf %s \"$SANDCASTLE_APPROVE\"",
            local.display()
        ),
    );
    assert!(
        local_step.ends_with("approver-cli approve <id>"),
        "{local_step}"
    );
    let block = shims.dir.path().join("block");
    let script = format!(
        "gcp_block {} {} >{}",
        local.display(),
        env.display(),
        block.display()
    );
    shims.lib(A, &script);
    let printed = |key: &str| {
        shims.lib(
            A,
            &format!("source {}; printf %s \"${key}\"", block.display()),
        )
    };
    assert_eq!(printed("SANDCASTLE_APPROVE"), local_step);
    assert_eq!(printed("SANDCASTLE_GCP_APPROVE"), step);
}
