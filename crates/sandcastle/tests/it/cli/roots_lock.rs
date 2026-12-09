//! A root's lock with the CLI (the CLI's part of `roots::lock` of the
//! server's scenarios): `sandcastle roots` prints each root's holder and
//! whom a root waits for as REST does, and `sandcastle apply` of a set
//! holding a root another PR holds is refused `root_held`, as REST refuses
//! it.

use super::*;

use common::{
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

/// A branch changing `network`, `dns` and `app`, which follows `network`.
const NET_DNS: Branch = Branch {
    name: "change-network-dns",
    base: "main",
    files: &[
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/dns/main.tf", "# dns, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
    ],
};

/// A branch changing `network` alone.
const NET: Branch = Branch {
    name: "change-network",
    base: "main",
    files: &[("roots/network/peering.tf", "# network, another change\n")],
};

const APPROVER: usize = 2;

/// Opens a PR from `branch`, approves it by comment, runs the root run a
/// pass starts and publishes its set: the PR and the set.
async fn planned(
    w: &mut RootsWorld,
    branch: &str,
    plans: &std::sync::Arc<FakePlans>,
) -> (u64, String) {
    let n = w.open(branch).await;
    let id = w.id(n);
    w.comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    w.pass().await;
    let start = w.h.executor.roots.lock().unwrap().last().unwrap().clone();
    let run = w.f.root_run(&w.h, &start, PLATFORM, plans);
    let set = run.run(&start.run).await.unwrap().expect("its plan set");
    w.pass().await;
    (n, set)
}

/// The world with #1 of [`NET_DNS`] planned, then #2 of [`NET`] planned and
/// its set's apply admitted: the world, #1, #1's set and #2.
async fn held() -> (RootsWorld, u64, String, u64) {
    let mut w = RootsWorld::new(&[NET_DNS, NET], false).await;
    let plans = FakePlans::new();
    let (one, old) = planned(&mut w, NET_DNS.name, &plans).await;
    let (two, set) = planned(&mut w, NET.name, &plans).await;
    let answer = w
        .comment(APPROVER, PLATFORM, two, &format!("sandcastle apply {set}"))
        .await;
    assert!(answer.contains(&set) && !answer.contains("(`"), "{answer}");
    w.pass().await;
    (w, one, old, two)
}

/// The CLI's variables for the demo account `user` of `w`.
fn as_user(w: &RootsWorld, dir: &tempfile::TempDir, user: usize) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("SANDCASTLE_URL".to_owned(), w.url.clone()),
        (TOKEN_DIR.to_owned(), dir.path().display().to_string()),
        ("SANDCASTLE_TOKEN".to_owned(), w.token(user)),
    ])
}

#[tokio::test]
async fn the_status_shows_each_roots_holder() {
    let (w, one, _, two) = held().await;
    let dir = tempfile::tempdir().unwrap();
    let holder = json!(format!("{PLATFORM}#{two}"));
    for n in [one, two] {
        let pr = format!("{PLATFORM}#{n}");
        let printed = cli(&w.h, as_user(&w, &dir, 0), "", &["roots", &pr]).await;
        let printed = printed.yaml();
        let roots = printed["roots"].as_array().unwrap();
        let network = roots.iter().find(|r| r["root"] == "network").unwrap();
        assert_eq!(network["holder"], holder, "{printed}");
        let waits = if n == one {
            holder.clone()
        } else {
            Value::Null
        };
        assert_eq!(network["waits_for"], waits, "{printed}");
        // each named and linked: #2's page on GitHub's web
        let link = format!("/{PLATFORM}/pull/{two}");
        let url = network["holder_url"].as_str().unwrap_or_default();
        assert!(url.starts_with("http") && url.ends_with(&link), "{printed}");
        if n == one {
            let app = roots.iter().find(|r| r["root"] == "app").unwrap();
            assert_eq!(app["waits_for"], holder, "{printed}");
            assert_eq!(app["waits_for_url"].as_str(), Some(url), "{printed}");
            assert_eq!(network["waits_for_url"].as_str(), Some(url), "{printed}");
        }
    }
}

#[tokio::test]
async fn an_apply_of_a_held_root_is_refused() {
    let (w, _, old, two) = held().await;
    let dir = tempfile::tempdir().unwrap();
    let out = cli(&w.h, as_user(&w, &dir, APPROVER), "", &["apply", &old]).await;
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.starts_with("root_held: "), "{out:?}");
    assert!(out.stderr.contains(&format!("{PLATFORM}#{two}")), "{out:?}");
    w.pass().await;
    assert_eq!(w.h.executor.applies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_approver_releases_a_root() {
    let mut w = RootsWorld::new(&[NET], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET.name, &plans).await;
    let answer = w
        .comment(APPROVER, PLATFORM, n, &format!("sandcastle apply {set}"))
        .await;
    assert!(answer.contains(&set), "{answer}");
    w.pass().await;
    // applied, then closed unmerged: it holds network with no apply under way
    let start = w.h.executor.applies.lock().unwrap().last().unwrap().clone();
    let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
    assert!(run.apply(&start.run).await.unwrap());
    let close = format!("/_stand/repos/{PLATFORM}/issues/{n}/close");
    let (code, closed) = w.post(0, &close, &json!({})).await;
    assert_eq!(code, 200, "{closed}");
    w.pass().await;
    let dir = tempfile::tempdir().unwrap();
    let args = [
        "unlock-root",
        PLATFORM,
        "network",
        "--request-id",
        "unlock-1",
    ];
    // anyone but an approver is refused, nothing released
    let out = cli(&w.h, as_user(&w, &dir, 0), "", &args).await;
    assert_eq!(out.code, 1, "{out:?}");
    assert!(out.stderr.starts_with("not_approver: "), "{out:?}");
    let first = cli(&w.h, as_user(&w, &dir, APPROVER), "", &args).await;
    assert_eq!(first.code, 0, "{first:?}");
    let printed = first.yaml();
    assert_eq!(printed["pr"], json!(format!("{PLATFORM}#{n}")), "{printed}");
    assert_eq!(printed["root"], json!("network"), "{printed}");
    // the same command again answers the same
    let again = cli(&w.h, as_user(&w, &dir, APPROVER), "", &args).await;
    assert_eq!(again.yaml(), printed);
    // a fresh one: no PR holds it now
    let fresh = ["unlock-root", PLATFORM, "network"];
    let out = cli(&w.h, as_user(&w, &dir, APPROVER), "", &fresh).await;
    assert!(out.stderr.starts_with("root_not_held: "), "{out:?}");
}
