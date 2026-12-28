//! A change in a subshell, which gets lost.
//!
//! SC2030, SC2031

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::scopes::lost_changes;
use crate::script::tree::Token;

pub fn check_subshell_assignment(params: &Parameters, _root: &Token, out: &mut Out) {
    for lost in lost_changes(params) {
        let name = lost.name;
        if subshell_should_ignore(name) {
            continue;
        }
        info(
            out,
            lost.written.id(),
            2030,
            &format!(
                "Modification of {name} is local (to subshell caused by {}).",
                lost.subshell
            ),
        );
        info(
            out,
            lost.read.id(),
            2031,
            &format!("{name} was modified in a subshell. That change might be lost."),
        );
    }
}

fn subshell_should_ignore(name: &str) -> bool {
    matches!(name, "@" | "*" | "_" | "IFS")
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_subshell_assignment;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_subshellAssignmentCheck26() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( a=1; ); f() { echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck27() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { run true; [ \"$status\" -eq 0 ]; }\nf() { run true; [ \"$status\" -eq 0 ]; }\n@test 'bar' { f; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck28() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { ( a=1; ); }; echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck29() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { ( a=1; ); echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck30() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( f() { a=1; }; ); echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck31() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { export a=1; }\n@test 'bar' { export a=2; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck32() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( a=1; ); declare -x a=2; echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck33() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( a=1; ); export a+=2"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck34() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { cmd | while read x; do n=1; done; }; f; echo $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck35() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { f() { a=1; }; }\n@test 'bar' { f; echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck40() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { ( run true; ) & run true; echo $status; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck41() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( run true; ); echo $status"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck42() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { run true | cat; }\n@test 'bar' { true; }"
        ));
    }

    // SC2030 / SC2031 — subshellAssignmentCheck

    #[test]
    fn prop_subshellAssignmentCheck() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat foo | while read bar; do a=$bar; done; echo \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck2() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "while read bar; do a=$bar; done < file; echo \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck3() {
        assert!(tree_emits(check_subshell_assignment, "( A=foo; ); rm $A"));
    }

    #[test]
    fn prop_subshellAssignmentCheck4() {
        assert!(!tree_emits(check_subshell_assignment, "( A=foo; rm $A; )"));
    }

    #[test]
    fn prop_subshellAssignmentCheck5() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat foo | while read cow; do true; done; echo $cow;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck6() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( export lol=$(ls); ); echo $lol;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck6a() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( typeset -a lol=a; ); echo $lol;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck7() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cmd | while read foo; do (( n++ )); done; echo \"$n lines\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck8() {
        assert!(tree_emits(check_subshell_assignment, "n=3 & echo $((n++))"));
    }

    #[test]
    fn prop_subshellAssignmentCheck9() {
        assert!(tree_emits(check_subshell_assignment, "read n & n=foo$n"));
    }

    #[test]
    fn prop_subshellAssignmentCheck10() {
        assert!(tree_emits(
            check_subshell_assignment,
            "(( n <<= 3 )) & (( n |= 4 )) &"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck11() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat /etc/passwd | while read line; do let n=n+1; done\necho $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck12() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat /etc/passwd | while read line; do let ++n; done\necho $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck13() {
        assert!(tree_emits(
            check_subshell_assignment,
            "#!/bin/bash\necho foo | read bar; echo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck14() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/ksh93\necho foo | read bar; echo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck15() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/ksh\ncat foo | while read bar; do a=$bar; done\necho \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck16() {
        assert!(!tree_emits(check_subshell_assignment, "(set -e); echo $@"));
    }

    #[test]
    fn prop_subshellAssignmentCheck17() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "foo=${ { bar=$(baz); } 2>&1; }; echo $foo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck18() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( exec {n}>&2; ); echo $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck19() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/bash\nshopt -s lastpipe; echo a | read -r b; echo \"$b\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck20() {
        assert!(tree_emits(
            check_subshell_assignment,
            "@test 'foo' { a=1; }\n@test 'bar' { echo $a; }\n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck21() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "test1() { echo foo | if [[ $var ]]; then echo $var; fi; }; test2() { echo $var; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck22() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( [[ -n $foo || -z $bar ]] ); echo $foo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck23() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( export foo ); echo $foo"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck24() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( read -r a _ c <<< 'x y z'; ); echo $_"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck25() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( _=discard; ); echo $_"
        ));
    }
}
