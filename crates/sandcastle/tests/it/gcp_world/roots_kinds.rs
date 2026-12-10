//! The three kinds of a run of the roots, for a scenario that holds for
//! each: a world whose next pass launches a run of the kind and nothing
//! else ([`Due::new`]), and what a pass says once that run's outcome is
//! published.

use sandcastle_gcp::double::run::Ran;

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
}

/// A world whose next pass launches a run of `kind`: a plan and an apply of
/// the PR `n`, which changes [`NETWORK`] alone; the day's drift plan.
pub struct Due {
    pub kind: Kind,
    pub roots: Roots,
    /// The PR; none for a drift plan.
    pub n: u64,
}

impl Due {
    pub async fn new(kind: Kind) -> Self {
        let (mut due, roots) = match kind {
            Kind::Drift => {
                let roots = Roots::new().await;
                return Self { kind, roots, n: 0 };
            }
            Kind::Plan | Kind::Apply => (0, Roots::quiet().await),
        };
        due += roots.open(NETWORK).await;
        roots.approve(due).await;
        let due = Self {
            kind,
            roots,
            n: due,
        };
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
