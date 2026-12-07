//! The unit tests of the closure.

use super::{
    remote::{ACCEPTED, github_source},
    *,
};

mod readers;

fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (path, contents) in files {
        let file = root.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
    root
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().build();
    runtime.unwrap().block_on(f)
}

fn closure(files: &[(&str, &str)]) -> anyhow::Result<Closure> {
    block(of(tree(files).path(), "stack"))
}

fn refused(files: &[(&str, &str)]) -> String {
    format!("{:#}", closure(files).unwrap_err())
}

#[test]
fn a_stack_calls_a_service_module_by_its_literal_source_only() {
    let services = BTreeMap::from([("web".to_owned(), true), ("api".to_owned(), false)]);
    let files = |call: &str| {
        tree(&[
            (
                "infra/stack/main.tf",
                &format!("module \"m\" {{ source = \"{call}\" }}"),
            ),
            ("infra/svc/web/main.tf", "# the stack's own"),
            ("infra/svc/helper/main.tf", "# the stack's own"),
        ])
    };
    let of = |call: &str| {
        block(stack(
            files(call).path(),
            "infra/stack",
            &services,
            &NO_REMOTES,
            Reader::OpenTofu,
        ))
    };
    let c = of("../svc/web").unwrap();
    assert_eq!(c.directories, ["infra/stack"]);
    let edge = (
        "infra/stack".into(),
        "../svc/web".into(),
        "service:web".into(),
    );
    assert_eq!(c.edges, [edge]);
    assert_eq!(c.files.len(), 1);
    // another spelling resolves in the stack's repository, as today
    let c = of("./../svc/helper").unwrap();
    assert_eq!(c.directories, ["infra/stack", "infra/svc/helper"]);
    let refused = |call: &str| format!("{:#}", of(call).unwrap_err());
    assert_eq!(
        refused("../svc/helper"),
        "infra/stack/main.tf: module \"m\" has the source \"../svc/helper\", and no service helper exists"
    );
    assert!(refused("../svc/api").ends_with("and the service api has no module"));
    // a file of the closure at a module service's place is refused
    let message = refused("../svc");
    assert!(
        message.starts_with("infra/svc/web/main.tf: the stack's closure holds this file, and infra/svc/web is the place"),
        "{message}"
    );
    // a stack at the root calls ../svc/<name>; other escapes stay refused
    let root = tree(&[("main.tf", "module \"m\" { source = \"../svc/web\" }")]);
    assert_eq!(
        block(stack(
            root.path(),
            "",
            &services,
            &NO_REMOTES,
            Reader::OpenTofu
        ))
        .unwrap()
        .edges
        .len(),
        1
    );
    let root = tree(&[("main.tf", "module \"m\" { source = \"../svc/web/x\" }")]);
    assert!(
        format!(
            "{:#}",
            block(stack(
                root.path(),
                "",
                &services,
                &NO_REMOTES,
                Reader::OpenTofu
            ))
            .unwrap_err()
        )
        .ends_with("which leaves the repository")
    );
}

#[test]
fn a_service_module_reads_no_test_file_and_refuses_bad_paths() {
    let root = tree(&[
        (
            "deploy/app/main.tf",
            "module \"s\" { source = \"../shared\" }",
        ),
        (
            "deploy/app/a.tftest.hcl",
            "run \"r\" {\n  module {\n    source = \"git::x\"\n  }\n}\n",
        ),
        ("deploy/shared/main.tf", ""),
        ("README.md", ""),
    ]);
    let c = block(service(
        root.path(),
        "./deploy/app/",
        &NO_REMOTES,
        Reader::OpenTofu,
    ))
    .unwrap();
    assert_eq!(c.entry, "deploy/app");
    assert_eq!(c.directories, ["deploy/app", "deploy/shared"]);
    assert_eq!(c.files.len(), 3);
    let refused = |path: &str| {
        format!(
            "{:#}",
            block(service(root.path(), path, &NO_REMOTES, Reader::OpenTofu)).unwrap_err()
        )
    };
    assert!(refused("/deploy").contains("\"/deploy\" is absolute"));
    assert!(refused("../deploy").ends_with("\"../deploy\" leaves the repository"));
    assert!(refused("nowhere").ends_with("names no directory of the repository"));
    assert!(refused("README.md").ends_with("names no directory of the repository"));
}

