//! The unit tests of the xtask: the supervision of a check under its budgets, the capture of its
//! output and the budgets read.

use super::*;
use std::cell::Cell;
use std::fs;

use crate::supervise::{CAPTURES, Group, Proc, capture_file, supervise};

/// Time is controlled by the test: `sleep` only advances `now`.
struct FakeClock(Cell<Duration>);
impl Clock for FakeClock {
    fn now(&self) -> Duration {
        self.0.get()
    }
    fn sleep(&self, d: Duration) {
        self.0.set(self.0.get() + d);
    }
}

/// Ends with `success` at `ends_at` (never when `None`); records the clock time of the kill.
struct FakeProc<'a> {
    clock: &'a FakeClock,
    ends_at: Option<(Duration, bool)>,
    killed_at: Option<Duration>,
}
impl Proc for FakeProc<'_> {
    fn try_wait(&mut self) -> io::Result<Option<bool>> {
        Ok(self
            .ends_at
            .filter(|(t, _)| *t <= self.clock.now())
            .map(|(_, ok)| ok))
    }
    fn kill(&mut self) -> io::Result<()> {
        self.killed_at = Some(self.clock.now());
        Ok(())
    }
}

const POLL: Duration = Duration::from_millis(20);
const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn go(
    start: Duration,
    deadline: Duration,
    ends_at: Option<(Duration, bool)>,
) -> (Outcome, Option<Duration>) {
    let clock = FakeClock(Cell::new(start));
    let mut p = FakeProc {
        clock: &clock,
        ends_at,
        killed_at: None,
    };
    (
        supervise(&mut p, deadline, &clock, POLL).unwrap(),
        p.killed_at,
    )
}

#[test]
fn test_is_killed_at_exactly_its_budget() {
    let (budget, start) = (s(20), s(5));
    // one poll before the budget it still runs (ends there: not killed) ...
    let (o, killed) = go(
        start,
        test_deadline(start, budget, s(300)),
        Some(((start + budget).saturating_sub(POLL), true)),
    );
    assert_eq!((o, killed), (Outcome::Passed, None));
    // ... and when it never ends, the kill happens at the budget, not a poll later
    let (o, killed) = go(start, test_deadline(start, budget, s(300)), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(start + budget)));
}

#[test]
fn run_deadline_cuts_a_test_short() {
    let start = s(290);
    assert_eq!(test_deadline(start, s(20), s(300)), s(300));
    let (o, killed) = go(start, test_deadline(start, s(20), s(300)), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
}

#[test]
fn an_exit_right_at_a_deadline_has_reached_it() {
    // the test budget
    let (o, killed) = go(
        s(5),
        test_deadline(s(5), s(20), s(300)),
        Some((s(25), true)),
    );
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(25))));
    // the run budget
    let (o, killed) = go(
        s(290),
        test_deadline(s(290), s(20), s(300)),
        Some((s(300), true)),
    );
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
}

#[test]
fn the_run_deadline_counts_from_the_entry_point_and_stops_a_compilation() {
    let epoch = |n| UNIX_EPOCH + s(n);
    assert_eq!(spent_before(None, epoch(1040)), Ok(s(0)));
    assert_eq!(spent_before(Some("1000"), epoch(1040)), Ok(s(40)));
    assert_eq!(spent_before(Some("2000"), epoch(1040)), Ok(s(0)));
    assert!(spent_before(Some("x"), epoch(1040)).is_err());
    // 40s went into building the xtask; a `cargo clippy` that is still compiling at the
    // deadline is killed exactly at 300s after the entry point started
    let before = spent_before(Some("1000"), epoch(1040)).unwrap();
    let (o, killed) = go(before, s(300), None);
    assert_eq!((o, killed), (Outcome::TimedOut, Some(s(300))));
    // a build that used the whole budget leaves the first check no time at all
    assert_eq!(
        go(s(300), s(300), Some((s(301), true))),
        (Outcome::TimedOut, Some(s(300)))
    );
}

#[test]
fn a_kill_stops_what_the_check_started() {
    use std::io::Read;
    // `sleep` holds the pipe open: EOF comes only once it is gone too
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "sleep 60 & wait"]).stdout(Stdio::piped());
    let mut group = Group::spawn(&mut cmd).unwrap();
    let mut stdout = group.0.stdout.take().unwrap();
    group.kill().unwrap();
    let mut rest = Vec::new();
    stdout.read_to_end(&mut rest).unwrap();
}

#[test]
fn a_capture_file_is_new_and_leaves_what_an_earlier_process_left() {
    use std::io::{Read, Seek, Write};
    let dir = tempfile::tempdir().unwrap();
    // an earlier process of this pid left files under the next names this one would take
    let next = CAPTURES.load(SeqCst);
    let seeded: Vec<_> = (next..next + 3)
        .map(|n| {
            let name = format!("xtask-{}-{n}", std::process::id());
            fs::write(dir.path().join(&name), format!("seeded {n}")).unwrap();
            name
        })
        .collect();
    let mut file = capture_file(dir.path()).unwrap();
    file.write_all(b"mine").unwrap();
    file.seek(io::SeekFrom::Start(0)).unwrap();
    let mut out = String::new();
    file.read_to_string(&mut out).unwrap();
    assert_eq!(out, "mine");
    // the seeded files are as they were, and the capture left no file of its own
    let mut left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, seeded);
    for (n, name) in (next..).zip(&seeded) {
        let text = fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(text, format!("seeded {n}"));
    }
}

#[test]
fn finished_process_is_not_killed() {
    assert_eq!(go(s(0), s(20), Some((s(3), true))), (Outcome::Passed, None));
    assert_eq!(
        go(s(0), s(20), Some((s(3), false))),
        (Outcome::Failed, None)
    );
}

#[test]
fn budget_parsing() {
    assert_eq!(budget(None, 20), Ok(s(20)));
    assert_eq!(budget(Some("5"), 20), Ok(s(5)));
    assert!(budget(Some("0"), 20).is_err());
    assert!(budget(Some("x"), 20).is_err());
}
