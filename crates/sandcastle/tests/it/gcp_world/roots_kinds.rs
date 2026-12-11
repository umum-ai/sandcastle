//! The three kinds of a run of the roots, for a scenario that holds for
//! each: a world whose next pass launches a run of the kind and nothing
//! else ([`Due::new`]), what a pass says once that run's outcome is
//! published, and what it makes of a dead one ([`Due::dead`]).

use sandcastle_core::roots::keys;
use sandcastle_gcp::double::run::Ran;
use serde_json::Value;

use super::roots::{NETWORK, Roots};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plan,
    Apply,
    Drift,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Plan, Self::Apply, Self::Drift];

    /// The command its execution runs.
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Plan => "root-run",
            Self::Apply => "root-apply",
            Self::Drift => "drift-run",
        }
    }

    /// How the keys of the records begin in which its runs hold their
    /// lease; a drift run's is whole.
    pub const fn records(self) -> &'static str {
        match self {
            Self::Plan => keys::ROOT_RUNS,
            Self::Apply => keys::APPLY_RUNS,
            Self::Drift => keys::DRIFT_RUN,
        }
    }
}

/// A world whose next pass launches a run of `kind`: a plan and an apply of
/// the PR `n`, which changes [`NETWORK`] alone; the day's drift plan.
pub struct Due {
    pub kind: Kind,
    pub roots: Roots,
    /// The PR; 0 for a drift plan.
    pub n: u64,
}

impl Due {
    pub async fn new(kind: Kind) -> Self {
        if kind == Kind::Drift {
            let roots = Roots::new().await;
            return Self { kind, roots, n: 0 };
        }
        let roots = Roots::quiet().await;
        let n = roots.open(NETWORK).await;
        roots.approve(n).await;
        let due = Self { kind, roots, n };
        if kind == Kind::Apply {
            due.roots.pass().await;
            let [plan] = due.roots.executions("root-run").try_into().unwrap();
            assert_eq!(due.roots.run(&plan).await, Ok(true));
            due.roots.pass().await;
            due.roots.apply(&due.set()).await;
        }
        due
    }

    /// [`Due::new`] once a pass launched the run: its execution, idle.
    pub async fn launched(kind: Kind) -> (Self, Ran) {
        let due = Self::new(kind).await;
        due.roots.pass().await;
        let [ran] = due.executions().try_into().unwrap();
        (due, ran)
    }

    /// The run's start is dead, and a pass finds it so: a plan run is
    /// started again and does the work, an apply run and a drift run end,
    /// their roots without an outcome.
    pub async fn dead(&self) {
        let before = self.executions().len();
        self.roots.pass().await;
        let again = self.executions().split_off(before);
        match self.kind {
            Kind::Plan => {
                let [again] = again.try_into().unwrap();
                assert_eq!(self.roots.run(&again).await, Ok(true));
                self.roots.pass().await;
                assert_eq!(self.states().await, self.done());
            }
            Kind::Apply => {
                assert!(again.is_empty(), "{again:#?}");
                assert_eq!(self.states().await, ["network: apply_interrupted"]);
            }
            Kind::Drift => {
                assert!(again.is_empty(), "{again:#?}");
                let failed = ["app: failed", "dns: failed", "network: failed"];
                assert_eq!(self.states().await, failed);
            }
        }
    }

    /// The record the run `ran` holds its lease in; `None` before its first
    /// write, an apply's.
    pub fn record(&self, ran: &Ran) -> Option<Value> {
        let at = ran.args.iter().position(|a| a == "--run").unwrap();
        let run = match self.kind {
            Kind::Drift => "",
            Kind::Plan | Kind::Apply => &ran.args[at + 1],
        };
        let key = format!("{}{run}", self.kind.records());
        let (_, record) = self.roots.stand.google.object("store", &key)?;
        Some(serde_json::from_slice(&record).unwrap())
    }

    /// The executions of the kind, in order.
    pub fn executions(&self) -> Vec<Ran> {
        self.roots.executions(self.kind.verb())
    }

    /// The PR's one plan set.
    pub fn set(&self) -> String {
        let approved = self.roots.record(self.n).approved.unwrap();
        let [set] = approved.sets.as_slice() else {
            panic!("{:#?}", approved.sets)
        };
        set.id.clone()
    }

    /// The lines of `lines` that publish an outcome of the kind.
    pub fn published(&self, lines: &[String]) -> Vec<String> {
        let what = match self.kind {
            Kind::Plan => "published the plan set ",
            Kind::Apply => "published the apply of the plan set ",
            Kind::Drift => "recorded the drift plan ",
        };
        let lines = lines.iter().filter(|l| l.contains(what));
        lines.cloned().collect()
    }

    /// Where the roots of the run stand now, each as `root: state`.
    pub async fn states(&self) -> Vec<String> {
        if self.kind != Kind::Drift {
            return self.roots.states(self.n).await;
        }
        let drift = self.roots.stand.google.names("store").into_iter();
        let drift = drift.filter(|k| k.starts_with(sandcastle_core::roots::ROOT_DRIFT));
        let [drift] = drift.collect::<Vec<_>>().try_into().unwrap();
        let plans = self.roots.stored(&drift)["plans"].clone();
        let plans = plans.as_object().unwrap().iter();
        plans
            .map(|(root, found)| format!("{root}: {}", found["state"].as_str().unwrap()))
            .collect()
    }

    /// Those states once the run did its work, and once it ended without.
    pub const fn done(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Plan => &["network: planned"],
            Kind::Apply => &["network: applied"],
            Kind::Drift => &["app: drifted", "dns: drifted", "network: drifted"],
        }
    }
}
