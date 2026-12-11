use super::*;

/// A git repository whose index holds `files`, by path and text.
fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    for args in [["init", "--quiet"], ["add", "--all"]] {
        let mut git = Command::new("git");
        git.args(args).current_dir(&dir);
        assert!(git.output().unwrap().status.success());
    }
    dir
}

#[test]
fn the_documents_bring_what_they_link_and_nothing_else() {
    let dir = repository(&[
        (
            "README.md",
            "[a](docs/a.md#part) [web](https://example.com/b.md) [b](#b)",
        ),
        ("LICENSE", "text"),
        (
            "docs/a.md",
            "[walk](../demo/walk.md) [gone](gone.md) [out](../../b.md)",
        ),
        ("docs/agents/notes.md", "[b](../../b.md)"),
        ("docs/agents/decisions.md", "decided"),
        ("docs/contract/run.log", "log"),
        ("skills/use/SKILL.md", "use"),
        ("bootstrap/gcp/main.tf", "module"),
        (
            "demo/walk.md",
            "[the](repos/demo/x) [why](../docs/agents/decisions.md)",
        ),
        ("demo/other.md", "other"),
        ("demo/repos/demo/x/main/greeting.txt", "x"),
        ("demo/repos/demo/xy/main/greeting.txt", "xy"),
        ("demo/repos/demo/infra-gcp/main/stack/main.tf", "stack"),
        ("demo/repos/demo/infra-gcp/slow/stack/main.tf", "slow"),
        ("b.md", "b"),
        ("crates/lib.rs", "code"),
    ]);
    fs::write(dir.path().join("docs/untracked.md"), "draft").unwrap();
    let expected = [
        "LICENSE",
        "README.md",
        "bootstrap/gcp/main.tf",
        "demo/repos/demo/infra-gcp/main/stack/main.tf",
        "demo/repos/demo/x/main/greeting.txt",
        "demo/walk.md",
        "docs/a.md",
        "docs/agents/decisions.md",
        "skills/use/SKILL.md",
    ];
    let files = files(dir.path()).unwrap();
    assert!(files.iter().eq(&expected), "{files:?}");

    let to = dir.path().join("packed.tar.gz");
    pack(dir.path(), "1.2.3", &to).unwrap();
    let bytes = fs::read(&to).unwrap();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let paths = tar.entries().unwrap().map(|entry| {
        let entry = entry.unwrap();
        entry.path().unwrap().to_str().unwrap().to_owned()
    });
    let under = expected.map(|path| format!("sandcastle-1.2.3/{path}"));
    assert_eq!(paths.collect::<Vec<_>>(), under);
    pack(dir.path(), "1.2.3", &to).unwrap();
    assert!(fs::read(&to).unwrap() == bytes, "not the same bytes");
}
