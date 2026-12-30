//! Findings that only one of the tools gives, each checked with the port's own reason for it.

use super::classes::ARRAYS_BY_FLOW;
use super::classes::BRACE_LIST_WITH_A_DOLLAR;
use super::classes::BY_SHELL;
use super::classes::Deviation;
use super::classes::EQUAL_CONSTANTS;
use super::classes::FUNCTION_TAIL_CD;
use super::classes::MISSPELLED_NAME;
use super::classes::SIGNAL_ONLY_CLEANUP_TRAP;
use super::classes::STABLE_TRAP_VARIABLES;
use super::classes::VARIABLES_BY_NAME;
use super::classes::VARIABLES_OF_COMMANDS;
use super::classes::VARIABLES_OF_RC_COMMON;
use super::dialects::port_parameters;
use super::dialects::shell_hint;
use super::lines::Lines;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::script::tree::Token;

/// The codes on a variable that is an array.
const ARRAY_CODES: [i64; 4] = [2128, 2178, 2179, 2190];

/// The warnings that a check of the port withholds, or gives, on purpose.
type OwnWarnings = fn(
    &rshellcheck_core::facts::context::Parameters,
) -> Vec<rshellcheck_core::interface::PositionedComment>;

/// The codes on a variable whose name stands in the words of a command.
const VARIABLE_CODES: [i64; 7] = [2034, 2046, 2128, 2153, 2154, 2178, 2179];

/// The classes of warnings the port withholds, with their codes and what lists them.
pub const WITHHELD: &[(&Deviation, &[i64], OwnWarnings)] = &[
    (
        &STABLE_TRAP_VARIABLES,
        &[2064],
        super::differences::withheld_trap_warnings,
    ),
    (
        &VARIABLES_OF_RC_COMMON,
        &[2034, 2153, 2154],
        super::differences::withheld_rc_common_warnings,
    ),
    (
        &BY_SHELL,
        &[2034, 2153, 2154],
        super::differences::withheld_warnings_on_variables_of_the_shell,
    ),
    (&VARIABLES_BY_NAME, &[2034, 2153, 2154], |params| {
        super::differences::variables_by_name(params).withheld
    }),
    (
        &EQUAL_CONSTANTS,
        &[2055, 2056, 2252, 2333, 2334],
        super::differences::withheld_equal_constant_warnings,
    ),
    (
        &BRACE_LIST_WITH_A_DOLLAR,
        &[2051, 2175],
        super::differences::withheld_brace_expansion_warnings,
    ),
    (&ARRAYS_BY_FLOW, &ARRAY_CODES, |params| {
        super::differences::arrays_by_flow(params).withheld
    }),
    (&VARIABLES_OF_COMMANDS, &VARIABLE_CODES, |params| {
        super::differences::variables_of_commands(params).withheld
    }),
    (&MISSPELLED_NAME, &[2153], |params| {
        super::differences::misspelled_names(params).withheld
    }),
    (&FUNCTION_TAIL_CD, &[2164], |params| {
        super::differences::returned_directory_changes(params).withheld
    }),
];

/// The classes of warnings that only the port gives, with their codes and what lists them.
pub const ADDED: &[(&Deviation, &[i64], OwnWarnings)] = &[
    (
        &SIGNAL_ONLY_CLEANUP_TRAP,
        &[9002],
        super::differences::cleanup_trap_warnings,
    ),
    (&VARIABLES_BY_NAME, &[2153, 2154], |params| {
        super::differences::variables_by_name(params).added
    }),
    (&ARRAYS_BY_FLOW, &ARRAY_CODES, |params| {
        super::differences::arrays_by_flow(params).added
    }),
    (
        &VARIABLES_OF_COMMANDS,
        &[2034, 2086, 2128, 2153, 2154, 2178, 2179, 2324],
        |params| super::differences::variables_of_commands(params).added,
    ),
    (&MISSPELLED_NAME, &[2153], |params| {
        super::differences::misspelled_names(params).added
    }),
    (&FUNCTION_TAIL_CD, &[2164], |params| {
        super::differences::returned_directory_changes(params).added
    }),
];

