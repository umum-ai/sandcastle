//! The local adapter's env secrets (PRD §8 `Secrets`, §12).
//!
//! They are the instance's env file, named by `cloud.local.env_file`, of
//! `NAME=value` lines (blank
//! lines and lines starting with `#` skipped; the value is the rest of the
//! line after the first `=`, as it is; of two lines of one name, the last).
//! It is read anew at each call: a value changed in it is the one the next
//! run gets.

use std::path::PathBuf;

use anyhow::Context;
use async_trait::async_trait;
use sandcastle_core::providers::Secrets;

pub struct EnvFile {
    pub path: PathBuf,
}

impl EnvFile {
    /// The value of `name` in the file, `None` when it has no such line.
    fn value(&self, name: &str) -> anyhow::Result<Option<String>> {
        let path = self.path.display();
        let text = std::fs::read_to_string(&self.path)
            .with_context(|| {
                format!("the secret {name} cannot be looked up: the instance's env file {path} cannot be read")
            })?;
        let lines = text.lines().rev().filter(|l| !l.starts_with('#'));
        let mut found = lines.filter_map(|l| l.split_once('='));
        Ok(found.find(|(n, _)| *n == name).map(|(_, v)| v.to_owned()))
    }

    fn absent(&self, name: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "the secret {name} is not in the instance's env file {}",
            self.path.display()
        )
    }
}

#[async_trait]
impl Secrets for EnvFile {
    async fn reach(&self, name: &str) -> anyhow::Result<()> {
        self.value(name)?.map(drop).ok_or_else(|| self.absent(name))
    }

    async fn read(&self, name: &str) -> anyhow::Result<String> {
        self.value(name)?.ok_or_else(|| self.absent(name))
    }

    /// `sed` printing the value of the file's last line of `name` (a name
    /// of letters, digits, `_` and `-`, which `sed` takes literally).
    fn shell(&self, name: &str) -> Option<String> {
        let path = self.path.display().to_string();
        let path = format!("'{}'", path.replace('\'', r"'\''"));
        Some(format!("sed -n 's/^{name}=//p' {path} | tail -n 1"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_the_last_line_of_a_name_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        std::fs::write(&path, "# c\n\na=1\nb=x=y\na=2\n").unwrap();
        let file = EnvFile { path: path.clone() };
        assert_eq!(file.read("a").await.unwrap(), "2");
        assert_eq!(file.read("b").await.unwrap(), "x=y");
        file.reach("b").await.unwrap();
        let absent = file.reach("c").await.unwrap_err().to_string();
        assert!(absent.contains("the secret c is not in"), "{absent}");
        std::fs::write(&path, "a=3\n").unwrap();
        assert_eq!(file.read("a").await.unwrap(), "3");
        assert!(file.read("b").await.is_err());
    }
}
