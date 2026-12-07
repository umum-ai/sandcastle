//! A download that fails: a mismatched archive, a missing version, a
//! refused fetch or one with no answer fails at `iac`, keeping nothing.

use super::*;

/// A cold request whose archive does not match its published checksum:
/// nothing kept, nothing of it run; the staging it leaves is destroyed with
/// nothing resolved.
#[tokio::test]
async fn a_mismatched_archive_fails_at_iac_with_both_checksums_and_keeps_nothing() {
    let h = Harness::new();
    let listed = "e".repeat(64);
    let url = publish(&h, OLDER, "release", Some(&listed));
    let received = h.releases.sha256(&url);
    h.reconfigure(&config("tofu", OLDER));
    let (step, message) = failed(&h, "demo").await;
    assert_eq!(step, "iac");
    for named in ["tofu", OLDER, &url, &listed, &received] {
        assert!(message.contains(named), "{named}: {message}");
    }
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);
    assert_eq!(invoked(&h), [shipped(&h)]);
    assert!(h.iac.applies.lock().unwrap().is_empty());

    let asked = h.releases.asked.lock().unwrap().len();
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
}

/// A version the source does not have and a source that refuses fail at
/// `iac` naming the binary, the version and the URL; such a staging expires
/// with nothing resolved and no `IaC` command.
#[tokio::test]
async fn a_missing_version_or_a_refused_fetch_fails_at_iac_naming_the_url() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.reconfigure(&config("tofu", "9.9.9"));
    let (step, message) = failed(&h, "gone").await;
    let (_, sums, _) = binaries::urls("tofu", &h.settings.iac_releases, "9.9.9", "linux_amd64");
    assert_eq!(step, "iac");
    assert!(
        message.starts_with(&format!("tofu 9.9.9: downloading {sums} failed")),
        "{message}"
    );
    assert!(message.contains("404"), "{message}");

    publish(&h, OLDER, "release", None);
    *h.releases.refused.lock().unwrap() = true;
    h.reconfigure(&config("tofu", OLDER));
    let expires = h.now().as_secs() + TTL;
    let (step, message) = failed(&h, "refused").await;
    let (_, sums, _) = binaries::urls("tofu", &h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(step, "iac");
    assert!(
        message.starts_with(&format!("tofu {OLDER}: downloading {sums} failed")),
        "{message}"
    );
    assert!(message.contains("Connection refused"), "{message}");
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);

    invoked(&h);
    let asked = h.releases.asked.lock().unwrap().len();
    ticks_until(&h, expires, "refused", 1).await;
    h.run("refused", 2).await;
    let result = block(h.wait("refused", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
}

/// A source that never answers: once the clock passes the bound the fetch
/// fails as one that does not answer, and the next execution needing that
/// version is not held by it.
#[tokio::test]
async fn a_fetch_with_no_answer_fails_at_its_bound_and_the_next_execution_proceeds() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    *h.releases.hang.lock().unwrap() = true;
    h.reconfigure(&config("tofu", OLDER));
    h.create("slow", json!({})).await.unwrap();
    let result = Box::pin(h.driven(h.run("slow", 1))).await;
    assert_eq!(result.phases["iac"], FETCH_BOUND.as_secs());
    let error = result.error.unwrap();
    let (_, sums, _) = binaries::urls("tofu", &h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(error.step, "iac");
    assert_eq!(
        error.message,
        format!("tofu {OLDER}: {sums} did not answer within 120s")
    );
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);

    *h.releases.hang.lock().unwrap() = false;
    h.ready("next", json!({})).await;
    assert_eq!(
        iac_events(&h, "next", 1).await[0]["event"],
        "iac_downloaded"
    );
}
