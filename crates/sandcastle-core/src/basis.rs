//! A basis (PRD §6.1, §6.5): an issue or pull request `owner/repo#N`.
//!
//! A command names it by its comment, or gives it over MCP, REST or the CLI.
//! It is parsed here once, and the name a command without one takes comes
//! from it.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ops::OpError;

/// An issue or pull request of a repository: `owner/repo#N`, stored as that
/// text (and read back through [`Basis::parse`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Basis {
    /// `owner/repo`.
    pub repo: String,
    pub number: u64,
}

impl Basis {
    /// `text` as a basis, `owner/repo#N`: an owner and a repository of
    /// `[A-Za-z0-9._-]` and a positive decimal number; anything else is
    /// refused `invalid_basis`.
    ///
    /// # Errors
    ///
    /// `invalid_basis`, naming the text and the form.
    pub fn parse(text: &str) -> Result<Self, OpError> {
        let part = |p: &str| {
            !p.is_empty()
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        };
        let parsed = text.split_once('#').and_then(|(repo, number)| {
            let (owner, name) = repo.split_once('/')?;
            let decimal = number.bytes().all(|c| c.is_ascii_digit()) && !number.starts_with('0');
            let number = number.parse().ok().filter(|_| decimal)?;
            (part(owner) && part(name)).then(|| Self {
                repo: repo.to_owned(),
                number,
            })
        });
        parsed.ok_or_else(|| OpError {
            code: "invalid_basis".into(),
            message: format!("{text:?} is no basis: an issue or pull request is owner/repo#N"),
        })
    }

    /// The name of the staging of a command on this basis that names none:
    /// `<repo>-<number>` lowercased (`hello-1` for `demo/hello#1`), of an
    /// issue or a PR alike. It may still be no valid name.
    #[must_use]
    pub fn name(&self) -> String {
        name(&self.repo, self.number)
    }
}

impl fmt::Display for Basis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

impl TryFrom<String> for Basis {
    type Error = OpError;

    fn try_from(text: String) -> Result<Self, OpError> {
        Self::parse(&text)
    }
}

impl From<Basis> for String {
    fn from(basis: Basis) -> Self {
        basis.to_string()
    }
}

/// The name a command on the issue or PR `number` of `repo` takes when it
/// names none, as [`Basis::name`].
#[must_use]
pub fn name(repo: &str, number: u64) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    format!("{name}-{number}").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_basis_is_owner_repo_and_a_positive_number() {
        let basis = Basis::parse("demo/Hello.js#3").unwrap();
        assert_eq!(basis.repo, "demo/Hello.js");
        assert_eq!(basis.number, 3);
        assert_eq!(basis.to_string(), "demo/Hello.js#3");
        assert_eq!(basis.name(), "hello.js-3");
        assert_eq!(Basis::parse("demo/hello#120").unwrap().name(), "hello-120");
        for bad in [
            "demo/hello",
            "hello#3",
            "demo/hello#x",
            "demo/hello#",
            "demo/hello#0",
            "demo/hello#03",
            "demo/hello#-3",
            "demo/hello#+3",
            "demo/hello#3#4",
            "#3",
            "/hello#3",
            "demo/#3",
            "a/b/c#3",
            "demo/hel lo#3",
            " demo/hello#3",
            "demo/hello#99999999999999999999",
            "",
        ] {
            let e = Basis::parse(bad).unwrap_err();
            assert_eq!(e.code, "invalid_basis", "{bad}");
        }
    }
}
