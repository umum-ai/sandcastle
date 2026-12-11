//! On every pass and at approval the local adapter checks that each service's
//! secret id is declared, each id and source is valid and the env file
//! contains the source. Errors appear on the pending config and block approval.

use super::*;

use super::secrets::problems;

/// [`CONFIG`] of instance `test` with `build_secrets` `mapping` and
/// `hello` building with the secrets `ids`.
fn with_build_secrets(ids: &str, mapping: &str) -> String {
    let config = text(CONFIG);
    let config = config.replacen(
        "\nrepos: [",
        &format!("\nbuild_secrets: {{{mapping}}}\nrepos: ["),
        1,
    );
    let hello = "hello: {repo: demo/hello, build: {";
    config.replacen(hello, &format!("{hello}secrets: [{ids}], "), 1)
}

#[tokio::test]
async fn build_secrets_problems_local() {
    let h = Harness::new();
    h.write_env_file("demo-pkg=pkg-value\n");
    let bad = with_build_secrets(
        "pkg_token, npm_token",
        "pkg_token: \"not a name\", \"bad id\": demo-pkg",
    );
    push_config(&h.github, &h.settings, &bad);
    pass(&h.ops).await;
    let found = problems(&h).await;
    let expected = [
        "build_secrets.bad id: not a build secret's id",
        "build_secrets.pkg_token: \"not a name\" is not a secret's name",
        "services.hello.build.secrets: \"npm_token\" is not an id of build_secrets",
    ];
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (found, expected) in found.iter().zip(expected) {
        assert!(found.starts_with(expected), "{found} / {expected}");
    }
    approve(&h.router, &config_id(bad.as_bytes()))
        .await
        .error(422, "config_problems");

    // a source the env file lacks: named, judged again on every pass
    let gone = with_build_secrets("pkg_token", "pkg_token: demo-gone");
    push_config(&h.github, &h.settings, &gone);
    pass(&h.ops).await;
    let env_file = h.env_file().display().to_string();
    let absent = format!(
        "build_secrets.pkg_token: the secret demo-gone is not in the instance's env file {env_file}"
    );
    assert_eq!(problems(&h).await, std::slice::from_ref(&absent));
    let refused = approve(&h.router, &config_id(gone.as_bytes()))
        .await
        .error(422, "config_problems");
    assert!(refused.contains(&absent), "{refused}");
    // builder-access-token is a name of the env file like any other here
    h.write_env_file("demo-gone=back\nbuilder-access-token=t\n");
    pass(&h.ops).await;
    assert_eq!(problems(&h).await, [] as [String; 0]);
    let token = with_build_secrets("pkg_token", "pkg_token: builder-access-token");
    push_config(&h.github, &h.settings, &token);
    pass(&h.ops).await;
    assert_eq!(problems(&h).await, [] as [String; 0]);
    approve(&h.router, &config_id(token.as_bytes())).await.ok();
}
