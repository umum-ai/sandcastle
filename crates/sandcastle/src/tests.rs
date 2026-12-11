//! The binary's own parser: its version, and the commands the adopter's documents give.

use std::collections::BTreeSet;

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

/// Parse shell examples, check inline command names and require a reference
/// entry or example for every client command. Compare complete names so
/// `approve-config` cannot stand in for `approve`.
#[test]
fn the_documents_commands_are_taken() {
    let mut taken = 0;
    let mut commands = BTreeSet::new();
    for (path, text) in guides::documents() {
        let reference = path.starts_with("docs/reference/");
        for (fence, body) in guides::parts(&text) {
            if matches!(fence.as_deref(), Some("sh" | "bash" | "shell")) {
                for words in guides::shell(&body) {
                    let args: Vec<String> = words.iter().map(|w| guides::filled(w)).collect();
                    if let Err(e) = Cli::try_parse_from(&args) {
                        let shown = e.kind() == clap::error::ErrorKind::DisplayVersion;
                        assert!(shown, "{path}: {args:?}\n{e}");
                    }
                    if reference {
                        commands.insert(args[1].clone());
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
                    if reference {
                        commands.insert(word.to_owned());
                    }
                }
            }
        }
    }
    assert!(taken > 0);
    let client = sandcastle::cli::Command::augment_subcommands(clap::Command::new("client"));
    for command in client.get_subcommands().map(clap::Command::get_name) {
        assert!(
            commands.contains(command),
            "missing reference for {command}"
        );
    }
}
