//! The checks to run, and the run over the script (`ShellCheck.AnalyzerLib.Checker`).
//!
//! In Haskell a check is `Parameters -> Token -> Writer [TokenComment] ()`, and a
//! `Checker { perScript, perToken }` joins them. Here a [`Checker`] holds the checks that
//! run once on the root and the checks that run on every node, before the node's
//! children. Each check pushes its findings into an output vector.
use crate::checks::finding::Out;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// A single tree- or node-level check: `Parameters -> Token -> Writer [TokenComment] ()`.
///
/// A check over one token: Haskell's `Parameters -> Token -> Writer [TokenComment] ()`.
/// Plain functions and closures implement it directly; `CommandCheck` and
/// `ForShell` implement it with their dispatch in front.
pub trait Check {
    /// Whether this check applies to a node kind. This must depend only on
    /// the enum variant, never its fields: dispatch caches it by discriminant.
    fn accepts_kind(&self, _kind: &InnerToken) -> bool {
        true
    }

    /// Run the check on `t`, pushing its comments into `out`.
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out);
}

impl<F: Fn(&Parameters, &Token, &mut Out)> Check for F {
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        self(params, t, out);
    }
}

struct KindCheck<C> {
    accepts: fn(&InnerToken) -> bool,
    check: C,
}

impl<C: Check> Check for KindCheck<C> {
    fn accepts_kind(&self, kind: &InnerToken) -> bool {
        (self.accepts)(kind)
    }

    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        self.check.run(params, t, out);
    }
}

/// A boxed [`Check`].
pub type CheckFn = Box<dyn Check>;

/// `ShellCheck.AnalyzerLib.Checker` — a set of tree- and node-level checks.
#[derive(Default)]
pub struct Checker {
    /// `perScript`: checks run once on the root.
    pub tree_checks: Vec<CheckFn>,
    /// `perToken`: checks run on every node.
    pub node_checks: Vec<CheckFn>,
}

impl Checker {
    /// `mempty`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a tree check.
    pub fn tree<C: Check + 'static>(&mut self, c: C) {
        self.tree_checks.push(Box::new(c));
    }

    /// Add a node check.
    pub fn node<C: Check + 'static>(&mut self, c: C) {
        self.node_checks.push(Box::new(c));
    }

    /// Add a check restricted to enum variants. `accepts` must ignore fields.
    pub fn node_for<C: Check + 'static>(&mut self, accepts: fn(&InnerToken) -> bool, check: C) {
        self.node(KindCheck { accepts, check });
    }

    /// `<>`: append the checks of `other`.
    pub fn merge(&mut self, mut other: Self) {
        self.tree_checks.append(&mut other.tree_checks);
        self.node_checks.append(&mut other.node_checks);
    }
}

/// `runChecker`: run tree checks on the root, then node checks on every node.
#[must_use]
pub fn run_checker(params: &Parameters, checker: &Checker) -> Out {
    let mut out = Out::new();
    for c in &checker.tree_checks {
        c.run(params, &params.root, &mut out);
    }
    if !checker.node_checks.is_empty() {
        let mut dispatch = crate::idhash::IdMap::default();
        params.root.visit_preorder(&mut |t| {
            let checks = dispatch
                .entry(std::mem::discriminant(&*t.inner))
                .or_insert_with(|| {
                    checker
                        .node_checks
                        .iter()
                        .filter(|c| c.accepts_kind(&t.inner))
                        .collect::<Vec<_>>()
                });
            for c in checks {
                c.run(params, t, &mut out);
            }
        });
    }
    out
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {

    #[test]
    fn filtered_and_generic_checks_keep_order_after_merge() {
        use crate::checks::finding::Out;
        use crate::checks::finding::info;
        use crate::checks::registry::Checker;
        use crate::checks::registry::run_checker;
        use crate::facts::context::Parameters;
        use crate::script::tree::InnerToken;
        use crate::script::tree::Token;
        let params = crate::test_support::params_for("echo first second\n");
        let check = |code| {
            move |_: &Parameters, t: &Token, out: &mut Out| {
                info(out, t.id(), code, "order marker");
            }
        };
        let literal = |kind: &InnerToken| matches!(kind, InnerToken::T_Literal(..));
        let mut checker = Checker::new();
        checker.tree(check(0));
        checker.node(check(1));
        checker.node_for(literal, check(2));
        let mut other = Checker::new();
        other.node(check(3));
        other.node_for(literal, check(4));
        checker.merge(other);

        let mut expected = vec![(params.root.id(), 0)];
        params.root.visit_preorder(&mut |t| {
            expected.push((t.id(), 1));
            if literal(&t.inner) {
                expected.push((t.id(), 2));
            }
            expected.push((t.id(), 3));
            if literal(&t.inner) {
                expected.push((t.id(), 4));
            }
        });
        let actual: Vec<_> = run_checker(&params, &checker)
            .into_iter()
            .map(|comment| (comment.id, comment.comment.code))
            .collect();
        assert_eq!(actual, expected);
    }
}
