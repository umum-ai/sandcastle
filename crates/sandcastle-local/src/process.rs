//! Launching tools as child processes, and telling whether an execution
//! lives. A child stays in this process's group, so that `stack-down` ends it
//! together with `serve`.

use std::{fs::OpenOptions, path::Path, process::Stdio};

use async_trait::async_trait;
use sandcastle_core::process::{Cmd, Launcher, Output};
use tokio::process::Command;

pub struct SystemLauncher;

fn command(cmd: &Cmd) -> Command {
    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args).envs(&cmd.env).stdin(Stdio::null());
    if let Some(dir) = &cmd.dir {
        command.current_dir(dir);
    }
    command
}

/// The child-lifetime policy of every tool a process runs to its end
/// (`buildx`, `tofu`, the `docker` client): the kernel kills it with SIGKILL
/// when the thread that launched it ends, so a killed execution takes its
/// tools with it, as a lost node would. Tools are launched from the async
/// runtime's worker threads, which live as long as the process.
pub fn tool(cmd: &Cmd) -> Command {
    let mut command = command(cmd);
    #[cfg(target_os = "linux")]
    {
        // SAFETY: getpid(2) is async-signal-safe.
        let parent = unsafe { libc::getpid() };
        // SAFETY: prctl(2) and getppid(2) are async-signal-safe and touch no
        // memory of the parent.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The parent died before the policy was set: die as it would have.
                if libc::getppid() != parent {
                    return Err(std::io::Error::other("the launching process is gone"));
                }
                Ok(())
            });
        }
    }
    command
}

#[async_trait]
impl Launcher for SystemLauncher {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let output = tool(cmd)
            .output()
            .await
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd.program.display()))?;
        Ok(Output {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn spawn(&self, cmd: &Cmd, log: &Path) -> anyhow::Result<String> {
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let log = OpenOptions::new().create(true).append(true).open(log)?;
        let child = command(cmd)
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd.program.display()))?;
        // Dropping the handle leaves the child running; tokio reaps it, at
        // once if it ended already: its id is taken before.
        spawned(&child)
    }
}

/// The id ([`identity`]) of a child this process still holds the handle of:
/// unreaped, it is there also when it ended already (a zombie).
fn spawned(child: &tokio::process::Child) -> anyhow::Result<String> {
    identity(
        child
            .id()
            .ok_or_else(|| anyhow::anyhow!("the child was reaped"))?,
    )
}

/// The state and start time (in clock ticks since boot) of process `pid`,
/// from `/proc/<pid>/stat`; `None` when there is no such process, an error
/// when that cannot be told (the file unreadable, or not a stat line).
fn stat(pid: u32) -> anyhow::Result<Option<(char, u64)>> {
    let text = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(text) => text,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(anyhow::anyhow!("reading /proc/{pid}/stat: {e}")),
    };
    parse_stat(&text)
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("/proc/{pid}/stat is not a stat line: {text:?}"))
}

fn parse_stat(text: &str) -> Option<(char, u64)> {
    // The command name (field 2) is in parentheses and may hold anything.
    let mut fields = text[text.rfind(')')? + 1..].split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 22, the 20th after the name.
    let start = fields.nth(18)?.parse().ok()?;
    Some((state, start))
}

/// The id of the execution process `pid`: its pid and start time, so that a
/// later process reusing the pid is never taken for it.
pub fn identity(pid: u32) -> anyhow::Result<String> {
    let (_, start) = stat(pid)?.ok_or_else(|| anyhow::anyhow!("no process {pid}"))?;
    Ok(format!("{pid}@{start}"))
}

/// Whether the execution `id` ([`identity`]) lives: its process exists with
/// that start time and is neither a zombie (killed, not yet reaped by a live
/// `serve`) nor dead.
pub fn alive(id: &str) -> anyhow::Result<bool> {
    let (pid, start) = id
        .split_once('@')
        .and_then(|(p, s)| Some((p.parse().ok()?, s.parse::<u64>().ok()?)))
        .ok_or_else(|| anyhow::anyhow!("{id:?} is no execution id"))?;
    Ok(stat(pid)?.is_some_and(|(state, s)| s == start && !matches!(state, 'Z' | 'X' | 'x')))
}

/// The id ([`identity`]) of the live process launched with `--launch key` in
/// its argv, if one is: an execution whose launcher died before recording
/// it. A zombie's argv is empty: it is never found.
pub fn launched(key: &str) -> anyhow::Result<Option<String>> {
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?.file_name().to_str().and_then(|p| p.parse().ok()) else {
            continue;
        };
        // A process gone meanwhile has no cmdline: it is not the one.
        let Ok(argv) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let mut args = argv.split(|b| *b == 0);
        if args.any(|a| a == b"--launch") && args.next() == Some(key.as_bytes()) {
            return Ok(identity(pid).ok().filter(|id| alive(id).unwrap_or(false)));
        }
    }
    Ok(None)
}

