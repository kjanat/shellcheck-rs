//! Shared test harness for the `prop_` tests, mirroring the Haskell `verify` /
//! `verifyNot` / `verifyTree` helpers: parse a script, run one check over it
//! and report what it emitted, after the same annotation filtering the real
//! checker applies.
#![cfg(test)]

use crate::checker::check_script_as;
use crate::checks::finding::Out;
use crate::checks::registry::Check;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::context::make_parameters;
use crate::interface::CheckSpec;
use crate::interface::Code;
use crate::interface::NoExternalSources;
use crate::interface::Shell;
use crate::script::parser::parse_script;
use crate::script::tree::Annotation;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::rc::Rc;

/// The message of the first `code` that the whole pipeline reports on `script`.
pub fn message_of(script: &str, code: Code) -> String {
    crate::check_script(&crate::interface::CheckSpec {
        script: script.to_string(),
        ..crate::interface::CheckSpec::default()
    })
    .comments
    .into_iter()
    .find(|c| c.comment.code == code)
    .map_or_else(
        || panic!("SC{code} does not fire on {script:?}"),
        |c| c.comment.message,
    )
}

/// A script with every kind of quote-free context and long undecided
/// chains. Tests compare memoized climbs with plain climbs on it.
pub const QUOTE_CONTEXTS: &str = "[ -n $a -a -n $b -a -n $c ]\n\
    [[ $a && $b && ( $c || $d ) ]]\nx=$a y=\"$b\" cmd $c > $d\n\
    for i in $a $b; do echo \"${x:-$y}\" $(( $z + ( $w ) )); done\n\
    case $a in $b) echo $c <<< $d;; esac\nselect s in $a; do :; done\n\
    export e=$a; local l=$b";

pub fn params_for(script: &str) -> Parameters {
    let p = parse_script("test", script);
    let root = p.root.expect("parse produced no root");
    make_parameters(root, p.positions, None, None)
}

pub fn params_for_shell(script: &str, shell: Shell) -> Parameters {
    let p = parse_script("test", script);
    let root = p.root.expect("parse produced no root");
    make_parameters(root, p.positions, Some(shell), None)
}

/// `filterByAnnotation`: drop comments a `# shellcheck disable=` covers.
fn is_ignored(params: &Parameters, code: Code, id: crate::script::tree::Id) -> bool {
    let Some(token) = params.id_map.get(&id).cloned() else {
        return false;
    };
    get_path(params, &token).iter().any(|p| {
        if let InnerToken::T_Annotation { annotations, .. } = &*p.inner {
            annotations.iter().any(|a| match a {
                Annotation::DisableComment(from, to) => code >= *from && code < *to,
                _ => false,
            })
        } else {
            false
        }
    })
}

/// `runAndGetComments`: run a tree check on the root, then `filterByAnnotation`.
fn run_and_get_comments(params: &Parameters, f: impl FnOnce(&Parameters, &Token) -> Out) -> Out {
    // Exercise the optimized dispatcher and its exhaustive reference on every
    // check fixture, including all optional checks, before testing one rule.
    let _ = crate::checks::registry::analyze_with(params, &["all".to_string()]);
    let mut out = f(params, &params.root);
    out.retain(|c| !is_ignored(params, c.comment.code, c.id));
    out
}

/// `checkNode`: `producesComments (runNodeAnalysis f)`.
fn run_node(params: &Parameters, f: impl Check) -> Out {
    run_and_get_comments(params, move |params, root| {
        let mut out = Out::new();
        if f.is_for(params.dialect) {
            root.visit_preorder(&mut |t| f.run(params, t, &mut out));
        }
        out
    })
}

/// Every comment a node check emits over the script.
pub fn collect(f: impl Check, s: &str) -> Out {
    run_node(&params_for(s), f)
}

/// `verify`: does the node check emit anything?
pub fn emits(f: impl Check, s: &str) -> bool {
    !collect(f, s).is_empty()
}

/// `verifyTree`: run a tree check on the root only.
pub fn tree_emits(f: impl Check, s: &str) -> bool {
    !run_and_get_comments(&params_for(s), move |params, root| {
        let mut out = Out::new();
        if f.is_for(params.dialect) {
            f.run(params, root, &mut out);
        }
        out
    })
    .is_empty()
}

pub fn emits_code(f: impl Check, s: &str, code: i64) -> bool {
    collect(f, s).iter().any(|c| c.comment.code == code)
}

/// The distinct codes a node check emits, sorted.
pub fn codes(f: impl Check, s: &str) -> Vec<i64> {
    let mut v: Vec<i64> = collect(f, s).iter().map(|c| c.comment.code).collect();
    v.sort_unstable();
    v.dedup();
    v
}

pub fn emits_shell(f: impl Check, s: &str, shell: Shell) -> bool {
    !run_node(&params_for_shell(s, shell), f).is_empty()
}

pub fn emits_code_shell(f: impl Check, s: &str, code: i64, shell: Shell) -> bool {
    run_node(&params_for_shell(s, shell), f)
        .iter()
        .any(|c| c.comment.code == code)
}

/// Which of the `shells` get `code` for the script.
pub fn shells_with(shells: &str, code: i64, script: &str) -> String {
    let has_finding = |name: &&str| {
        let dialect = Dialect::from_name(name).expect("a shell");
        let spec = CheckSpec {
            script: format!("{script}\n"),
            ..CheckSpec::default()
        };
        check_script_as(Rc::new(NoExternalSources), &spec, Some(dialect))
            .comments
            .iter()
            .any(|c| c.comment.code == code)
    };
    let found: Vec<&str> = shells.split(' ').filter(has_finding).collect();
    found.join(" ")
}

/// The codes of a bash script, with everything that belongs to a run.
pub fn codes_in_bash(script: &str) -> Vec<i64> {
    crate::check_script(&CheckSpec {
        filename: "test.bash".into(),
        script: script.into(),
        ..CheckSpec::default()
    })
    .comments
    .into_iter()
    .map(|c| c.comment.code)
    .collect()
}

/// Upstream runs its dialect checks without a look at the shell. Here a script that names none is for `sh`.
pub fn emits_for_sh(f: impl Check, s: &str) -> bool {
    if s.starts_with("#!") {
        emits(f, s)
    } else {
        emits_shell(f, s, Shell::Sh)
    }
}
