//! A variable that is read and never set.
//!
//! SC2153, SC2154

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::misspelled_names::KnownNames;
use crate::facts::one_sided_variables::variables_only_read;
use crate::facts::variables::ALL_HIDDEN;
use crate::facts::variables::Hidden;
use crate::script::tree::Token;
use crate::shells::known_commands::COMMON_COMMANDS;

pub fn check_unassigned_references(params: &Parameters, root: &Token, out: &mut Out) {
    check_unassigned_references_impl(params, root, out, false);
}

/// `checkUnassignedReferences' True` (optional: `check-unassigned-uppercase`):
/// the same check, but it also reports the all-caps names it otherwise assumes
/// are environment variables.
pub fn check_unassigned_references_uppercase(params: &Parameters, root: &Token, out: &mut Out) {
    check_unassigned_references_impl(params, root, out, true);
}

pub fn check_unassigned_references_impl(
    params: &Parameters,
    root: &Token,
    out: &mut Out,
    include_globals: bool,
) {
    unassigned_references_except(params, root, ALL_HIDDEN, out, include_globals);
}

/// SC2153 and SC2154, where only what `hidden` counts sets a variable without its name.
pub fn unassigned_references_except(
    params: &Parameters,
    root: &Token,
    hidden: Hidden,
    out: &mut Out,
    include_globals: bool,
) {
    let found = variables_only_read(params, root, hidden);
    if found.is_empty() {
        return;
    }
    let names = KnownNames::of(params);
    let meant_by = |var: &str| names.meant_by(var);
    report(&found, &names.set, out, include_globals, meant_by);
}

/// `checkUnassignedReferences`, with SC2153 as `ShellCheck` gives it: for each name that is one or two
/// letters away from a variable that the script sets.
pub fn unassigned_references_by_distance(params: &Parameters, root: &Token, out: &mut Out) {
    let found = variables_only_read(params, root, ALL_HIDDEN);
    let set = KnownNames::of(params).set;
    report(&found, &set, out, false, |var| get_best_match(var, &set));
}

fn report<'a>(
    found: &[(String, Token)],
    set: &[&'a str],
    out: &mut Out,
    include_globals: bool,
    meant_by: impl Fn(&str) -> Option<&'a str>,
) {
    for (var, place) in found {
        if include_globals || is_local(var) {
            // SC2154
            let optional_tip = if COMMON_COMMANDS.contains(&var.as_str()) {
                format!(" (for output from commands, use \"$({var} ...)\" )")
            } else {
                get_best_match(var, set)
                    .map_or_else(String::new, |m| format!(" (did you mean '{m}'?)"))
            };
            warn(
                out,
                place.id(),
                2154,
                &format!("{var} is referenced but not assigned{optional_tip}."),
            );
        } else {
            // SC2153
            if let Some(m) = meant_by(var) {
                info(
                    out,
                    place.id(),
                    2153,
                    &format!("Possible misspelling: {var} may not be assigned. Did you mean {m}?"),
                );
            }
        }
    }
}

fn is_local(var: &str) -> bool {
    var.chars().any(char::is_lowercase)
}

fn match_score(var: &str, candidate: &str) -> usize {
    if var != candidate && var.to_lowercase() == candidate.to_lowercase() {
        1
    } else {
        dist(var, candidate)
    }
}

fn get_best_match<'a>(var: &str, written_vars: &[&'a str]) -> Option<&'a str> {
    // sortBy (comparing snd) is stable; keep first-min by original order.
    let mut best: Option<(&'a str, usize)> = None;
    for x in written_vars {
        let score = match_score(var, x);
        match &best {
            Some((_, bs)) if *bs <= score => {}
            _ => best = Some((x, score)),
        }
    }
    let (m, score) = best?;
    let l = m.chars().count();
    let good = (l > 3 && score <= 1) || (l > 7 && score <= 2);
    good.then_some(m)
}

// Levenshtein distance (`dist`)

