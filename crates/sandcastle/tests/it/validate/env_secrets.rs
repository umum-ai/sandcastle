//! `validate` checks the config's `env_secrets` offline (PRD §11.1, §12):
//! each variable one the `IaC` run's environment may hold, each secret a
//! secret's name; whether the instance reaches it is no offline question.

use super::*;

/// The stand's config with its `env_secrets` set to `mapping`.
fn with_mapping(yaml: &str, mapping: &str) -> String {
    let line = format!("env_secrets: {{{mapping}}}");
    let old = yaml.lines().find(|l| l.starts_with("env_secrets:"));
    old.map_or_else(
        || replaced(yaml, "\nrepos:", &format!("\n{line}\nrepos:")),
        |old| replaced(yaml, old, &line),
    )
}

/// Criterion 7, offline: a mapping to `PATH` and one to no secret's name
/// are problems naming the variable; one to a `TF_VAR_*` and to
/// `CLOUDFLARE_API_TOKEN` pass, whatever secret the instance holds.
#[tokio::test]
async fn env_secrets_mapping_is_checked_offline_by_validate() {
    let dir = tempfile::tempdir().unwrap();
    let bad = config_file(dir.path(), |y| {
        with_mapping(&y, "PATH: some-secret, TF_VAR_key: \"not a name\"")
    });
    let found = validate_stand(&bad, "main", "main").await.problems();
    let at = bad.display();
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(
        found[0].starts_with(&format!(
            "{at}: env_secrets.PATH: the IaC run's environment holds only TF_VAR_*"
        )),
        "{found:#?}"
    );
    assert!(
        found[1].starts_with(&format!(
            "{at}: env_secrets.TF_VAR_key: \"not a name\" is not a secret's name"
        )),
        "{found:#?}"
    );
    let good = config_file(dir.path(), |y| {
        with_mapping(&y, "TF_VAR_key: any-secret, CLOUDFLARE_API_TOKEN: cf_token")
    });
    validate_stand(&good, "main", "main").await.clean();
}
