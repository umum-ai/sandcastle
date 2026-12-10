//! The binary's own parser: its version, and the commands the adopter's documents give.

use clap::CommandFactory;

use super::*;

/// `sandcastle --version` prints the version of the code, the one
/// `/v1/health` answers.
#[test]
fn version_is_the_codes() {
    let asked = Cli::try_parse_from(["sandcastle", "--version"]);
    let shown = asked.err().unwrap();
    assert_eq!(shown.kind(), clap::error::ErrorKind::DisplayVersion);
    assert_eq!(
        shown.to_string(),
        concat!("sandcastle ", env!("CARGO_PKG_VERSION"), "\n")
    );
}

/// Every command the adopter's documents give for a shell is one this binary takes, every one
/// they name in a sentence exists, and the guide of the commands names each of the client's.
#[test]
fn the_documents_commands_are_taken() {
    let mut taken = 0;
    for (path, text) in guides::documents() {
        for (fence, body) in guides::parts(&text) {
            if fence.as_deref() == Some("sh") {
                for words in shell(&body) {
                    let args: Vec<String> = words.iter().map(|w| guides::filled(w)).collect();
                    if let Err(e) = Cli::try_parse_from(&args) {
                        let shown = e.kind() == clap::error::ErrorKind::DisplayVersion;
                        assert!(shown, "{path}: {args:?}\n{e}");
                    }
                    taken += 1;
                }
            } else if fence.is_none() {
                let code = body.split('`').skip(1).step_by(2);
                let named = code.filter_map(|code| code.strip_prefix("sandcastle "));
                let named = named.filter(|rest| !rest.starts_with('='));
                for word in named.filter_map(|rest| rest.split_whitespace().next()) {
                    let known =
                        word.starts_with('-') || Cli::command().find_subcommand(word).is_some();
                    assert!(known, "{path}: sandcastle {word}");
                }
            }
        }
    }
    assert!(taken > 0);
    let commands = include_str!("../../../docs/guide/commands.md");
    let client = sandcastle::cli::Command::augment_subcommands(clap::Command::new("client"));
    for command in client.get_subcommands().map(clap::Command::get_name) {
        assert!(
            commands.contains(&format!("sandcastle {command}")),
            "{command}"
        );
    }
}

/// The commands of `sandcastle` in the shell text `script`, each its words: what stands before
/// a pipe, an operator or a comment, quotes taken off, variables set before it left out.
fn shell(script: &str) -> Vec<Vec<String>> {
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