pub fn dist(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unassigned_references;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkUnassignedReferences1() {
        assert!(tree_emits(check_unassigned_references, "echo $foo"));
    }

    #[test]
    fn prop_checkUnassignedReferences2() {
        assert!(!(tree_emits(check_unassigned_references, "foo=hello; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences3() {
        assert!(tree_emits(
            check_unassigned_references,
            "MY_VALUE=3; echo $MYVALUE"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences4() {
        assert!(!(tree_emits(check_unassigned_references, "RANDOM2=foo; echo $RANDOM")));
    }

    #[test]
    fn prop_checkUnassignedReferences5() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=([bar]=baz); echo ${foo[bar]}"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences6() {
        assert!(!(tree_emits(check_unassigned_references, "foo=..; echo ${foo-bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences7() {
        assert!(!(tree_emits(check_unassigned_references, "getopts ':h' foo; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences8() {
        assert!(!(tree_emits(check_unassigned_references, "let 'foo = 1'; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences9() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo-bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences10() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:?}")));
    }

    #[test]
    fn prop_checkUnassignedReferences11() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo; echo \"${foo[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences12() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "typeset -a foo; echo \"${foo[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences13() {
        assert!(!(tree_emits(check_unassigned_references, "f() { local foo; echo $foo; }")));
    }

    #[test]
    fn prop_checkUnassignedReferences14() {
        assert!(!(tree_emits(check_unassigned_references, "foo=; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences15() {
        assert!(!(tree_emits(check_unassigned_references, "f() { true; }; export -f f")));
    }

    #[test]
    fn prop_checkUnassignedReferences16() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=( [a b]=bar ); echo ${foo[a b]}"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences17() {
        assert!(!(tree_emits(check_unassigned_references, "USERS=foo; echo $USER")));
    }

    #[test]
    fn prop_checkUnassignedReferences18() {
        assert!(!(tree_emits(check_unassigned_references, "FOOBAR=42; export FOOBAR=")));
    }

    #[test]
    fn prop_checkUnassignedReferences19() {
        assert!(!(tree_emits(check_unassigned_references, "readonly foo=bar; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences20() {
        assert!(!(tree_emits(check_unassigned_references, "printf -v foo bar; echo $foo")));
    }

    #[test]
    fn prop_checkUnassignedReferences21() {
        assert!(tree_emits(check_unassigned_references, "echo ${#foo}"));
    }

    #[test]
    fn prop_checkUnassignedReferences22() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${!os*}")));
    }

    #[test]
    fn prop_checkUnassignedReferences23() {
        assert!(tree_emits(
            check_unassigned_references,
            "declare -a foo; foo[bar]=42;"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences24() {
        assert!(!(tree_emits(check_unassigned_references, "declare -A foo; foo[bar]=42;")));
    }

    #[test]
    fn prop_checkUnassignedReferences25() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo=(); foo[bar]=42;"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences26() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "a::b() { foo; }; readonly -f a::b"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences27() {
        assert!(!(tree_emits(check_unassigned_references, ": ${foo:=bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences28() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "#!/bin/ksh\necho \"${.sh.version}\"\n"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences29() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v foo ]]; then echo $foo; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences30() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v foo[3] ]]; then echo ${foo[3]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences31() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "X=1; if [[ -v foo[$X+42] ]]; then echo ${foo[$X+42]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences32() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [[ -v \"foo[1]\" ]]; then echo ${foo[@]}; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences33() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "f() { local -A foo; echo \"${foo[@]}\"; }"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences34() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "declare -A foo; (( foo[bar] ))"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences35() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${arr[foo-bar]:?fail}")));
    }

    #[test]
    fn prop_checkUnassignedReferences36() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "read -a foo -r <<<\"foo bar\"; echo \"$foo\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences37() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "var=howdy; printf -v 'array[0]' %s \"$var\"; printf %s \"${array[0]}\";"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences39() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "builtin export var=4; echo $var"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences40() {
        assert!(!(tree_emits(check_unassigned_references, ": ${foo=bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences41() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile -t files 123; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences42() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile files -t; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences43() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "mapfile --future files; echo \"${files[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNPlain() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"$x\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZPlain() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"$x\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNBraced() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"${x}\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZBraced() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"${x}\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusNDefault() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -n \"${x:-}\" ]; then echo $x; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences_minusZDefault() {
        assert!(
            !(tree_emits(
                check_unassigned_references,
                "if [ -z \"${x:-}\" ]; then echo \"\"; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUnassignedReferences50() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:+bar}")));
    }

    #[test]
    fn prop_checkUnassignedReferences51() {
        assert!(!(tree_emits(check_unassigned_references, "echo ${foo:+$foo}")));
    }

    #[test]
    fn prop_checkUnassignedReferences52() {
        assert!(!(tree_emits(check_unassigned_references, "wait -p pid; echo $pid")));
    }

    #[test]
    fn prop_checkUnassignedReferences53() {
        assert!(tree_emits(check_unassigned_references, "x=($foo)"));
    }

    #[test]
    fn prop_checkUnassignedReferences54() {
        assert!(!tree_emits(
            check_unassigned_references,
            "f() { run true; echo \"$status $output ${lines[0]}\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences55() {
        assert!(!tree_emits(
            check_unassigned_references,
            "#!/usr/bin/env bats\n@test 'foo' { run_wrapper; echo \"$status $stderr\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences56() {
        assert!(tree_emits(
            check_unassigned_references,
            "f() { run true; echo $stderr; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences57() {
        assert!(!tree_emits(
            check_unassigned_references,
            "f() { run -1 --separate-stderr false; echo \"$stderr ${stderr_lines[0]}\"; }"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences58() {
        assert!(tree_emits(check_unassigned_references, "echo $stderr"));
    }

    #[test]
    fn prop_checkUnassignedReferences59() {
        assert!(!tree_emits(
            check_unassigned_references,
            "compgen -V files -G '*'; echo \"${files[@]}\""
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences60() {
        assert!(!tree_emits(
            check_unassigned_references,
            "compgen -A function -V funcs; echo \"${funcs[@]}\""
        ));
    }

    /// What bash 5.2 and 5.3 print for the variable: a local one inherits the text of a name reference,
    /// and stands for no other variable.
    #[test]
    fn a_local_that_inherits_a_reference_sets_no_other_variable() {
        for (function, is_unset) in [
            ("f() { ref=value; }", false),
            ("f() { local -I ref; ref=value; }", true),
            (
                "shopt -s localvar_inherit; f() { local ref; ref=value; }",
                true,
            ),
        ] {
            let script = format!("declare -n ref=missing; {function}; f; echo \"$missing\"");
            let is_reported = tree_emits(check_unassigned_references, &script);
            assert_eq!(is_reported, is_unset, "{script}");
        }
    }

    #[test]
    fn bats_run_unassigned_references() {
        for (script, expected) in [
            (
                r#"f() { run true; echo "$status $output ${lines[0]}"; }"#,
                false,
            ),
            (
                "#!/usr/bin/env bats\n@test 'foo' { run_wrapper; echo \"$status $stderr\"; }",
                false,
            ),
            ("f() { run true; echo $stderr; }", true),
            (
                r#"f() { run -1 --separate-stderr false; echo "$stderr ${stderr_lines[0]}"; }"#,
                false,
            ),
            ("echo $stderr", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2154),
                expected,
                "{script}"
            );
        }
    }

    /// Each script with the variable that bash has set, and the one that it hasn't.
    // With `set -u`, bash 5.2, bash 5.3 and ksh print `b]` and `[b]`.
    #[test]
    fn a_text_for_an_unset_element_can_hold_brackets() {
        for word in ["${x[0]-b]}", "${x[0]:-[b]}", "${x[0]?b]}"] {
            let script = format!("#!/bin/bash\necho \"{word}\"");
            assert!(!tree_emits(check_unassigned_references, &script), "{word}");
        }
    }

    #[test]
    fn the_other_text_can_stand_behind_an_index() {
        for (script, set, unset) in [
            (r#"arr=(b); printf -v "${arr[0]:+a}" %s v"#, "a", "b"),
            (r#"arr=(b); i=0; printf -v "${arr[$i]:+a}" %s v"#, "a", "b"),
            (r#"arr=(b); i=0; printf -v "${arr[${i}]+a}" %s v"#, "a", "b"),
            (
                r#"arr=(b); printf -v "${arr[${arr[0]:+0}]:+a}" %s v"#,
                "a",
                "b",
            ),
            (
                r#"declare -A arr=([k]=b); printf -v "${arr[k]+a}" %s v"#,
                "a",
                "b",
            ),
            (r#"arr=(b); printf -v "${arr[1]:-a}" %s v"#, "a", "c"),
            (r#": "${a[0]:=x}""#, "a", "b"),
            (r#"i=0; : "${a[$i]=x}""#, "a", "b"),
        ] {
            let warns_about = |name| {
                let script = format!("#!/bin/bash\n{script}; echo \"${{{name}[0]}}\"");
                tree_emits(check_unassigned_references, &script)
            };
            assert!(!warns_about(set), "{script}: {set}");
            assert!(warns_about(unset), "{script}: {unset}");
        }
    }
}
