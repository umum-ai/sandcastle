//! What the adopter's documents give to copy, read from their Markdown. The binary's own tests take
//! this file too (`src/main.rs`): its parser knows the commands that are no client's.

use std::{fs, path::Path};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// What stands for each placeholder of the documents.
const PLACEHOLDERS: [(&str, &str); 14] = [
    ("<name>", "smoke"),
    ("<id>", "0123456789abcdef"),
    ("<owner/repo>", "demo/platform"),
    ("<root>", "network"),
    ("<url>", "https://sandcastle.acme.dev"),
    ("<version>", "0.1.0"),
    ("<project>", "acme-staging"),
    ("<region>", "europe-west1"),
    ("<prefix>", "sandcastle"),
    ("<login>", "acme"),
    ("<dir>", "checkout"),
    ("<file>", "settings.yaml"),
    ("<service>", "hello"),
    ("<ref>", "main"),
];

/// The README, the guides and the skills: each path from the repository's root, and its text.
pub fn documents() -> Vec<(String, String)> {
    let mut paths = vec!["README.md".to_owned()];
    for dir in ["docs/guide", "skills"] {
        for entry in fs::read_dir(Path::new(ROOT).join(dir)).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if dir == "skills" {
                paths.push(format!("{dir}/{name}/SKILL.md"));
            } else if Path::new(&name).extension().is_some_and(|e| e == "md") {
                paths.push(format!("{dir}/{name}"));
            }
        }
    }
    let read = |path: String| {
        let text = fs::read_to_string(Path::new(ROOT).join(&path)).unwrap();
        (path, text)
    };
    paths.into_iter().map(read).collect()
}

/// `text` in its parts: each with the language of its fence and without its indentation, the prose
/// between them with none.
pub fn parts(text: &str) -> Vec<(Option<String>, String)> {
    let mut parts = vec![(None, String::new())];
    let mut indented = 0;
    for line in text.lines() {
        match line.trim_start().strip_prefix("```") {
            Some(_) if parts.last().unwrap().0.is_some() => {
                parts.push((None, String::new()));
                indented = 0;
            }
            Some(language) => {
                parts.push((Some(language.to_owned()), String::new()));
                indented = line.len() - line.trim_start().len();
            }
            None => {
                let part = &mut parts.last_mut().unwrap().1;
                part.push_str(line.get(indented..).unwrap_or_default());
                part.push('\n');
            }
        }
    }
    parts
}

/// `command` with a value for each placeholder; one no table names fails by name.
pub fn filled(command: &str) -> String {
    let filled = (PLACEHOLDERS.iter()).fold(command.to_owned(), |c, (name, v)| c.replace(name, v));
    assert!(!filled.contains('<'), "an unknown placeholder: {filled}");
    filled
}
