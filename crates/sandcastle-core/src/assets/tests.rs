use super::*;

/// A gzipped tar of `files` (path, contents) and `links` (path, target,
/// symbolic), in that order.
fn layer(files: &[(&str, &str)], links: &[(&str, &str, bool)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    for (path, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    }
    for (path, target, symlink) in links {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(if *symlink {
            tar::EntryType::Symlink
        } else {
            tar::EntryType::Link
        });
        header.set_size(0);
        tar.append_link(&mut header, path, target).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn links_inside_the_directory_unpack() {
    let dest = tempfile::tempdir().unwrap();
    let links = [
        ("css/site.css", "../style.css", true),
        ("same.txt", "./index.html", true),
        ("copy.html", "index.html", false),
        // the symbolic link again, in the same directory
        ("css/again.css", "css/site.css", false),
        // a hard link to `css/up` is `..` from `css` again: the root
        ("css/up", "..", true),
        ("css/up2", "css/up", false),
        ("css/via.css", "up2/style.css", true),
    ];
    let files = [("index.html", "<p>hi</p>"), ("style.css", "p{}")];
    unpack(&layer(&files, &links), dest.path()).unwrap();
    let read = |p: &str| std::fs::read_to_string(dest.path().join(p)).unwrap();
    assert_eq!(read("css/site.css"), "p{}");
    assert_eq!(read("copy.html"), "<p>hi</p>");
    assert_eq!(read("css/again.css"), "p{}");
    assert_eq!(read("css/via.css"), "p{}");
}

#[test]
fn a_link_leading_outside_writes_nothing() {
    for (path, target, symlink) in [
        ("leak", "../secret", true),
        ("leak", "/etc/passwd", true),
        ("a/b/leak", "../../../secret", true),
        ("leak", "../secret", false),
        // through another link: `up` is the root, so `up/..` is outside
        ("d/c", "up/..", true),
        ("loop", "loop/x", true),
        // a hard link to a symbolic link inside its own directory is that
        // link again, read from the hard link's: `../f` from the root
        ("leak", "d/up/d/sib", false),
        ("leak", "d/sib", false),
        // on the way of another link, `d/h` is `d/up` again: the root, so
        // `d/h/..` is outside
        ("c", "d/h/..", true),
        ("c", "d/h/../x", false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("assets");
        std::fs::create_dir(&dest).unwrap();
        let links = [
            ("d/up", "..", true),
            ("d/sib", "../d/f", true),
            ("d/h", "d/up", false),
            (path, target, symlink),
        ];
        let e = unpack(&layer(&[("d/f", "x")], &links), &dest).unwrap_err();
        let said = format!("it holds {path}, a link to {target} outside its directory");
        assert_eq!(e.to_string(), said);
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0, "{path}");
    }
}

#[test]
fn an_artifact_is_read_back_and_another_refused() {
    let made = artifact(layer(&[("a", "b")], &[]));
    assert_eq!(layer_of(&made.manifest).unwrap(), made.layer_digest);
    assert_eq!(made.digest, sha256(&made.manifest));
    let image = br#"{"schemaVersion":2,"layers":[]}"#;
    let e = layer_of(image).unwrap_err();
    assert_eq!(e.to_string(), "not an asset bundle: artifact type None");
}
