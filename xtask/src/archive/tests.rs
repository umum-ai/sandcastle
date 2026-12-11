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
fn the_manifest_alone_selects_the_files_even_when_the_book_links_elsewhere() {
    let expected = [
        "README.md",
        "book-files.txt",
        "bootstrap/gcp/.terraform.lock.hcl",
        "docs/SUMMARY.md",
        "docs/how-to/install.md",
        "skills/use-sandcastle/SKILL.md",
    ];
    let dir = repository(&[
        ("book-files.txt", &expected.join("\n")),
        ("README.md", "[book](docs/SUMMARY.md) [source](crates/)"),
        ("docs/SUMMARY.md", "[Install](how-to/install.md)"),
        (
            "docs/how-to/install.md",
            "[notes](../../engineering/notes.md)",
        ),
        ("engineering/notes.md", "[log](contract/run.log)"),
        ("engineering/contract/run.log", "log"),
        ("docs/how-to/private.md", "draft"),
        ("skills/use-sandcastle/SKILL.md", "use"),
        ("skills/use-sandcastle/notes.md", "notes"),
        ("bootstrap/gcp/.terraform.lock.hcl", "lock"),
        ("bootstrap/gcp/instance.auto.tfvars", "private"),
        ("crates/lib.rs", "code"),
    ]);
    let to = dir.path().join("packed.tar.gz");
    pack(dir.path(), "1.2.3", &to).unwrap();
    let bytes = fs::read(&to).unwrap();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let paths = tar.entries().unwrap().map(|entry| {
        let entry = entry.unwrap();
        assert!(entry.header().entry_type().is_file());
        entry.path().unwrap().to_str().unwrap().to_owned()
    });
    let under = expected.map(|path| format!("sandcastle-1.2.3/{path}"));
    assert_eq!(paths.collect::<Vec<_>>(), under);
    pack(dir.path(), "1.2.3", &to).unwrap();
    assert!(fs::read(&to).unwrap() == bytes, "not the same bytes");
}

#[test]
fn a_missing_or_untracked_file_stops_the_release() {
    let dir = repository(&[
        ("book-files.txt", "book-files.txt\nexample.yaml\n"),
        ("example.yaml", "config"),
    ]);
    let root = dir.path();
    fs::remove_file(root.join("example.yaml")).unwrap();
    assert!(files(root).unwrap_err().contains("example.yaml"));
    fs::write(root.join("local.yaml"), "private").unwrap();
    for path in ["local.yaml", "../outside", "docs/*", "/etc/passwd"] {
        fs::write(
            root.join("book-files.txt"),
            format!("book-files.txt\n{path}\n"),
        )
        .unwrap();
        assert!(files(root).unwrap_err().contains(path));
    }
}

#[test]
fn neither_a_file_nor_its_parent_can_be_a_symlink() {
    use std::os::unix::fs::symlink;

    let dir = repository(&[
        ("book-files.txt", "book-files.txt\ndocs/page.md\n"),
        ("docs/page.md", "public"),
        ("private/page.md", "private"),
    ]);
    let root = dir.path();
    fs::remove_file(root.join("docs/page.md")).unwrap();
    symlink("../private/page.md", root.join("docs/page.md")).unwrap();
    assert!(files(root).unwrap_err().contains("docs/page.md"));
    fs::remove_dir_all(root.join("docs")).unwrap();
    symlink("private", root.join("docs")).unwrap();
    assert!(files(root).unwrap_err().contains("docs/page.md"));
}
