//! A live staging's image on `gcp` settings: referenced, a pass owes
//! nothing; moved off by an update, the first pass starts its grace period
//! and launches nothing; past twice the TTL, a pass launches the remover,
//! which deletes the old image's version and keeps the new one.

use std::time::Duration;

use sandcastle_core::faults::Faults;
use serde_json::json;

use crate::gcp_world::{
    CONFIG, IMAGES, Stand,
    walk::{pass, ready},
};

const NAME: &str = "first";
/// `limits.ttl` of [`CONFIG`].
const TTL: Duration = Duration::from_hours(1);

/// Whether `lines` launched a remover.
fn launches(lines: &[String]) -> bool {
    lines.iter().any(|l| l.starts_with("removal is owed"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_image_moved_off_is_removed_by_the_remover_only_after_its_grace() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let feature = json!({"hello": "feature"});
    let old = ready(&stand, &serve, NAME, json!({})).await.builds["hello"]
        .digest
        .clone();
    let lines = pass(&stand).await;
    assert!(!launches(&lines), "referenced: {lines:#?}");

    let new = ready(&stand, &serve, NAME, feature.clone()).await.builds["hello"]
        .digest
        .clone();
    assert_ne!(new, old);
    let lines = pass(&stand).await;
    assert!(!launches(&lines), "within its grace: {lines:#?}");
    let records = stand.google.names("store");
    let since = (records.iter())
        .filter(|k| k.starts_with("sweep/") && k.contains("/images/"))
        .map(|k| serde_json::from_slice(&stand.google.object("store", k).unwrap().1).unwrap())
        .filter(|r: &serde_json::Value| r["artifact"] == format!("{IMAGES}/build@{old}"))
        .map(|r| r["since"].clone())
        .collect::<Vec<_>>();
    assert!(matches!(&since[..], [s] if !s.is_null()), "{since:?}");

    // past twice the TTL, the staging kept alive by updates with its refs
    for _ in 0..3 {
        stand.clock.advance(TTL * 5 / 6);
        ready(&stand, &serve, NAME, feature.clone()).await;
    }
    let lines = pass(&stand).await;
    assert!(launches(&lines), "past its grace: {lines:#?}");
    let removed = stand.removed().await.lines.unwrap();
    let swept = format!("swept image {old} ");
    assert!(
        removed.iter().any(|l| l.starts_with(&swept)),
        "{removed:#?}"
    );
    let versions = stand.google.artifacts.versions();
    assert_eq!(versions, [format!("{IMAGES}/build@{new}")]);
    assert!(!launches(&pass(&stand).await));
}
