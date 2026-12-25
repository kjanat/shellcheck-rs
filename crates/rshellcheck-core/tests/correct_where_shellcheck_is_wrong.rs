//! Scripts where the port and ShellCheck 0.12.0 gave a wrong or a missing warning.

use std::rc::Rc;

use rshellcheck_core::CheckSpec;
use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::checker::check_script_as;
use rshellcheck_core::interface::NoExternalSources;

fn codes(shell: Shell, script: &str) -> Vec<i64> {
    codes_as(Some(Dialect::from(shell)), script)
}

fn codes_as(dialect: Option<Dialect>, script: &str) -> Vec<i64> {
    let spec = CheckSpec {
        script: format!("{script}\n"),
        ..CheckSpec::default()
    };
    check_script_as(Rc::new(NoExternalSources), &spec, dialect)
        .comments
        .iter()
        .map(|comment| comment.comment.code)
        .collect()
}

/// Bash runs `&& echo` in each of these.
#[test]
fn two_tests_for_the_same_value_are_not_always_false() {
    for script in [
        "a=1; [[ $a -eq 1 && $a -eq \"1\" ]] && echo",
        "a=1; [[ $a -eq 1 && $a -eq 01 ]] && echo",
        "a=8; [[ $a -eq 8 && $a -eq 010 ]] && echo",
        "a=10; [ $a -eq 10 ] && [ $a -eq 010 ] && echo",
        "a=1; [[ $a -eq $'\\061' && $a -eq 1 ]] && echo",
        "a=0; [[ $a -eq 0 && $a -eq 00 ]] && echo",
        "a=x; [[ $a == x && $a == \"x\" ]] && echo",
        "a=$'\\n'; [[ $a == $'\\n' && $a == $'\\x0a' ]] && echo",
        "a=$'\\cA'; [[ $a == $'\\cA' && $a == \"\"$'\\cA' ]] && echo",
        "a=x; [ \"$a\" = x ] && [ \"$a\" = 'x' ] && echo",
        "a=x; [ \"$a\" = x -a \"$a\" = 'x' ] && echo",
        "a=1; (( a == 1 && a == 01 )) && echo",
        "a=1; (( a == 1 && a == 1 )) && echo",
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(
            !codes.contains(&2333) && !codes.contains(&2334),
            "{script}: {codes:?}"
        );
    }
}

/// Bash doesn't run `|| echo` in each of these.
#[test]
fn two_tests_against_the_same_value_are_not_always_true() {
    for script in [
        "a=1; [[ $a -ne 1 || $a -ne \"1\" ]]",
        "a=1; [[ $a -ne 1 || $a -ne 01 ]]",
        "a=x; [ \"$a\" != x ] || [ \"$a\" != 'x' ]",
        "a=x; [ \"$a\" != x -o \"$a\" != 'x' ]",
        "a=1; (( a != 1 || a != 01 ))",
    ] {
        let codes = codes(Shell::Bash, script);
        for code in [2055, 2056, 2252] {
            assert!(!codes.contains(&code), "{script}: {codes:?}");
        }
    }
    for (script, code) in [
        ("[[ $a -ne 1 || $a -ne 2 ]]", 2055),
        ("[ $a != x ] || [ $a != y ]", 2252),
        ("[[ $a != $b || $a != $c ]]", 2055),
        ("(( a != b || a != c ))", 2056),
        ("[[ $a -ne 10 || $a -ne 010 ]]", 2055),
        ("[[ $a != $'\\cA' || $a != '\\cA' ]]", 2055),
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(codes.contains(&code), "{script}: {codes:?}");
    }
}

/// Each list has the shells that read `010` as 8.
#[test]
fn a_leading_zero_is_read_as_the_shell_reads_it() {
    use Dialect::Bash;
    use Dialect::Brush;
    use Dialect::Ksh;
    use Dialect::Mksh;
    use Dialect::Osh;
    use Dialect::Posh;
    use Dialect::Zsh;
    let not_in_arithmetic = [Ksh, Mksh, Zsh];
    for (script, code, octal) in [
        ("[ $a -eq 8 ] && [ $a -eq 010 ]", 2333, vec![Posh]),
        ("[[ $a -eq 8 && $a -eq 010 ]]", 2333, vec![Bash, Osh, Brush]),
        (
            "echo $((a == 8 && a == 010))",
            2334,
            Dialect::ALL
                .into_iter()
                .filter(|d| !not_in_arithmetic.contains(d))
                .collect(),
        ),
    ] {
        for dialect in Dialect::ALL {
            let decimal = script.replace('8', "10");
            let is_octal = octal.contains(&dialect);
            assert_eq!(
                codes_as(Some(dialect), script).contains(&code),
                !is_octal,
                "{dialect:?} {script}"
            );
            assert_eq!(
                codes_as(Some(dialect), &decimal).contains(&code),
                is_octal,
                "{dialect:?} {decimal}"
            );
        }
    }
}

