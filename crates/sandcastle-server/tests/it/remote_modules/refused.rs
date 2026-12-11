//! A remote source that cannot be approved fails at `trust`, naming the
//! service whose module calls it.

use super::*;

async fn refused(h: &Harness, overrides: Value) -> String {
    let result = run(h, "demo", overrides).await;
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.unwrap();
    assert_eq!(error.step, "trust");
    assert!(h.builder.builds.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
    error.message
}

const ACCEPTED: &str = "only a local source (./…, ../…) or a GitHub git source pinned to a full commit SHA is accepted: git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>";
const NOT_PINNED: &str = "its ref must be a full commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or a short SHA";

/// The sources `trust` refuses, each with why (what follows the source).
fn refused_sources(m1: &str, named: &str, unknown: &str) -> Vec<(String, String)> {
    vec![
        ("hashicorp/consul/aws".into(), format!(": {ACCEPTED}")),
        (
            format!("git::https://gitlab.com/demo/modules.git//notice?ref={m1}"),
            format!(": {ACCEPTED}"),
        ),
        (
            format!("github.com/demo/unlisted//notice?ref={m1}"),
            ": the repository demo/unlisted is not in repos, so no module is fetched from it"
                .into(),
        ),
        (
            "github.com/demo/modules//notice".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            "github.com/demo/modules//notice?ref=main".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            "git::https://github.com/demo/modules.git//notice?ref=v1".into(),
            format!(": {NOT_PINNED}"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={}", &m1[..7]),
            format!(": {NOT_PINNED}"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={named}"),
            format!(": the commit {named} does not exist in demo/modules"),
        ),
        (
            format!("github.com/demo/modules//notice?ref={unknown}"),
            format!(": the commit {unknown} does not exist in demo/modules"),
        ),
        (
            format!("github.com/demo/modules//../out?ref={m1}"),
            ": its directory \"../out\" leaves the repository demo/modules".into(),
        ),
        (
            format!("github.com/demo/modules//nowhere?ref={m1}"),
            format!(": its directory \"nowhere\" names no directory of demo/modules at {m1}"),
        ),
    ]
}

/// Each refusal of a remote source fails at `trust`, naming the file, the
/// block and the source as written.
#[tokio::test]
async fn each_remote_source_that_cannot_be_approved_fails_at_trust() {
    let h = harness();
    let m1 = modules(&h, "modules-one", "one");
    let escape = call("out", "../../outside");
    commit(
        &h,
        "demo/modules",
        "escape",
        "modules-escape",
        &[("escape/main.tf", &escape)],
    );
    let m_escape = sha("modules-escape");
    // a branch named with 40 hex digits, at another commit
    let named = "abcdef0123456789abcdef0123456789abcdef01";
    h.github
        .set_commit("demo/modules", named, &m1, h.github.tree(&m1));
    let unknown = "0000000000000000000000000000000000000bad";
    let cases = refused_sources(&m1, named, unknown);
    for (i, (source, why)) in cases.into_iter().enumerate() {
        stack(
            &h,
            &format!("infra-refused-{i}"),
            &[("stack/x.tf", &call("x", &source))],
        );
        let message = refused(&h, json!({})).await;
        assert_eq!(
            message,
            format!("stack/x.tf: module \"x\" has the source \"{source}\"{why}"),
            "case {i}"
        );
    }
    // nothing asked of the unlisted repository
    let resolves = h.github.resolves.lock().unwrap().clone();
    assert!(
        resolves.iter().all(|(r, _)| r != "demo/unlisted"),
        "{resolves:?}"
    );
    let fetches = h.github.fetches.lock().unwrap().clone();
    assert!(
        fetches.iter().all(|(r, _)| r != "demo/unlisted"),
        "{fetches:?}"
    );

    // a local call leaving the remote repository names the call that reached it
    let source = format!("github.com/demo/modules//escape?ref={m_escape}");
    stack(&h, "infra-escape", &[("stack/x.tf", &call("x", &source))]);
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "escape/main.tf of demo/modules (reached by module \"x\" in stack/x.tf, source \"{source}\"): module \"out\" has the source \"../../outside\", which leaves the repository"
        )
    );
    // a test file's run block: downloaded by tofu init, never redirected
    let pinned = format!("github.com/demo/modules//notice?ref={m1}");
    let run_block = format!("run \"r\" {{\n  module {{\n    source = \"{pinned}\"\n  }}\n}}\n");
    stack(
        &h,
        "infra-test-file",
        &[("stack/tests/a.tftest.hcl", &run_block)],
    );
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "stack/tests/a.tftest.hcl: the module of run \"r\" has the source \"{pinned}\": a test file's module must be local (./…, ../…)"
        )
    );
}

/// A service module's refusal names the service and its repository first.
#[tokio::test]
async fn a_service_modules_remote_source_refused_names_the_service() {
    let h = harness();
    web(
        &h,
        "main",
        "web-tag",
        &call("r", "github.com/demo/modules//page?ref=v1"),
    );
    stack(
        &h,
        "infra-calls",
        &[("stack/svc.tf", &call("web", "../svc/web"))],
    );
    assert_eq!(
        refused(&h, json!({})).await,
        format!(
            "the service web (demo/web): deploy/app/main.tf: module \"r\" has the source \"github.com/demo/modules//page?ref=v1\": {NOT_PINNED}"
        )
    );
}
