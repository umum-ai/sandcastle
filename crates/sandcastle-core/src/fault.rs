//! Named kill points (PRD §13, rules: fault injection). They exist only in
//! debug builds (`cargo build`, `cargo test`, the binary `stack-up` runs); in
//! a release build [`init`] and [`point`] compile to nothing.
//!
//! A point is armed by the file `<data>/faults/<point>` holding `kill N` (or
//! just `N`) or `hold N` (N defaults to 1): the next N processes reaching it
//! die, or hold there; the count goes down with each hit, so a recovered run
//! passes unless asked again. A hit appends `<point> <pid>` (and the pid of
//! the child running at it, if any) to `<data>/faults/hits` first. A held
//! process waits while `<data>/faults/<point>.held` exists: removing it
//! releases every process held at that point. A converge dies with its whole
//! process group (no `tofu` or `buildx` lives on); `serve` and
//! `sandcastle reconcile` die alone.
//!
//! Points: `after-receipt`, `receipt-journal`, `journal-receipt` (admission,
//! in `serve` or a pass resuming a receipt); `reserve-spawn` (between a
//! start's reservation and its spawn, in whoever starts it); `claim-build`
//! (a build key claimed in the build index, its build not yet submitted),
//! `build`, `apply`, `destroy` (while the `buildx`, `tofu apply` or `tofu
//! destroy` child runs; also `init` and `output`), `download` (an OpenTofu
//! release download in flight: its archive requested, not yet read),
//! `exported` (an `assets` build's files exported, their push not started),
//! `pushed` (the registry accepted the artifact, its hit not yet written),
//! `pull` (an asset artifact pulled halfway: its first file unpacked, before
//! apply or destroy), `migrate` (a migration job started and running, not
//! yet waited for: hit once per job, in the stack's order), `probe`,
//! `purge` (a destroy's `destroyed` written, the removal of that life's
//! events and logs not started) and `finished` (a terminal result other
//! than `destroyed` written, its `finished` event not yet) (converge);
//! `crashed` (the failure after three dead starts written, its events not
//! yet; in whoever runs the pass).

use std::path::Path;

#[cfg(debug_assertions)]
static FAULTS: std::sync::OnceLock<(std::path::PathBuf, bool)> = std::sync::OnceLock::new();

/// Arms the points of this process from `<data_dir>/faults`; `group`: a hit
/// kills the whole process group (a converge, its group's leader).
pub fn init(data_dir: &Path, group: bool) {
    #[cfg(debug_assertions)]
    let _ = FAULTS.set((data_dir.join("faults"), group));
    #[cfg(not(debug_assertions))]
    let _ = (data_dir, group);
}

/// Dies or holds here if `name` is armed; `child`: the pid of the child
/// process running at this point. Nothing in a release build.
pub fn point(name: &str, child: Option<u32>) {
    #[cfg(debug_assertions)]
    if let Some((dir, group)) = FAULTS.get() {
        armed::hit(dir, *group, name, child);
    }
    #[cfg(not(debug_assertions))]
    let _ = (name, child);
}

#[cfg(debug_assertions)]
mod armed {
    use std::io::{Read, Seek, Write};
    use std::path::Path;
    use std::time::Duration;

    /// `kill N` / `N` / `hold N` → (hold, N); N defaults to 1.
    fn parse(text: &str) -> (bool, u64) {
        let mut hold = false;
        let mut count = 1;
        for word in text.split_whitespace() {
            match word {
                "hold" => hold = true,
                "kill" => hold = false,
                n => count = n.parse().unwrap_or(0),
            }
        }
        (hold, count)
    }

    pub fn hit(dir: &Path, group: bool, name: &str, child: Option<u32>) {
        let path = dir.join(name);
        let Ok(mut file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        else {
            return;
        };
        if file.lock().is_err() {
            return;
        }
        let mut text = String::new();
        let _ = file.read_to_string(&mut text);
        let (hold, count) = parse(&text);
        if count == 0 {
            return;
        }
        let _ = file.set_len(0);
        let _ = file.rewind();
        let action = if hold { "hold" } else { "kill" };
        let _ = write!(file, "{action} {}", count - 1);
        let _ = file.sync_all();
        drop(file);
        let held = dir.join(format!("{name}.held"));
        if hold {
            let _ = std::fs::write(&held, b"");
        }
        let me = std::process::id();
        if let Ok(mut hits) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("hits"))
        {
            let child = child.map(|pid| format!(" {pid}")).unwrap_or_default();
            let _ = writeln!(hits, "{name} {me}{child}");
            let _ = hits.sync_all();
        }
        if hold {
            eprintln!(
                "sandcastle kill point {name}: holding until {} is removed",
                held.display()
            );
            while held.exists() {
                std::thread::sleep(Duration::from_millis(100));
            }
            return;
        }
        eprintln!("sandcastle kill point {name}: dying");
        if group {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{me}")])
                .status();
        }
        std::process::exit(137);
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn arming() {
            assert_eq!(super::parse("hold"), (true, 1));
            assert_eq!(super::parse("hold 2\n"), (true, 2));
            assert_eq!(super::parse("3"), (false, 3));
            assert_eq!(super::parse("kill 0"), (false, 0));
            assert_eq!(super::parse(""), (false, 1));
        }
    }
}