#[test]
fn the_shell_flag_goes_before_the_shebang() {
    let script = "#!/bin/zsh\n[[ $a -eq 10 && $a -eq 010 ]]";
    assert!(!codes_as(None, script).contains(&2333));
    assert!(codes_as(Some(Dialect::Bash), script).contains(&2333));
    assert!(!codes_as(Some(Dialect::Zsh), "[[ $a -eq 10 && $a -eq 010 ]]").contains(&2333));
}

#[test]
fn two_tests_for_different_values_are_always_false() {
    for (script, code) in [
        ("[[ $a -eq 1 && $a -eq 2 ]]", 2333),
        ("[[ $a -eq 1 && $a -eq 11 ]]", 2333),
        ("[[ $a == yes && $a == auto ]]", 2333),
        ("[ $a = 1 ] && [ $a = 01 ]", 2333),
        ("[[ $a -eq 10 && $a -eq 010 ]]", 2333),
        ("[[ $a -eq 8 && $a -eq 08 ]]", 2333),
        ("[ $a -eq 8 ] && [ $a -eq 010 ]", 2333),
        ("[[ $a -eq 10 ]] && [[ $a -eq 010 ]]", 2333),
        ("[[ $a == $'\\cA' && $a == '\\cA' ]]", 2333),
        ("[[ $a == $'\\x80' && $a == $'\\u0080' ]]", 2333),
        ("(( a == 10 && a == 010 ))", 2334),
        ("(( a == 1 && a == 2 ))", 2334),
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(codes.contains(&code), "{script}: {codes:?}");
    }
}

/// Bash runs `echo` in each of the first list, and never in the second one.
#[test]
fn a_value_that_changes_can_equal_two_constants() {
    let warns = |script: &str| {
        let codes = codes(Shell::Bash, script);
        [2056, 2333, 2334].iter().any(|code| codes.contains(code))
    };
    for script in [
        "a=1; (( a++ == 1 && a++ == 2 )) && echo",
        "a=2; (( --a == 1 && --a == 0 )) && echo",
        "a=7; (( a++ == 7 && a++ == 010 )) && echo",
        "a=1; (( a++ != 1 || a++ != 2 )) || echo",
        "a=5; (( (a=1) == 1 && (a=1) == 01 )) && echo",
        "a=1; (( (a+=1) == 2 && (a+=1) == 3 )) && echo",
        "a=1; [ $((a++)) -eq 1 ] && [ $((a++)) -eq 2 ] && echo",
        "a=(x y); i=0; [ \"${a[i++]}\" = x ] && [ \"${a[i++]}\" = y ] && echo",
    ] {
        assert!(!warns(script), "{script}");
    }
    for script in [
        "a=1; (( a++ == 1 && a++ == 01 )) && echo",
        "a=1; (( a++ == 1 && a++ == 1 )) && echo",
        "a=1; (( a++ == 1 && a++ == 3 )) && echo",
        "a=1; (( a-- == 1 && a-- == 2 )) && echo",
        "a=1; (( a++ != 1 || a++ != 01 )) || echo",
        "a=--x; [ \"${a#--}\" = x ] && [ \"${a#--}\" = y ] && echo",
    ] {
        assert!(warns(script), "{script}");
    }
}

