//! The local links of the documents: each opens, in the repository and in a release's archive, and the
//! README leads to every guide.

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

#[test]
fn every_local_link_opens_in_the_repository_and_in_the_archive() {
    let (_dir, unpacked) = archive();
    let mut broken = Vec::new();
    for document in markdown(&unpacked) {
        let path = document.strip_prefix(&unpacked).unwrap();
        for link in links(&std::fs::read_to_string(&document).unwrap()) {
            let (target, anchor) = link.split_once('#').unwrap_or((&link, ""));
            for root in [Path::new(ROOT), &unpacked] {
                let from = root.join(path);
                let to = if target.is_empty() {
                    from.clone()
                } else {
                    from.parent().unwrap().join(target)
                };
                let opens = if anchor.is_empty() {
                    to.exists()
                } else {
                    std::fs::read_to_string(&to).is_ok_and(|text| {
                        let line = anchor.strip_prefix('L').and_then(|n| n.parse().ok());
                        line.is_some_and(|n: usize| n <= text.lines().count())
                            || anchors(&text).contains(anchor)
                    })
                };
                if !opens {
                    broken.push(format!("{}: {link}", from.display()));
                }
            }
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
}

#[test]
fn the_readme_leads_to_every_guide_and_the_map_names_it() {
    let (readme, map) = (links(&read("README.md")), read("CLAUDE.md"));
    let guides = markdown(&Path::new(ROOT).join("docs/guide"));
    assert_eq!(guides.len(), 7, "{guides:?}");
    for guide in guides {
        let name = guide.file_name().unwrap().to_str().unwrap();
        let path = format!("docs/guide/{name}");
        assert!(readme.contains(&path), "README.md links no {path}");
        assert!(map.contains(&format!("| `{path}` |")), "CLAUDE.md: {path}");
    }
}
