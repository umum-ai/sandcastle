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

/// Check the same handbook, README and skills that the release ships.
pub fn documents() -> Vec<(String, String)> {
    let root = Path::new(ROOT);
    let manifest = fs::read_to_string(root.join("book-files.txt")).unwrap();
    manifest
        .lines()
        .filter(|path| {
            !path.starts_with("demo/") && Path::new(path).extension().is_some_and(|e| e == "md")
        })
        .map(|path| {
            let text =
                fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
            (path.to_owned(), text)
        })
        .collect()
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

/// The commands of `sandcastle` in the shell text `script`, each its words: what stands before
/// a pipe, an operator or a comment, quotes taken off, variables set before it left out.
pub fn shell(script: &str) -> Vec<Vec<String>> {
    let (mut commands, mut words, mut word) = (vec![], vec![], None::<String>);
    let mut quote = None;
    let script = script.replace("\\\n", " ") + "\n";
    let mut chars = script.chars();
    while let Some(c) = chars.next() {
        match c {
            _ if quote == Some(c) => quote = None,
            '\'' | '"' if quote.is_none() => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            _ if quote.is_some() || !(c.is_whitespace() || "|&;#".contains(c)) => {
                word.get_or_insert_default().push(c);
            }
            '#' if word.is_some() => word.get_or_insert_default().push(c),
            _ => {
                words.extend(word.take());
                if c == '#' {
                    chars.by_ref().find(|c| *c == '\n');
                }
                if !matches!(c, ' ' | '\t') {
                    commands.push(std::mem::take(&mut words));
                }
            }
        }
    }
    let set = |word: &String| word.contains('=') && !word.contains(' ');
    (commands.into_iter())
        .map(|words| words.into_iter().skip_while(set).collect::<Vec<_>>())
        .filter(|words| words.first().is_some_and(|word| word == "sandcastle"))
        .collect()
}