/// The process holding a POSIX write lock on `file` (as the `local` tofu
/// backend locks its state), if one does; none for a missing file. A lock
/// dies with its process: only a live process is ever named.
pub fn locker(file: &Path) -> anyhow::Result<Option<i32>> {
    use std::os::fd::AsRawFd;
    let file = match std::fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    // SAFETY: a zeroed flock is a valid argument, filled by F_GETLK.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as libc::c_short;
    lock.l_whence = libc::SEEK_SET as libc::c_short;
    // SAFETY: fcntl(2) F_GETLK on an open descriptor, with a valid flock.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((i32::from(lock.l_type) != libc::F_UNLCK).then_some(lock.l_pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_alive_by_its_pid_and_start_time_only() {
        let me = identity(std::process::id()).unwrap();
        assert!(alive(&me).unwrap());
        let (pid, start) = me.split_once('@').unwrap();
        let start: u64 = start.parse().unwrap();
        // The same pid with another start time is a process that reused it.
        assert!(!alive(&format!("{pid}@{}", start + 1)).unwrap());
        assert!(!alive(&format!("{pid}@{}", start - 1)).unwrap());
        assert!(alive("garbage").is_err());
    }

    #[test]
    fn a_stat_line_that_does_not_parse_is_no_process_state() {
        assert_eq!(parse_stat("1 (a b) S 0"), None);
        assert_eq!(parse_stat("no name"), None);
        let me = std::fs::read_to_string("/proc/self/stat").unwrap();
        assert!(parse_stat(&me).is_some());
    }

    #[test]
    fn the_lock_a_killed_tofu_left_is_no_obstacle() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("demo.tfstate");
        assert_eq!(locker(&state).unwrap(), None);
        // What a killed `tofu` leaves: the state and its lock info; its OS
        // lock died with it.
        std::fs::write(&state, "{}").unwrap();
        let info = r#"{"ID":"5b8e","Operation":"OperationTypeApply","Who":"me@host"}"#;
        std::fs::write(dir.path().join("demo.tfstate.lock.info"), info).unwrap();
        assert_eq!(locker(&state).unwrap(), None);
        use sandcastle_core::providers::StateBackend;
        let backend = crate::adapters::LocalState {
            state_dir: dir.path().into(),
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert_eq!(rt.block_on(backend.lock("demo")).unwrap(), None);
    }

    #[test]
    fn an_execution_is_found_by_its_launch_key_while_it_lives() {
        let key = format!("demo.1.1.{}", std::process::id());
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read _", "sh", "--launch", &key])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let id = identity(child.id()).unwrap();
        assert_eq!(launched(&key).unwrap(), Some(id));
        assert_eq!(launched("demo.1.1.other").unwrap(), None);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(launched(&key).unwrap(), None);
    }

    #[tokio::test]
    async fn a_child_that_ended_at_once_has_an_id_and_is_dead() {
        let child = tokio::process::Command::new("true").spawn().unwrap();
        let pid = child.id().unwrap();
        // Wait for its exit without reaping it, as tokio would on a drop.
        // SAFETY: waitid(2) on our own child, with a zeroed siginfo to fill.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        assert_eq!(waited, 0);
        let id = spawned(&child).unwrap();
        assert!(id.starts_with(&format!("{pid}@")));
        assert!(!alive(&id).unwrap());
        drop(child);
        assert!(!alive(&id).unwrap());
    }

    #[test]
    fn a_zombie_is_dead() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let id = identity(child.id()).unwrap();
        // Wait for its exit without reaping it: it stays a zombie.
        // SAFETY: waitid(2) on our own child, with a zeroed siginfo to fill.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                child.id(),
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(waited, 0);
        assert_eq!(stat(child.id()).unwrap().unwrap().0, 'Z');
        assert!(!alive(&id).unwrap());
        child.wait().unwrap();
        assert!(!alive(&id).unwrap());
    }

    #[test]
    fn a_tool_dies_with_the_thread_that_launched_it() {
        let (tx, rx) = std::sync::mpsc::channel();
        // A launching process killed is a launching thread gone, as far as
        // the kernel's parent-death signal goes; this test ends a thread.
        let launcher = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let child = tool(&Cmd::new("sleep").args(["60"])).spawn().unwrap();
                tx.send(child.id().unwrap()).unwrap();
                std::mem::forget(child);
            });
        });
        let pid = rx.recv().unwrap();
        launcher.join().unwrap();
        // It ends (killed) as soon as its launcher is gone, not in 60 s.
        // SAFETY: waitid(2) on our own child, with a zeroed siginfo to fill.
        let info = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            assert_eq!(libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED), 0);
            info
        };
        // SAFETY: filled by waitid for an exited child.
        assert_eq!(unsafe { info.si_status() }, libc::SIGKILL);
    }
}
