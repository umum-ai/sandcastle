//! The user name a start of the roots' job runs its tools under.
//!
//! `tofu` and `terraform` write `<user>@<host>` into every lock they take on
//! a state, the user as Go's `os/user` reads it in a binary built without
//! cgo: the first whole entry of the process's uid in `/etc/passwd`, before
//! any `$USER`. A container is one start's alone, so the entry is renamed
//! there before the first tool, and a lock left behind names its start from
//! the moment it was taken.

use std::{fmt::Write as _, os::unix::fs::MetadataExt as _, path::PathBuf};

use anyhow::Context as _;

/// The password file of a container and the uid its tools run as, if known.
#[derive(Debug, Clone)]
pub struct Passwd {
    pub path: PathBuf,
    pub uid: Option<u32>,
}

impl Passwd {
    /// This process's own: `/etc/passwd`, and the uid Linux tells.
    #[must_use]
    pub fn own() -> Self {
        let process = std::fs::metadata("/proc/self");
        Self {
            path: "/etc/passwd".into(),
            uid: process.ok().map(|p| p.uid()),
        }
    }

    /// Names the uid `user`.
    ///
    /// # Errors
    ///
    /// When the uid is not known, or the file cannot be read or written.
    pub fn rename(&self, user: &str) -> anyhow::Result<()> {
        let uid = self.uid.context("this process's uid is not known")?;
        let written = std::fs::read_to_string(&self.path)
            .and_then(|text| std::fs::write(&self.path, renamed(&text, uid, user)));
        written.with_context(|| format!("naming the uid {uid} in {}", self.path.display()))
    }
}

/// `text` with the name of every entry of `uid` replaced by `user`, the rest
/// of each kept; with an entry added when there is none.
fn renamed(text: &str, uid: u32, user: &str) -> String {
    let id = uid.to_string();
    let mut found = false;
    let mut out = String::new();
    for entry in text.lines() {
        let fields: Vec<&str> = entry.split(':').collect();
        if fields.len() >= 7 && fields[2] == id && !entry.starts_with(['#', '+', '-']) {
            found = true;
            out.push_str(user);
            out.push_str(&entry[fields[0].len()..]);
        } else {
            out.push_str(entry);
        }
        out.push('\n');
    }
    if !found {
        let _ = writeln!(out, "{user}:x:{id}:{id}::/:/usr/sbin/nologin");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::renamed;

    const REST: &str = "daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n";

    #[test]
    fn the_uids_entry_is_renamed_and_the_rest_stays() {
        let text = format!("root:x:0:0:root:/root:/bin/bash\n{REST}ten:x:10:0::/:/bin/sh\n");
        let named = renamed(&text, 0, "sandcastle-ab");
        assert_eq!(named, text.replacen("root", "sandcastle-ab", 1));
    }

    #[test]
    fn a_uid_without_an_entry_gets_one() {
        let entry = "sandcastle-ab:x:1000:1000::/:/usr/sbin/nologin\n";
        assert_eq!(
            renamed(REST.trim_end(), 1000, "sandcastle-ab"),
            format!("{REST}{entry}")
        );
    }
}
