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
    /// The file's text, read now.
    fn text(&self, name: &str) -> anyhow::Result<String> {
        let path = self.path.display();
        std::fs::read_to_string(&self.path).with_context(|| {
            format!("the secret {name} cannot be looked up: the instance's env file {path} cannot be read")
        })
    }

    /// The value of each line of `name` in `text`, the last first.
    fn values<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
        let lines = text.lines().rev().filter(|l| !l.starts_with('#'));
        let pairs = lines.filter_map(|l| l.split_once('='));
        pairs.filter(move |(n, _)| *n == name).map(|(_, v)| v)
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
        let text = self.text(name)?;
        let found = Self::values(&text, name).next().is_some();
        found.then_some(()).ok_or_else(|| self.absent(name))
    }

    async fn read(&self, name: &str) -> anyhow::Result<String> {
        let text = self.text(name)?;
        let value = Self::values(&text, name).next().map(str::to_owned);
        value.ok_or_else(|| self.absent(name))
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
        // the file gone: the error names the secret
        std::fs::remove_file(&path).unwrap();
        let gone = file.read("a").await.unwrap_err().to_string();
        assert!(gone.contains("the secret a cannot be looked up"), "{gone}");
    }
}