/// The port's findings without those of `codes` that the oracle lacks and the port adds itself, as
/// often as the port gives them. `None` where none qualifies.
pub fn without_added(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    codes: &[i64],
    warnings: OwnWarnings,
) -> Option<Vec<CommentKey>> {
    without_withheld(script, filename, shell, oracle, port, codes, warnings)
}

/// The oracle's findings without those of `codes` that the port lacks and withholds itself, as
/// often as the oracle gives them. `None` where none qualifies.
pub fn without_withheld(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    codes: &[i64],
    warnings: OwnWarnings,
) -> Option<Vec<CommentKey>> {
    let is_missing = |k: &CommentKey| codes.contains(&k.code) && !port.contains(k);
    if !oracle.iter().any(is_missing) {
        return None;
    }
    let params = port_parameters(script, filename, shell)?;
    let withheld = crate::json1_keys(&warnings(&params), script, filename).ok()?;
    let rest: Vec<_> = oracle
        .iter()
        .filter(|k| !is_missing(k) || times(&withheld, k) != times(oracle, k))
        .cloned()
        .collect();
    (rest.len() < oracle.len()).then_some(rest)
}

/// The oracle's findings without each SC1007 that the port lacks, where the space behind `a=` ends
/// at another assignment or a redirection. `None` where none qualifies.
pub fn without_empty_before_another(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    use rshellcheck_core::script::tree::InnerToken;
    let lines = Lines::of(script);
    let is_missing = |k: &CommentKey| k.code == 1007 && !port.contains(k);
    if !oracle.iter().any(is_missing) {
        return None;
    }
    let hint = shell_hint(filename, shell);
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        hint,
    );
    let mut starts = Vec::new();
    parsed.root.as_ref()?.visit_preorder(&mut |token: &Token| {
        if matches!(
            &*token.inner,
            InnerToken::T_Assignment { .. } | InnerToken::T_FdRedirect { .. }
        ) && let Some((start, _)) = parsed.positions.get(&token.id())
        {
            starts.extend(lines.reported_place(start));
        }
    });
    let is_false = |k: &CommentKey| {
        let behind_the_operator = lines
            .byte_at(k.line, k.column)
            .is_some_and(|at| script.get(..at).is_some_and(|before| before.ends_with('=')));
        is_missing(k)
            && k.level == "warning"
            && k.message
                == "Remove space after = if trying to assign a value (for empty string, use \
                    var='' ... )."
            && k.fix.is_none()
            && times(oracle, k) == 1
            && behind_the_operator
            && starts.contains(&(k.end_line, k.end_column))
    };
    let rest: Vec<_> = oracle.iter().filter(|k| !is_false(k)).cloned().collect();
    (rest.len() < oracle.len()).then_some(rest)
}

