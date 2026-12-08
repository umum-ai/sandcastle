//! What a dead apply left outside the state (PRD §10): a container the
//! instance created since the seq's first start is the dead start's, and
//! the replay of its pending bundle removes it (by its id) and applies; a
//! labelled container there before that start is not, and still ends the
//! seq `needs_attention`, left where it is.

use super::*;

use std::time::Duration;

/// `demo`'s seq 1 killed mid-apply, after its apply created hello's
/// container and before its state held it: that container's id.
async fn killed_after_creating(h: &Harness) -> String {
    h.create("demo", json!({})).await.unwrap();
    *h.iac.unrecorded.lock().unwrap() = true;
    h.crash_at("mid-apply", "demo", 1).await;
    assert!(h.docker.has(LEFT, "demo", "test"));
    assert_eq!(h.iac.addresses("demo").unwrap(), [] as [String; 0]);
    h.docker.id_of(LEFT)
}

const LEFT: &str = "sandcastle_test_demo_hello";

/// The names of the containers labelled for `demo`.
fn labelled(h: &Harness) -> Vec<String> {
    let mut names = h.docker.labelled("demo", "test");
    names.sort();
    names
}

#[tokio::test]
async fn the_container_a_dead_apply_created_outside_the_state_is_removed_and_the_seq_is_ready() {
    let mut h = Harness::new();
    let left = killed_after_creating(&h).await;
    h.restart();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.attention);
    assert_eq!(starts(&h), 2);
    // removed by its id, created anew by the replay, held by the state
    assert!(!h.docker.all().iter().any(|c| c.id == left));
    let names = labelled(&h);
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(names, unique);
    assert!(names.contains(&LEFT.to_owned()), "{names:?}");
    let held: Vec<_> = h
        .iac
        .resources("demo")
        .unwrap()
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    assert!(held.contains(&h.docker.id_of(LEFT)), "{held:?}");
    assert_eq!(names.len(), held.len());
}

#[tokio::test]
async fn a_labelled_container_there_before_the_first_start_still_needs_attention_and_stays() {
    let mut h = Harness::new();
    let left = killed_after_creating(&h).await;
    // one labelled container from before the seq's first start
    h.docker.create("by-hand", "demo", "test");
    for c in h.docker.containers.lock().unwrap().iter_mut() {
        if c.name == "by-hand" {
            c.created = Duration::ZERO;
        }
    }
    let by_hand = h.docker.id_of("by-hand");
    h.restart();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let attention = result.attention.unwrap();
    let named: Vec<_> = attention
        .resources
        .iter()
        .map(|r| (&*r.name, &*r.id))
        .collect();
    assert_eq!(named, [("by-hand", by_hand.as_str())]);
    assert_eq!(h.docker.id_of("by-hand"), by_hand);
    // the dead start's own container was removed all the same
    assert!(!h.docker.all().iter().any(|c| c.id == left));
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(journal(&h, "demo")["lease"], Value::Null);
}

/// Docker lists creation times to the second: in the second of the seq's
/// first start, the container its dead apply created after that start is
/// still the dead start's, removed, and a labelled one created before it
/// is not, kept under its id and named in `needs_attention`.
#[tokio::test]
async fn the_second_of_the_first_start_is_told_apart_on_either_side_of_it() {
    let mut h = Harness::new();
    h.clock.advance(Duration::from_millis(100));
    let left = killed_after_creating(&h).await;
    let first: Duration =
        serde_json::from_value(journal(&h, "demo")["lease"]["first"].clone()).unwrap();
    let second = Duration::from_secs(first.as_secs());
    let rest = first.subsec_nanos();
    assert!(rest > 0, "the first start at {first:?} is past its second");
    h.docker.create("by-hand", "demo", "test");
    for c in h.docker.containers.lock().unwrap().iter_mut() {
        if c.name == "by-hand" {
            c.created = second;
        } else if c.id == left {
            c.created = first + Duration::from_nanos(u64::from(1_000_000_000 - rest) / 2);
        }
    }
    let by_hand = h.docker.id_of("by-hand");
    h.restart();
    pass(&h).await;
    let result = h.run("demo", 1).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let attention = result.attention.unwrap();
    let named: Vec<_> = attention.resources.iter().map(|r| &*r.name).collect();
    assert_eq!(named, ["by-hand"]);
    assert_eq!(h.docker.id_of("by-hand"), by_hand);
    assert!(!h.docker.all().iter().any(|c| c.id == left));
}