#[test]
fn calls_are_followed_transitively_from_every_form() {
    let c = closure(&[
        (
            "stack/main.tf",
            "module \"a\" {\n  source = \"../modules/a\"\n}\n",
        ),
        ("stack/.terraform.lock.hcl", "lock"),
        (
            "modules/a/main.tofu.json",
            r#"[{"module": [{"b": [{"source": "./b"}]}]}]"#,
        ),
        ("modules/a/b/main.tf", "# leaf"),
        ("other/x.tf", "module \"x\" { source = \"../nowhere\" }"),
        (
            "stack/tests/a.tftest.hcl",
            "run \"r\" {\n  module {\n    source = \"../modules/t\"\n  }\n}\n",
        ),
        ("modules/t/main.tf", ""),
    ])
    .unwrap();
    assert_eq!(
        c.directories,
        ["modules/a", "modules/a/b", "modules/t", "stack"]
    );
    let edge = |a: &str, s: &str, b: &str| (a.to_owned(), s.to_owned(), b.to_owned());
    assert_eq!(
        c.edges,
        [
            edge("modules/a", "./b", "modules/a/b"),
            edge("stack", "../modules/a", "modules/a"),
            edge("stack", "../modules/t", "modules/t"),
        ]
    );
    let paths: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "modules/a/b/main.tf",
            "modules/a/main.tofu.json",
            "modules/t/main.tf",
            "stack/.terraform.lock.hcl",
            "stack/main.tf",
            "stack/tests/a.tftest.hcl"
        ]
    );
}

#[test]
fn a_shadowed_file_and_an_override_without_source() {
    let c = closure(&[
        ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
        ("stack/main.tofu", "# shadows main.tf"),
        ("stack/x_override.tf", "module \"b\" { count = 1 }"),
        (
            "stack/override.tf.json",
            r#"{"module": {"c": {"source": "../c"}}}"#,
        ),
        ("a/main.tf", ""),
        ("c/main.tf", ""),
    ])
    .unwrap();
    assert_eq!(c.directories, ["c", "stack"]);
}

#[test]
fn a_block_type_repeated_in_a_json_object_declares_the_blocks_of_both() {
    let c = closure(&[
        (
            "stack/main.tf.json",
            r#"{"module": {"a": {"source": "../a"}}, "module": {"b": {"source": "../b"}}}"#,
        ),
        ("a/main.tf", "# a"),
        ("b/main.tf", "# b"),
    ])
    .unwrap();
    assert_eq!(c.directories, ["a", "b", "stack"]);
    assert_eq!(c.edges.len(), 2);
    let paths: Vec<_> = c.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a/main.tf", "b/main.tf", "stack/main.tf.json"]);
    let message = refused(&[(
        "stack/main.tf.json",
        r#"{"module": {"a": {"source": "../a", "source": "../b"}}}"#,
    )]);
    assert!(message.contains("source more than once"), "{message}");
}

#[test]
fn an_override_file_is_known_by_its_name_without_its_extension() {
    let c = closure(&[
        ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
        ("stack/team.prod_override.tf", "module \"a\" { count = 1 }"),
        (
            "stack/x.y_override.tf.json",
            r#"{"module": {"a": {"count": 1}}}"#,
        ),
        ("a/main.tf", ""),
    ])
    .unwrap();
    assert_eq!(c.directories, ["a", "stack"]);
    // a primary file's block needs its source, and so does a test
    // file's whatever its name
    assert!(
        refused(&[("stack/team.prod.tf", "module \"a\" { count = 1 }")]).ends_with("has no source")
    );
    assert!(
        refused(&[(
            "stack/x_override.tftest.hcl",
            "run \"r\" {\n  module {}\n}\n"
        )])
        .ends_with("has no source")
    );
}

