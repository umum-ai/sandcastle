//! A drift plan asked for, its findings in the drift issue as soon as its
//! run ends, under `serve`'s own loop (engineering/roots.md#drift): each link read
//! from the issue's body answers the output it names, the entry's while it
//! stands and after a later plan replaced or cleared it.

use crate::common::{root_plans::FakePlans, roots_world::PLATFORM};

use super::*;

use applying::AGENT;
use drift::issue;
use drift_plan::rest;
use flow_waits::no_pass;
use flow_world::Flow;

/// Asks for a drift plan, runs it and follows its end: its run.
async fn plan(f: &Flow) -> String {
    let (code, now) = rest(f, "POST", Some(AGENT), "").await;
    assert_eq!((code, &now["running"]), (200, &json!(false)), "{now}");
    f.seconds(1).await;
    let run = f.run_drift().await;
    assert_eq!(now["run"], json!(run));
    run
}

/// The paths of the outputs `body` links, under `/v1/drift-plans`.
fn links(body: &str) -> Vec<String> {
    (body.split("/v1/drift-plans").skip(1))
        .map(|rest| rest.split_once(')').expect(rest).0.to_owned())
        .collect()
}

/// The text behind each of `links`, which is that of the run and root it
/// names: the double's plans name their root.
async fn opens(f: &Flow, links: &[String]) -> Vec<String> {
    let mut texts = Vec::new();
    for link in links {
        let (code, output) = rest(f, "GET", Some(AGENT), link).await;
        assert_eq!(code, 200, "{link}: {output}");
        let (run, root) = (&output["run"], &output["root"]);
        let named = format!("/{}/{}", run.as_str().unwrap(), root.as_str().unwrap());
        assert_eq!(&named, link);
        let text = output["output"].as_str().unwrap();
        let of_root = format!("plan of {}: ", root.as_str().unwrap());
        assert!(text.contains(&of_root), "{output}");
        texts.push(text.to_owned());
    }
    texts
}

#[tokio::test]
async fn a_drift_asked_for_shows_and_its_links_stay() {
    let f = Flow::new(&[]).await;
    let set = |of: fn(&FakePlans) -> &std::sync::Mutex<Vec<String>>, roots: &[&str]| {
        *of(&f.plans).lock().unwrap() = roots.iter().map(|r| format!("roots/{r}")).collect();
    };
    set(|p| &p.drifted, &["network", "dns"]);
    let first = plan(&f).await;
    let (_, body) = issue(&f).await.expect("a drift issue");
    let day = first.split_once('.').unwrap().0;
    for part in ["`network`: **drifted**", "`dns`: **drifted**", day] {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert!(body.contains(&f.main().await), "{body}");
    let mut read = links(&body);
    read.sort();
    assert_eq!(read, [format!("/{first}/dns"), format!("/{first}/network")]);
    let texts = opens(&f, &read).await;
    assert!(texts.iter().all(|t| t.contains("1 to change")), "{texts:?}");

    // the same found again: the first run's links, and they open
    plan(&f).await;
    assert_eq!(issue(&f).await.unwrap().1, body);
    assert_eq!(opens(&f, &read).await, texts);

    // network's entry replaced and dns's cleared: the links read open still
    set(|p| &p.drifted, &[]);
    set(|p| &p.fails, &["network"]);
    let third = plan(&f).await;
    let (_, body) = issue(&f).await.unwrap();
    assert!(body.contains("`dns`: clear since"), "{body}");
    let now = links(&body);
    assert_eq!(now, [format!("/{third}/network")]);
    let failed = opens(&f, &now).await;
    assert!(failed[0].contains("no credentials"), "{failed:?}");
    plan(&f).await;
    assert_eq!(opens(&f, &read).await, texts);
}

/// A drift run killed is told of as soon as it is dead; the edit GitHub
/// does not take waits for the interval, with no pass after pass.
#[tokio::test]
async fn a_killed_drift_run_shows_and_a_refused_edit_waits() {
    let mut f = Flow::new(&[]).await;
    let killed = async |f: &Flow| {
        let (code, now) = rest(f, "POST", Some(AGENT), "").await;
        assert_eq!((code, &now["running"]), (200, &json!(false)), "{now}");
        let drifts = f.h.executor.drifts.lock().unwrap().clone();
        f.h.executor.kill(&drifts.last().unwrap().id);
        f.follow().await;
    };
    killed(&f).await;
    let (number, body) = issue(&f).await.expect("a drift issue");
    assert!(body.contains("`network`: **plan failed**"), "{body}");
    let (code, now) = rest(&f, "GET", Some(AGENT), &links(&body)[0]).await;
    assert_eq!(code, 200, "{now}");
    let why = now["output"].as_str().unwrap();
    assert!(why.contains("ended before it planned"), "{why}");

    f.down(Some(&format!("/repos/{PLATFORM}/issues/{number}")));
    plan(&f).await;
    assert_eq!(issue(&f).await.unwrap().1, body);
    no_pass(&f).await;
    f.down(None);
    f.interval().await;
    let (_, body) = issue(&f).await.unwrap();
    assert!(body.contains("`network`: clear since"), "{body}");
}
