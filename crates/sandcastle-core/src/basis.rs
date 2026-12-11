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

/// GitHub's closing keywords, lowercase; a body matches them in any case.
const CLOSING: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

impl Basis {
    /// Whether the body of a pull request of `repo` names this basis after
    /// a closing keyword (PRD §6.1): a keyword of [`CLOSING`] in any case, as
    /// a word of its own, an optional `:`, whitespace, then `owner/repo#N`
    /// (the repository in any case) or, for a PR of the basis's own
    /// repository, `#N`; the number ends there (`#70` is not `#7`) and has
    /// no leading zero.
    #[must_use]
    pub fn closed_by(&self, body: &str, repo: &str) -> bool {
        let lower = body.to_ascii_lowercase();
        let own = repo.eq_ignore_ascii_case(&self.repo);
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        lower.char_indices().any(|(at, _)| {
            if word(lower[..at].chars().next_back()) {
                return false;
            }
            CLOSING.iter().any(|keyword| {
                let Some(rest) = lower[at..].strip_prefix(keyword) else {
                    return false;
                };
                let rest = rest.strip_prefix(':').unwrap_or(rest);
                let reference = rest.trim_start();
                if reference.len() == rest.len() {
                    return false;
                }
                let (named, number) = reference.split_once('#').unwrap_or((reference, ""));
                let repo_matches = if named.is_empty() {
                    own
                } else {
                    named.eq_ignore_ascii_case(&self.repo)
                };
                let digits = number
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(number.len());
                let ends = !word(number[digits..].chars().next());
                repo_matches
                    && ends
                    && !number.starts_with('0')
                    && number[..digits].parse() == Ok(self.number)
            })
        })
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

    #[test]
    fn a_closing_keyword_in_any_case_names_the_basis() {
        let basis = Basis::parse("demo/hello#7").unwrap();
        for keyword in super::CLOSING {
            for k in [keyword.to_owned(), keyword.to_uppercase(), {
                let mut c = keyword.chars();
                c.next().unwrap().to_uppercase().chain(c).collect()
            }] {
                let body = format!("Some text.\n\n{k} demo/hello#7");
                assert!(basis.closed_by(&body, "demo/web"), "{body}");
                let own = format!("{k} #7.");
                assert!(basis.closed_by(&own, "demo/hello"), "{own}");
                assert!(basis.closed_by(&own, "Demo/Hello"), "{own}");
            }
        }
        for good in [
            "Closes: demo/hello#7",
            "fixes  Demo/HELLO#7, and more",
            "(resolved demo/hello#7)",
            "closes demo/hello#8 closes demo/hello#7",
        ] {
            assert!(basis.closed_by(good, "demo/web"), "{good}");
        }
    }

    #[test]
    fn near_misses_name_no_basis() {
        let basis = Basis::parse("demo/hello#7").unwrap();
        for (body, repo) in [
            ("closes #7", "demo/web"),
            ("closes demo/hello#70", "demo/web"),
            ("closes demo/hello#07", "demo/web"),
            ("closes demo/hello#7a", "demo/web"),
            ("closes demo/hello#8", "demo/web"),
            ("closes demo/web#7", "demo/web"),
            ("closes other/hello#7", "demo/web"),
            ("closesdemo/hello#7", "demo/web"),
            ("unfixes demo/hello#7", "demo/web"),
            ("closing demo/hello#7", "demo/web"),
            ("refs demo/hello#7", "demo/web"),
            ("demo/hello#7", "demo/web"),
            ("closes #7", "demo/hellos"),
            ("closes:#7", "demo/hello"),
            ("close demo/hello #7", "demo/web"),
            ("", "demo/hello"),
        ] {
            assert!(!basis.closed_by(body, repo), "{body} in {repo}");
        }
    }
}