/// Each list has the shells that read an empty number as 0.
#[test]
fn an_empty_number_is_zero_where_the_shell_reads_it_so() {
    use Dialect::Bash;
    use Dialect::Brush;
    use Dialect::BusyboxSh;
    use Dialect::Ksh;
    use Dialect::Loksh;
    use Dialect::Mksh;
    use Dialect::Oksh;
    use Dialect::Osh;
    use Dialect::Yash;
    use Dialect::Zsh;
    for dialect in Dialect::ALL {
        let single = codes_as(Some(dialect), "[ \"$a\" -eq 0 ] && [ \"$a\" -eq '' ]");
        let is_zero = [Ksh, Mksh, Oksh, Loksh, Zsh].contains(&dialect);
        assert_eq!(!single.contains(&2333), is_zero, "{dialect:?}");
    }
    for dialect in [
        Bash, Osh, Brush, Ksh, Mksh, Oksh, Loksh, Zsh, Yash, BusyboxSh,
    ] {
        let double = codes_as(Some(dialect), "[[ $a -eq 0 && $a -eq '' ]]");
        let is_zero = ![Yash, BusyboxSh].contains(&dialect);
        assert_eq!(!double.contains(&2333), is_zero, "{dialect:?}");
    }
}

#[test]
fn text_with_backticks_on_two_lines_is_not_an_expansion() {
    assert!(!codes(Shell::Bash, "echo '|-- a\n`-- b\n`-- c'").contains(&2016));
    assert!(codes(Shell::Bash, "echo 'a\n`b` c'").contains(&2016));
    assert!(!codes(Shell::Bash, "f '\n# the `git\n# log` command\n'").contains(&2016));
    assert!(!codes(Shell::Bash, "echo 'a `b\nc'").contains(&2016));
    assert!(!codes(Shell::Bash, "echo 'a \\`b\nc\\`'").contains(&2016));
}

/// ShellCheck only finds a command in backticks on one line.
#[test]
fn a_command_in_backticks_on_two_lines_is_an_expansion() {
    for script in [
        "echo '`printf hello\n`'",
        "echo '`./list\n--all`'",
        "echo 'a `b |\nc` d'",
        "echo '`printf hello\n# comment\n`'",
    ] {
        assert!(codes(Shell::Bash, script).contains(&2016), "{script:?}");
    }
}

#[test]
fn each_line_of_a_grep_pattern_is_a_pattern_of_its_own() {
    assert!(codes(Shell::Bash, "grep 'foo*\n*'").contains(&2022));
}

#[test]
fn a_quote_before_a_line_feed_is_a_quote_at_the_end_of_a_word() {
    assert!(codes(Shell::Bash, "p=\"'a b'\nc\"; rm $p").contains(&2089));
    assert!(codes(Shell::Bash, "p=\"x'\nb\"; rm $p").contains(&2089));
}

/// ShellCheck takes two characters after `\x`, also when the second one starts the next escape.
#[test]
fn an_escape_after_a_short_one_leaves_no_backslash() {
    for escaped in ["\\x1\\n", "\\1\\n", "\\u1\\n"] {
        assert!(!codes(Shell::Bash, &format!("IFS=$'{escaped}'")).contains(&2141));
    }
    assert!(codes(Shell::Bash, "IFS='\\n'").contains(&2141));
}

/// An argument is one text. A line inside it is no flag, number or path by itself.
#[test]
fn a_pattern_for_a_whole_argument_does_not_match_one_of_its_lines() {
    for (shell, script, code) in [
        (Shell::Sh, "echo '\n-e' x", 3037),
        (Shell::BusyboxSh, "echo '\n-s' x", 3036),
        (Shell::Bash, "x=$(echo \"$a\" | sed 's/a/b/\np')", 2001),
        (Shell::Bash, "printf '%y\n*d' 1", 2183),
    ] {
        assert!(!codes(shell, script).contains(&code), "{script:?}");
    }
    for (script, code) in [
        ("cd '/a\n'", 2164),
        ("mkdir -p -m 0755 'x/y\n../b'", 2174),
        ("echo ${a[1\n][2]}", 2180),
    ] {
        assert!(codes(Shell::Bash, script).contains(&code), "{script:?}");
    }
}

/// ShellCheck gives these three codes for text in backticks or in a trap that does not parse,
/// also where a directive disables them: when the file fails later, or the directive is not the
/// file's own.
#[test]
fn a_directive_disables_the_parse_errors_of_text_in_backticks_and_traps() {
    for script in [
        "# shellcheck disable=all\necho `(`\nif",
        "# shellcheck disable=SC1009,SC1072,SC1073\necho `(`\nif",
        "echo hi\n# shellcheck disable=SC1009,SC1072,SC1073\necho `(`",
        "echo hi\n# shellcheck disable=SC1009,SC1072,SC1073\ntrap '(' INT",
        "# shellcheck disable=all\ntrap '(' INT\nif",
    ] {
        assert_eq!(codes(Shell::Sh, script), [0; 0], "{script:?}");
    }
    assert_eq!(codes(Shell::Sh, "echo `(`"), [1009, 1073, 1072]);
}

