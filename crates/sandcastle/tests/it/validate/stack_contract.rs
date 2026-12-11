//! The stack's contract and the calls of service modules.

use super::*;

/// Check required HCL and JSON declarations and calls to service modules.
/// Override files cannot supply missing declarations. A `.tofu` file
/// shadows the corresponding `.tf` file.
#[tokio::test]
async fn the_stack_contract_and_the_calls_of_service_modules() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| y);
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");
    let main = FAKE.files(INFRA, "main");
    let main_tf = String::from_utf8(main["stack/main.tf"].clone()).unwrap();
    let check = async |edits: &[(&str, Option<&str>)]| {
        let infra = checkout(&files(INFRA, "main", edits));
        validate(&config, &[(INFRA, infra.path()), (WEB, &web)]).await
    };
    let declaration = |kind: &str, name: &str| format!("{kind} \"{name}\" {{");
    for (kind, name) in [
        ("variable", "name"),
        ("variable", "images"),
        ("variable", "assets"),
        ("variable", "refs"),
        ("output", "sandcastle"),
    ] {
        let without = replaced(
            &main_tf,
            &declaration(kind, name),
            &declaration(kind, "other"),
        );
        let checked = check(&[("stack/main.tf", Some(&without))]).await;
        assert_eq!(
            checked.problem(),
            contract("stack", kind, name),
            "{kind} {name}"
        );
        // declared only in an override file
        let over = format!("{kind} \"{name}\" {{}}\n");
        let edits = [
            ("stack/main.tf", Some(without.as_str())),
            ("stack/contract_override.tf", Some(&over)),
        ];
        let checked = check(&edits).await;
        assert_eq!(
            checked.problem(),
            contract("stack", kind, name),
            "override {kind} {name}"
        );
    }
    // a .tofu file shadows its .tf
    let without = replaced(
        &main_tf,
        &declaration("output", "sandcastle"),
        &declaration("output", "other"),
    );
    let checked = check(&[("stack/main.tofu", Some(&without))]).await;
    assert_eq!(checked.problem(), contract("stack", "output", "sandcastle"));

    // the JSON form, in both shapes of a body
    let json = json!({
        "variable": {"name": {}, "images": {}, "assets": [{}], "refs": {}},
        "output": [{"sandcastle": {"value": 1}}],
    });
    let only_json = |json: &serde_json::Value| {
        [
            ("stack/main.tf", None),
            ("stack/main.tf.json", Some(json.to_string())),
        ]
    };
    let edits = only_json(&json);
    let edits: Vec<_> = edits.iter().map(|(p, t)| (*p, t.as_deref())).collect();
    check(&edits).await.clean();
    let wanted = ["name", "images", "assets", "refs"].map(|v| ("variable", v));
    for (kind, name) in wanted.into_iter().chain([("output", "sandcastle")]) {
        // removed, or given as an empty array of bodies: no block
        let removed = |json: &mut serde_json::Value| match kind {
            "variable" => json[kind].as_object_mut().unwrap().remove(name),
            _ => json[kind][0].as_object_mut().unwrap().remove(name),
        };
        let mut gone = json.clone();
        removed(&mut gone);
        let mut empty = json.clone();
        match kind {
            "variable" => empty[kind][name] = json!([]),
            _ => empty[kind][0][name] = json!([]),
        }
        for json in [gone, empty] {
            let edits = only_json(&json);
            let edits: Vec<_> = edits.iter().map(|(p, t)| (*p, t.as_deref())).collect();
            assert_eq!(
                check(&edits).await.problem(),
                contract("stack", kind, name),
                "json {name}: {json}"
            );
        }
    }

    // ../svc/<name> of no service, and of a service without a module
    let calls = "module \"a\" {\n  source = \"../svc/nope\"\n}\nmodule \"b\" {\n  source = \"../svc/hello\"\n}\n";
    let problems = check(&[("stack/svc.tf", Some(calls))]).await.problems();
    assert_eq!(
        problems,
        [
            "stack/svc.tf: module \"a\" has the source \"../svc/nope\", and no service nope exists",
            "stack/svc.tf: module \"b\" has the source \"../svc/hello\", and the service hello has no module",
        ]
    );
}
