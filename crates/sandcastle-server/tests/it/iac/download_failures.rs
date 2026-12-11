//! A download that fails: a mismatched archive, a missing version, a
//! refused fetch or one with no answer fails at `iac`, keeping nothing. One
//! whose fault passes is asked again and changes nothing else of its run.

use std::slice::from_ref;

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
    assert_eq!(asked, 2, "each once");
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
    assert_eq!(h.releases.asked.lock().unwrap().len(), 1);

    publish(&h, OLDER, "release", None);
    h.releases.meet("", usize::MAX, Fault::Refused);
    h.reconfigure(&config("tofu", OLDER));
    h.create("refused", json!({})).await.unwrap();
    let result = Box::pin(h.driven(h.run("refused", 1))).await;
    let error = result.error.unwrap();
    let (_, sums, _) = binaries::urls("tofu", &h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(error.step, "iac");
    let used_up =
        format!("tofu {OLDER}: downloading {sums} failed: asked 6 times, the last time: ");
    assert!(error.message.starts_with(&used_up), "{}", error.message);
    assert!(
        error.message.contains("Connection refused"),
        "{}",
        error.message
    );
    assert_eq!(h.releases.asked.lock().unwrap().len(), 1 + 6);
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);

    invoked(&h);
    let asked = h.releases.asked.lock().unwrap().len();
    // its repeats outlasted its TTL: the next pass finds it expired
    assert!(result.phases["iac"] > TTL);
    h.tick().await;
    h.run("refused", 2).await;
    let result = block(h.wait("refused", 2, 0).await.unwrap());
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(invoked(&h), Vec::<String>::new());
    assert_eq!(h.releases.asked.lock().unwrap().len(), asked);
}

/// A source that is silent: each request is given up after 20 s and asked
/// again until the repeats are used up, and the next execution needing that
/// version is not held by it.
#[tokio::test]
async fn a_source_with_no_answer_fails_once_its_repeats_are_used_up_and_the_next_run_proceeds() {
    let h = Harness::new();
    publish(&h, OLDER, "release", None);
    h.releases.meet("", 5, Fault::Silent);
    h.reconfigure(&config("tofu", OLDER));
    h.create("slow", json!({})).await.unwrap();
    let result = Box::pin(h.through_silence(h.run("slow", 1))).await;
    // five silences of 20 s, and the pauses of 5, 10, 20 and 40 s
    assert_eq!(result.phases["iac"], 175);
    let error = result.error.unwrap();
    let (_, sums, _) = binaries::urls("tofu", &h.settings.iac_releases, OLDER, "linux_amd64");
    assert_eq!(error.step, "iac");
    assert_eq!(
        error.message,
        format!("tofu {OLDER}: downloading {sums} failed: {SILENT}")
    );
    assert_eq!(kept_files(&h), [] as [std::path::PathBuf; 0]);

    h.ready("next", json!({})).await;
    assert_eq!(
        iac_events(&h, "next", 1).await[0]["event"],
        "iac_downloaded"
    );
}

/// A 503 of the sums file or of the archive, in the apply of a create, in a
/// destroy and in a replay that download their bundle's version again: that
/// one request is made once more, and the run ends as without it.
#[tokio::test]
async fn one_fault_of_a_download_leaves_an_apply_a_destroy_and_a_replay_as_they_are() {
    for end in ["SHA256SUMS", ".zip"] {
        let h = Harness::new();
        let url = publish(&h, OLDER, "release", None);
        let path = kept(&h, OLDER, &exe(OLDER, "release"));
        let downloaded = json!({
            "event": "iac_downloaded", "binary": "tofu", "version": OLDER,
            "url": url, "checksum": h.releases.sha256(&url),
        });
        h.reconfigure(&config("tofu", OLDER));
        let again = || h.releases.meet(end, 1, Fault::Status(503));
        h.create("one", json!({})).await.unwrap();
        again();
        let result = Box::pin(h.driven(h.run("one", 1))).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        assert_eq!(iac_events(&h, "one", 1).await, from_ref(&downloaded));
        let asked = h.releases.asked.lock().unwrap().clone();
        let met = asked.iter().filter(|u| u.ends_with(end)).count();
        assert_eq!((asked.len(), met), (3, 2), "{asked:?}");
        assert_eq!(h.iac.applies.lock().unwrap().len(), 1);

        std::fs::remove_file(&path).unwrap();
        again();
        let result = Box::pin(h.driven(h.destroyed("one"))).await;
        assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
        assert_eq!(iac_events(&h, "one", 2).await, from_ref(&downloaded));
        assert_eq!(h.iac.destroys.lock().unwrap().len(), 1);

        h.create("two", json!({})).await.unwrap();
        h.crash_at("after-pending", "two", 1).await;
        std::fs::remove_file(&path).unwrap();
        again();
        sandcastle_server::reconcile(&h.ops).await;
        let result = Box::pin(h.driven(h.run("two", 1))).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        assert_eq!(iac_events(&h, "two", 1).await.last(), Some(&downloaded));
        assert_eq!(h.releases.asked.lock().unwrap().len(), 9);
    }
}
