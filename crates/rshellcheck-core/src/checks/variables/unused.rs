//! A variable that is set and never read.
//!
//! SC2034

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::variables::ALL_HIDDEN;
use crate::facts::variables::Hidden;
use crate::facts::variables::Scope;
use crate::facts::variables::StackData;
use crate::facts::variables_by_name::Access;
use crate::facts::variables_by_name::reached_by_name;
use crate::facts::variables_by_name::references_in_use;
use crate::script::names::is_variable_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_variables::internal_variables;
use std::collections::BTreeMap;

/// The variables that `OpenWrt`'s `/etc/rc.common` and the `service.sh` it sources read. It sources the
/// script that names it as `#!/bin/sh /etc/rc.common`.
const READ_BY_RC_COMMON: &[&str] = &[
    "EXTRA_COMMANDS",
    "EXTRA_HELP",
    "SERVICE_DAEMONIZE",
    "SERVICE_DEBUG",
    "SERVICE_GID",
    "SERVICE_MATCH_EXEC",
    "SERVICE_MATCH_NAME",
    "SERVICE_NAME",
    "SERVICE_PID_FILE",
    "SERVICE_QUIET",
    "SERVICE_SIG",
    "SERVICE_SIG_RELOAD",
    "SERVICE_SIG_STOP",
    "SERVICE_STOP_TIME",
    "SERVICE_UID",
    "SERVICE_USE_PID",
    "SERVICE_WRITE_PID",
    "START",
    "STOP",
    "USE_PROCD",
];

pub fn check_unused_assignments(params: &Parameters, root: &Token, out: &mut Out) {
    unused_assignments_except(params, root, ALL_HIDDEN, out);
}

/// SC2034, where only what `hidden` counts reads a variable without its name.
pub fn unused_assignments_except(params: &Parameters, root: &Token, hidden: Hidden, out: &mut Out) {
    if params.has_allexport() {
        return;
    }
    let read_elsewhere = hidden.in_rc_common(root, READ_BY_RC_COMMON);
    let flow = &params.variable_flow;

    // references: stripSuffix of every Reference name, plus internalVariables.
    let mut references: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for sd in flow {
        if let StackData::Reference(_, _, name) = sd {
            references.insert(strip_suffix(params.dialect, name));
        }
    }
    references.extend(internal_variables().map(str::to_string));
    // assignments: Map.fromList (last write per name), only real variable names.
    // Each with whether its value outlives the scope that it stands in.
    let mut assignments: BTreeMap<String, (Token, bool)> = BTreeMap::new();
    let mut scopes: Vec<(Scope, Vec<&str>)> = Vec::new();
    for sd in flow {
        match sd {
            StackData::StackScope(scope) => scopes.push((scope.clone(), Vec::new())),
            StackData::StackScopeEnd => {
                scopes.pop();
            }
            _ => {}
        }
        if let StackData::Assignment(base, token, name, _) = sd
            && crate::script::names::is_variable_name(params.dialect, name)
            && !matches!(&*base.inner, InnerToken::T_BatsTest { .. })
            && !matches!(&*base.inner, InnerToken::T_SimpleCommand { words, .. }
                if words.first().and_then(crate::script::literals::get_literal_string).as_deref() == Some("run"))
        {
            if makes_local(params, base)
                && let Some((_, locals)) = scopes.last_mut()
            {
                locals.push(name);
            }
            let outlives = !scopes.iter().any(|(scope, locals)| {
                matches!(scope, Scope::SubshellScope(_)) || locals.contains(&name.as_str())
            });
            assignments.insert(name.clone(), (token.clone(), outlives));
        }
    }

    // unused = assignments not in references (Map.assocs -> sorted by name).
    let is_unread = |(name, (_, outlives)): &(&String, &(Token, bool))| {
        let is_read_elsewhere = *outlives && read_elsewhere.contains(&name.as_str());
        !references.contains(*name) && !is_read_elsewhere && !name.starts_with('_')
    };
    let unread: Vec<_> = assignments.iter().filter(is_unread).collect();
    if unread.is_empty() {
        return;
    }
    let names = unread.iter().map(|(name, _)| name.as_str()).collect();
    let (reached, set_references) = if hidden.by_name {
        (
            reached_by_name(params, Access::Read, &names),
            // An assignment to a reference sets the variable that it stands for.
            references_in_use(params, Access::Write),
        )
    } else {
        Default::default()
    };
    for (name, (token, _)) in unread {
        if reached.contains_key(name.as_str()) || set_references.contains(name) {
            continue;
        }
        warn(
            out,
            token.id(),
            2034,
            &format!("{name} appears unused. Verify use (or export if used externally)."),
        );
    }
}

fn strip_suffix(dialect: Dialect, name: &str) -> String {
    name.chars()
        .take_while(|c| is_variable_char(dialect, *c))
        .collect()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unused_assignments;
    use crate::test_support::tree_emits;

    // `getModifierParam`'s word case needs the *whole* literal to be a variable
    // name. A real `declare foo=bar` is a T_Assignment, so a word that merely
    // looks like an assignment (the `\=` here is just an escaped `=`) declares
    // nothing and must not be reported as an unused variable.
    #[test]
    fn declaration_word_that_only_looks_like_an_assignment_declares_nothing() {
        assert!(!(tree_emits(check_unused_assignments, "f() { declare a\\=b; }")));
        assert!(!(tree_emits(check_unused_assignments, "f() { declare 'q=1'; }")));
        // The genuine forms still are.
        assert!(tree_emits(check_unused_assignments, "f() { declare a=b; }"));
        assert!(tree_emits(check_unused_assignments, "f() { declare a; }"));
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
