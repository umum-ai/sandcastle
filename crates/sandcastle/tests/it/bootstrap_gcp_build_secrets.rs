//! `bootstrap/gcp` and the config's `build_secrets` (PRD §12), read from its
//! `.tf` files without tofu: the builder reads the adopter's build secrets
//! and the token secret, the deployer mints the builder's token and manages
//! the token secret's versions, `serve` sees metadata only.

use hcl::Block;

use super::bootstrap_gcp::{
    attr, blocks, grants, local, nested, object, resource, resources, value,
};

const SECRET_IAM: &str = "google_secret_manager_secret_iam_member";
const ACCOUNT_IAM: &str = "google_service_account_iam_member";
const NAMED: &str = "toset(var.build_secrets)";
const UNION: &str = "toset(concat(var.env_secrets, var.build_secrets))";
const TOKEN_SECRET: &str = "google_secret_manager_secret.build_token.id";
const ACCESSOR: &str = "\"roles/secretmanager.secretAccessor\"";
const VIEWER: &str = "\"roles/secretmanager.viewer\"";

/// Every grant of `kind` to `identity`: (secret or account, role, `for_each`).
fn grants_to(
    blocks: &[Block],
    identity: &str,
    kind: &str,
) -> Vec<(String, String, Option<String>)> {
    let mut out: Vec<_> = grants(blocks)
        .into_iter()
        .filter(|(i, k, _)| i == identity && *k == kind)
        .map(|(_, _, body)| {
            let target = if kind == ACCOUNT_IAM {
                "service_account_id"
            } else {
                "secret_id"
            };
            let for_each = body.attributes().find(|a| a.key.as_str() == "for_each");
            (
                attr(body, target),
                attr(body, "role"),
                for_each.map(|a| a.expr.to_string()),
            )
        })
        .collect();
    out.sort();
    out
}

fn grant(target: &str, role: &str, for_each: Option<&str>) -> (String, String, Option<String>) {
    (
        target.to_owned(),
        role.to_owned(),
        for_each.map(ToOwned::to_owned),
    )
}

/// The grants of the build secrets, each on the narrowest resource.
#[test]
fn bootstrap_gcp_build_secrets_grants() {
    let blocks = blocks();

    // the builder: the build secrets and the token secret, nothing else
    assert_eq!(
        grants_to(&blocks, "builder", SECRET_IAM),
        [
            grant("each.value", ACCESSOR, Some(NAMED)),
            grant(TOKEN_SECRET, ACCESSOR, None),
        ]
    );
    // the deployer: the settings and env secrets (bootstrap_gcp_env_secrets), the
    // build secrets' metadata and the token secret's versions
    let deployer = grants_to(&blocks, "deployer", SECRET_IAM);
    for expected in [
        grant("each.value", VIEWER, Some(NAMED)),
        grant(
            TOKEN_SECRET,
            "\"roles/secretmanager.secretVersionManager\"",
            None,
        ),
    ] {
        assert_eq!(
            deployer.iter().filter(|g| **g == expected).count(),
            1,
            "{expected:?}"
        );
    }
    assert_eq!(deployer.len(), 4, "{deployer:?}");
    // the deployer acts as builder and runtime and mints the builder's token
    // on the builder alone; no other identity holds a grant on an account
    assert_eq!(
        grants_to(&blocks, "deployer", ACCOUNT_IAM),
        [
            grant(
                "each.value",
                "\"roles/iam.serviceAccountUser\"",
                Some(
                    "{\n  builder = google_service_account.builder.name\n  runtime = google_service_account.runtime.name\n}"
                )
            ),
            grant(
                "google_service_account.builder.name",
                "\"roles/iam.serviceAccountTokenCreator\"",
                None
            ),
        ]
    );
    for identity in ["service", "builder", "runtime"] {
        assert!(
            grants_to(&blocks, identity, ACCOUNT_IAM).is_empty(),
            "{identity}"
        );
    }
    // serve: metadata of the secrets of both lists in one resource, so a name
    // in both has one grant
    assert_eq!(
        grants_to(&blocks, "service", SECRET_IAM)
            .iter()
            .filter(|(_, role, _)| role == VIEWER)
            .collect::<Vec<_>>(),
        [&grant("each.value", VIEWER, Some(UNION))]
    );
    // every grant on a named secret is in the instance's project
    for (_, kind, body) in grants(&blocks) {
        if kind == SECRET_IAM && attr(body, "secret_id") == "each.value" {
            assert_eq!(attr(body, "project"), "var.project");
        }
    }
}

/// The API, the token secret with no version, the variable, the precondition,
/// the settings and the outputs.
#[test]
fn bootstrap_gcp_build_secrets_token_secret_variable_settings_and_outputs() {
    let blocks = blocks();

    let api = resource(&blocks, "google_project_service", "api");
    assert!(attr(api, "for_each").contains("\"iamcredentials.googleapis.com\""));

    // the token secret is made, with no version, and no secret nor version
    // is made from the adopter's names
    let token = resource(&blocks, "google_secret_manager_secret", "build_token");
    assert_eq!(attr(token, "secret_id"), "\"${var.prefix}-build-token\"");
    for (name, body) in resources(&blocks, "google_secret_manager_secret_version") {
        assert_eq!(attr(body, "for_each"), "local.secret_files", "{name}");
    }
    for (name, body) in resources(&blocks, "google_secret_manager_secret") {
        assert!(name == "build_token" || attr(body, "for_each") == "local.secret_files");
        assert!(
            !hcl::format::to_string(body)
                .unwrap()
                .contains("var.build_secrets")
        );
    }

    // the variable: a list of secret ids, empty by default
    let variable = blocks
        .iter()
        .find(|b| b.identifier.as_str() == "variable" && b.labels[0].as_str() == "build_secrets")
        .unwrap();
    assert_eq!(attr(&variable.body, "type"), "list(string)");
    assert_eq!(attr(&variable.body, "default"), "[]");
    let condition = attr(nested(&variable.body, &["validation"]), "condition");
    assert!(condition.contains("[A-Za-z0-9_-]{1,255}"), "{condition}");

    // the instance's own names are refused by a precondition of the deployer's grant
    let grants = resources(&blocks, SECRET_IAM);
    let (_, grant) = grants
        .iter()
        .find(|(n, _)| *n == "deployer_build_secrets")
        .unwrap();
    let precondition = nested(grant, &["lifecycle", "precondition"]);
    for part in [
        "contains(",
        "keys(local.secret_files)",
        "var.prefix",
        "each.value",
    ] {
        assert!(attr(precondition, "condition").contains(part), "{part}");
    }
    assert!(
        attr(precondition, "error_message")
            .starts_with("\"build_secrets: ${each.value} is one of the instance's own secrets")
    );

    // the settings list them and name the token secret; each is an output
    let gcp = local(&blocks, "gcp");
    assert_eq!(
        value(object(&gcp), "build_secrets").to_string(),
        "var.build_secrets"
    );
    assert_eq!(
        value(object(&gcp), "build_token_secret").to_string(),
        "google_secret_manager_secret.build_token.secret_id"
    );
    for key in ["build_secrets", "build_token_secret"] {
        let output = blocks
            .iter()
            .find(|b| b.identifier.as_str() == "output" && b.labels[0].as_str() == key)
            .unwrap_or_else(|| panic!("no output {key}"));
        assert_eq!(attr(&output.body, "value"), format!("local.gcp.{key}"));
    }
}
