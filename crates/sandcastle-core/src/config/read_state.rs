//! The config's `read_state` checked offline (PRD §12): each entry's form
//! only, `gs://<bucket>/<prefix>` or an absolute path. Whether the instance
//! reaches it is judged on every pass and at approval
//! ([`crate::providers::SharedStates`]).

use super::Config;

/// Whether `source` is of a `read_state` entry's form.
///
/// That is `gs://<bucket>/<prefix>` (a bucket's name as Cloud Storage takes one: 3 to 63 lowercase letters,
/// digits, `-`, `_` and `.`, beginning and ending with a letter or digit;
/// a prefix of `/`-separated segments, none empty, `.` or `..`), or an
/// absolute path.
#[must_use]
pub fn state_source(source: &str) -> bool {
    let segments = |rest: &str| {
        !rest.is_empty()
            && rest
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != ".." && !s.contains('\0'))
    };
    if let Some(rest) = source.strip_prefix("gs://") {
        let Some((bucket, prefix)) = rest.split_once('/') else {
            return false;
        };
        let edge =
            |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        return (3..=63).contains(&bucket.len())
            && bucket
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c))
            && edge(bucket.chars().next())
            && edge(bucket.chars().last())
            && segments(prefix);
    }
    // a path is judged on what it resolves to (`..` and links followed):
    // its form only needs to be absolute
    source.len() > 1 && source.starts_with('/') && !source.contains('\0')
}

/// The problems of `config`'s `read_state`, in the words `sandcastle
/// validate` and an approval give.
pub(super) fn problems(config: &Config) -> Vec<String> {
    let mut problems = Vec::new();
    for (i, source) in config.read_state.iter().enumerate() {
        if !state_source(source) {
            problems.push(format!(
                "read_state: {source:?} is no state's source: gs://<bucket>/<prefix> (no empty, . or .. segment) or an absolute path"
            ));
        } else if config.read_state[..i].contains(source) {
            problems.push(format!("read_state: {source} is listed twice"));
        }
    }
    problems
}
