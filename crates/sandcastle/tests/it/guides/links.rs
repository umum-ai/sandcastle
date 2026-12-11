//! The local links of the documents: each opens, in the repository and in a release's archive, and the
//! README leads to the handbook.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use super::{ROOT, archive, read, text::parts};

/// The targets of `text`'s local links, what is fenced or within backticks left out.
fn links(text: &str) -> Vec<String> {
    let prose: String = (parts(text).into_iter())
        .filter(|(fence, _)| fence.is_none())
        .map(|(_, body)| body)
        .collect();
    let plain: String = prose.split('`').step_by(2).collect();
    (plain.split("](").skip(1))
        .filter_map(|rest| Some(rest.split_once(')')?.0.split_whitespace().collect()))
        .filter(|target: &String| !target.contains("://"))
        .collect()
}

/// The anchors GitHub gives the headings of `text`.
fn anchors(text: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    for (_, body) in parts(text).into_iter().filter(|(fence, _)| fence.is_none()) {
        for line in body.lines().filter(|line| line.starts_with('#')) {
            let title = line.trim_start_matches('#').trim().to_lowercase();
            let slug: String = (title.chars())
                .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let again = (1..).map(|n| format!("{slug}-{n}"));
            let mut free = std::iter::once(slug.clone()).chain(again);
            anchors.insert(free.find(|a| !anchors.contains(a)).unwrap());
        }
    }
    anchors
}

/// The Markdown files under `dir`.
fn markdown(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(markdown(&path));
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
    found
}

/// Resolve repository links within the checkout and release links inside
/// the unpacked archive. Require heading anchors so edits cannot shift a link
/// to an unrelated decision.
fn check_links(root: &Path, documents: impl IntoIterator<Item = PathBuf>) {
    let mut broken = Vec::new();
    let boundary = root.canonicalize().unwrap();
    for from in documents {
        for link in links(&std::fs::read_to_string(&from).unwrap()) {
            let (target, anchor) = link.split_once('#').unwrap_or((&link, ""));
            let to = if target.is_empty() {
                from.clone()
            } else {
                from.parent().unwrap().join(target)
            };
            let inside = to.canonicalize().is_ok_and(|p| p.starts_with(&boundary));
            let opens = inside
                && (anchor.is_empty()
                    || std::fs::read_to_string(&to)
                        .is_ok_and(|text| anchors(&text).contains(anchor)));
            if !opens {
                broken.push(format!("{}: {link}", from.display()));
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
}

#[test]
fn every_local_link_opens_in_the_repository_and_in_the_archive() {
    let (_dir, unpacked) = archive();
    let root = Path::new(ROOT);
    let shipped = markdown(&unpacked);
    check_links(
        root,
        shipped
            .iter()
            .map(|file| root.join(file.strip_prefix(&unpacked).unwrap())),
    );
    check_links(&unpacked, shipped);
}

#[test]
fn contributor_links_open_in_the_checkout() {
    let root = Path::new(ROOT);
    let mut documents = markdown(&root.join("engineering"));
    documents.extend(markdown(&root.join("demo")));
    documents.push(root.join("AGENTS.md"));
    check_links(root, documents);
}

/// Chapters can move or split. The table of contents must still lead to
/// every public page exactly once, and every one must ship in the archive.
#[test]
fn the_handbook_is_reachable_and_complete() {
    assert!(
        links(&read("README.md"))
            .iter()
            .any(|p| p == "docs/SUMMARY.md")
    );
    let docs = Path::new(ROOT).join("docs");
    let pages = markdown(&docs)
        .into_iter()
        .filter(|file| !file.ends_with("SUMMARY.md"))
        .collect::<BTreeSet<_>>();
    let mut chapters = BTreeSet::new();
    for link in links(&read("docs/SUMMARY.md")) {
        assert!(
            chapters.insert(docs.join(&link)),
            "duplicate chapter {link}"
        );
    }
    assert_eq!(pages, chapters);
    let (_dir, unpacked) = archive();
    let shipped = markdown(&unpacked.join("docs"))
        .into_iter()
        .map(|file| Path::new(ROOT).join(file.strip_prefix(&unpacked).unwrap()))
        .filter(|file| !file.ends_with("SUMMARY.md"))
        .collect::<BTreeSet<_>>();
    assert_eq!(pages, shipped);
}
