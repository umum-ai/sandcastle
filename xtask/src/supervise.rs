//! The supervision of a check: each process its own group, killed with it at its deadline or on a
//! signal, on a clock the tests replace.

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst};
use std::thread;
use std::time::{Duration, Instant};

pub trait Clock: Sync {
    /// Time since the xtask started.
    fn now(&self) -> Duration;
    fn sleep(&self, d: Duration);
}

pub trait Proc {
    /// `Some(success)` once the process has ended.
    ///
    /// # Errors
    ///
    /// When the process's status cannot be read.
    fn try_wait(&mut self) -> io::Result<Option<bool>>;
    /// Kills the process and waits for its end.
    ///
    /// # Errors
    ///
    /// When the process cannot be waited for.
    fn kill(&mut self) -> io::Result<()>;
}

/// `now` counts from the start of the entry point: `before` had passed when `since` was taken.
pub struct RealClock {
    pub since: Instant,
    pub before: Duration,
}

impl Clock for RealClock {
    fn now(&self) -> Duration {
        self.before + self.since.elapsed()
    }
    fn sleep(&self, d: Duration) {
        thread::sleep(d);
    }
}

/// A check running as the leader of its own process group.
pub struct Group(pub Child);

/// The groups alive now, for the signal handler: a slot is a pgid or 0.
static GROUPS: [AtomicI32; 512] = [const { AtomicI32::new(0) }; 512];

impl Group {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        let child = cmd.process_group(0).spawn()?;
        let pid = i32::try_from(child.id()).map_err(io::Error::other)?;
        // more groups than slots only means an interrupt may miss one
        let _ = GROUPS
            .iter()
            .find(|slot| slot.compare_exchange(0, pid, SeqCst, SeqCst).is_ok());
        Ok(Self(child))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let pid = self.0.id().cast_signed();
        let _ = GROUPS
            .iter()
            .find(|slot| slot.compare_exchange(pid, 0, SeqCst, SeqCst).is_ok());
    }
}

impl Proc for Group {
    fn try_wait(&mut self) -> io::Result<Option<bool>> {
        Ok(self.0.try_wait()?.map(|s| s.success()))
    }
    fn kill(&mut self) -> io::Result<()> {
        // the leader is not reaped yet, so its pid still names the group
        // SAFETY: kill(2) with a negative pid signals that process group and touches no memory.
        unsafe { libc::kill(-self.0.id().cast_signed(), libc::SIGKILL) };
        self.0.wait().map(drop)
    }
}

/// On SIGINT, SIGTERM or SIGHUP the running groups die with the xtask instead of running on.
extern "C" fn on_signal(signal: libc::c_int) {
    for slot in &GROUPS {
        let pid = slot.load(SeqCst);
        if pid != 0 {
            // SAFETY: kill(2) and _exit(2) are async-signal-safe.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
    }
    // SAFETY: as above.
    unsafe { libc::_exit(128 + signal) }
}

pub fn kill_groups_on_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only uses atomics and async-signal-safe calls.
        unsafe { libc::signal(signal, on_signal as *const () as libc::sighandler_t) };
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    TimedOut,
}

/// Polls `p` every `poll` until it ends before the deadline; at `clock.now() >= deadline` it is
/// killed and has timed out, also when it ended right then: reaching the budget fails.
///
/// # Errors
///
/// When `p`'s status cannot be read or its kill fails.
pub fn supervise(
    p: &mut dyn Proc,
    deadline: Duration,
    clock: &dyn Clock,
    poll: Duration,
) -> io::Result<Outcome> {
    loop {
        let now = clock.now();
        if now >= deadline {
            p.kill()?;
            return Ok(Outcome::TimedOut);
        }
        if let Some(ok) = p.try_wait()? {
            return Ok(if ok { Outcome::Passed } else { Outcome::Failed });
        }
        clock.sleep(poll.min(deadline.saturating_sub(now))); // never overshoot the deadline
    }
}

/// A test stops at its own budget or at the run deadline, whichever comes first.
#[must_use]
pub fn test_deadline(start: Duration, test_budget: Duration, ci_deadline: Duration) -> Duration {
    (start + test_budget).min(ci_deadline)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    None,
    Stdout,
    Both,
}

/// The number of the next name [`capture_file`] tries.
pub static CAPTURES: AtomicUsize = AtomicUsize::new(0);

/// A new file in `dir` for a child's output, unlinked at once: never one an earlier process of the
/// same pid left (its name is skipped, its bytes untouched), read through its handle, and nothing
/// of it outlives the run.
pub fn capture_file(dir: &std::path::Path) -> io::Result<File> {
    loop {
        let path = dir.join(format!(
            "xtask-{}-{}",
            std::process::id(),
            CAPTURES.fetch_add(1, SeqCst)
        ));
        let opened = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path);
        match opened {
            Ok(out) => {
                fs::remove_file(&path)?;
                return Ok(out);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
}

/// Runs `cmd` under `deadline`, past which it is not even started; captured output goes to a temp
/// file, so a chatty child never blocks.
pub fn run(
    cmd: &mut Command,
    capture: Capture,
    deadline: Duration,
    clock: &dyn Clock,
) -> io::Result<(Outcome, String)> {
    if clock.now() >= deadline {
        return Ok((Outcome::TimedOut, String::new()));
    }
    let file = if capture == Capture::None {
        None
    } else {
        let out = capture_file(&std::env::temp_dir())?;
        if capture == Capture::Both {
            cmd.stderr(out.try_clone()?);
        }
        cmd.stdout(out.try_clone()?);
        Some(out)
    };
    let mut group = Group::spawn(cmd)?;
    let outcome = supervise(&mut group, deadline, clock, Duration::from_millis(20))?;
    drop(group);
    let mut out = Vec::new();
    if let Some(mut file) = file {
        file.seek(io::SeekFrom::Start(0))?;
        file.read_to_end(&mut out)?;
    }
    Ok((outcome, String::from_utf8_lossy(&out).into_owned()))
}
