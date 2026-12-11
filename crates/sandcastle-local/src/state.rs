//! The local adapter's state backend: Sandcastle's record of each staging's
//! state lock, kept beside the `local` tofu backend's state file.
//!
//! In `<state_dir>`, for the staging `<name>`:
//!
//! - `<name>.tfstate`: the state, which tofu locks with its own OS lock
//!   (`fcntl`) while it runs, as it always does; a hand-run `tofu` holding it
//!   makes an apply fail as a tool error;
//! - `<name>.lock`: the record, one JSON object `{"id": …, "holder": …}`,
//!   present only while someone holds the lock;
//! - `<name>.lock.new`: a record being written; a take publishes it by
//!   renaming it to `<name>.lock`, so the record appears whole or not at all;
//! - `<name>.guard`: an empty file whose exclusive `flock` serialises every
//!   take, release and read of the record (as `flock(1)` takes it, so a
//!   person writes or removes the record by hand under the same guard). The
//!   guard is held only for the compare and the write, never across a run.
//!
//! The record's generation is derived from the file's identity and times of
//! change (device, inode, size, modification and change times): every write
//! changes it, also one that repeats the id.

use std::{
    fmt::Write as _,
    fs,
    io::Write,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

use anyhow::Context;
use async_trait::async_trait;
use sandcastle_core::providers::{StateBackend, StateLock, Took};
use sha2::{Digest, Sha256};

pub struct LocalState {
    pub state_dir: PathBuf,
}

impl LocalState {
    /// The record of the lock of `name`.
    #[must_use]
    pub fn record(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.lock"))
    }

    /// The guard file of the record of `name`.
    #[must_use]
    pub fn guard(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.guard"))
    }

    /// Runs `step` on the record of `name` under the exclusive `flock` of
    /// its guard, released when `step` returns.
    fn guarded<T>(
        &self,
        name: &str,
        step: impl FnOnce(&Path) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        fs::create_dir_all(&self.state_dir)
            .with_context(|| format!("creating {}", self.state_dir.display()))?;
        let path = self.guard(name);
        let guard = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        // SAFETY: flock(2) on a descriptor this function owns.
        if unsafe { libc::flock(guard.as_raw_fd(), libc::LOCK_EX) } != 0 {
            let e = std::io::Error::last_os_error();
            return Err(e).with_context(|| format!("locking {}", path.display()));
        }
        // closing the guard's descriptor releases its flock
        step(&self.record(name))
    }
}

/// The record at `path`, if there is one.
fn read(path: &Path) -> anyhow::Result<Option<StateLock>> {
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    let meta = file.metadata()?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text)
        .with_context(|| format!("reading {}", path.display()))?;
    let record: serde_json::Value = serde_json::from_str(&text).ok().unwrap_or_default();
    let field = |key: &str| record.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    let (Some(id), Some(holder)) = (field("id"), field("holder")) else {
        anyhow::bail!(
            "the lock record {} is not {{\"id\": …, \"holder\": …}}: {text:?}",
            path.display()
        );
    };
    Ok(Some(StateLock {
        id,
        generation: generation(&meta),
        holder,
    }))
}

/// The generation of a record: its file's identity and times of change.
fn generation(meta: &fs::Metadata) -> u64 {
    let mut hash = Sha256::new();
    let times = [
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    ];
    for v in [meta.dev(), meta.ino(), meta.size()] {
        hash.update(v.to_le_bytes());
    }
    for v in times {
        hash.update(v.to_le_bytes());
    }
    let digest = hash.finalize();
    u64::from_le_bytes(digest[..8].try_into().expect("8 bytes"))
}

/// Writes a new record for `holder` beside `path`, not yet published, and
/// returns where.
fn draft(path: &Path, holder: &str) -> anyhow::Result<PathBuf> {
    let draft = path.with_extension("lock.new");
    let record = serde_json::json!({"id": random_id()?, "holder": holder});
    let mut file =
        fs::File::create(&draft).with_context(|| format!("creating {}", draft.display()))?;
    writeln!(file, "{record}").with_context(|| format!("writing {}", draft.display()))?;
    file.sync_all()?;
    Ok(draft)
}

/// 16 hex of the system's random source.
fn random_id() -> anyhow::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random id: {e}"))?;
    Ok(bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
}

#[async_trait]
impl StateBackend for LocalState {
    async fn lock(&self, name: &str) -> anyhow::Result<Option<StateLock>> {
        self.guarded(name, read)
    }

