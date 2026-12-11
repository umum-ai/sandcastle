//! What the scenarios of the Store's faults in a run of the roots share: a
//! run gone through once for every call it makes to the Store, each failing
//! once there, not made and, for a write, also made with its answer lost;
//! the Store down from a call on; and who runs a start beside it.

use std::{
    collections::VecDeque,
    pin::pin,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use crate::common::{Watched, roots_world::RootsWorld};

/// What a call of the Store that fails once says.
pub const RESET: &str = "connection reset by peer";

/// The pause before a faulted call is asked again the first time; no other
/// sleeper of a run that just began ends as soon.
const PAUSE: Duration = Duration::from_secs(5);

/// How many faults in a row one call bears: the pauses after them take 155 of
/// its 180 seconds, and a sixth ends it.
const FAULTS_BORNE: usize = 5;

/// Notes the calls of `w`'s Store from now on, the one of `fault` (its place
/// among them, and whether it is done) failing.
pub fn watch(w: &RootsWorld, fault: Option<(usize, bool)>) {
    *w.h.store.watched.lock().unwrap() = Some(Watched::once(fault));
}

/// The calls noted since [`watch`]; none is noted or fails any more.
pub fn watched(w: &RootsWorld) -> Vec<String> {
    let watched = w.h.store.watched.lock().unwrap().take();
    watched.expect("the Store is watched").calls
}

/// The Store fails every call from the `n`th from now on, until it heals.
pub fn down_from(w: &RootsWorld, n: usize) {
    let calls = AtomicUsize::new(0);
    (w.h.store).fail(move |_| calls.fetch_add(1, Ordering::Relaxed) >= n);
}

/// Runs `run` in a world `prepare` makes anew for each call it makes to the
/// Store and each way that fails there once; `holds` judges each, told the
/// call that failed (`put roots/run/…: connection reset by peer`). Those
/// calls include one beginning with each of `reaches`; they end with the
/// first that begins with `last`, if given.
pub async fn at_every_call<T, R>(
    (reaches, last): (&[&str], Option<&str>),
    prepare: impl AsyncFn() -> (RootsWorld, T),
    run: impl AsyncFn(&RootsWorld, &T) -> R,
    holds: impl AsyncFn(&mut RootsWorld, &T, R, &str),
) {
    let (w, t) = prepare().await;
    watch(&w, None);
    run(&w, &t).await;
    let mut calls = watched(&w);
    if let Some(last) = last {
        let end = calls.iter().position(|c| c.starts_with(last));
        calls.truncate(end.expect(last) + 1);
    }
    for call in reaches {
        assert!(
            calls.iter().any(|c| c.starts_with(call)),
            "{call}: {calls:#?}"
        );
    }
    for (n, call) in calls.iter().enumerate() {
        for done in [false, true] {
            if done && !call.starts_with("put") {
                continue;
            }
            eprintln!("call {n}, done: {done}: {call}");
            let (mut w, t) = prepare().await;
            watch(&w, Some((n, done)));
            let ran = run(&w, &t).await;
            // the records' ids differ from world to world
            let failed = watched(&w).swap_remove(n);
            holds(&mut w, &t, ran, &format!("{failed}: {RESET}")).await;
        }
    }
}

/// Runs `run` in a world `prepare` makes anew for each two calls in a row it
/// makes to the Store: the first fails as often as a call may, then the
/// second fails once. `holds` judges each, told the two. Each call has a time
/// of its own, whatever came before it. The renewals of a run that renews its
/// lease go on meanwhile and meet none of the faults.
pub async fn at_every_call_after_a_long_fault<T, R>(
    prepare: impl AsyncFn() -> (RootsWorld, T),
    run: impl AsyncFn(&RootsWorld, &T) -> R,
    holds: impl AsyncFn(&mut RootsWorld, &T, R, &str),
) {
    let (w, t) = prepare().await;
    watch(&w, None);
    run(&w, &t).await;
    // the last part of a key, or the part itself, is the world's own
    let begins = |call: &String| {
        let at = call.rsplit_once('/');
        at.map_or(&**call, |(begins, _)| begins).to_owned()
    };
    let calls: Vec<String> = watched(&w).iter().map(begins).collect();
    for (from, pair) in calls.windows(2).enumerate() {
        let [long, next] = [&pair[0], &pair[1]];
        // the faults of one call after another's cannot be told apart
        if long == next {
            continue;
        }
        let (mut w, t) = prepare().await;
        let mut faults = VecDeque::from(vec![(long.clone(), false); FAULTS_BORNE]);
        faults.push_back((next.clone(), false));
        *w.h.store.watched.lock().unwrap() = Some(Watched {
            calls: Vec::new(),
            from,
            own: true,
            faults,
        });
        let ran = run(&w, &t).await;
        let at = format!("call {from}: {next} after {long}");
        let left = w.h.store.watched.lock().unwrap().take().unwrap().faults;
        assert!(left.is_empty(), "{at}: {left:?}");
        holds(&mut w, &t, ran, &at).await;
    }
}

/// Runs `run` to its end; asking the Store again after its one fault, it
/// waits while `meanwhile` is done, then the pause goes by.
pub async fn paused<F: Future>(w: &RootsWorld, run: F, meanwhile: impl AsyncFnOnce()) -> F::Output {
    let mut run = pin!(run);
    tokio::select! {
        biased;
        out = &mut run => return out,
        () = w.h.clock.until_sleeping_within(PAUSE) => {}
    }
    meanwhile().await;
    w.h.clock.advance(PAUSE);
    run.await
}
