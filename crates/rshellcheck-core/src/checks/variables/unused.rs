//! A variable that is set and never read.
//!
//! SC2034

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::one_sided_variables::variables_only_set;
use crate::facts::variables::ALL_HIDDEN;
use crate::facts::variables::Hidden;
use crate::script::tree::Token;

pub fn check_unused_assignments(params: &Parameters, root: &Token, out: &mut Out) {
    unused_assignments_except(params, root, ALL_HIDDEN, out);
}

/// SC2034, where only what `hidden` counts reads a variable without its name.
pub fn unused_assignments_except(params: &Parameters, root: &Token, hidden: Hidden, out: &mut Out) {
    if params.has_allexport() {
        return;
    }
    for (name, place) in variables_only_set(params, root, hidden) {
        warn(
            out,
            place.id(),
            2034,
            &format!("{name} appears unused. Verify use (or export if used externally)."),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unused_assignments;
    use crate::test_support::tree_emits;

    /// bash 5.2 and 5.3 set the variable in each of these.
    #[test]
    fn a_quoted_assignment_behind_declare_sets_the_variable() {
        for script in [
            "f() { declare a\\=b; }",
            "f() { declare 'q=1'; }",
            "f() { local \"q=$1\"; }",
        ] {
            assert!(tree_emits(check_unused_assignments, script), "{script}");
        }
        assert!(!tree_emits(
            check_unused_assignments,
            "f() { declare 'q r'; }"
        ));
        assert!(tree_emits(check_unused_assignments, "f() { declare a=b; }"));
        assert!(tree_emits(check_unused_assignments, "f() { declare a; }"));
    }

    /// bash 5.2, bash 5.3, ksh and mksh print `x` for `${!r}` here, and not `1`. With an index, bash
    /// reads the variable.
    #[test]
    fn the_name_that_a_reference_stands_for_is_no_use_of_the_variable() {
        let with = |use_of_r| format!("x=1; declare -n r=x; echo {use_of_r}");
        for only_the_name in ["\"${!r}\"", "\"${!r:-a}\"", "\"${!r#a}\""] {
            let script = with(only_the_name);
            assert!(tree_emits(check_unused_assignments, &script), "{script}");
        }
        for value in ["\"$r\"", "\"${!r[0]}\"", "\"${!r}\" \"$r\""] {
            let script = with(value);
            assert!(!tree_emits(check_unused_assignments, &script), "{script}");
        }
        // Without `-n`, `r` is a variable that has the name of another one in it.
        assert!(!tree_emits(
            check_unused_assignments,
            "x=1; r=x; echo \"${!r}\""
        ));
        assert!(!tree_emits(
            check_unused_assignments,
            "x=1; r=x; if a; then declare -n r=x; fi; echo \"${!r}\""
        ));
    }

    #[test]
    fn allexport_suppresses_unused_assignments() {
        for script in [
            "set -a\nfoo=bar",
            "set -ua\nfoo=bar",
            "#!/bin/sh -a\nfoo=bar",
        ] {
            assert!(!tree_emits(check_unused_assignments, script), "{script}");
        }
        for script in ["foo=bar", "set -- -a; foo=bar", "echo set -a; foo=bar"] {
            assert!(tree_emits(check_unused_assignments, script), "{script}");
        }
    }

    #[test]
    fn prop_checkUnused53() {
        assert!(!tree_emits(
            check_unused_assignments,
            "run --separate-stderr true"
        ));
    }

    #[test]
    fn prop_checkUnused54() {
        assert!(!tree_emits(
            check_unused_assignments,
            "#!/usr/bin/env bats\n@test 'foo' { true; }"
        ));
    }

    #[test]
    fn prop_checkUnused55() {
        assert!(tree_emits(check_unused_assignments, "run=1"));
    }

    #[test]
    fn prop_checkUnused56() {
        assert!(!tree_emits(check_unused_assignments, "run foo bar"));
    }

    #[test]
    fn prop_checkUnused57() {
        assert!(tree_emits(
            check_unused_assignments,
            "#!/usr/bin/env bats\n@test 'foo' { output=$(true); }"
        ));
    }

    #[test]
    fn prop_checkUnused52() {
        assert!(!tree_emits(
            check_unused_assignments,
            "set -o allexport\nfoo=bar"
        ));
    }

    #[test]
    fn prop_checkUnused0() {
        assert!(!(tree_emits(check_unused_assignments, "var=foo; echo $var")));
    }

    #[test]
    fn prop_checkUnused1() {
        assert!(tree_emits(check_unused_assignments, "var=foo; echo $bar"));
    }

    #[test]
    fn prop_checkUnused2() {
        assert!(!(tree_emits(check_unused_assignments, "var=foo; export var;")));
    }

    #[test]
    fn prop_checkUnused3() {
        assert!(tree_emits(
            check_unused_assignments,
            "for f in *; do echo '$f'; done"
        ));
    }

    #[test]
    fn prop_checkUnused4() {
        assert!(tree_emits(check_unused_assignments, "local i=0"));
    }

    #[test]
    fn prop_checkUnused5() {
        assert!(!(tree_emits(check_unused_assignments, "read lol; echo $lol")));
    }

    #[test]
    fn prop_checkUnused6() {
        assert!(!(tree_emits(check_unused_assignments, "var=4; (( var++ ))")));
    }

    #[test]
    fn prop_checkUnused7() {
        assert!(!(tree_emits(check_unused_assignments, "var=2; $((var))")));
    }

    #[test]
    fn prop_checkUnused8() {
        assert!(tree_emits(check_unused_assignments, "var=2; var=3;"));
    }

    #[test]
    fn prop_checkUnused9() {
        assert!(!(tree_emits(check_unused_assignments, "read ''")));
    }

    #[test]
    fn prop_checkUnused10() {
        assert!(!(tree_emits(check_unused_assignments, "read -p 'test: '")));
    }

    #[test]
    fn prop_checkUnused11() {
        assert!(!(tree_emits(check_unused_assignments, "bar=5; export foo[$bar]=3")));
    }

    #[test]
    fn prop_checkUnused12() {
        assert!(!(tree_emits(check_unused_assignments, "read foo; echo ${!foo}")));
    }

    #[test]
    fn prop_checkUnused13() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); (( x[0] ))")));
    }

    #[test]
    fn prop_checkUnused14() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); n=0; echo ${x[n]}")));
    }

    #[test]
    fn prop_checkUnused15() {
        assert!(!(tree_emits(check_unused_assignments, "x=(1); n=0; (( x[n] ))")));
    }

    #[test]
    fn prop_checkUnused16() {
        assert!(!(tree_emits(check_unused_assignments, "foo=5; declare -x foo")));
    }

    #[test]
    fn prop_checkUnused16b() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "f() { local -x foo; foo=42; bar; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkUnused17() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "read -i 'foo' -e -p 'Input: ' bar; $bar;"
            ))
        );
    }

    #[test]
    fn prop_checkUnused18() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "a=1; arr=( [$a]=42 ); echo \"${arr[@]}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused19() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; let b=a+1; echo $b")));
    }

    #[test]
    fn prop_checkUnused20() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; PS1='$a'")));
    }

    #[test]
    fn prop_checkUnused21() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; trap 'echo $a' INT")));
    }

    #[test]
    fn prop_checkUnused22() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; [ -v a ]")));
    }

    #[test]
    fn prop_checkUnused23() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; [ -R a ]")));
    }

    #[test]
    fn prop_checkUnused24() {
        assert!(!(tree_emits(check_unused_assignments, "mapfile -C a b; echo ${b[@]}")));
    }

    #[test]
    fn prop_checkUnused25() {
        assert!(!(tree_emits(check_unused_assignments, "readarray foo; echo ${foo[@]}")));
    }

    #[test]
    fn prop_checkUnused26() {
        assert!(!(tree_emits(check_unused_assignments, "declare -F foo")));
    }

    #[test]
    fn prop_checkUnused27() {
        assert!(tree_emits(check_unused_assignments, "var=3; [ var -eq 3 ]"));
    }

    #[test]
    fn prop_checkUnused28() {
        assert!(!(tree_emits(check_unused_assignments, "var=3; [[ var -eq 3 ]]")));
    }

    #[test]
    fn prop_checkUnused29() {
        assert!(!(tree_emits(check_unused_assignments, "var=(a b); declare -p var")));
    }

    #[test]
    fn prop_checkUnused30() {
        assert!(tree_emits(check_unused_assignments, "let a=1"));
    }

    #[test]
    fn prop_checkUnused31() {
        assert!(tree_emits(check_unused_assignments, "let 'a=1'"));
    }

    #[test]
    fn prop_checkUnused32() {
        assert!(tree_emits(check_unused_assignments, "let a=b=c; echo $a"));
    }

    #[test]
    fn prop_checkUnused33() {
        assert!(!(tree_emits(check_unused_assignments, "a=foo; [[ foo =~ ^{$a}$ ]]")));
    }

    #[test]
    fn prop_checkUnused34() {
        assert!(!(tree_emits(check_unused_assignments, "foo=1; (( t = foo )); echo $t")));
    }

    #[test]
    fn prop_checkUnused35() {
        assert!(!(tree_emits(check_unused_assignments, "a=foo; b=2; echo ${a:b}")));
    }

    #[test]
    fn prop_checkUnused36() {
        assert!(!(tree_emits(check_unused_assignments, "if [[ -v foo ]]; then true; fi")));
    }

    #[test]
    fn prop_checkUnused37() {
        assert!(!(tree_emits(check_unused_assignments, "fd=2; exec {fd}>&-")));
    }

    #[test]
    fn prop_checkUnused38() {
        assert!(tree_emits(check_unused_assignments, "(( a=42 ))"));
    }

    #[test]
    fn prop_checkUnused39() {
        assert!(!(tree_emits(check_unused_assignments, "declare -x -f foo")));
    }

    #[test]
    fn prop_checkUnused40() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "arr=(1 2); num=2; echo \"${arr[@]:num}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused41() {
        assert!(!(tree_emits(check_unused_assignments, "@test 'foo' {\ntrue\n}\n")));
    }

    #[test]
    fn prop_checkUnused42() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "DEFINE_string foo '' ''; echo \"${FLAGS_foo}\""
            ))
        );
    }

    #[test]
    fn prop_checkUnused43() {
        assert!(tree_emits(
            check_unused_assignments,
            "DEFINE_string foo '' ''"
        ));
    }

    #[test]
    fn prop_checkUnused44() {
        assert!(!(tree_emits(check_unused_assignments, "DEFINE_string \"foo$ibar\" x y")));
    }

    #[test]
    fn prop_checkUnused45() {
        assert!(tree_emits(check_unused_assignments, "readonly foo=bar"));
    }

    #[test]
    fn prop_checkUnused46() {
        assert!(tree_emits(check_unused_assignments, "readonly foo=(bar)"));
    }

    #[test]
    fn prop_checkUnused47() {
        assert!(!(tree_emits(check_unused_assignments, "a=1; alias hello='echo $a'")));
    }

    #[test]
    fn prop_checkUnused48() {
        assert!(!(tree_emits(check_unused_assignments, "_a=1")));
    }

    #[test]
    fn prop_checkUnused49() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "declare -A array; key=a; [[ -v array[$key] ]]"
            ))
        );
    }

    #[test]
    fn prop_checkUnused50() {
        assert!(
            !(tree_emits(
                check_unused_assignments,
                "foofunc() { :; }; typeset -fx foofunc"
            ))
        );
    }

    #[test]
    fn prop_checkUnused51() {
        assert!(tree_emits(
            check_unused_assignments,
            "x[y[z=1]]=1; echo ${x[@]}"
        ));
    }

    #[test]
    fn bats_run_unused_assignments() {
        for (script, expected) in [
            ("run --separate-stderr true", false),
            ("#!/usr/bin/env bats\n@test 'foo' { true; }", false),
            ("run=1", true),
            ("run foo bar", false),
            ("#!/usr/bin/env bats\n@test 'foo' { output=$(true); }", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2034),
                expected,
                "{script}"
            );
        }
    }
}
