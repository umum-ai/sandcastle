//! `bootstrap/gcp` and the adopter's secrets (PRD §12), read from its `.tf`
//! files without tofu: the deployer reads the values of the secrets
//! `var.env_secrets` names and `serve` their metadata, each secret alone.

use hcl::Block;

use super::bootstrap_gcp::{attr, blocks, grants, local, nested, object, resources, value};

const SECRET_IAM: &str = "google_secret_manager_secret_iam_member";
const FOR_EACH_NAMED: &str = "toset(var.env_secrets)";
/// The service identity's one viewer grant, over both lists.
const FOR_EACH_UNION: &str = "toset(concat(var.env_secrets, var.build_secrets))";

/// The deployer gets `secretAccessor` on the settings secret and on each
/// secret of `var.env_secrets` alone; the service identity only `viewer` on
/// those; no other identity anything on an adopter secret; the settings
/// list them; the instance's own names are refused; the module makes no
/// secret from them.
#[test]
fn bootstrap_grants_exactly_the_env_secrets() {
    let blocks = blocks();
    let grants = grants(&blocks);
    // every grant on a secret: (identity, secret_id, role, for_each)
    let on_secrets: Vec<_> = grants
        .iter()
        .filter(|(_, kind, _)| *kind == SECRET_IAM)
        .map(|(identity, _, body)| {
            let for_each = body
                .attributes()
                .find(|a| a.key.as_str() == "for_each")
                .map(|a| a.expr.to_string());
            (
                identity.as_str(),
                attr(body, "secret_id"),
                attr(body, "role"),
                for_each,
            )
        })
        .collect();
    let named = |identity: &str, role: &str, for_each: &str| -> Vec<_> {
        on_secrets
            .iter()
            .filter(|(i, id, r, f)| {
                *i == identity && id == "each.value" && r == role && f.as_deref() == Some(for_each)
            })
            .collect()
    };
    let accessor = "\"roles/secretmanager.secretAccessor\"";
    let viewer = "\"roles/secretmanager.viewer\"";

    // deployer: the settings secret and the named ones, nothing else
    let deployer: Vec<_> = on_secrets
        .iter()
        .filter(|(i, ..)| *i == "deployer")
        .collect();
    // (the build secrets' grants: bootstrap_gcp_build_secrets.rs)
    assert_eq!(deployer.len(), 4, "{deployer:?}");
    assert_eq!(named("deployer", accessor, FOR_EACH_NAMED).len(), 1);
    assert!(deployer.iter().any(|(_, id, role, f)| {
        id == "google_secret_manager_secret.secret[\"settings\"].id"
            && role == accessor
            && f.is_none()
    }));
    // service: the instance's own secrets (as before) and the named ones
    // by metadata only
    let service: Vec<_> = on_secrets
        .iter()
        .filter(|(i, ..)| *i == "service")
        .collect();
    assert_eq!(service.len(), 2, "{service:?}");
    assert_eq!(named("service", viewer, FOR_EACH_UNION).len(), 1);
    assert!(service.iter().any(|(_, id, role, f)| {
        id == "each.value.id"
            && role == accessor
            && f.as_deref() == Some("google_secret_manager_secret.secret")
    }));
    // nobody else holds a secret grant (the roots identity's, on the
    // settings: bootstrap_gcp_roots.rs), and no project role gives Secret
    // Manager
    for (identity, ..) in &on_secrets {
        assert!(
            ["deployer", "service", "builder", "roots"].contains(identity),
            "{identity}"
        );
    }
    for block in blocks.iter().filter(|b| {
        b.identifier.as_str() == "resource"
            && b.labels[0].as_str().starts_with("google_project_iam")
    }) {
        let text = hcl::format::to_string(&block.body).unwrap();
        assert!(!text.contains("secretmanager"), "{text}");
    }
    // each named secret is granted in the instance's project
    for (_, kind, body) in &grants {
        if *kind == SECRET_IAM && attr(body, "secret_id") == "each.value" {
            assert_eq!(attr(body, "project"), "var.project");
        }
    }

    // the settings list them, and so does an output
    let gcp = local(&blocks, "gcp");
    assert_eq!(
        value(object(&gcp), "env_secrets").to_string(),
        "var.env_secrets"
    );

    // the variable: a list of secret ids, empty by default
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "env_secrets")
        .unwrap();
    assert_eq!(attr(&variable.body, "type"), "list(string)");
    assert_eq!(attr(&variable.body, "default"), "[]");
    let condition = attr(nested(&variable.body, &["validation"]), "condition");
    assert!(condition.contains("[A-Za-z0-9_-]{1,255}"), "{condition}");

    refuses_the_instances_own_names(&blocks);
    makes_no_secret_of_them(&blocks);
}

/// A precondition of the deployer's grant refuses `<prefix>-<key>` of each
/// key of `local.own_files`, the settings and the App key among them.
fn refuses_the_instances_own_names(blocks: &[Block]) {
    refuses_own_names(blocks, "deployer_env_secrets", "env_secrets");
}

/// The precondition of the grant `grant` refuses every name of
/// `local.own_secrets`: `<prefix>-<key>` of each key of `local.own_files`
/// (the settings, the App key and the link password among them, set or not)
/// and the token secret `<prefix>-build-token`; its message names `list`.
pub fn refuses_own_names(blocks: &[Block], grant: &str, list: &str) {
    let grants = resources(blocks, SECRET_IAM);
    let (_, body) = grants
        .iter()
        .find(|(n, _)| *n == grant)
        .unwrap_or_else(|| panic!("{grant}"));
    let precondition = nested(body, &["lifecycle", "precondition"]);
    assert_eq!(
        attr(precondition, "condition"),
        "!contains(local.own_secrets, each.value)"
    );
    assert!(attr(precondition, "error_message").starts_with(&format!(
        "\"{list}: ${{each.value}} is one of the instance's own secrets"
    )));
    let own = local(blocks, "own_secrets").to_string();
    for part in [
        "keys(local.own_files)",
        "\"${var.prefix}-${k}\"",
        "\"${var.prefix}-build-token\"",
    ] {
        assert!(own.contains(part), "{part}: {own}");
    }
    // the token secret's own name, so neither list can name it
    let token = attr(
        resources(blocks, "google_secret_manager_secret")
            .iter()
            .find(|(n, _)| *n == "build_token")
            .expect("build_token")
            .1,
        "secret_id",
    );
    assert_eq!(token, "\"${var.prefix}-build-token\"");
    let files: Vec<String> = match local(blocks, "own_files") {
        hcl::Expression::Object(o) => o.keys().map(ToString::to_string).collect(),
        other => panic!("own_files: {other}"),
    };
    for key in ["settings", "github-app-key", "link-password"] {
        assert!(
            files.iter().any(|k| k.trim_matches('"') == key),
            "{files:?}"
        );
    }
}

/// The module makes no secret nor version from `var.env_secrets`.
fn makes_no_secret_of_them(blocks: &[Block]) {
    // the module makes no secret nor version from them
    for kind in [
        "google_secret_manager_secret",
        "google_secret_manager_secret_version",
    ] {
        for (name, body) in resources(blocks, kind) {
            if name == "build_token" {
                continue; // the build token secret: bootstrap_gcp_build_secrets.rs
            }
            assert_eq!(attr(body, "for_each"), "local.secret_files", "{name}");
            assert!(
                !hcl::format::to_string(body)
                    .unwrap()
                    .contains("env_secrets"),
                "{name}"
            );
        }
    }
}
