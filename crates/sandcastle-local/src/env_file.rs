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

/// `word` as one single-quoted word of a POSIX shell.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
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

    /// `awk` printing the value of the file's last line of `name` (a name
    /// of letters, digits, `_` and `-`, which no shell or `awk` treats
    /// specially), and failing with [`EnvFile::read`]'s words when the
    /// file has none or cannot be read.
    fn shell(&self, name: &str) -> Option<String> {
        let path = quote(&self.path.display().to_string());
        let absent = quote(&self.absent(name).to_string());
        Some(format!(
            "awk -v n={name} -v m={absent} 'index($0, n \"=\") == 1 {{ v = substr($0, length(n) + 2); f = 1 }} \
             END {{ if (!f) {{ print m > \"/dev/stderr\"; exit 1 }} printf \"%s\", v }}' {path}"
        ))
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

    /// What the shell command prints, its status and its error output.
    fn run(shell: &str) -> (String, bool, String) {
        let out = std::process::Command::new("sh")
            .args(["-c", shell])
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (text(out.stdout), out.status.success(), text(out.stderr))
    }

    /// The import command's read: the value of the last line, read when it
    /// runs; a name absent, or the file gone, fails naming the secret.
    #[test]
    fn its_shell_command_reads_now_and_fails_naming_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("it's env");
        std::fs::write(&path, "# a=0\na=1\nab=9\nb=x=y \na=2\n").unwrap();
        let file = EnvFile { path: path.clone() };
        assert_eq!(
            run(&file.shell("a").unwrap()),
            ("2".into(), true, String::new())
        );
        assert_eq!(run(&file.shell("b").unwrap()).0, "x=y ");
        std::fs::write(&path, "b=1\n").unwrap();
        let (out, ok, err) = run(&file.shell("a").unwrap());
        assert!(out.is_empty() && !ok, "{out}");
        assert!(err.contains("the secret a is not in"), "{err}");
        std::fs::remove_file(&path).unwrap();
        let (out, ok, _) = run(&file.shell("b").unwrap());
        assert!(out.is_empty() && !ok, "{out}");
    }
}