#[test]
fn a_backslash_in_a_local_source_is_a_slash() {
    let c = closure(&[
        (
            "stack/main.tf",
            r#"module "a" { source = "../modules\\a" }"#,
        ),
        ("stack/b.tf", r#"module "b" { source = "..\\b" }"#),
        ("modules/a/main.tf", ""),
        ("b/main.tf", ""),
    ])
    .unwrap();
    assert_eq!(c.directories, ["b", "modules/a", "stack"]);
    let edge = |s: &str, b: &str| ("stack".to_owned(), s.to_owned(), b.to_owned());
    assert_eq!(
        c.edges,
        [edge("../modules\\a", "modules/a"), edge("..\\b", "b")]
    );
    assert!(
        refused(&[("stack/main.tf", r#"module "a" { source = "..\\..\\out" }"#)])
            .ends_with("which leaves the repository")
    );
}

#[test]
fn refusals_name_the_file_the_source_and_the_call() {
    let calls = |leaf: &str| {
        refused(&[
            ("stack/main.tf", "module \"m\" { source = \"../m\" }"),
            ("m/main.tf", leaf),
        ])
    };
    let m = "m/main.tf (reached by module \"m\" in stack/main.tf, source \"../m\")";
    assert_eq!(
        calls("module \"x\" { source = \"../../out\" }"),
        format!("{m}: module \"x\" has the source \"../../out\", which leaves the repository")
    );
    let message = calls("module {");
    assert!(
        message.starts_with(&format!("{m} cannot be read as OpenTofu: ")),
        "{message}"
    );
    let one = |file: &str, text: &str| refused(&[(file, text)]);
    assert!(
        one("stack/main.tf", "module \"x\" { source = \"./none\" }")
            .ends_with("names no directory of the repository")
    );
    assert_eq!(
        one("stack/main.tf", "module \"x\" {}"),
        "stack/main.tf: module \"x\" has no source"
    );
    assert!(
        one("stack/main.tf", "module \"x\" { source = var.s }").contains("var.s, an expression")
    );
    assert!(
        one("stack/main.tf", "module \"x\" { source = \"./${var.s}\" }").contains("an expression")
    );
    assert!(
        one(
            "stack/a.tf.json",
            r#"{"module": {"x": {"source": "./${var.s}"}}}"#
        )
        .contains("a template")
    );
    assert!(
        one("stack/a.tf.json", "42")
            .starts_with("stack/a.tf.json cannot be read as OpenTofu: the file is not")
    );
    for source in [
        "hashicorp/consul/aws",
        "git::https://example.com/m.git",
        "https://example.com/m.zip",
    ] {
        let message = one(
            "stack/main.tf",
            &format!("module \"x\" {{ source = \"{source}\" }}"),
        );
        assert_eq!(
            message,
            format!("stack/main.tf: module \"x\" has the source \"{source}\": {ACCEPTED}")
        );
    }
    let message = one(
        "stack/a.tf.json",
        r#"[{"module": [{"x": [{"source": "git::https://e.com/m"}]}]}]"#,
    );
    assert!(
        message.starts_with(
            "stack/a.tf.json: module \"x\" has the source \"git::https://e.com/m\": only a local source"
        ),
        "{message}"
    );
    let message = one(
        "stack/tests/a.tftest.hcl",
        "run \"r\" {\n  module {\n    source = \"git::https://e.com/m\"\n  }\n}\n",
    );
    assert_eq!(
        message,
        "stack/tests/a.tftest.hcl: the module of run \"r\" has the source \"git::https://e.com/m\": a test file's module must be local (./…, ../…)"
    );
}

#[test]
fn a_github_source_is_recognised_listed_and_pinned_in_this_order() {
    let repos = ["demo/modules".to_owned()];
    let sha = "0123456789abcdef0123456789ABCDEF01234567";
    let pin = |dir: &str| {
        let sha = sha.to_ascii_lowercase();
        let repo = "demo/modules".to_owned();
        Ok((Pin { repo, sha }, dir.to_owned()))
    };
    let of = |s: &str| github_source(s, &repos);
    for (source, dir) in [
        (
            format!("git::https://github.com/demo/modules.git//notice?ref={sha}"),
            "notice",
        ),
        (
            format!("git::https://github.com/demo/modules?ref={sha}"),
            "",
        ),
        (format!("github.com/demo/modules//a/b?ref={sha}"), "a/b"),
        (format!("github.com/demo/modules.git?ref={sha}"), ""),
    ] {
        assert_eq!(of(&source), pin(dir), "{source}");
    }
    let accepted = format!(": {ACCEPTED}");
    for source in [
        "hashicorp/consul/aws",
        "git::https://gitlab.com/demo/modules.git?ref=x",
        "git::ssh://git@github.com/demo/modules.git",
        "https://github.com/demo/modules/archive/main.zip",
        "s3::https://s3.amazonaws.com/b/m.zip",
        "github.com/demo",
        "github.com/../modules",
        "github.com/demo/.git",
    ] {
        assert_eq!(of(source), Err(accepted.clone()), "{source}");
    }
    assert_eq!(
        of("github.com/demo/Modules?ref=v1"),
        Err(
            ": the repository demo/Modules is not in repos, so no module is fetched from it".into()
        )
    );
    for query in [
        "",
        "?ref=v1",
        "?ref=main",
        "?ref=0123456",
        &format!("?ref={sha}&depth=1"),
        &format!("?depth=1&ref={sha}"),
        &format!("?ref={sha}0"),
    ] {
        let message = of(&format!("github.com/demo/modules{query}")).unwrap_err();
        assert!(
            message.contains("must be a full commit SHA"),
            "{query}: {message}"
        );
    }
}
