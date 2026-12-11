//! The Google Cloud stand of `scripts/stack-lib/gcp.sh`, run with the
//! shims of `gcp_shims` on `PATH`: its keying by `EPIC_ID`, its credentials
//! and what it prints (`gcp_stand`: what `gcp-up` and `gcp-down` do).

use super::gcp_shims::Shims;

/// Two keys whose prefixes collide (32 bits of SHA-256).
pub(super) const A: &str = "000117ba";
pub(super) const B: &str = "0001a58b";

#[test]
fn two_keys_are_apart_in_one_project_even_on_one_prefix() {
    let shims = Shims::new("ya29.t");
    let keyed = |id: &str| shims.lib(id, r#"printf '%s\n' "$GCP_PREFIX" "$GCP_LABEL" "$GCP_DIR""#);
    let (a, b) = (keyed(A), keyed(B));
    assert_eq!(a, keyed(A));
    let a: Vec<_> = a.lines().collect();
    let b: Vec<_> = b.lines().collect();
    assert_eq!((a[0], b[0]), ("sc-e4edd498", "sc-e4edd498"));
    assert_ne!(keyed("epic-a").lines().next(), Some(a[0]));
    assert_eq!(a[1], format!("sandcastle-stand={A}"));
    let state = shims.dir.path().display().to_string();
    assert_eq!(a[2], format!("{state}/sandcastle/gcp/fixmate-r0/{A}"));
    assert_eq!(b[2], format!("{state}/sandcastle/gcp/fixmate-r0/{B}"));
    // apart from the local stand's directory, which a local teardown removes
    assert!(!a[2].contains("/stacks/"));

    // ownership is the exact owner of the kind: a label value the key, a
    // description (schedules, views, accounts) exactly GCP_LABEL; a short name or a
    // full path; the prefix alone owns nothing
    let select = |id: &str, f: &str, kind: &str, listed: &str| {
        let file = shims.dir.path().join("listed");
        std::fs::write(&file, listed).unwrap();
        shims.lib(id, &format!("{f} {kind} <{file:?}"))
    };
    let labelled = format!(
        "sc-e4edd498-serve\t{A}\n\
         sc-e4edd498-serve-b\t{B}\n\
         projects/p/locations/r/repositories/sc-e4edd498-images\t{A}\n\
         sc-e4edd498-labelled\tsandcastle-stand={A}\n\
         sc-e4edd498-bare\n\
         sc-e4edd498-near\t{A}0\n\
         other-serve\t{A}\n"
    );
    assert_eq!(
        select(A, "gcp_owned", "services", &labelled),
        "sc-e4edd498-serve\n\
         projects/p/locations/r/repositories/sc-e4edd498-images"
    );
    assert_eq!(
        select(B, "gcp_owned", "services", &labelled),
        "sc-e4edd498-serve-b"
    );
    assert_eq!(
        select(A, "gcp_foreign", "services", &labelled),
        "sc-e4edd498-serve-b\nsc-e4edd498-labelled\nsc-e4edd498-bare\nsc-e4edd498-near"
    );
    let cs = "projects/p/locations/r/jobs";
    let described = format!(
        "{cs}/sc-e4edd498-tick\tsandcastle-stand={A}\n\
         {cs}/sc-e4edd498-tick-id\t{A}\n\
         {cs}/sc-e4edd498-tick-notes\tsandcastle-stand={A} notes\n\
         {cs}/sc-e4edd498-tick-b\tsandcastle-stand={B}\n"
    );
    for kind in ["schedules", "views", "accounts"] {
        assert_eq!(
            select(A, "gcp_owned", kind, &described),
            format!("{cs}/sc-e4edd498-tick")
        );
        assert_eq!(
            select(A, "gcp_foreign", kind, &described),
            format!(
                "{cs}/sc-e4edd498-tick-id\n{cs}/sc-e4edd498-tick-notes\n{cs}/sc-e4edd498-tick-b"
            )
        );
    }
}

#[test]
fn credentials_come_from_the_host_gcloud() {
    let shims = Shims::new("ya29.from-gcloud");
    assert_eq!(
        shims.lib("t", r#"gcp_check && echo "$GOOGLE_OAUTH_ACCESS_TOKEN""#),
        "ya29.from-gcloud"
    );
    let (code, _, err) = Shims::new("").run("t", Some("fixmate-r0"), "scripts/gcp-up.sh");
    assert_eq!(code, 1);
    assert!(err.contains("gcloud auth login"), "{err}");
    for project in [None, Some(""), Some("Bad_Project")] {
        let (code, _, err) = shims.run("t", project, "scripts/gcp-up.sh");
        assert_eq!(code, 2, "{project:?}");
        assert!(err.contains("SANDCASTLE_GCP_TEST_PROJECT"), "{err}");
    }
}

#[test]
fn it_prints_the_stand_and_the_attempts_as_the_converge_identity() {
    let shims = Shims::new("ya29.t");
    let printed = shims.lib(
        "epic-a",
        "gcp_env https://serve.run.app https://gh.run.app cred 'gh agent' tok-a gh-approver tok-p \
         conv@p.iam.gserviceaccount.com store-b app-key state-b \
         europe-west1-docker.pkg.dev/p/images converge",
    );
    let keys: Vec<_> = printed
        .lines()
        .map(|l| l.split('=').next().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "SANDCASTLE_GCP_EPIC_ID",
            "SANDCASTLE_GCP_PROJECT",
            "SANDCASTLE_GCP_REGION",
            "SANDCASTLE_GCP_PREFIX",
            "SANDCASTLE_GCP_URL",
            "SANDCASTLE_GCP_MCP_URL",
            "SANDCASTLE_GCP_REST_URL",
            "SANDCASTLE_GCP_HEALTH_URL",
            "SANDCASTLE_GCP_GITHUB_URL",
            "SANDCASTLE_GCP_GITHUB_CREDENTIAL",
            "SANDCASTLE_GCP_GITHUB_TOKEN",
            "SANDCASTLE_GCP_TOKEN",
            "SANDCASTLE_GCP_APPROVER",
            "SANDCASTLE_GCP_APPROVER_GITHUB_TOKEN",
            "SANDCASTLE_GCP_APPROVER_TOKEN",
            "SANDCASTLE_GCP_CONVERGE_IDENTITY",
            "SANDCASTLE_GCP_STORE_BUCKET",
            "SANDCASTLE_GCP_APP_KEY_SECRET",
            "SANDCASTLE_GCP_STATE_BUCKET",
            "SANDCASTLE_GCP_IMAGES_REPOSITORY",
            "SANDCASTLE_GCP_CONVERGE_JOB",
            "SANDCASTLE_GCP_ATTEMPT_TRUST",
            "SANDCASTLE_GCP_ATTEMPT_CONFIG",
            "SANDCASTLE_GCP_ATTEMPT_APP_KEY",
            "SANDCASTLE_GCP_ATTEMPT_STORE",
            "SANDCASTLE_GCP_APPROVE",
            "SANDCASTLE_GCP_GITHUB_PAGE",
            "SANDCASTLE_GCP_CREATE_APP",
        ]
    );
    // eval-able, and each attempt runs gcloud as the converge identity
    let file = shims.dir.path().join("gcp.env");
    std::fs::write(&file, &printed).unwrap();
    let values = shims.lib(
        "epic-a",
        &format!(
            r#"source {file:?}; printf '%s\n' "$SANDCASTLE_GCP_MCP_URL" "$SANDCASTLE_GCP_GITHUB_TOKEN" "$SANDCASTLE_GCP_APPROVER"
            for a in TRUST CONFIG APP_KEY STORE; do v="SANDCASTLE_GCP_ATTEMPT_$a"; eval "${{!v}}" || true; done"#
        ),
    );
    assert_eq!(values, "https://serve.run.app/mcp\ngh agent\ndemo-approver");
    let as_converge = "--impersonate-service-account=conv@p.iam.gserviceaccount.com";
    assert_eq!(
        shims.log("gcloud").lines().collect::<Vec<_>>(),
        [
            format!("storage cp - gs://store-b/trust/attempt {as_converge}"),
            format!("storage cp - gs://store-b/config/attempt {as_converge}"),
            format!(
                "secrets versions access latest --secret=app-key --project=fixmate-r0 {as_converge}"
            ),
            format!("storage cp - gs://store-b/attempts/converge {as_converge}"),
        ]
    );
}

/// With both stands, stack-up's stdout ends in a block within the tail a
/// runner keeps (6,000 characters, stderr after it), with tokens of a real
/// length; the roots examples' lines, with their notes, come before it, the
/// local stand's first.
#[test]
fn the_block_of_both_stands_is_bounded() {
    let shims = Shims::new("ya29.t");
    let jwt = "e".repeat(500);
    let url = "https://sc-e4edd498-serve-123456789012.europe-west1.run.app";
    let local = shims.lib(
        A,
        &format!("APPROVER_TOKEN=x; check_limits && stack_env 8080 http://127.0.0.1:9 {jwt} reg:5000 {jwt}"),
    );
    let gcp = shims.lib(
        A,
        &format!(
            "gcp_env {url} {url} cred gh-agent {jwt} gh-approver {jwt} \
             sc-e4edd498-converge@fixmate-r0.iam.gserviceaccount.com sc-e4edd498-store sc-e4edd498-github-app-key \
             sc-e4edd498-state-123456789012 europe-west1-docker.pkg.dev/fixmate-r0/sc-e4edd498-images sc-e4edd498-converge
             GCP_SPEND=10.00 GCP_SPEND_ESTIMATED=10.00 GCP_SPEND_SOURCE=billing+estimate gcp_spend_env
             for s in \"${{GCP_SIZES[@]}}\"; do printf -v \"GCP_$s\" 1000Mi; done
             gcp_run_env sc-e4edd498-reconcile sc-e4edd498-tick \
               europe-west1-docker.pkg.dev/fixmate-r0/sc-e4edd498-instance/sandcastle@sha256:{} built 0123456789abcdef 1000s",
            "e".repeat(64)
        ),
    );
    let (stack_env, gcp_env) = (
        shims.dir.path().join("stack.env"),
        shims.dir.path().join("gcp.env"),
    );
    let roots = |stand: &str| {
        let page = format!("SANDCASTLE_{stand}ROOTS_BOTH_PAGE={url}/demo/platform/pull/2\n");
        format!("# SANDCASTLE_{stand}ROOTS_BOTH_APPLY: no plan set yet\n{page}").repeat(30)
    };
    let (of_local, of_gcp) = (roots(""), roots("GCP_"));
    std::fs::write(&stack_env, format!("{of_local}{local}")).unwrap();
    std::fs::write(&gcp_env, format!("{gcp}\n{of_gcp}")).unwrap();
    let block = shims.lib(A, &format!("gcp_block {stack_env:?} {gcp_env:?}"));
    assert!(block.starts_with(&of_local), "{block}");
    let (_, block) = block.split_once(&of_gcp).expect("the roots' lines");
    assert!(!block.contains("ROOTS_BOTH"), "{block}");
    assert!(
        local.len() + gcp.len() > 6000 - 1000,
        "{}",
        local.len() + gcp.len()
    );
    assert!(block.len() < 6000 - 1000, "{}", block.len());
    let keys: Vec<_> = block
        .lines()
        .map(|l| l.split('=').next().unwrap())
        .collect();
    for key in [
        "SANDCASTLE_MCP_URL",
        "SANDCASTLE_REST_URL",
        "SANDCASTLE_TOKEN",
        "SANDCASTLE_APPROVER_TOKEN",
        "SANDCASTLE_GITHUB_URL",
        "SANDCASTLE_STACK_ENV",
        "SANDCASTLE_GCP_MCP_URL",
        "SANDCASTLE_GCP_REST_URL",
        "SANDCASTLE_GCP_TOKEN",
        "SANDCASTLE_GCP_APPROVER_TOKEN",
        "SANDCASTLE_GCP_GITHUB_URL",
        "SANDCASTLE_GCP_GITHUB_CREDENTIAL",
        "SANDCASTLE_GCP_GITHUB_PAGE",
        "SANDCASTLE_GCP_SPEND",
        "SANDCASTLE_GCP_SPEND_LIMIT",
        "SANDCASTLE_GCP_SCHEDULER_JOB",
        "SANDCASTLE_GCP_IMAGE_BUILD_DURATION",
        "SANDCASTLE_GCP_GITHUB_MEMORY",
    ] {
        assert!(keys.contains(&key), "{key} in {block}");
    }
    assert!(block.contains(&format!("SANDCASTLE_TOKEN={jwt}\n")));
    // the attempt commands and the App's creation stay in the file alone
    assert!(!block.contains("SANDCASTLE_GCP_ATTEMPT_"), "{block}");
    assert!(!block.contains("CREATE_APP"), "{block}");
}
