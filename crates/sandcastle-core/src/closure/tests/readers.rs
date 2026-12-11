//! The tests of the files each binary reads: which give calls, which are in
//! the closure, and how a file only one binary reads is named.

use super::*;

#[test]
fn only_the_files_tofu_reads_give_calls() {
    let call = |to: &str| format!("module \"m\" {{ source = \"{to}\" }}");
    let run = |to: &str| format!("run \"r\" {{\n  module {{\n    source = \"{to}\"\n  }}\n}}\n");
    let c = closure(
        &[
            ("stack/main.tf", String::new()),
            // a test file beside the `.tofutest.hcl` of the same name is skipped
            ("stack/a.tftest.hcl", run("../shadowed")),
            ("stack/a.tofutest.hcl", run("../read")),
            (
                "stack/tests/b.tftest.json",
                r#"{"run": {"r": {"module": {"source": "git::x"}}}}"#.into(),
            ),
            ("stack/tests/b.tofutest.json", "{}".into()),
            // hidden files and editors' backups are ignored, unparsable or not
            ("stack/.hidden.tf", call("../hidden")),
            ("stack/.broken.tf", "module {".into()),
            ("stack/#main.tf#", "module {".into()),
            // configuration files in tests/ are not read, nor test files of a module
            ("stack/tests/x.tf", call("git::x")),
            ("read/main.tf", String::new()),
            ("read/m.tftest.hcl", run("git::x")),
            ("shadowed/main.tf", String::new()),
            ("hidden/main.tf", String::new()),
        ]
        .iter()
        .map(|(p, t)| (*p, t.as_str()))
        .collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(c.directories, ["read", "stack"]);
    // every regular file under a directory is in the closure's files
    assert!(c.files.iter().any(|f| f.path == "stack/.hidden.tf"));
}

fn read_by(reader: Reader, files: &[(&str, &str)]) -> Closure {
    let root = tree(files);
    let services = BTreeMap::new();
    block(stack(root.path(), "stack", &services, &NO_REMOTES, reader)).unwrap()
}

fn paths(c: &Closure) -> Vec<&str> {
    c.files.iter().map(|f| f.path.as_str()).collect()
}

/// Terraform reads every `.tf…` file, a shadowed one and its test files
/// included, and no `.tofu…` file, which its closure leaves out; the
/// same names are ignored.
#[test]
fn terraform_reads_the_tf_files_and_leaves_out_opentofus() {
    let call = |to: &str| format!("module \"m\" {{ source = \"{to}\" }}");
    let run = |to: &str| format!("run \"r\" {{\n  module {{\n    source = \"{to}\"\n  }}\n}}\n");
    let files = [
        ("stack/main.tf", call("../tf")),
        ("stack/main.tofu", call("../tofu")),
        ("stack/a.tftest.hcl", run("../tftest")),
        ("stack/tests/b.tofutest.hcl", run("../tofutest")),
        ("stack/.hidden.tf", call("../hidden")),
        ("stack/tests/x.tf", call("git::x")),
        ("tf/main.tf", String::new()),
        ("tf/sub/extra.tofu.json", "{}".into()),
        ("tofu/main.tf", String::new()),
        ("tftest/main.tf", String::new()),
        ("tofutest/main.tf", String::new()),
        ("hidden/main.tf", String::new()),
    ];
    let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let tf = read_by(Reader::Terraform, &files);
    assert_eq!(tf.directories, ["stack", "tf", "tftest"]);
    assert_eq!(
        paths(&tf),
        [
            "stack/.hidden.tf",
            "stack/a.tftest.hcl",
            "stack/main.tf",
            "stack/tests/x.tf",
            "tf/main.tf",
            "tftest/main.tf",
        ]
    );
    let tofu = read_by(Reader::OpenTofu, &files);
    assert_eq!(tofu.directories, ["stack", "tftest", "tofu", "tofutest"]);
    assert!(paths(&tofu).contains(&"stack/main.tf"));
    assert!(paths(&tofu).contains(&"stack/tests/b.tofutest.hcl"));
}

/// A `.tf` beside a `.tofu` declaring other things: each binary's
/// digest is its own. A directory read the same by both: one digest.
/// A directory reached whose only file is `.tofu` stays in Terraform's
/// directories with no file.
#[test]
fn a_digest_differs_per_binary_only_where_their_files_differ() {
    let digest = |reader, files: &[(&str, &str)]| {
        crate::trust::digest(crate::trust::STACK, &read_by(reader, files))
    };
    let shadowed = [
        ("stack/main.tf", "variable \"tf\" {}"),
        ("stack/main.tofu", "variable \"tofu\" {}"),
    ];
    assert_ne!(
        digest(Reader::OpenTofu, &shadowed),
        digest(Reader::Terraform, &shadowed)
    );
    let same = [
        ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
        ("a/main.tf.json", "{}"),
        ("a/notes.md", "not configuration"),
    ];
    assert_eq!(
        digest(Reader::OpenTofu, &same),
        digest(Reader::Terraform, &same)
    );
    let only_tofu = [
        ("stack/main.tf", "module \"a\" { source = \"../a\" }"),
        ("a/main.tofu", ""),
    ];
    let c = read_by(Reader::Terraform, &only_tofu);
    assert_eq!(c.directories, ["a", "stack"]);
    assert_eq!(paths(&c), ["stack/main.tf"]);
}

/// Refusals name the binary that reads the file; the contract is read
/// from its files.
#[test]
fn a_file_terraform_cannot_read_is_named_as_terraforms() {
    let root = tree(&[("stack/main.tf", "module {"), ("stack/main.tofu", "")]);
    let services = BTreeMap::new();
    let read = stack(
        root.path(),
        "stack",
        &services,
        &NO_REMOTES,
        Reader::Terraform,
    );
    let message = format!("{:#}", block(read).unwrap_err());
    assert!(
        message.starts_with("stack/main.tf cannot be read as Terraform: "),
        "{message}"
    );
    let declared = "variable \"name\" {}\nvariable \"images\" {}\nvariable \"assets\" {}\nvariable \"refs\" {}\noutput \"sandcastle\" {}\n";
    let root = tree(&[("stack/main.tofu", declared), ("stack/main.tf", "")]);
    assert_eq!(
        contract(root.path(), "stack", Reader::OpenTofu),
        Vec::<String>::new()
    );
    assert_eq!(contract(root.path(), "stack", Reader::Terraform).len(), 5);
}
