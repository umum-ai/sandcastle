//! Validate the same staging timeouts before approval as at runtime.
use super::*;

#[tokio::test]
async fn staging_timeouts_are_checked_offline() {
    let dir = tempfile::tempdir().unwrap();
    let limits = |fields: &str| {
        config_file(dir.path(), |y| {
            replaced(&y, "limits: {", &format!("limits: {{{fields}, "))
        })
    };
    for (fields, key) in [
        ("soft_timeout: 0s", "soft_timeout"),
        ("hard_timeout: 0s", "hard_timeout"),
        ("soft_timeout: 1h", "soft_timeout"),
        ("soft_timeout: 61m", "soft_timeout"),
        ("hard_timeout: 10m", "soft_timeout"),
        ("hard_timeout: 5m", "soft_timeout"),
        ("hard_timeout: 168h1s", "hard_timeout"),
        ("soft_timeout: 5days", "soft_timeout"),
    ] {
        let checked = validate_stand(&limits(fields), "main", "main").await;
        assert!(checked.problem().contains(key), "{fields}: {checked:?}");
    }
    for fields in [
        "soft_timeout: 30m, hard_timeout: 1h",
        "hard_timeout: 168h",
        "soft_timeout: 30s, hard_timeout: 1m",
        "hard_timeout: 10m1s",
    ] {
        validate_stand(&limits(fields), "main", "main")
            .await
            .clean();
    }
}
