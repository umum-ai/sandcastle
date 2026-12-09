//! `validate` checks the config's `build_secrets` offline (PRD §12): each
//! id a service names is one `build_secrets` maps, each id and source a
//! secret's name; whether the instance reaches a source is no offline
//! question.

use super::*;

/// The stand's config with `build_secrets` `mapping` (replacing any) and
/// `hello` alone building with the secrets `ids`.
fn with_build_secrets(yaml: &str, ids: &str, mapping: &str) -> String {
    let lines = yaml.lines().filter(|l| !l.starts_with("build_secrets:"));
    let lines = lines.map(|line| match line.find("secrets: [") {
        Some(at) if line.starts_with("  ") => {
            // the list and its comma, after it or else before it
            let mut end = at + line[at..].find(']').unwrap() + 1;
            let mut start = at;
            if line[end..].starts_with(", ") {
                end += 2;
            } else if line[..start].ends_with(", ") {
                start -= 2;
            }
            format!("{}{}", &line[..start], &line[end..])
        }
        _ => line.to_owned(),
    });
    let yaml = lines.collect::<Vec<_>>().join("\n");
    let yaml = replaced(
        &yaml,
        "\nrepos:",
        &format!("\nbuild_secrets: {{{mapping}}}\nrepos:"),
    );
    let hello = "  hello: {repo: demo/hello, build: {";
    replaced(&yaml, hello, &format!("{hello}secrets: [{ids}], "))
}

/// Criterion 5, offline: an id missing from `build_secrets`, a malformed
/// id and a malformed source are problems naming them; a mapping to any
/// secret's name, `builder-access-token` among them, passes.
#[tokio::test]
async fn build_secrets_problems_offline_by_validate() {
    let dir = tempfile::tempdir().unwrap();
    let bad = config_file(dir.path(), |y| {
        with_build_secrets(
            &y,
            "pkg_token, npm_token",
            "pkg_token: \"not a name\", \"bad id\": any-secret",
        )
    });
    let found = validate_stand(&bad, "main", "main").await.problems();
    let at = bad.display();
    let expected = [
        "build_secrets.bad id: not a build secret's id",
        "build_secrets.pkg_token: \"not a name\" is not a secret's name",
        "build.secrets: \"npm_token\" is not an id of build_secrets",
    ];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for (found, expected) in found.iter().zip(expected) {
        assert!(found.starts_with(&format!("{at}: ")), "{found}");
        assert!(found.contains(expected), "{found} / {expected}");
    }
    let good = config_file(dir.path(), |y| {
        with_build_secrets(&y, "pkg_token", "pkg_token: builder-access-token")
    });
    validate_stand(&good, "main", "main").await.clean();
}