/// ShellCheck takes a `-` or a `?` after a line feed in an expansion for a default or an error
/// message, and gives no SC2154. Bash expands the first two and prints nothing. It refuses
/// the third.
#[test]
fn a_dash_after_a_line_feed_in_an_expansion_gives_no_default() {
    for script in [
        "echo \"${a/b\n-}\"",
        "echo \"${a#x\n?}\"",
        "echo \"${a\n-}\"",
    ] {
        assert!(codes(Shell::Bash, script).contains(&2154), "{script:?}");
    }
    assert!(!codes(Shell::Bash, "echo \"${a-\n}\"").contains(&2154));
}

/// Bats reads a test only where a name stands before the `{`. ShellCheck takes an empty name.
/// Bash then meets a `}` that closes nothing.
#[test]
fn a_bats_test_without_a_name_is_no_test() {
    for script in [
        "@test { echo; }",
        "@test {\n  echo\n}",
        "@test  \t{ echo; }",
    ] {
        assert_eq!(codes(Shell::Bash, script), [1073, 1072], "{script:?}");
    }
    assert_eq!(codes(Shell::Bash, "@test \"a\" { true; }"), [0; 0]);
}

/// ShellCheck takes a letter outside ASCII in the name of a variable where Unicode gives it a
/// case. Bash and dash run `é=1` as a command and print `$é` as it stands.
#[test]
fn a_letter_outside_ascii_is_no_part_of_the_name_of_a_variable() {
    for letter in ["é", "ß", "Σ", "ǅ", "日"] {
        let script = format!("{letter}=1\necho \"${letter}\"");
        assert_eq!(codes(Shell::Bash, &script), [2276], "{script:?}");
        let script = format!("a{letter}=1\necho \"$a{letter}\"");
        assert_eq!(codes(Shell::Bash, &script), [2276, 2154], "{script:?}");
    }
}

/// ksh93, zsh and yash run each script and print a value, in a UTF-8 locale. `ShellCheck` gives
/// SC2296 for each.
#[test]
fn a_letter_outside_ascii_is_part_of_a_name_where_the_shell_takes_it() {
    for dialect in [Dialect::Ksh, Dialect::Zsh, Dialect::Yash] {
        for script in [
            "é=1; echo \"${é}\"",
            "for é in a b; do echo \"${é}\"; done",
            "aé=1; echo \"${aé}\" $((aé + 1))",
            "été=(a b); echo \"${été[1]}\"",
        ] {
            let codes = codes_as(Some(dialect), script);
            let foreign = [1036, 1072, 1073, 1088, 2276, 2296];
            assert!(
                !codes.iter().any(|code| foreign.contains(code)),
                "{} {script}: {codes:?}",
                dialect.name()
            );
        }
    }
    for dialect in [Dialect::Ksh, Dialect::Zsh] {
        assert_eq!(codes_as(Some(dialect), "é=1; echo \"$é\""), [0; 0]);
    }
    // yash prints `$é` as it stands, and an `é` after the value of `a`. Nothing uses the `é`.
    assert_eq!(
        codes_as(Some(Dialect::Yash), "é=1; echo \"$é\" \"$aé\""),
        [2034, 2154]
    );
    // The other shells run a command with the name `é=1`.
    for dialect in Dialect::ALL {
        let takes_it = [Dialect::Ksh, Dialect::Zsh, Dialect::Yash].contains(&dialect);
        assert_eq!(codes_as(Some(dialect), "é=1").contains(&2276), !takes_it);
    }
    // The script names its shell.
    let codes = codes_as(None, "#!/bin/sh\n# shellcheck shell=ksh\né=1; echo \"$é\"");
    assert_eq!(codes, [0; 0]);
}

