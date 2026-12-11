//! Offline validation checks the syntax of `build_secrets` ids and sources
//! and requires a mapping for every id a service uses. The instance checks
//! access at approval.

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

/// Report every missing id, malformed id and malformed source by name.
/// A mapping to `builder-access-token` passes without an instance.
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
