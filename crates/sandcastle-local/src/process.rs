//! Launching tools as child processes, and telling whether an execution
//! lives. A child stays in this process's group, so that `stack-down` ends it
//! together with `serve`.

use std::{fs::OpenOptions, path::Path, process::Stdio};

use async_trait::async_trait;
use sandcastle_core::process::{Cmd, Launcher, Output, StopAt};
use tokio::{io::AsyncReadExt, process::Command};

pub struct SystemLauncher;

fn command(cmd: &Cmd) -> Command {
    let mut command = Command::new(&cmd.program);
    for name in &cmd.unset {
        command.env_remove(name);
    }
    command.args(&cmd.args).envs(&cmd.env).stdin(Stdio::null());
    if let Some(dir) = &cmd.dir {
        command.current_dir(dir);
    }
    command
}

/// The child-lifetime policy of every tool a process runs to its end.
///
/// The child-lifetime policy of every tool a process runs to its end
/// (`buildx`, `tofu`, the `docker` client): the kernel kills it with SIGKILL
/// when the thread that launched it ends, so a killed execution takes its
/// tools with it, as a lost node would. Tools are launched from the async
/// runtime's worker threads, which live as long as the process.
#[must_use]
pub fn tool(cmd: &Cmd) -> Command {
    let command = command(cmd);
    #[cfg(target_os = "linux")]
    let mut command = command;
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

    async fn run_stoppable(&self, cmd: &Cmd, stop: StopAt<'_>) -> anyhow::Result<Output> {
        let mut command = tool(cmd);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        stop.check()?;
        let mut child = command
            .spawn()
            .map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd.program.display()))?;
        let pid = libc::pid_t::try_from(child.id().expect("unreaped child")).expect("child pid");
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut note = String::new();
        let wait = stop.wait(child.wait(), || {
            // SAFETY: this task owns the unreaped child. Its pid cannot
            // be recycled until wait returns, which wins the race above.
            let sent = unsafe { libc::kill(pid, libc::SIGINT) };
            note = if sent == 0 {
                "requested graceful IaC stop before execution timeout".into()
            } else {
                format!(
                    "could not interrupt IaC before execution timeout: {}",
                    std::io::Error::last_os_error()
                )
            };
            eprintln!("{note}");
        });
        // Even a failed signal or pipe read must not release the lock early.
        let (status, read_out, read_err) = tokio::join!(
            wait,
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err)
        );
        read_out?;
        read_err?;
        if !note.is_empty() {
            err.extend_from_slice(format!("\n{note}\n").as_bytes());
        }
        Ok(Output {
            code: status?.code(),
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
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
///
/// # Errors
///
/// When no process `pid` exists.
pub fn identity(pid: u32) -> anyhow::Result<String> {
    let (_, start) = stat(pid)?.ok_or_else(|| anyhow::anyhow!("no process {pid}"))?;
    Ok(format!("{pid}@{start}"))
}

/// Whether the execution `id` ([`identity`]) lives: its process exists with
/// that start time and is neither a zombie (killed, not yet reaped by a live
/// `serve`) nor dead.
///
/// # Errors
///
/// When `id` is not an execution id, or its process cannot be read.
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
///
/// # Errors
///
/// When `/proc` cannot be listed.
pub fn launched(key: &str) -> anyhow::Result<Option<String>> {
    for entry in std::fs::read_dir("/proc")? {
        let Some(pid) = entry?.file_name().to_str().and_then(|p| p.parse().ok()) else {
            continue;
        };
        // A process gone meanwhile has no cmdline: it is not the one.
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let mut args = cmdline.split(|b| *b == 0);
        if args.any(|a| a == b"--launch") && args.next() == Some(key.as_bytes()) {
            return Ok(identity(pid).ok().filter(|id| alive(id).unwrap_or(false)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stoppable_child_handles_one_interrupt_and_drains_both_pipes() {
        use sandcastle_core::clock::ManualClock;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Cmd::new("sh").args([
            "-c",
            r"
            trap 'echo stopped >&2; exit 17' INT
            echo started
            : > ready
            while :; do :; done
        ",
        ]);
        cmd.dir = Some(dir.path().into());
        let clock = ManualClock::new(Duration::ZERO);
        let stop = StopAt {
            clock: &clock,
            at: Duration::from_secs(5),
        };
        let advance = async {
            clock.until_sleeping(1).await;
            while !dir.path().join("ready").exists() {
                tokio::task::yield_now().await;
            }
            clock.advance(stop.at);
        };
        let (result, ()) = tokio::join!(SystemLauncher.run_stoppable(&cmd, stop), advance);
        let output = result.unwrap();
        assert_eq!(output.code, Some(17));
        assert_eq!(output.stdout, "started\n");
        assert!(output.stderr.contains("stopped"));
        assert!(output.stderr.contains("execution timeout"));
    }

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
    fn an_execution_is_found_by_its_launch_key_while_it_lives() {
        let key = format!("demo.1.1.{}", std::process::id());
        let mut child = std::process::Command::new("sh")
            .args(["-c", "read _", "sh", "--launch", &key])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let id = identity(child.id()).unwrap();
        // spawn may return before the child's exec: until then its command
        // line is this test's, so it is looked for again, never slept on
        let found = (0..100_000).find_map(|_| launched(&key).unwrap());
        assert_eq!(found, Some(id));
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
            libc::waitid(
                libc::P_PID,
                pid,
                &raw mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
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
                &raw mut info,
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
            assert_eq!(
                libc::waitid(libc::P_PID, pid, &raw mut info, libc::WEXITED),
                0
            );
            info
        };
        // SAFETY: filled by waitid for an exited child.
        assert_eq!(unsafe { info.si_status() }, libc::SIGKILL);
    }
}