/// The findings for a name with such a letter are those for a name in ASCII: each check takes the
/// whole name. ksh93 1.0.8, zsh 5.9 and yash 2.55 give `aé` and `aq` the same value in the
/// expansions, the assignments, `for`, `read` and the arithmetic.
#[test]
fn each_check_takes_the_whole_name_with_a_letter_outside_ascii() {
    let findings = |dialect: Dialect, script: &str| -> Vec<String> {
        let spec = CheckSpec {
            script: format!("{script}\n"),
            ..CheckSpec::default()
        };
        check_script_as(Rc::new(NoExternalSources), &spec, Some(dialect))
            .comments
            .iter()
            .map(|comment| {
                let place = (comment.start.column, comment.end.column);
                let (code, message) = (comment.comment.code, &comment.comment.message);
                format!("{place:?} SC{code} {message}").replace('é', "q")
            })
            .collect()
    };
    // Each script with the name for the `@`, and a code for the ones that must have a finding.
    let with_braces = [
        ("@=1; echo \"${@}\" \"${@:-x}\" \"${#@}\" \"${@%x}\"", None),
        ("for @ in a b; do echo \"${@}\"; done", None),
        ("read -r @; echo \"${@}\"", None),
        ("f() { typeset @=1; echo \"${@}\"; }; f", None),
        ("f() { local @; @=1; echo \"${@}\"; }; f", None),
        ("@=1; echo $((@ + 1)); (( @ += 1 ))", None),
        ("x=(a b); @=1; echo \"${x[@]}\" \"${x[@ + 1]}\"", None),
        ("trap 'echo \"${@}\"' EXIT; @=1", None),
        ("export @=1; readonly @", None),
        ("echo \"${@}\"", Some(2154)),
        ("echo $((@ + 1))", Some(2154)),
        ("@=1", Some(2034)),
        ("for @ in a b; do :; done", Some(2034)),
        ("f() { typeset @=1; }; f", Some(2034)),
        ("@='a b'; echo ${@}", None),
        (": ${@:=x}", Some(2223)),
        ("read -r ${@}", Some(2229)),
        ("@=1; x=@+1; echo \"$x\"", Some(2100)),
        ("@=1; (@=2); echo \"${@}\"", Some(2030)),
        ("${@}=1", Some(2281)),
        ("@=1; set @ 1", Some(2121)),
        ("x=1; @=1; echo \"${@$x}\"", Some(2082)),
        ("@=1; echo \"${\"@\"}\"", Some(2297)),
        ("sed 's/x/${p@}/' f", Some(2016)),
    ];
    let without_braces = [
        ("for @ in 1; do echo \"$@\"; done", Some(2043)),
        ("@=1; echo \"$@\" $(($@ + 1))", None),
        ("PS1='$@'; @=1", None),
        ("echo \"$@\"", Some(2154)),
        ("@='a b'; echo $@", None),
        ("@=1; echo '$@'", Some(2016)),
        ("[[ $@ == $@ ]]", Some(2154)),
        ("sed 's/x/$p@/' f", Some(2016)),
        ("sed '$p;s/x/$p@/' f", None),
    ];
    let check = |dialect: Dialect, script: &str, code: Option<i64>| {
        for (name, ascii) in [("aé", "aq"), ("éa", "qa"), ("é", "q")] {
            let script = script.replace('@', name);
            let found = findings(dialect, &script);
            let place = format!("{} {script}", dialect.name());
            assert_eq!(
                found,
                findings(dialect, &script.replace(name, ascii)),
                "{place}"
            );
            match code {
                Some(code) => {
                    let code = format!(" SC{code} ");
                    assert!(
                        found.iter().any(|f| f.contains(&code)),
                        "{place}: {found:?}"
                    );
                }
                None => assert!(
                    !found
                        .iter()
                        .any(|f| f.contains(" SC2154 ") || f.contains(" SC2034 ")),
                    "{place}: {found:?}"
                ),
            }
        }
    };
    for dialect in [Dialect::Ksh, Dialect::Zsh, Dialect::Yash] {
        for (script, code) in with_braces {
            check(dialect, script, code);
        }
    }
    for dialect in [Dialect::Ksh, Dialect::Zsh] {
        for (script, code) in without_braces {
            check(dialect, script, code);
        }
    }
    // yash reads `$pé` as `$p` and an `é`, and bash reads `${pé}` so too. `$p` is a command of `sed`.
    assert_eq!(codes_as(Some(Dialect::Yash), "sed 's/x/$pé/' f"), [0; 0]);
    assert_eq!(codes_as(Some(Dialect::Bash), "sed 's/x/${pé}/' f"), [0; 0]);
    // The other shells take no such name, and the findings stay those of ShellCheck.
    assert_eq!(codes_as(Some(Dialect::Bash), "read -r aé"), [0; 0]);
    assert!(findings(Dialect::Bash, "echo \"${aé}\"")[0].contains("a is referenced"));
}
