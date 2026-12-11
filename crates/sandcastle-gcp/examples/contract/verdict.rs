//! What a point of the suite answers.

/// A point's verdict: whether Google answers as the adapter assumes, and
/// what it answered.
pub struct Verdict {
    pub holds: bool,
    pub seen: String,
}

impl Verdict {
    /// The verdict of `claims`, each with whether it holds. The ones that do
    /// not come before what was `seen`: the end of `stack-e2e`'s output keeps
    /// only a verdict's beginning.
    pub fn of(claims: &[(&str, bool)], seen: String) -> Self {
        let broken: Vec<_> = (claims.iter().filter(|(_, holds)| !holds))
            .map(|(claim, _)| *claim)
            .collect();
        let holds = broken.is_empty();
        let seen = if holds {
            seen
        } else {
            format!("does not hold: {}.\n{seen}", broken.join("; "))
        };
        Self { holds, seen }
    }
}
