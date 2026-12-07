//! Tags: a tag set by hand stays, and no image of another instance or
//! outside Sandcastle is removed.

use super::*;

#[tokio::test]
async fn an_image_tagged_by_hand_keeps_that_tag_and_stays_and_others_images_are_never_touched() {
    let docker = Arc::new(FakeDocker::default());
    let h = Harness::with("test", docker.clone());
    let other = Harness::with("other", docker.clone());
    let theirs = ids(&other.ready("demo", json!({})).await);
    let ready = h.ready("demo", json!({})).await;
    let bundle = artifacts(&h).2.remove(0);
    let (hello, web) = (&ready.builds["hello"].digest, &ready.builds["web"].digest);
    let issued = docker.tags_of(hello);
    let web_tag = docker.tags_of(web);
    let entries: Vec<_> = [hello, web]
        .into_iter()
        .flat_map(|id| entries_naming(&h, id).into_iter().map(move |e| (e, id)))
        .collect();
    docker.tag(hello, "mine:keep");
    // labelled with this instance, with no tag Sandcastle issued on record
    docker.build("sha256:stray", "", "stray:1", "test");
    docker.build("sha256:held", "", "held:1", "test");
    let demo = BuildRef {
        name: "demo".into(),
        seq: 1,
    };
    let held = sweep::image_key("demo-1", "sha256:held");
    sweep::hold(&*h.store, &held, "sha256:held", &demo, Take::Made(None)).unwrap();
    let records = other.store.records();

    // updated to other builds of both: seq 1's are unreferenced
    let both = json!({"hello": "feature", "web": "feature"});
    h.ready("demo", both.clone()).await;
    nothing(&pass(&h).await);
    let start = h.now().as_secs();
    let lines = passes_keeping(&h, start + GRACE, Some(("demo", both.clone()))).await;
    let tail = "; last held by demo seq 1";
    let mut want = BTreeSet::from([
        format!("swept bundle {}{tail}", digest(&bundle)),
        format!(
            "untagged image {hello} ({}); it stays, still tagged mine:keep{tail}",
            issued[0]
        ),
        format!("swept image {web} (untagged {}){tail}", web_tag[0]),
    ]);
    for (entry, id) in entries {
        want.insert(format!("swept {entry} (image {id}){tail}"));
    }
    assert_eq!(set(&lines), want);
    assert_eq!(docker.tags_of(hello), ["mine:keep"]);
    assert!(!docker.holds(web));
    for id in ["sha256:stray", "sha256:held"]
        .into_iter()
        .chain(theirs.iter().map(String::as_str))
    {
        assert!(docker.holds(id) && !docker.tags_of(id).is_empty(), "{id}");
    }
    assert_eq!(other.store.records(), records);
    assert_eq!(entries_of(&h, hello) + entries_of(&h, web), 0);
    // later passes say nothing more of it
    let start = h.now().as_secs();
    let lines = passes_keeping(&h, start + GRACE + 1, Some(("demo", both))).await;
    assert!(lines.is_empty(), "{lines:?}");

    // its entries went: a later need is a miss, built again
    h.ready("demo", json!({})).await;
    assert_eq!(h.builder.greetings().len(), 6);
    assert_eq!(docker.tags_of(hello).len(), 2);
    consistent(&h);
}

#[tokio::test]
async fn an_issued_tag_moved_to_another_instances_image_is_never_removed() {
    let docker = Arc::new(FakeDocker::default());
    let h = Harness::with("test", docker.clone());
    let ready = h.ready("demo", json!({})).await;
    let hello = ready.builds["hello"].digest.clone();
    let issued = docker.tags_of(&hello);
    docker.tag(&hello, "mine:keep");
    docker.build("sha256:foreign", "", "foreign:1", "other");
    docker.tag("sha256:foreign", &issued[0]);
    h.ready("demo", feature()).await;
    nothing(&pass(&h).await);
    kept_until(&h, h.now().as_secs() + GRACE + 1).await;
    let lines = swept(&pass(&h).await);
    // hello carries no tag Sandcastle issued any more: no candidate
    assert!(!lines.iter().any(|l| l.contains(&hello)), "{lines:?}");
    let foreign: BTreeSet<_> = docker.tags_of("sha256:foreign").into_iter().collect();
    assert_eq!(
        foreign,
        BTreeSet::from(["foreign:1".into(), issued[0].clone()])
    );
    assert_eq!(docker.tags_of(&hello), ["mine:keep"]);
    assert!(!h.images.untagged.lock().unwrap().contains(&issued[0]));
}
