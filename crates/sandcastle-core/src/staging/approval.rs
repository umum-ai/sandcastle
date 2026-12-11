//! What a seq waiting for approval shows, and what `approve` answers
//! (PRD §6.6 `approval`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::BuildRef;

/// What a seq waiting for approval waits on (PRD §6.6 `approval`).
///
/// It is the id of its pending manifest (16 hex of the manifest's digest;
/// stagings waiting on the same content share it) and its untrusted
/// components.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approval {
    pub id: String,
    pub components: Vec<Component>,
}

/// An untrusted component.
///
/// It has the repository and entry directory of its content, and each
/// directory of its closure whose content differs from what was last
/// approved of it (sorted) with a link to GitHub's compare view on the
/// configured GitHub web address from the commit approved
/// (`<web>/<owner>/<repo>/compare/<approved>...<sha>`), or from its
/// repository's default branch when never approved ([`crate::trust::shown`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Component {
    pub repo: String,
    pub path: String,
    pub directories: Vec<Directory>,
    /// Each directory of a remote module the component reaches (its
    /// repository at the pinned commit), sorted by repository, commit and
    /// path; absent when it reaches none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_modules: Vec<RemoteModule>,
}

/// A directory of a remote module: its repository, its pinned commit, its
/// path there and its compare link.
///
/// The link is from the commit last approved, or from its repository's
/// default branch when never approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteModule {
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub diff_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Directory {
    pub path: String,
    pub diff_url: String,
}

impl Component {
    /// The component of the entry directory `path` of `repo` (`owner/name`)
    /// at the commit `sha` whose closure is `directories`, each linked to
    /// the compare view of `sha` against `default` (the repository's
    /// default branch) on GitHub's web (`github.web`, else `github.url`).
    #[must_use]
    pub fn at(
        github: &crate::config::GitHub,
        repo: &str,
        sha: &str,
        default: &str,
        path: &str,
        directories: &[String],
    ) -> Self {
        let mut directories: Vec<_> = directories
            .iter()
            .map(|d| Directory::at(github, repo, sha, default, d))
            .collect();
        directories.sort_by(|a, b| a.path.cmp(&b.path));
        Self {
            repo: repo.to_owned(),
            path: path.trim_matches('/').to_owned(),
            directories,
            remote_modules: Vec::new(),
        }
    }

    /// The same, listing each directory of the remote modules `remotes`
    /// (a closure's), linked as its own directories are, against the
    /// default branch `defaults` gives of each one's repository.
    #[must_use]
    pub fn with_remotes(
        mut self,
        github: &crate::config::GitHub,
        remotes: &[crate::closure::Remote],
        defaults: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        for r in remotes {
            let default = defaults.get(&r.repo).map_or("main", String::as_str);
            for d in &r.directories {
                let Directory { path, diff_url } =
                    Directory::at(github, &r.repo, &r.sha, default, d);
                self.remote_modules.push(RemoteModule {
                    repo: r.repo.clone(),
                    commit: r.sha.clone(),
                    path,
                    diff_url,
                });
            }
        }
        self
    }
}

impl Directory {
    /// The directory `path` of `repo` at the commit `sha`, linked to
    /// GitHub's compare view of `sha` against `default` (the repository's
    /// default branch) on GitHub's web (`github.web`, else `github.url`).
    #[must_use]
    pub fn at(
        github: &crate::config::GitHub,
        repo: &str,
        sha: &str,
        default: &str,
        path: &str,
    ) -> Self {
        let web = github.web.as_deref().unwrap_or(&github.url);
        // the branch's segments percent-encoded, its `/` kept
        let base = encode_path(default);
        let base = base.strip_prefix('/').unwrap_or(&base);
        Self {
            path: path.trim_matches('/').to_owned(),
            diff_url: format!(
                "{}/{repo}/compare/{base}...{sha}",
                web.trim_end_matches('/')
            ),
        }
    }
}

/// `path`'s segments, each as `/` and the segment encoded; `.` and empty
/// ones dropped.
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .fold(String::new(), |mut out, s| {
            out.push('/');
            out.push_str(&encode_segment(s));
            out
        })
}

/// `segment` with every byte but RFC 3986's unreserved ones as `%XX`.
fn encode_segment(segment: &str) -> String {
    segment
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// What `approve` answers: the approval it accepted (its components now
/// trusted) and each staging it restarted, at the seq that goes on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Approved {
    pub id: String,
    pub components: Vec<Component>,
    pub restarted: Vec<BuildRef>,
}