    async fn take(&self, name: &str, holder: &str) -> anyhow::Result<Took> {
        self.guarded(name, |path| {
            if let Some(found) = read(path)? {
                return Ok(Took::Held(found));
            }
            let draft = draft(path, holder)?;
            // the rename publishes the whole record at once: an execution
            // killed before it leaves no record, only a draft the next take
            // overwrites
            fs::rename(&draft, path).with_context(|| format!("publishing {}", path.display()))?;
            let taken = read(path)?.context("the record just written")?;
            Ok(Took::Mine(taken))
        })
    }

    async fn release(&self, name: &str, generation: u64) -> anyhow::Result<bool> {
        self.guarded(name, |path| match read(path)? {
            Some(found) if found.generation == generation => {
                fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
                Ok(true)
            }
            _ => Ok(false),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(dir: &Path) -> LocalState {
        LocalState {
            state_dir: dir.into(),
        }
    }

    #[tokio::test]
    async fn the_record_is_taken_only_when_absent_and_reads_back_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let state = handle(&dir.path().join("state"));
        assert_eq!(state.lock("demo").await.unwrap(), None);
        let Took::Mine(mine) = state.take("demo", "123@456").await.unwrap() else {
            panic!("taken")
        };
        assert_eq!(mine.holder, "123@456");
        assert!(
            mine.id.len() == 16 && mine.id.bytes().all(|b| b.is_ascii_hexdigit()),
            "{}",
            mine.id
        );
        assert_eq!(state.lock("demo").await.unwrap(), Some(mine.clone()));
        // the file holds what was written
        let text = fs::read_to_string(state.record("demo")).unwrap();
        let record: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            record,
            serde_json::json!({"id": mine.id, "holder": "123@456"})
        );
        // a record found is not overwritten
        assert_eq!(
            state.take("demo", "someone").await.unwrap(),
            Took::Held(mine.clone())
        );
        assert_eq!(state.lock("demo").await.unwrap(), Some(mine.clone()));
        // a record written by hand reads back with its holder and id
        fs::write(
            state.record("other"),
            r#"{"id": "0123456789abcdef", "holder": "me@laptop"}"#,
        )
        .unwrap();
        let other = state.lock("other").await.unwrap().unwrap();
        assert_eq!(
            (other.id.as_str(), other.holder.as_str()),
            ("0123456789abcdef", "me@laptop")
        );
        assert_eq!(
            state.take("other", "123@456").await.unwrap(),
            Took::Held(other)
        );
        // the release at its generation deletes it
        assert!(state.release("demo", mine.generation).await.unwrap());
        assert_eq!(state.lock("demo").await.unwrap(), None);
        assert!(!state.release("demo", mine.generation).await.unwrap());
    }

    #[tokio::test]
    async fn a_release_at_a_stale_generation_leaves_the_replacement_also_with_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (handle(dir.path()), handle(dir.path()));
        let Took::Mine(first) = a.take("demo", "exec-1").await.unwrap() else {
            panic!("taken")
        };
        // another handle releases it and takes a new one
        assert!(b.release("demo", first.generation).await.unwrap());
        let Took::Mine(second) = b.take("demo", "exec-2").await.unwrap() else {
            panic!("taken")
        };
        assert!(!a.release("demo", first.generation).await.unwrap());
        assert_eq!(a.lock("demo").await.unwrap(), Some(second.clone()));
        // a replacement written by hand that repeats the id and the holder
        let path = b.record("demo");
        let copy = dir.path().join("copy");
        fs::copy(&path, &copy).unwrap();
        fs::rename(&copy, &path).unwrap();
        let replaced = b.lock("demo").await.unwrap().unwrap();
        assert_eq!(
            (&replaced.id, &replaced.holder),
            (&second.id, &second.holder)
        );
        assert_ne!(replaced.generation, second.generation);
        assert!(!a.release("demo", second.generation).await.unwrap());
        assert_eq!(a.lock("demo").await.unwrap(), Some(replaced.clone()));
        assert!(a.release("demo", replaced.generation).await.unwrap());
        assert_eq!(b.lock("demo").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_take_stopped_before_publication_leaves_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (handle(dir.path()), handle(dir.path()));
        // the first take stops after its draft, before the rename
        a.guarded("demo", |path| draft(path, "exec-1")).unwrap();
        assert!(!a.record("demo").exists());
        assert_eq!(b.lock("demo").await.unwrap(), None);
        let Took::Mine(taken) = b.take("demo", "exec-2").await.unwrap() else {
            panic!("taken")
        };
        assert_eq!(taken.holder, "exec-2");
        assert_eq!(a.lock("demo").await.unwrap(), Some(taken));
    }

    #[tokio::test]
    async fn a_record_that_does_not_parse_is_an_error_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let state = handle(dir.path());
        fs::write(state.record("demo"), "locked\n").unwrap();
        let e = state.lock("demo").await.unwrap_err();
        assert!(format!("{e:#}").contains("demo.lock"), "{e:#}");
    }
}