/// The oracle's findings without each SC1083 that the port lacks and has with another character in
/// the place of the `^` or `@` before a `{`. `None` where none qualifies.
pub fn without_braces_of_a_revision(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_missing = |k: &CommentKey| k.code == 1083 && !port.contains(k);
    if !oracle.iter().any(is_missing) {
        return None;
    }
    let twin = script.replace("^{", "_{").replace("@{", "_{");
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let is_false = |k: &CommentKey| is_missing(k) && times(&keys, k) == times(oracle, k);
    let rest: Vec<_> = oracle.iter().filter(|k| !is_false(k)).cloned().collect();
    (rest.len() < oracle.len()).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::classes::ADDED_DIALECT;
    use crate::deviations::codes;
    use crate::deviations::explain;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::CLEANUP_TRAP;
    use crate::deviations::testing::STABLE_TRAP;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sc2064;
    use crate::deviations::testing::without;

    #[test]
    fn a_warning_about_two_equal_constants_is_sanctioned_at_its_place_only() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\na=1; [[ $a -eq 1 && $a -eq \"1\" ]]\n",
            "#!/bin/bash\na=x; [ \"$a\" = x ] && [ \"$a\" = 'x' ]\n",
            "#!/bin/bash\na=1; (( a == 1 && a == 01 ))\n",
            "#!/bin/bash\na=1; [[ $a -ne 1 || $a -ne \"1\" ]]\n",
            "#!/bin/bash\na=x; [ \"$a\" != x ] || [ \"$a\" != 'x' ]\n",
            "#!/bin/bash\na=1; (( a != 1 || a != 01 ))\n",
            "#!/bin/bash\na=1; (( a++ == 1 && a++ == 2 ))\n",
            "#!/bin/bash\na=1 b=1 c=1; (( a != b || a != c ))\n",
            "#!/bin/bash\na=1 b=1 c=1; [[ $a != \"$b\" || $a != \"$c\" ]]\n",
            "#!/bin/bash\na=010; [ \"$a\" -eq 10 ] && [[ \"$a\" -eq 010 ]]\n",
            "#!/bin/bash\na=1; [[ $a -eq 1 && $a -eq 18446744073709551617 ]]\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert_eq!(port, [], "{script}");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(
                ids(&sanctioned(script, "-", None, &port, &oracle, None)),
                ["equal-constants"],
                "{script}"
            );
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert!(sanctioned(script, "-", None, &port, &unrelated, None).is_empty());
            let mut shifted = oracle;
            shifted[0].column += 1;
            assert!(sanctioned(script, "-", None, &port, &shifted, None).is_empty());
        }
        let different = "#!/bin/bash\na=1; [[ $a -eq 1 && $a -eq 2 ]]\n";
        let (comments, _) = runner.check_one(different, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(sanctioned(different, "-", None, &[], &oracle, None).is_empty());
    }

    #[test]
    fn a_warning_about_a_dollar_in_a_brace_list_is_sanctioned_at_its_place_only() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let check = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let port = crate::port_keys(script, "-", None).expect("port");
            (port, crate::oracle_keys(&comments))
        };
        for script in [
            "#!/bin/bash\necho {a,'$..2'}\n",
            "#!/bin/bash\neval echo {a,\\$..2}\n",
        ] {
            let (port, oracle) = check(script);
            let sanctions =
                |oracle: &[CommentKey]| ids(&sanctioned(script, "-", None, &port, oracle, None));
            assert_eq!(port, [], "{script}");
            assert_eq!(sanctions(&oracle), ["brace-list-with-a-dollar"], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated), [""; 0]);
            let mut shifted = oracle;
            shifted[0].column += 1;
            assert_eq!(sanctions(&shifted), [""; 0]);
        }
        let (port, oracle) = check("#!/bin/bash\necho {a,1..$n}\n");
        assert_eq!(port, oracle);
    }

    #[test]
    fn an_array_of_a_scope_is_sanctioned_at_its_place_only() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, withheld, added) in [
            (
                "#!/bin/bash\nf() { local a=(1 2); echo \"${a[@]}\"; }\nf\na=x\necho \"$a\"\n",
                2,
                0,
            ),
            (
                "#!/bin/bash\n(a=(1 2); echo \"${a[@]}\")\na=x\necho \"$a\"\n",
                2,
                0,
            ),
            (
                "#!/bin/bash\na=(1 2)\nf() { local a; a=x; echo \"$a\"; }\nf\necho \"$a\" \"${a[@]}\"\n",
                0,
                1,
            ),
            (
                "#!/bin/bash\na=(1 2)\nf() { local a b=(1); a=x; echo \"$a\" \"${b[@]}\"; }\nf\nb=x\necho \"$a\" \"$b\"\n",
                2,
                1,
            ),
            (
                "#!/bin/bash\nf() { local -A a=([x]=1); echo \"${a[@]}\"; }\nf\na=(1 2)\necho \"${a[@]}\"\n",
                2,
                0,
            ),
        ] {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let port = crate::port_keys(script, "-", None).expect("port");
            let oracle = crate::oracle_keys(&comments);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, None))
            };
            let count = |keys: &[CommentKey], others: &[CommentKey]| {
                let is_one =
                    |key: &&CommentKey| ARRAY_CODES.contains(&key.code) && !others.contains(key);
                keys.iter().filter(is_one).count()
            };
            assert_eq!(count(&oracle, &port), withheld, "{script}");
            assert_eq!(count(&port, &oracle), added, "{script}");
            // Once for each direction.
            let mut classes = sanctions(&port, &oracle);
            classes.dedup();
            assert_eq!(classes, ["arrays-by-flow"], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&port, &unrelated), [""; 0]);
            let is_added =
                |key: &&CommentKey| ARRAY_CODES.contains(&key.code) && !oracle.contains(key);
            if let Some(twice) = port.iter().find(is_added) {
                let port: Vec<_> = port.iter().chain([twice]).cloned().collect();
                assert_eq!(sanctions(&port, &oracle), [""; 0]);
            }
            let (mut port, mut oracle) = (port, oracle);
            let shifted = if withheld > 0 { &mut oracle } else { &mut port };
            let place = shifted
                .iter()
                .position(|key| ARRAY_CODES.contains(&key.code));
            shifted[place.expect("a warning on an array")].column += 1;
            assert_eq!(sanctions(&port, &oracle), [""; 0]);
        }
        // No function or subshell makes this one another variable.
        let script = "#!/bin/bash\na=(1 2)\necho \"$a\"\n";
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(codes(&oracle).contains(&2128));
        assert!(sanctioned(script, "-", None, &[], &oracle, None).is_empty());
    }

    /// ShellCheck takes the closest name, and knows no variable that `eval` sets.
    #[test]
    fn a_name_that_looks_alike_and_is_set_by_eval_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script =
            "#!/bin/bash\nGIT_AUTHOR_DATE=1\neval 'GIT_AUTHOR_NAME=x'\necho \"$GIT_AUTHOR_NAME\"\n";
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(codes(&oracle).contains(&2153));
        assert!(!codes(&port).contains(&2153));
        let classes = ids(&sanctioned(script, "-", None, &port, &oracle, None));
        assert!(classes.contains(&"variables-by-name"), "{classes:?}");
    }

    #[test]
    fn a_misspelled_name_is_sanctioned_at_its_place_only() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let check = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let port = crate::port_keys(script, "-", None).expect("port");
            (port, crate::oracle_keys(&comments))
        };
        for (script, withheld, added) in [
            (
                "#!/bin/bash\nGIT_AUTHOR_DATE=1\necho \"$GIT_AUTHOR_NAME\"\n",
                1,
                0,
            ),
            ("#!/bin/bash\nVERSION=1\necho \"$VERSOIN\"\n", 0, 1),
            // ShellCheck means another variable.
            (
                "#!/bin/bash\nVERSION=1 VERSOIL=2\necho \"$VERSOIN\"\n",
                1,
                1,
            ),
        ] {
            let (port, oracle) = check(script);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, None))
            };
            let count =
                |keys: &[CommentKey]| codes(keys).iter().filter(|code| **code == 2153).count();
            assert_eq!(
                (count(&oracle), count(&port)),
                (withheld, added),
                "{script}"
            );
            let mut classes = sanctions(&port, &oracle);
            classes.dedup();
            assert_eq!(classes, ["misspelled-name"], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&port, &unrelated), [""; 0], "{script}");
            let (mut port, mut oracle) = (port, oracle);
            let shifted = if withheld > 0 { &mut oracle } else { &mut port };
            let place = shifted.iter().position(|key| key.code == 2153);
            shifted[place.expect("SC2153")].column += 1;
            assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}");
        }
        let (port, oracle) = check("#!/bin/bash\nVERSION=1\necho \"$VERSIO\"\n");
        assert_eq!(port, oracle);
    }

    #[test]
    fn an_index_that_a_call_stack_does_not_need_is_sanctioned_at_its_place_only() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let check = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let port = crate::port_keys(script, "-", None).expect("port");
            (port, crate::oracle_keys(&comments))
        };
        for script in [
            "#!/bin/bash\nf() { echo \"$FUNCNAME\"; }\nf\n",
            "#!/bin/bash\necho \"`dirname \"${BASH_SOURCE}\"`\"\n",
        ] {
            let (port, oracle) = check(script);
            let sanctions =
                |oracle: &[CommentKey]| ids(&sanctioned(script, "-", None, &port, oracle, None));
            let (found, others): (Vec<_>, Vec<_>) =
                oracle.iter().cloned().partition(|key| key.code == 2128);
            assert_eq!((found.len(), &others), (1, &port), "{script}");
            assert_eq!(sanctions(&oracle), ["arrays-by-flow"], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated), [""; 0]);
            let mut shifted = oracle;
            let place = shifted.iter().position(|key| key.code == 2128);
            shifted[place.expect("SC2128")].column += 1;
            assert_eq!(sanctions(&shifted), [""; 0]);
        }
        let (port, oracle) = check("#!/bin/bash\necho \"$PIPESTATUS\" \"$BASH_ARGV\"\n");
        assert_eq!(port, oracle);
    }

    #[test]
    fn a_stable_trap_variable_the_oracle_flags_is_sanctioned() {
        let port = crate::port_keys(STABLE_TRAP, "-", None).expect("port");
        assert!(port.iter().all(|k| k.code != 2064), "{port:?}");
        let mut oracle = port.clone();
        oracle.push(sc2064(22, 29));
        assert_eq!(
            ids(&sanctioned(STABLE_TRAP, "-", None, &port, &oracle, None)),
            ["stable-trap-variables"]
        );
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(STABLE_TRAP, None).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    #[test]
    fn stable_trap_variables_require_the_withheld_span_and_nothing_else() {
        let port = crate::port_keys(STABLE_TRAP, "-", None).expect("port");
        let mut shifted = port.clone();
        shifted.push(sc2064(23, 30));
        assert!(sanctioned(STABLE_TRAP, "-", None, &port, &shifted, None).is_empty());
        let mut oracle = port.clone();
        oracle.push(sc2064(22, 29));
        let mut unrelated = oracle.clone();
        unrelated.push(key(9999));
        assert!(sanctioned(STABLE_TRAP, "-", None, &port, &unrelated, None).is_empty());
        let mut extra = port;
        extra.push(key(9999));
        assert!(sanctioned(STABLE_TRAP, "-", None, &extra, &oracle, None).is_empty());
    }

    #[test]
    fn a_trap_variable_written_afterwards_is_not_sanctioned() {
        let script = "trap \"$x\" INT; x=1\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.contains(&sc2064(7, 9)), "{port:?}");
        let without: Vec<_> = port.iter().filter(|k| k.code != 2064).cloned().collect();
        assert!(sanctioned(script, "-", None, &without, &port, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), port);
    }

    #[test]
    fn stable_trap_variables_fail_closed_when_the_script_does_not_parse() {
        let script = "ENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\nif\n";
        assert!(
            rshellcheck_core::script::parser::parse_script_with("-", script, false, None)
                .root
                .is_none()
        );
        let port = crate::port_keys(script, "-", None).expect("port");
        let mut oracle = port.clone();
        oracle.push(sc2064(22, 29));
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
    }

    /// A `kill` is a cleanup where its options name a signal. Bash runs each one here on a process of
    /// its own.
    #[test]
    fn a_kill_cleans_up_where_bash_stops_the_process() {
        for (options, stops) in [
            ("-0", false),
            ("-s 0", false),
            ("-n 0", false),
            ("-EXIT", false),
            ("-l", false),
            ("-0 -s TERM", true),
            ("-0 -n 15", true),
            ("-s 0 -s TERM", true),
            ("-0 -sTERM", true),
        ] {
            let checked = format!("trap 'kill {options} \"$pid\"' INT; work\n");
            let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
            assert_eq!(codes(&keys).contains(&9002), stops, "{checked}");
            let run = format!("sleep 0.5 & kill {options} $! 2>/dev/null; wait $!; [ $? = 143 ]");
            if let Some(stopped) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                assert_eq!(stopped, stops, "bash: {run}");
            }
        }
    }

    const SC9002: &str = "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.";

    fn sc9002(column: i64, end_column: i64) -> CommentKey {
        CommentKey {
            column,
            end_column,
            level: "warning".to_string(),
            message: SC9002.to_string(),
            ..key(9002)
        }
    }

    #[test]
    fn a_signal_only_cleanup_trap_the_oracle_ignores_is_sanctioned() {
        let port = crate::port_keys(CLEANUP_TRAP, "-", None).expect("port");
        assert!(port.contains(&sc9002(1, 19)), "{port:?}");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9002).cloned().collect();
        assert_eq!(
            ids(&sanctioned(CLEANUP_TRAP, "-", None, &port, &oracle, None)),
            ["signal-only-cleanup-trap"]
        );
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(CLEANUP_TRAP, None).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    #[test]
    fn signal_only_cleanup_traps_require_the_reported_span_and_nothing_else() {
        let port = crate::port_keys(CLEANUP_TRAP, "-", None).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9002).cloned().collect();
        let mut shifted = port.clone();
        shifted
            .iter_mut()
            .filter(|k| k.code == 9002)
            .for_each(|k| k.column += 1);
        assert!(sanctioned(CLEANUP_TRAP, "-", None, &shifted, &oracle, None).is_empty());
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(sanctioned(CLEANUP_TRAP, "-", None, &unrelated, &oracle, None).is_empty());
        let mut missing = oracle;
        missing.push(key(9999));
        assert!(sanctioned(CLEANUP_TRAP, "-", None, &port, &missing, None).is_empty());
    }

    #[test]
    fn a_signal_only_cleanup_trap_fails_closed_when_the_script_does_not_parse() {
        let script = "trap 'cleanup' INT\nif\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let mut added = port.clone();
        added.push(sc9002(1, 19));
        assert!(sanctioned(script, "-", None, &added, &port, None).is_empty());
    }

    #[test]
    fn a_stable_signal_cleanup_trap_needs_both_trap_classes() {
        let script = "ENGINE=podman; trap \"$ENGINE rm -f x\" INT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.contains(&sc9002(16, 42)), "{port:?}");
        assert!(port.iter().all(|k| k.code != 2064), "{port:?}");
        let mut oracle: Vec<_> = port.iter().filter(|k| k.code != 9002).cloned().collect();
        oracle.push(sc2064(22, 29));
        assert_eq!(
            ids(&sanctioned(script, "-", None, &port, &oracle, None)),
            ["signal-only-cleanup-trap", "stable-trap-variables"]
        );
        for excluded in [&SIGNAL_ONLY_CLEANUP_TRAP, &STABLE_TRAP_VARIABLES] {
            let classes = without(&[excluded]);
            assert!(
                explain(&classes, script, "-", None, &port, &oracle, None).is_none(),
                "{}",
                excluded.id
            );
        }
        let mut shifted = oracle.clone();
        shifted
            .iter_mut()
            .filter(|k| k.code == 2064)
            .for_each(|k| k.column += 1);
        assert!(sanctioned(script, "-", None, &port, &shifted, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    #[test]
    fn a_stable_signal_cleanup_trap_in_zsh_needs_all_three_classes() {
        let script = "#!/bin/zsh\nENGINE=podman; trap \"$ENGINE rm -f x\" INT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            [
                "signal-only-cleanup-trap",
                "added-dialect",
                "stable-trap-variables"
            ]
        );
        let three = [
            &SIGNAL_ONLY_CLEANUP_TRAP,
            &ADDED_DIALECT,
            &STABLE_TRAP_VARIABLES,
        ];
        for mask in 1..8 {
            let excluded: Vec<_> = (0..3)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| three[i])
                .collect();
            let classes = without(&excluded);
            assert!(
                explain(&classes, script, "-", None, &port, &oracle, Some(&runner)).is_none(),
                "{:?}",
                ids(&excluded)
            );
        }
    }

    #[test]
    fn a_variable_is_excused_only_in_a_script_of_rc_common() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let check = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let port = crate::port_keys(script, "-", None).expect("port");
            (port, crate::oracle_keys(&comments))
        };
        let commands = "START=95\nNAME=x\nstart() { echo \"$initscript\" \"$other\"; }\n";
        let (port, oracle) = check(&format!("#!/bin/sh\n{commands}"));
        assert_eq!(port, oracle);
        let script = format!("#!/bin/sh /etc/rc.common\n{commands}");
        let (port, oracle) = check(&script);
        assert_eq!((port.len(), oracle.len()), (2, 4), "{port:?} {oracle:?}");
        let sanctions =
            |oracle: &[CommentKey]| ids(&sanctioned(&script, "-", None, &port, oracle, None));
        assert_eq!(sanctions(&oracle), ["variables-of-rc-common"]);
        assert_eq!(sanctions(&[&oracle[..], &[key(9999)]].concat()), [""; 0]);
        for index in 0..oracle.len() {
            let mut shifted = oracle.clone();
            shifted[index].column += 1;
            assert_eq!(sanctions(&shifted), [""; 0]);
        }
    }

    #[test]
    fn a_literal_brace_is_excused_only_in_a_revision() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let ids_of = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        let oracle_on = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            crate::oracle_keys(&comments)
        };
        for script in [
            "#!/bin/bash\ngit show HEAD^{tree} a{b} $c\n",
            "#!/bin/bash\ngit show \"$1\"@{${2}} $c\n",
            "#!/bin/bash\ngit show `echo stash@{\\$1} $c`\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let oracle = oracle_on(script);
            assert_eq!(
                ids_of(script, &port, &oracle),
                ["braces-of-a-revision"],
                "{script}"
            );
            for index in 0..oracle.len() {
                let mut shifted = oracle.clone();
                shifted[index].end_column += 1;
                assert_eq!(ids_of(script, &port, &shifted), [""; 0], "{script}");
            }
            let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
            assert_eq!(ids_of(script, &unrelated(&port), &oracle), [""; 0]);
            assert_eq!(ids_of(script, &port, &unrelated(&oracle)), [""; 0]);
        }
        let script = "#!/bin/bash\necho a{b} ^{c @{2 days ago} $@{0}\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(port, oracle_on(script));
    }

    #[test]
    fn an_empty_assignment_is_excused_only_before_another_or_a_redirection() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let class = "empty-assignment-before-another";
        let ids_of = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        let oracle_on = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            crate::oracle_keys(&comments)
        };
        for script in [
            "#!/bin/bash\n\ta= b=1; echo $a $c\n",
            "#!/bin/bash\nf() { local a= b= c=$1; echo \"$a$b$c\" $d; }; f 1\n",
            "#!/bin/bash\na= \\\n  b[1]=2 c= 2>/dev/null; echo $a $d\n",
            "#!/bin/bash\na= b= echo $c\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let oracle = oracle_on(script);
            assert_eq!(ids_of(script, &port, &oracle), [class], "{script}");
            for index in 0..oracle.len() {
                let mut shifted = oracle.clone();
                shifted[index].end_column += 1;
                assert_eq!(ids_of(script, &port, &shifted), [""; 0], "{script}");
            }
            let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
            assert_eq!(ids_of(script, &unrelated(&port), &oracle), [""; 0]);
            assert_eq!(ids_of(script, &port, &unrelated(&oracle)), [""; 0]);
        }
        for script in [
            "a= value",
            "a= \"b=1\"",
            "a= <(ls)",
            "CDPATH= cd x",
            "a= -x=1",
            "a= <",
            "a= value; if",
            // No tree says what comes next.
            "a= b=1; if",
            "a= <<f",
            "a= '<<f'",
            "a= \"<<\"b=1",
        ] {
            let script = format!("#!/bin/bash\n{script}\n");
            let oracle = oracle_on(&script);
            let port: Vec<_> = oracle.iter().filter(|k| k.code != 1007).cloned().collect();
            assert_ne!(port, oracle, "{script}");
            assert_eq!(ids_of(&script, &port, &oracle), [""; 0], "{script}");
        }
    }
}
