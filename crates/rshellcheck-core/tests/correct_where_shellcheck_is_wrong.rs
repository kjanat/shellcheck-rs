//! Scripts where the port and ShellCheck 0.12.0 gave a wrong or a missing warning.

use std::cell::Cell;
use std::cell::RefCell;
use std::rc::Rc;

use rshellcheck_core::CheckSpec;
use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::checker::check_script_as;
use rshellcheck_core::interface::ExtendedAnalysisMode;
use rshellcheck_core::interface::MockSystem;
use rshellcheck_core::interface::NoExternalSources;
use rshellcheck_core::interface::PositionedComment;
use rshellcheck_core::interface::System;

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

/// The test is false in each of these, so bash runs `|| echo`.
#[test]
fn two_tests_against_the_same_value_are_not_always_true() {
    for script in [
        "a=1; [[ $a -ne 1 || $a -ne \"1\" ]] || echo",
        "a=1; [[ $a -ne 1 || $a -ne 01 ]] || echo",
        "a=x; [ \"$a\" != x ] || [ \"$a\" != 'x' ] || echo",
        "a=x; [ \"$a\" != x -o \"$a\" != 'x' ] || echo",
        "a=1; (( a != 1 || a != 01 )) || echo",
    ] {
        let codes = codes(Shell::Bash, script);
        for code in [2055, 2056, 2252] {
            assert!(!codes.contains(&code), "{script}: {codes:?}");
        }
    }
    for (script, code) in [
        ("[[ $a -ne 1 || $a -ne 2 ]]", 2055),
        ("[ $a != x ] || [ $a != y ]", 2252),
        ("[[ $a -ne 10 || $a -ne 010 ]]", 2055),
        ("[[ $a != $'\\cA' || $a != '\\cA' ]]", 2055),
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(codes.contains(&code), "{script}: {codes:?}");
    }
}

/// A sign belongs to a number that the script writes out. Bash gives true for every value of `a`
/// in the first list, and false for `a=-1`, `a=1`, `a=0` and `a=-010` in the second one.
#[test]
fn a_number_with_a_sign_is_a_known_number() {
    for (script, code) in [
        ("[[ $a -ne -1 || $a -ne -2 ]]", 2055),
        ("[[ $a -ne +1 || $a -ne 2 ]]", 2055),
        ("[[ $a -ne -1 || $a -ne 1 ]]", 2055),
        ("[[ $a -ne -010 || $a -ne -10 ]]", 2055),
        ("[ $x -ne 0 ] || [ $x -ne -1 ]", 2252),
        ("[ \"$a\" -ne -010 ] || [ \"$a\" -ne -8 ]", 2252),
        ("(( a != -1 || a != 1 ))", 2056),
        ("(( a != - 1 || a != -2 ))", 2056),
        ("[[ $a -ne 1 || $a -ne 1000000000000000000 ]]", 2055),
        ("[[ $a -ne 1 || $a -ne 9223372036854775807 ]]", 2055),
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(codes.contains(&code), "{script}: {codes:?}");
    }
    for script in [
        "a=-1; [[ $a -ne -1 || $a -ne -01 ]] || echo",
        "a=1; [[ $a -ne +1 || $a -ne 1 ]] || echo",
        "a=0; [[ $a -ne -0 || $a -ne 0 ]] || echo",
        "a=-8; [[ $a -ne -010 || $a -ne -8 ]] || echo",
        "a=-1; (( a != -1 || a != -01 )) || echo",
        "a=-1; [ \"$a\" -ne -1 ] || [ \"$a\" -ne -01 ] || echo",
        "a=0; [ \"$a\" -ne -0 -o \"$a\" -ne 0 ] || echo",
        "a=-010; [ \"$a\" -ne -10 ] || [[ \"$a\" -ne -010 ]] || echo",
    ] {
        let codes = codes(Shell::Bash, script);
        for code in [2055, 2056, 2252] {
            assert!(!codes.contains(&code), "{script}: {codes:?}");
        }
    }
}

/// `[ ]` refuses a number past 2^63 - 1 in bash and dash, so the test with it fails for every
/// value. `[[ ]]` wraps around in bash: 2^64 + 1 is 1 there.
#[test]
fn a_number_past_the_range_is_refused_by_the_test_command() {
    let large = "[ \"$a\" -eq 1 ] && [ \"$a\" -eq 18446744073709551617 ]";
    for dialect in [Dialect::Bash, Dialect::Dash] {
        assert!(
            codes_as(Some(dialect), large).contains(&2333),
            "{dialect:?}"
        );
    }
    for script in [
        "a=1; [ \"$a\" -ne 1 ] || [ \"$a\" -ne 9223372036854775808 ] || echo",
        "a=1; [[ $a -ne 1 || $a -ne 18446744073709551617 ]] || echo",
        "a=1; [[ $a -eq 1 && $a -eq 18446744073709551617 ]] && echo",
    ] {
        let codes = codes(Shell::Bash, script);
        for code in [2055, 2252, 2333] {
            assert!(!codes.contains(&code), "{script}: {codes:?}");
        }
    }
}

/// Bash reads -2^63, the smallest number, in `[ ]`, `[[ ]]` and `(( ))`. Dash reads it in `[ ]` and
/// takes it for -2^63 + 1 in `$(( ))`. Both refuse one less in `[ ]`. In `[[ ]]` and `(( ))` of bash
/// 2^63 and a step past the largest number wrap around to it.
#[test]
fn the_smallest_number_is_in_the_range() {
    use Dialect::Bash;
    use Dialect::Dash;
    for (dialect, script, code) in [
        (Bash, "[ \"$a\" -ne MIN ] || [ \"$a\" -ne 1 ]", 2252),
        (Dash, "[ \"$a\" -ne MIN ] || [ \"$a\" -ne 1 ]", 2252),
        (Bash, "[ \"$a\" -ne MIN ] || [ \"$a\" -ne MAX ]", 2252),
        (Bash, "[ \"$a\" -ne 1 -o \"$a\" -ne MIN ]", 2055),
        (Bash, "[[ $a -ne MIN || $a -ne 1 ]]", 2055),
        (
            Bash,
            "[[ $a -ne MIN || $a -ne -0777777777777777777777 ]]",
            2055,
        ),
        (Bash, "(( a != MIN || a != 1 ))", 2056),
        (Bash, "(( a++ != MIN || a++ != MAX ))", 2056),
    ] {
        let script = with_limits(script);
        let codes = codes_as(Some(dialect), &script);
        assert!(codes.contains(&code), "{dialect:?} {script}: {codes:?}");
    }
    // The shell runs `echo`, or the `echo` prints 0.
    for (dialect, script) in [
        (
            Bash,
            "a=MIN; [ \"$a\" -ne MIN ] || [ \"$a\" -ne -09223372036854775808 ] || echo",
        ),
        (
            Bash,
            "a=MIN; [ \"$a\" -ne MIN ] || [ \"$a\" -ne -9223372036854775809 ] || echo",
        ),
        (
            Dash,
            "a=MIN; [ \"$a\" -ne MIN ] || [ \"$a\" -ne -9223372036854775809 ] || echo",
        ),
        (
            Bash,
            "a=MIN; [[ $a -ne MIN || $a -ne -01000000000000000000000 ]] || echo",
        ),
        (
            Bash,
            "a=MIN; [[ $a -ne MIN || $a -ne 9223372036854775808 ]] || echo",
        ),
        (
            Bash,
            "a=MIN; (( a != MIN || a != 9223372036854775808 )) || echo",
        ),
        (Bash, "a=MAX; (( a++ != MAX || a++ != MIN )) || echo"),
        (Bash, "a=MIN; (( a-- != MIN || a-- != MAX )) || echo"),
        (Dash, "a=-MAX; echo $(( a != MIN || a != -MAX ))"),
    ] {
        let script = with_limits(script);
        let codes = codes_as(Some(dialect), &script);
        for code in [2055, 2056, 2252] {
            assert!(!codes.contains(&code), "{dialect:?} {script}: {codes:?}");
        }
    }
}

fn with_limits(script: &str) -> String {
    script
        .replace("MIN", "-9223372036854775808")
        .replace("MAX", "9223372036854775807")
}

/// The test is false in each of these, so bash runs `|| echo`. What the value is compared with
/// is only known when the script runs.
#[test]
fn two_tests_against_unknown_values_are_not_always_true() {
    for script in [
        "a=1 b=1 c=1; [[ $a != $b || $a != $c ]] || echo",
        "a=1 b=1 c=1; [[ $a != \"$b\" || $a != \"$c\" ]] || echo",
        "a=1 b=1 c=1; [ \"$a\" != \"$b\" -o \"$a\" != \"$c\" ] || echo",
        "a=1 b=1 c=1; (( a != b || a != c )) || echo",
        "a=1 b=1; (( a != 1 || a != b )) || echo",
        "a=1 b=1; [[ $a != 1 || $a != $b ]] || echo",
        "a=1 b=1 c=1; [[ $a -ne $b || $a -ne $c ]] || echo",
        "lol=0; [[ $lol -ne cow || $lol -ne foo ]] || echo",
        "a=0; (( a!=lol || a!=foo )) || echo",
        "a=16; [[ $a -ne 16 || $a -ne 0x10 ]] || echo",
        "a=-1; [[ $a -ne -1 || $a -ne -01 ]] || echo",
        "a=1; [[ $a -ne 1 || $a -ne 18446744073709551617 ]] || echo",
        "a=8; [[ $a -ne 8 || $a -ne 08 ]] || echo",
        "a=0; [ \"$a\" -ne 0 ] || [ \"$a\" -ne '' ] || echo",
        "a=1; [ $a -ne lol ] || [ $a -ne foo ] || echo",
        "a=010; [ \"$a\" -ne 10 ] || [[ \"$a\" -ne 010 ]] || echo",
    ] {
        let codes = codes(Shell::Bash, script);
        for code in [2055, 2056, 2252] {
            assert!(!codes.contains(&code), "{script}: {codes:?}");
        }
    }
}

/// Bash runs `&& echo` in each of these.
#[test]
fn a_value_can_equal_two_numbers_that_the_shell_reads_as_one() {
    for script in [
        "a=1; [[ $a -eq 1 && $a -eq 18446744073709551617 ]] && echo",
        "a=1; (( a == 1 && a == 18446744073709551617 )) && echo",
        "a=010; [ \"$a\" -eq 10 ] && [[ \"$a\" -eq 010 ]] && echo",
        "a=010; [[ \"$a\" -eq 8 ]] && [ \"$a\" -eq 10 ] && echo",
        "a=010; [[ \"$a\" -eq 8 ]] && [ \"$a\" -eq 010 ] && echo",
        "a=$'\\x01'; [[ $a == $'\\cA' && $a == $'\\x01' ]] && echo",
        "a=$'\\x01'; [[ $a == $'\\ca' && $a == $'\\001' ]] && echo",
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(
            !codes.contains(&2333) && !codes.contains(&2334),
            "{script}: {codes:?}"
        );
    }
    // No value is 1 for `[ ]` and 2 for `[[ ]]`, with or without a leading zero.
    for script in [
        "[ \"$a\" -eq 1 ] && [[ \"$a\" -eq 2 ]]",
        "[[ \"$a\" -eq 8 ]] && [ \"$a\" -eq 11 ]",
        "[[ $a == $'\\cA' && $a == $'\\x02' ]]",
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(codes.contains(&2333), "{script}: {codes:?}");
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
    assert!(!codes(Shell::Bash, "echo 'The quotes are ` and \".\nUse ` here.'").contains(&2016));
    assert!(!codes(Shell::Bash, "echo '`\n-- a\n`'").contains(&2016));
    // An escaped backtick is other text, and so is a second pair.
    assert!(!codes(Shell::Bash, "echo '`\nls\n`\n\\`'").contains(&2016));
    assert!(!codes(Shell::Bash, "echo '`\nls\n`\n`\nls\n`'").contains(&2016));
    // A line break after the backtick, inside other text. In double quotes bash would run
    // `hello world` of the first one as a command.
    for script in [
        "node -e '\nconst s = `\n  hello world\n`;\nconsole.log(s)'",
        "psql -c '\nSELECT `\n  name\n` FROM t'",
        "git commit -m 'Fix the `\n  foo bar\n` thing'",
        "echo 'Quote chars are \" and `\nuse them wisely, like ` here'",
        "echo 'Quote chars are \" and ` use\nthem wisely, like ` here'",
        "echo '`  -- a\n`'",
    ] {
        assert!(!codes(Shell::Bash, script).contains(&2016), "{script:?}");
    }
}

/// ShellCheck only finds a command in backticks on one line.
#[test]
fn a_command_in_backticks_on_two_lines_is_an_expansion() {
    for script in [
        "echo '`printf hello\n`'",
        "echo '`./list\n--all`'",
        "echo 'a `b |\nc` d'",
        "echo '`printf hello\n# comment\n`'",
        "echo '`\n  printf hello\n`'",
        "echo '`\nprintf hello\n`'",
        "echo '` \n\n\tprintf hello\n`'",
        "echo '`  printf hello\n`'",
        "echo ' `\tprintf hello\n\t` '",
    ] {
        assert!(codes(Shell::Bash, script).contains(&2016), "{script:?}");
    }
}

/// In double quotes bash runs the lines of the fence as commands. The text is Markdown.
#[test]
fn a_code_fence_of_markdown_is_not_an_expansion() {
    for script in [
        "gh pr comment --body '\nRun this:\n```sh\nmake test\n```\n'",
        "gh pr comment --body '\nRun this:\n```\nmake test\n```\n'",
        "echo '``printf hello\n``'",
    ] {
        assert!(!codes(Shell::Bash, script).contains(&2016), "{script:?}");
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
    assert!(!codes(Shell::Bash, "echo $'\\x1\\n'").contains(&2028));
    assert!(!codes(Shell::Bash, "trap $'\\x1\\n' EXIT").contains(&1012));
    assert!(!codes(Shell::Bash, "trap $'\\1a\\1' EXIT").contains(&1001));
    assert!(!codes(Shell::Bash, "tr $'n\\x1\\n' a").contains(&2020));
    assert!(codes(Shell::Bash, "$'\\x1\\n'").contains(&2289));
}

/// An argument is one text. A line inside it is no flag, number or path by itself.
#[test]
fn a_pattern_for_a_whole_argument_does_not_match_one_of_its_lines() {
    for (shell, script, code) in [
        (Shell::Sh, "echo '\n-e' x", 3037),
        (Shell::BusyboxSh, "echo '\n-s' x", 3036),
        (Shell::Bash, "x=$(echo \"$a\" | sed 's/a/b/\np')", 2001),
        (Shell::Bash, "printf '%y\n*d' 1", 2183),
        (Shell::Sh, "set 'a\n-o' x", 3040),
        (Shell::Sh, "set 'a\n-Z'", 3041),
        (Shell::Sh, "set 'a\n--foo'", 3042),
        (Shell::Bash, "echo \"${1:-x\n[1][2]}\"", 2180),
        (Shell::Bash, "echo \"${a[\n1]:-x}\"", 2154),
    ] {
        assert!(!codes(shell, script).contains(&code), "{script:?}");
    }
    for (script, code) in [
        ("cd '/a\n'", 2164),
        ("mkdir -p -m 0755 'x/y\n../b'", 2174),
        ("echo ${a[1\n][2]}", 2180),
        ("echo \"${a:\n-3}\"", 2154),
    ] {
        assert!(codes(Shell::Bash, script).contains(&code), "{script:?}");
    }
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
        ("trap 'for @ in a; do rm \"${@}\"; done' INT", Some(9002)),
        (
            "trap 'for @ in a; do rm \"${@}\"; done' EXIT; trap 'rm x' INT",
            Some(2154),
        ),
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

/// dash and bash print `hi` and the first argument for each of these. ShellCheck finds no end of
/// the here document: it takes both backslashes out of `\\EOF`, and keeps the line feed of a line
/// continuation in the word.
#[test]
fn a_here_document_word_with_a_backslash_ends_where_the_shell_ends_it() {
    for script in [
        "cat <<\\\\EOF\nhi\n\\EOF\necho $1",
        "cat << EO\\\nF\nhi\nEOF\necho $1",
        "cat << EOF\\\n | tr a b\nhi\nEOF\necho $1",
    ] {
        for shell in [Shell::Dash, Shell::Bash] {
            assert_eq!(codes(shell, script), [2086], "{script}");
        }
    }
}

/// dash and bash end these at the line `ab`, or at none. ShellCheck ends them at the line `'a'b`,
/// and reads the text below as commands.
#[test]
fn a_line_with_the_quotes_of_the_word_ends_no_here_document() {
    for shell in [Shell::Dash, Shell::Bash] {
        for (script, found) in [
            ("cat <<'a'b\n'a'b\necho $1\nab", vec![]),
            ("cat <<'a'b\n'a'b\necho $1\nab\necho $1", vec![2086]),
            ("cat <<'a'b\n'a'b\necho 'x\nab\nif", vec![1073, 1072]),
            ("cat <<'a'b\n'a'b\necho $1", vec![1009, 1073, 1044, 1072]),
            ("cat <<'a'b\n'a'b\necho 'x", vec![1009, 1073, 1044, 1072]),
            (
                "x=`cat <<'a'b\n'a'b\necho $1\nab\n`\necho \"$x\"",
                vec![2006],
            ),
        ] {
            assert_eq!(codes(shell, script), found, "{script}");
        }
    }
}

/// bash runs each of these with the value of `key` in the text of the here document. ShellCheck
/// loses that text, and so it says that `key` is unused and nothing of `undefined`.
#[test]
fn a_here_document_in_an_index_or_in_another_one_is_analysed() {
    for (start, end) in [
        ("a[$(cat <<E", ")]=hit\ndeclare -p a"),
        ("a[`cat <<E", "`]=hit\ndeclare -p a"),
        ("declare -a a=([$(cat <<E", ")]=hit)\ndeclare -p a"),
        ("declare -A a\na[\"$(cat <<E", ")\"]=hit\ndeclare -p a"),
        ("(( a[$(cat <<E", ")] = 1 ))\ndeclare -p a"),
        ("cat <<F\n$(cat <<E", ")\nF"),
        ("cat <<F\n$(a[$(cat <<E", ")]=hit; declare -p a)\nF"),
    ] {
        let without_backticks = |script: &str| {
            let mut codes = codes(Shell::Bash, script);
            codes.retain(|code| *code != 2006);
            codes
        };
        let script = format!("key=7\n{start}\n$key\nE\n{end}");
        assert_eq!(without_backticks(&script), [0; 0], "{script}");
        let script = format!("{start}\n$undefined\nE\n{end}");
        assert_eq!(without_backticks(&script), [2154], "{script}");
    }
}

/// dash and bash end a here document where the backticks around its word close, and run the lines
/// below. ShellCheck takes those lines for the body: it has no `var` for the first script, no
/// `unused` to report in the second, and no end of the document in the third.
#[test]
fn a_here_document_ends_where_its_backticks_close() {
    for shell in [Shell::Dash, Shell::Bash] {
        for (script, found) in [
            ("x=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"", vec![2006]),
            ("x=`cat <<E`\nunused=1\nE\necho \"$x\"", vec![2006, 2034]),
            ("echo `cat <<E` one\necho two", vec![2046, 2006]),
        ] {
            assert_eq!(codes(shell, script), found, "{script}");
        }
    }
}

/// dash and bash read `$((` to its `))` before the body of the here document: for the second
/// script both print `hi` and `3`, and for the first `cat` looks for a file `3`. bash reads `((`
/// so too, and prints `hi` and `3` for the last script. ShellCheck starts the body at the line
/// feed inside and finds no `))`.
#[test]
fn a_here_document_starts_after_the_line_that_ends_the_arithmetic() {
    let expansion = "cat <<E $(( 1 +\n 2 ))\nhi\nE\necho \"$1\"";
    let after_the_command = "cat <<E; echo $(( 1 +\n 2 ))\nhi\nE\n";
    for shell in [Shell::Dash, Shell::Bash] {
        assert_eq!(codes(shell, expansion), [0; 0], "{shell:?}");
        assert_eq!(codes(shell, after_the_command), [0; 0], "{shell:?}");
    }
    let command = "cat <<E; (( x = 1 +\n 2 ))\nhi\nE\necho \"$x\"";
    assert_eq!(codes(Shell::Bash, command), [0; 0]);
}

/// The codes of a script that ends with an unquoted `$end`, and whether the script parses.
fn is_analysed(shell: Shell, script: &str) -> bool {
    let codes = codes(shell, &format!("{script}\necho $end"));
    !codes.contains(&1072) && codes.contains(&2154)
}

/// Bash runs each of these functions, and ksh those without the keyword `function`. Dash and busybox
/// run those with their own compound commands. busybox has `[[`, and to dash that is a command, which
/// can be the body too.
#[test]
fn a_function_body_is_any_compound_command() {
    for script in [
        "f() if true; then echo; fi",
        "f() while false; do echo; done",
        "f() until true; do echo; done",
        "f() for i in 1; do echo; done",
        "f() case $1 in a) echo ;; esac",
        "f()\n# comment\ncase $1 in a) echo ;; esac",
        "f() if true; then echo; fi > /dev/null",
    ] {
        let with_keyword = format!("function {script}");
        for (shell, has_the_keyword) in [
            (Shell::Bash, true),
            (Shell::BusyboxSh, true),
            (Shell::Dash, false),
            (Shell::Sh, false),
            (Shell::Ksh, false),
        ] {
            assert!(is_analysed(shell, script), "{shell:?}: {script}");
            let is_read = is_analysed(shell, &with_keyword);
            assert_eq!(is_read, has_the_keyword, "{shell:?}: {with_keyword}");
        }
    }
    for script in [
        "f() [[ $1 ]]",
        "function f [[ $1 ]]",
        "f() for ((i = 0; i < 1; i++)); do echo; done",
        "f() select i in 1; do echo; done",
    ] {
        let is_for_ksh = !script.starts_with("function");
        let has_brackets = script.contains("[[");
        for (shell, expected) in [
            (Shell::Bash, true),
            (Shell::Ksh, is_for_ksh),
            (Shell::Dash, has_brackets && is_for_ksh),
            (Shell::BusyboxSh, has_brackets),
        ] {
            assert_eq!(is_analysed(shell, script), expected, "{shell:?}: {script}");
        }
    }
    assert_eq!(
        codes(Shell::Bash, "f() if true; then echo $1; fi; f a"),
        [2086]
    );
}

/// Bash compares in `f() (( 2 > 1 ))`, and dash runs a command in two subshells. Where the text is
/// no arithmetic, bash runs subshells too.
#[test]
fn a_function_body_in_double_parentheses_is_arithmetic_in_bash() {
    assert_eq!(codes(Shell::Bash, "f() (( $1 > 2 )); f 1"), [0; 0]);
    assert_eq!(codes(Shell::Bash, "function f (( $1 > 2 )); f 1"), [0; 0]);
    assert_eq!(codes(Shell::Ksh, "f() (( $1 > 2 )); f 1"), [0; 0]);
    assert!(codes(Shell::Dash, "f() (( $1 > 2 )); f 1").contains(&2210));
    assert_eq!(codes(Shell::Bash, "f() ((echo $1); (echo)); f 1"), [2086]);
}

/// The shell runs the same with braces around the body. A loop need not run the commands in it, and
/// `$?` in the first test is the status from before the call.
#[test]
fn a_function_body_without_braces_gets_the_findings_of_one_with_them() {
    let with_and_without = |shell, body: &str| {
        let without = codes(shell, &format!("f()\n{body}\nf a"));
        let with = codes(shell, &format!("f() {{\n{body}\n}}\nf a"));
        assert_eq!(without, with, "{shell:?}: {body}");
        without
    };
    for body in [
        "for i in \"$@\"; do f; echo \"$i\"; done",
        "for i; do f | cat; echo \"$i\"; done",
        "if [ $? = 0 ]; then echo; fi",
        "if [ $? = 0 ] || [ \"$1\" ]; then echo; fi",
    ] {
        for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
            let codes = with_and_without(shell, body);
            assert!(
                !codes.contains(&2264) && !codes.contains(&2181),
                "{shell:?}: {body}: {codes:?}"
            );
        }
    }
    for body in [
        "for ((i = 0; i < $#; i++)); do f; done",
        "select i in \"$@\"; do f; echo \"$i\"; done",
        "[[ $? == 0 ]]",
        "(( $? == 0 ))",
    ] {
        let codes = with_and_without(Shell::Bash, body);
        assert!(
            !codes.contains(&2264) && !codes.contains(&2181),
            "{body}: {codes:?}"
        );
    }
    for body in [
        "while [ $? = 0 ]; do echo; done",
        "if [ \"$1\" ]; then [ $? = 0 ]; fi",
        "for i in \"$@\"; do echo \"$i\"; [ $? = 0 ]; done",
    ] {
        assert!(with_and_without(Shell::Bash, body).contains(&2181));
    }
    assert_eq!(codes(Shell::Bash, "f() { f; }; f"), [2264]);
    assert_eq!(codes(Shell::Bash, "f() ( f ); f"), [2264]);
}

/// Bash refuses each of these too. It takes the `if` as a body, and stops behind it.
#[test]
fn a_function_without_a_body_still_does_not_parse() {
    for script in ["f() echo", "f() [ a = b ]", "f() ! true"] {
        assert_eq!(codes(Shell::Bash, script), [1073, 1064, 1072], "{script}");
    }
    let body = "f() if true; then echo; fi";
    assert_eq!(codes(Shell::Bash, &format!("{body} foo")), [1070, 1141]);
    assert_eq!(codes(Shell::Bash, &format!("{body}\nif")), [1073, 1072]);
    // `coproc` takes a command there, and no function.
    for script in [
        "coproc f() if true; then echo; fi",
        "coproc f() [[ 1 ]]",
        "coproc f() (( (1) * 2 ))",
        "coproc function f if true; then echo; fi",
        "coproc function f (( (1) * 2 ))",
    ] {
        assert!(!is_analysed(Shell::Bash, script), "{script}");
    }
    let script = "coproc { f() if true; then echo; fi; }";
    assert!(is_analysed(Shell::Bash, script));
}

/// Bash takes braces around the commands of a loop. Dash does not.
#[test]
fn a_loop_in_braces_is_a_function_body_in_bash_only() {
    let script = "f() for i in 1; { echo; }";
    assert!(is_analysed(Shell::Bash, script));
    // dash says: expecting "do".
    assert_eq!(codes(Shell::Dash, script), [1009, 1073, 1058, 1072]);
    assert_eq!(codes(Shell::Sh, script), [1009, 1073, 1058, 1072]);
    // Another function inside the loop changes nothing for it.
    for (body, taken) in [("{ :; }", false), ("do :; done", true)] {
        let script = format!("f() for i in \"$(g() if true; then :; fi)\"; {body}");
        assert!(is_analysed(Shell::Bash, &script), "{script}");
        assert_eq!(is_analysed(Shell::Dash, &script), taken, "{script}");
        assert_eq!(is_analysed(Shell::Sh, &script), taken, "{script}");
    }
}

/// Dash refuses these loops at any depth in the body.
#[test]
fn a_loop_that_dash_refuses_is_an_error_deep_in_a_function_body() {
    for (body, bash) in [
        ("if :; then for i in 1; { :; }; fi", true),
        ("while :; do for i in 1; { :; }; done", true),
        ("until :; do for i in 1\n{ :; }; done", true),
        ("case a in a) for i in 1; { :; } ;; esac", true),
        ("for j in 1; do for i in 1; { :; }; done", true),
        ("for j in \"$(for i in 1; { :; })\"; do :; done", true),
        ("if :; then { for i in 1; { :; }; }; fi", true),
        ("if :; then (for i in 1; { :; }); fi", true),
        ("if :; then echo \"$(for i in 1; { :; })\"; fi", true),
        ("if :; then echo \"`for i in 1; { :; }`\"; fi", true),
        ("if :; then g() { for i in 1; { :; }; }; fi", true),
        ("if :; then for ((; ; )); { :; }; fi", true),
        ("if :; then for ((; ; )); do :; done; fi", true),
        ("if :; then select i in 1; do :; done; fi", true),
        ("if :; then while :; { :; }; fi", false),
    ] {
        let script = format!("f() {body}");
        assert_eq!(is_analysed(Shell::Bash, &script), bash, "{script}");
        assert_eq!(is_analysed(Shell::Ksh, &script), bash, "{script}");
        for shell in [Shell::Dash, Shell::Sh, Shell::BusyboxSh] {
            assert!(!is_analysed(shell, &script), "{script}");
        }
    }
    for body in [
        "if :; then for i in 1; do :; done; fi",
        "if :; then echo \"$(for i in 1; do :; done)\"; fi",
        "if :; then { :; }; fi",
    ] {
        for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
            assert!(is_analysed(shell, &format!("f() {body}")), "{body}");
        }
    }
}

/// Dash has none of these keywords. Each is the name of a command or a function there.
#[test]
fn a_split_word_is_no_keyword_in_a_shell_that_lacks_it() {
    for script in [
        "sel\\\nect a b",
        "sel\\\nect ;",
        "co\\\nproc ;",
        "fun\\\nction a b",
        "function\\\n () { :; }",
    ] {
        for shell in [Shell::Dash, Shell::Sh] {
            assert_eq!(codes(shell, script), [0; 0], "{shell:?}: {script}");
        }
    }
}

/// Each reading of a body reads those inside it, so two of them per level would take 2^40 steps.
#[test]
fn a_function_body_in_parentheses_is_read_once_per_reading() {
    for (open, command) in [
        ("function f (( $(", "echo 1"),
        ("function f (( $(", "echo 1; if"),
        ("f() (( $(", "echo 1; if"),
    ] {
        let script = format!("{}{command}{}", open.repeat(40), ") ))".repeat(40));
        assert_eq!(is_analysed(Shell::Bash, &script), command == "echo 1");
    }
}

/// Bash and dash take the operator from the expansion.
#[test]
fn a_test_can_take_its_operator_from_an_expansion() {
    for script in [
        "[ 1 $1 0 ]",
        "[ 1 \"$1\" 0 ]",
        "[ \"$(version)\" \"$@\" ]",
        "[ $1 x ]",
        "[ $1 /bin ]",
        "[ ! -$1 \"$2\" ]",
        "[ \"$1\" \"$2\" x -a -n \"$3\" ]",
        "if [ $# $1 0 ] && [ 1 ]; then echo; fi",
    ] {
        for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
            assert!(is_analysed(shell, script), "{shell:?}: {script}");
        }
    }
    let script = "a=$1; o=$2; [ $a $o 0 ]";
    assert_eq!(codes(Shell::Bash, script), [2086, 2086]);
}

/// `[` is an ordinary command, so a redirection can stand anywhere among its words.
#[test]
fn a_test_can_have_a_redirection_between_its_brackets() {
    for script in [
        "[ \"$1\" -gt 0 2>/dev/null ]",
        "[ \"$1\" -gt 2>/dev/null 0 ]",
        "[ \"$1\" 2>/dev/null -gt 0 ]",
        "[ 2>/dev/null \"$1\" -gt 0 ]",
        "[ ! 2>/dev/null -e \"$1\" ]",
        "[ \"$1\" -gt 0 >/dev/null 2>&1 ]",
        "[ \"$1\" -gt 0 2>/dev/null -a \"$2\" -gt 0 ]",
        "[ -t 0 <&3 ] || [ -t 1 >&2 ]",
        "[ \"$1\" = x &>/dev/null ]",
        "[ \"$1\" = x {fd}>/dev/null ]",
        "[ \"$1\" = x <<< y ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
    }
    let script = "if [ $1 -gt 0 2>/dev/null ]; then echo $1; fi";
    for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
        assert_eq!(codes(shell, script), [2086, 2086], "{shell:?}");
    }
    // The checks see the redirection.
    let script = "[ \"$1\" -gt 0 2>$f ]; [ \"$1\" -gt 0 2>&1 >/dev/null ]";
    assert_eq!(codes(Shell::Bash, script), [2154, 2086, 2069]);
    // The outer test has one redirection. The other is that of the inner test.
    let script = "[ \"$( [ 2>&1 \"$1\" \"$2\" \"$3\" ] )\" ] >/dev/null";
    assert_eq!(codes(Shell::Bash, script), [0; 0]);
    // A name can't start with a digit, so `{1}` is a word.
    assert!(is_analysed(Shell::Bash, "[ {1}>/dev/null ]"));
}

/// Every shell opens the file `2` here, and tests nothing: a digit right before the `>` is a
/// descriptor.
#[test]
fn a_digit_before_a_redirection_is_no_operand_of_a_test() {
    assert_eq!(codes(Shell::Bash, "[ 1>2 ]"), [2212, 2210]);
    assert_eq!(codes(Shell::Bash, "[ 2>/dev/null ]"), [2212]);
    assert_eq!(codes(Shell::Bash, "[ \"$1\" > 2 ]"), [2071]);
    assert_eq!(codes(Shell::Bash, "[ \"$1\" > \"$2\" ]"), [2073]);
}

/// A `!` with nothing to negate is a word, and the test succeeds.
#[test]
fn a_test_of_an_exclamation_mark_is_valid() {
    for script in [
        "[ ! ]",
        "[ '!' ]",
        "[ \\! ]",
        "[ ! 2>/dev/null ]",
        "[ ! >/dev/null ]",
        "[ ! >/dev/null 2>&1 ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
        assert_eq!(codes(Shell::Bash, script), [2078], "{script}");
    }
    for (script, comparison) in [("[ a > b ]", 2073), ("[ 1 > 2 ]", 2071)] {
        assert_eq!(codes(Shell::Bash, script), [comparison, 2050], "{script}");
    }
}

/// `[` fails without its bracket, also where the error goes to `/dev/null`. Bash refuses the
/// redirection in `[[ .. ]]`, and has no use for a `!` behind `-a`.
#[test]
fn a_malformed_test_with_a_redirection_still_does_not_parse() {
    for script in [
        "[ \"$1\" -gt 0 2>/dev/null",
        "if [ \"$1\" -gt 0 2>/dev/null; then echo; fi",
        "[ \"$1\" -gt 0 2>/dev/null]",
        "[ \"$1\" -gt 0 2> ]",
        "[ \"$1\" -gt 0 2>/dev/null 1 ]",
        "[ \"$1\" -gt 2>/dev/null ]",
        "[ grep x file 2>/dev/null ]",
        "[[ \"$1\" -gt 0 2>/dev/null ]]",
        "[ -e \"$1\" -a ! ]",
        "[ !]",
        "[[ ! ]]",
    ] {
        assert!(!is_analysed(Shell::Bash, script), "{script}");
    }
}

/// Executed, bash says that it can only return from a function or a sourced script, and goes on.
/// Sourced, it returns. The other shells end the script at the `return`.
#[test]
fn bash_goes_on_after_a_return_that_has_nothing_to_return_from() {
    let is_unreachable = |script: &str| codes_as(None, script).contains(&2317);
    for script in [
        "#!/bin/bash\nreturn 1 2>/dev/null || exit 1",
        "# shellcheck shell=bash\nreturn 1 2>/dev/null || exit 1",
        "#!/bin/bash\n{ return 1 2>/dev/null; } || builtin exit 1",
        "#!/bin/bash\nx=1 return 1 2>/dev/null || exit 1",
        "#!/bin/bash\nif ! return 0 2>/dev/null; then exit 0; fi",
        "#!/bin/bash\nreturn 1\necho executed",
    ] {
        assert!(!is_unreachable(script), "{script}");
    }
    for script in [
        "#!/bin/dash\nreturn 1 2>/dev/null || exit 1",
        "#!/bin/ksh\nreturn 1 2>/dev/null || exit 1",
        "#!/bin/bash\nf() { return 1 || exit 1; }; f",
        "#!/bin/bash\nf() { { return 1; }; echo; }; f",
        "#!/usr/bin/env bats\n@test x { return 1; echo; }",
        // Sourced or executed, nothing gets here.
        "#!/bin/bash\nreturn 0 2>/dev/null || exit 0\necho",
        "#!/bin/bash\nx=1 return 0 2>/dev/null || exit 0\necho",
        "#!/bin/bash\nreturn 0 && echo",
        // Without a shebang, the file is there to be sourced.
        "# shellcheck shell=bash\nreturn 1\necho",
    ] {
        assert!(is_unreachable(script), "{script}");
    }
}

/// Every shell goes on with the script after a `return` in the file that it sources.
#[test]
fn a_return_in_a_sourced_file_does_not_end_the_script() {
    let places = |script: &str, sourced: &str| -> Vec<(i64, i64)> {
        let spec = CheckSpec {
            script: format!("{script}\n"),
            ..CheckSpec::default()
        };
        let files = MockSystem::new(&[("./lib.sh", sourced)]);
        check_script_as(Rc::new(files), &spec, None)
            .comments
            .iter()
            .map(|comment| (comment.start.line, comment.comment.code))
            .collect()
    };
    for shell in ["sh", "bash", "dash", "ksh"] {
        let script = |rest: &str| format!("#!/bin/{shell}\n{rest}");
        let main = script(". ./lib.sh\necho \"$a\"\nf() { echo; }\nf");
        assert_eq!(places(&main, "a=1\nreturn 0\na=2\n"), []);
        // What comes after the file still gets its warnings.
        let unquoted = script(". ./lib.sh\necho $b");
        assert_eq!(places(&unquoted, "return 0\n"), [(3, 2154), (3, 2086)]);
        // The function returns, not the file.
        let function = script("f() {\n. ./lib.sh\nreturn 1\necho\n}\nf\necho");
        assert_eq!(places(&function, "return 0\n"), [(5, 2317)]);
        // `exit` ends the script from the file too.
        let main = script(". ./lib.sh\necho");
        assert_eq!(places(&main, "exit 1\n"), [(3, 2317)]);
        // The value from before the `return` counts, and the one from behind it does not.
        let value = script(". ./lib.sh\necho $a");
        assert_eq!(places(&value, "a=1\nreturn 0\na='1 2'\n"), []);
        assert_eq!(places(&value, "a='1 2'\nreturn 0\na=1\n"), [(3, 2086)]);
    }
}

/// Bash refuses the operator in `[[ .. ]]`. The other tests fail, whatever the expansions hold in
/// a script that means them, and `[ grep $1 file ]` is a command between brackets.
#[test]
fn a_test_without_a_place_for_its_operator_still_does_not_parse() {
    for script in [
        "[[ 1 $1 0 ]]",
        "[ $1 eq 0 ]",
        "[ $1 $2 0 1 ]",
        "[ $1 $2 0 ] x",
        "[ -f $1 $2 ]",
        "[ grep $1 file ]",
        "[ $1/file $2 ]",
        "[ $1 $2 0",
        "[$1 $2 0 ]",
    ] {
        assert!(!is_analysed(Shell::Bash, script), "{script}");
    }
}

/// For bash only a whole word `]]` or `]` ends a test, and `-foo` is a word where an operator is behind it.
#[test]
fn a_test_can_have_words_that_look_like_its_end_or_an_operator() {
    for script in [
        "[[ $1 == ]]x ]]",
        "[[ $1 == ]x ]]",
        "[[ $1 == ]\\\n]x ]]",
        "[[ $1 == ]]\"x\" ]]",
        "[[ $1 == ]]$2 ]]",
        "[[ $1 ==\\\n ]]x && $2 ]]",
        "[[ ]]x == \"$1\" ]]",
        "[[ -n ]]$1 ]]",
        "[[ ! ]]$1 || (]x == \"$1\") ]]",
        "if [[ ]]$1 ]]; then echo; fi",
        "[[ -y == ]]x ]]",
        "[[ $1 == ]]#x ]]",
        "[[ ]#x == \"$1\" ]]",
        "[[ -foo == \"$1\" ]]",
        "[[ ! -foo =~ ^$1 ]]",
        "[[ -foo -ef ]x ]]",
        "[ $1 == ]x ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
    }
    let script = "x=$1; [[ -foo == ]]x ]]; echo $x";
    assert_eq!(codes(Shell::Bash, script), [2050, 2086]);
}

/// The `]` behind the substitution belongs to `echo`.
#[test]
fn a_bracket_outside_a_substitution_does_not_end_the_test_in_it() {
    for script in [
        "echo $( [ ] ) ]",
        "echo $( [ $1 ] ) ]",
        "( [ $1 ] ) && echo ]",
        "[ $1 = ] -o $1 = $(echo a; echo b) ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
        assert!(is_analysed(Shell::Dash, script), "{script}");
    }
}

/// The parenthesis is the text that `$1` stands for.
#[test]
fn a_parenthesis_in_an_expansion_does_not_end_the_test() {
    for script in [
        "[ a] != ${1:-)} ]",
        "[ $1 = ] -o a = ${1:-)} ]",
        "[ $1 = ] -o a = `echo ')'` ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
        assert!(is_analysed(Shell::Dash, script), "{script}");
    }
}

/// The file of a redirection is no argument of `[`.
#[test]
fn a_file_with_the_name_of_a_bracket_does_not_end_the_test() {
    for script in [
        "[ $1 ! ] 2> \"]\"",
        "[ ! ] 2> \"]\"",
        "[ ] 2> \"]\"",
        "[ $1 ] < \"]\"",
        "[ $1 = ] ] 2> \"]\"",
        "[ $1 = ] 2>&1 ]",
        "[ $1 = ] 2> x ]",
        "[ a] = a] > - ]",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
        assert!(is_analysed(Shell::Dash, script), "{script}");
    }
}

/// The second backslash is text, so the line feed ends the command.
#[test]
fn a_bracket_on_the_line_below_two_backslashes_closes_no_test() {
    assert!(!is_analysed(Shell::Bash, "[ $1 = x \\\\\n]"));
}

/// Bash refuses each of these but the last one. Upstream's errors stay for all.
#[test]
fn a_test_with_such_a_word_in_another_place_still_does_not_parse() {
    for script in [
        "[[ $1 == ]]x",
        "[[ $1 ]]x ]]",
        "[[ $1 == ]]#x",
        "[[ ]]x $1 ]]",
        "[[ ]]x\n ]]",
        "[[ -n\n]]x ]]",
        "[[ $1 -n ]]x ]]",
        "[[ -y ]]x ]]",
        "[[ -e == $1 ]]",
        "[[ -y ==\n$1 ]]",
    ] {
        assert!(!is_analysed(Shell::Bash, script), "{script}");
    }
    assert!(!is_analysed(Shell::Dash, "[[ $1 == ]]x ]]"));
    assert!(is_analysed(Shell::Ksh, "[[ $1 == ]]x ]]"));
}

/// Bash gives each of these its value.
#[test]
fn an_expansion_can_name_the_variable_of_an_arithmetic_command() {
    for script in [
        "((${1}_list[2]=3))",
        "((${1}[2]=(3)+1))",
        "((a${1}=3))",
        "((a${1}[2]++))",
        "echo \"$((${1}_list[2] + 1))\"",
        "let \"${1}_list[2]=3\"",
    ] {
        assert!(is_analysed(Shell::Bash, script), "{script}");
        let codes = codes(Shell::Bash, script);
        assert!(
            codes.iter().all(|code| *code == 2219),
            "{script}: {codes:?}"
        );
    }
    // The index is read, and an index that is no expression is an error.
    let script = "((${1}_list[missing]=3))";
    assert_eq!(codes(Shell::Bash, script), [2154]);
    assert!(!is_analysed(Shell::Bash, "((${1}_list[(]=3))"));
    // Bash takes one index.
    assert!(is_analysed(Shell::Bash, "((${1}[1]=3))"));
    assert!(codes(Shell::Bash, "((${1}[1][2]=3))").contains(&1105));
    assert!(codes(Shell::Bash, "((${1}[1]a[2]=3))").contains(&1105));
}

/// Bash and dash read `a ? b = 1 : c` as `a ? (b = 1) : c`. Only bash has the comma.
#[test]
fn the_middle_of_a_conditional_expression_takes_an_assignment() {
    for script in [
        "echo \"$((1 ? a = 2 : 3)) $a\"",
        "echo \"$((1 ? a += 2 : 3)) $a\"",
        "echo \"$((1 ? 1 ? a = 2 : 3 : 4)) $a\"",
    ] {
        for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
            assert_eq!(codes(shell, script), [0; 0], "{shell:?}: {script}");
        }
    }
    let script = "((1 ? 3, a = 2 : 4)); echo \"$a\"";
    assert_eq!(codes(Shell::Bash, script), [0; 0]);
    assert!(codes(Shell::Dash, "echo \"$((1 ? 3, 4 : 5))\"").contains(&1102));
    let script = "a=1; ((a < 0 ? a = 0 : (a > 3 && (a = 3)))); echo \"$a\"";
    assert_eq!(codes(Shell::Bash, script), [0; 0]);
    // Both refuse an assignment to the whole expression.
    for script in [
        "echo \"$((1 ? a = 2 : b = 3)) $a\"",
        "echo \"$((1 ? 1 ? a = 2 : b = 3 : 4)) $a\"",
        "echo \"$((1 ? 2 : 1 ? a = 2 : b = 3)) $a\"",
    ] {
        for shell in [Shell::Bash, Shell::Dash, Shell::Sh] {
            let codes = codes(shell, script);
            assert!(
                codes.contains(&9004) && !codes.contains(&1102),
                "{shell:?}: {script}"
            );
        }
    }
}

/// Neither shell runs any of these.
#[test]
fn the_middle_of_a_conditional_expression_assigns_only_to_a_variable() {
    let is_read = |shell, operand: &str| {
        let codes = codes(shell, &format!(": \"$((1 ? {operand} = 4 : 5))\""));
        !codes
            .iter()
            .any(|code| [1072, 1102, 3054, 9004].contains(code))
    };
    let both = [Shell::Bash, Shell::Dash, Shell::Sh];
    for operand in [
        "(2 + 3)",
        "(a)",
        "5",
        "5a",
        "2 + a",
        "-a",
        "!a",
        "++a",
        "a++",
        "a == b",
        "a || b",
        "a = 5",
        "a = 2 + b",
        "$((2))",
        "$#",
        "$?",
        "$!",
        "$!5",
        "$?a",
        "${#a}",
        "${#1}",
        "${#?}",
        "${##}",
        "5${a}",
        "2 + $a",
        "3, (a)",
        "a = 1, 5",
    ] {
        for shell in both {
            assert!(!is_read(shell, operand), "{shell:?}: {operand}");
        }
    }
    for operand in [
        "a", "$a", "${a}", "${a}b", "$1", "$(b)", "`b`", "a = b", "a = $b",
        // `$!` is empty where the shell started no background command.
        "$!a", "${!}a", // The operator gives these a name.
        "${#:+a}", "${#+a}", "${?:+a}",
    ] {
        for shell in both {
            assert!(is_read(shell, operand), "{shell:?}: {operand}");
        }
    }
    assert!(is_read(Shell::Bash, "b${a}") && is_read(Shell::Dash, "b${a}"));
    // Dash has no arrays, no comma and no quotes there.
    for operand in [
        "a[1]",
        "${a}[1]",
        "\"$!\"a",
        "\"a\"",
        "\"$a\"",
        "$\"a\"",
        "\"\"a",
        "3, a",
        // White space before the name.
        "\" a\"",
        "\" \"a",
        "\" \"$a",
        "\"\t\n$a\"",
        "$!\" a\"",
    ] {
        assert!(is_read(Shell::Bash, operand), "{operand}");
        assert!(!is_read(Shell::Dash, operand), "{operand}");
    }
    assert!(is_read(Shell::Bash, "${a:-$b}"));
    for operand in [
        "\"5\"",
        "\" 5\"",
        "\" \"",
        "\" \"$#",
        "${#a[$b]}",
        "a[1][2]",
    ] {
        assert!(!is_read(Shell::Bash, operand), "{operand}");
    }
}

/// The lines, the columns and the codes of the findings.
fn places(shell: Shell, script: &str) -> Vec<(i64, i64, i64, i64, i64)> {
    let spec = CheckSpec {
        script: script.to_string(),
        ..CheckSpec::default()
    };
    let result = check_script_as(Rc::new(NoExternalSources), &spec, Some(shell.into()));
    let place = |finding: &PositionedComment| {
        let (start, end) = (&finding.start, &finding.end);
        let code = finding.comment.code;
        (start.line, start.column, end.line, end.column, code)
    };
    result.comments.iter().map(place).collect()
}

/// The shell reads a directive as a comment, so it can stand where no command follows. ShellCheck
/// ends the parse there. Each `@` becomes a directive, with the code that says it is in the wrong
/// place. A plain comment of the same length gives the other findings.
#[test]
fn a_directive_without_a_command_does_not_end_the_parse() {
    const DIRECTIVE: &str = "# shellcheck disable=SC2086";
    const COMMENT: &str = "# shellchec_ disable=SC2086";
    let both = [Shell::Dash, Shell::Bash].as_slice();
    let bash = [Shell::Bash].as_slice();
    for (shells, script, codes) in [
        // The places of issue 235.
        (both, "if a; then b\n@\nfi\necho $1\n", [1123].as_slice()),
        (both, "f() {\nb\n@\n}\nf\necho $1\n", &[1123]),
        (both, "echo $1\n@\n", &[1126]),
        (both, "case $1 in\n@\na) echo $1 ;;\nesac\n", &[1124]),
        (both, "for i in 1 2\n@\ndo echo $1 $i; done\n", &[1123]),
        (both, "f()\n@\n{ echo $1; }\nf\n", &[1123]),
        (bash, "time @\necho $1\n", &[1126]),
        // Behind a command, and between the parts of a list.
        (both, "echo $1 @\necho $1 >/dev/null @\n", &[1126, 1126]),
        (both, "echo $1 \\\n @\necho $1\n", &[1126]),
        (both, "{ a; } @\necho $1; @\n", &[1126, 1126]),
        (both, "a && @\necho $1 | @\nb\n", &[1126, 1126]),
        (bash, "builtin a @\neval $1 @\nexport b=$1 @\n", &[1126; 3]),
        (bash, "let x=$1 @\necho $x\n", &[1126]),
        (bash, "[[ $1 && @\n$2 ]] @\n", &[1126, 1126]),
        (
            bash,
            "((echo $1 @\necho $1 @\n) )\necho $1\n",
            &[1126, 1126],
        ),
        (bash, "x=$((echo $1 @\n) )\necho $x\n", &[1126]),
        (&[Shell::Dash], "((echo $1 @\n))\necho $1\n", &[1126]),
        // Behind the expression, and in a substitution in it.
        (bash, "if ((1 $1 2)) @\nthen a; fi\necho $1\n", &[1126]),
        (bash, "((1 $1 $(echo 1 @\n) ))\necho $1\n", &[1126]),
        (bash, "((1 $1 ${x:-$(echo 1 @\n)} ))\necho $1\n", &[1126]),
        // The attempt to read an expression fails in the backticks, and does not count.
        (
            bash,
            "f() ((cat <<'E' -\n`)`\nE\n) )\nf\necho $1 @\necho $1\n",
            &[1126],
        ),
        (both, "a= @\nb @\necho $a\n", &[1126, 1126]),
        (both, "x=1 @\rb\necho $1 $x\n", &[1126]),
        (both, "[ -n \"$1\" @\n]\necho $1\n", &[1126]),
        // Below a keyword and beside it.
        // The one beside `then` stands before a command.
        (both, "if a\n@\nthen @\necho \"$1\"\nfi @\n", &[1123, 1126]),
        (both, "if a; then b\n@\nfi @\necho $1\n", &[1123, 1126]),
        (bash, "select x @\ndo echo $x; done\n", &[1123]),
        // The end of a function is behind the comment.
        (both, "f() { b; } @\nexit 0\n", &[1126]),
        (bash, "coproc N ( a ) @\necho $1\n", &[1126]),
        // Several in a row, each with a warning.
        (both, "if a; then b\n@\n@\nfi\necho $1\n", &[1123, 1123]),
        (both, "x=$(a\n@\n)\necho $1 $x\n", &[1123]),
        (both, "echo `a \\`b @\\` c`\necho $1\n", &[1126]),
        (both, "trap 'a @' EXIT\necho $1\n", &[1126]),
        // The backslash in the comment above does not go on with this line.
        (both, "{ a # b\\\n@\n}\necho $1\n", &[1123]),
        (both, "{ echo a\\\\\n@\n}\necho $1\n", &[1123]),
    ] {
        for shell in shells {
            let with_a_comment = script.replace('@', COMMENT).replace('\r', "_");
            let with_a_comment = places(*shell, &with_a_comment);
            assert!(
                !with_a_comment.iter().any(|place| place.4 == 1072),
                "{shell:?}: {script}"
            );
            let mut found = places(*shell, &script.replace('@', DIRECTIVE));
            // A carriage return in a plain comment ends the parse.
            found.retain(|place| place.4 != 1017);
            let (in_the_wrong_place, rest): (Vec<_>, Vec<_>) = found
                .into_iter()
                .partition(|place| [1123, 1124, 1126].contains(&place.4));
            assert_eq!(rest, with_a_comment, "{shell:?}: {script}");
            let found: Vec<_> = in_the_wrong_place.iter().map(|place| place.4).collect();
            assert_eq!(found, codes, "{shell:?}: {script}");
        }
    }
}

/// ShellCheck takes each of these for a directive, also without a key.
#[test]
fn each_spelling_of_a_directive_can_stand_behind_a_command() {
    for directive in [
        "#shellcheck disable=SC2154",
        "#\u{a0}shellcheck disable=SC2154",
        "# shellcheck",
        "# shellcheckx disable=SC2154",
    ] {
        let script = format!("true {directive}\necho \"$a\"");
        assert_eq!(codes(Shell::Bash, &script), [1126, 2154], "{directive:?}");
    }
}

/// The `#` belongs to the word in front of the line continuation. The shell refuses these.
#[test]
fn a_hash_in_a_word_starts_no_directive() {
    for script in [
        "{ a; }\\\n# shellcheck disable=SC2086\nb",
        "[[ a ]]\\\n# shellcheck disable=SC2086\nb",
        "function f\\\n# shellcheck disable=SC2086\n{ a; }",
        "{ a; }\u{a0}# shellcheck disable=SC2086\nb",
    ] {
        let codes = codes(Shell::Bash, script);
        assert!(
            [1070, 1072].iter().any(|code| codes.contains(code)),
            "{script:?}: {codes:?}"
        );
    }
}

/// In an expression, the shell reads no comments. bash and ksh read one in both, and dash in the second.
#[test]
fn a_directive_in_an_expression_is_no_comment() {
    for (shells, script) in [
        (
            [Shell::Bash, Shell::Ksh].as_slice(),
            "((1 + 2 # shellcheck disable=SC2086\n))",
        ),
        (
            &[Shell::Bash, Shell::Dash, Shell::Ksh],
            "echo $((1 + 2 # shellcheck disable=SC2086\n))",
        ),
    ] {
        for shell in shells {
            let codes = codes(*shell, script);
            assert!(codes.contains(&1072), "{shell:?}: {script}: {codes:?}");
            assert!(!codes.contains(&1126), "{shell:?}: {script}: {codes:?}");
        }
    }
}

/// The shell takes a line continuation away before it looks for the parentheses of an expression. bash
/// does not between the two that end a `((..))`, and refuses the script for that. dash reads
/// commands in `((..))`.
#[test]
fn a_line_continuation_does_not_hide_an_expression() {
    const EXPRESSION: &str = "1 + 2 # shellcheck disable=SC2086";
    let closes_at_once = ["\n))", "\n)\\\n)", "\n)\\\n\\\n)"];
    let commands = [
        ("((", ""),
        ("(\\\n(", ""),
        ("(\\\n\\\n(", ""),
        ("if (\\\n(", "; then a; fi"),
        ("f() ((", ""),
        ("f() (\\\n(", ""),
        ("coproc (\\\n(", ""),
        ("trap '(\\\n(", "' EXIT"),
    ];
    let expansions = [
        ("echo $((", ""),
        ("echo $(\\\n(", ""),
        ("echo \"$(\\\n(", "\""),
        ("a[$(\\\n(", "]=1"),
        ("cat <<E\n$(\\\n(", "\nE"),
    ];
    let is_refused = |shell, script: &str| {
        let codes = codes(shell, script);
        // ShellCheck gives an SC1126 as well where it reads commands.
        codes.contains(&1072) && codes.contains(&1073)
    };
    for close in closes_at_once {
        for (open, end) in commands {
            let script = format!("{open}{EXPRESSION}{close}{end}");
            assert!(is_refused(Shell::Bash, &script), "{script}");
            assert!(!is_refused(Shell::Dash, &script), "{script}");
        }
        for (open, end) in expansions {
            let script = format!("{open}{EXPRESSION}{close}{end}");
            assert!(is_refused(Shell::Bash, &script), "{script}");
            assert!(is_refused(Shell::Dash, &script), "{script}");
        }
    }
    // The shell reads commands in each of these, as it does with a blank between the parentheses.
    for script in [
        "( \\\n(echo a # shellcheck disable=SC2086\n))",
        "((echo a # shellcheck disable=SC2086\n) \\\n)",
        "(\\\n(echo a # shellcheck disable=SC2086\n) )",
        "(\\\n(echo \\) # shellcheck disable=SC2086\n) )",
        "cat <(\\\n(echo a # shellcheck disable=SC2086\n))",
        "echo \"$(\\\n(1 + $(echo 2 # shellcheck disable=SC2086\n)))\"",
    ] {
        assert!(!is_refused(Shell::Bash, script), "{script}");
    }
}

/// A directive in the wrong place still counts as a comment with a carriage return in it, where
/// the script has another error. It does not in an expression.
#[test]
fn a_directive_with_a_carriage_return_is_no_comment_in_an_expression() {
    let directive = "# shellcheck disable=SC2086\rx";
    for script in [
        format!("((1 + 2\n{directive}\n))"),
        format!("echo $((1 + 2\n{directive}\n))"),
        format!("trap '((1 + 2\n{directive}\n))' EXIT"),
        format!("value=`((1 + 2\n{directive}\n))`; export value"),
    ] {
        let mut found = codes(Shell::Bash, &script);
        found.retain(|code| *code != 2006);
        assert_eq!(found, [1073, 1009, 1072], "{script}");
    }
    let apart = format!("((a\n{directive}\n) )");
    assert_eq!(codes(Shell::Bash, &apart), [1105, 1123, 1017]);
}

/// The shell counts the parentheses in a comment as well to find where `((` ends.
#[test]
fn parentheses_in_a_directive_count_for_an_expression() {
    let apart = "((a # shellcheck disable=SC2086 :)\n))\n";
    assert_eq!(codes(Shell::Bash, apart), [1105, 1126]);
    let expression = "((a # shellcheck disable=SC2086 ))\n) )\n";
    let found = codes(Shell::Bash, expression);
    assert!(found.contains(&1072) && !found.contains(&1126), "{found:?}");
}

/// ShellCheck ends this here document at the second `'a'b`, and reads the rest of its body as commands.
/// An expression that bash refuses is the only error in each script.
#[test]
fn an_error_in_an_expression_is_reported_next_to_a_here_document() {
    for body in ["echo $x", "if (", ")"] {
        let here_document = format!("cat <<'a'b\ntext\n'a'b\n{body}\nab");
        assert_eq!(codes(Shell::Bash, &here_document), [0; 0], "{body}");
        for expression in [
            "$((1 + 2 # shellcheck disable=SC2086\n))",
            "$((1 + 2\n# shellcheck disable=SC2086\rx\n))",
            "`echo $((1 + 2 # shellcheck disable=SC2086\n))`",
        ] {
            for script in [
                format!("echo {expression}"),
                format!("{here_document}\necho {expression}"),
                format!("echo {expression}\n{here_document}"),
                format!("v=$(\n{here_document}\necho {expression}\n)\necho \"$v\""),
            ] {
                let found = codes(Shell::Bash, &script);
                assert_eq!(found, [1073, 1009, 1072], "{script}");
            }
        }
    }
}

/// Bash has no function behind `coproc`, so the parentheses are a subshell or arithmetic.
#[test]
fn a_coprocess_can_be_in_parentheses() {
    for command in [
        "coproc N (echo $x)",
        "coproc N ( (:); echo $x )",
        "coproc N(echo $x)",
        "coproc N (( $x ))",
        "coproc (echo $x)",
        "coproc(\n echo $x\n)",
        "coproc (( $x ))",
    ] {
        let mut found = codes(Shell::Bash, &format!("{command} >f; wait"));
        found.retain(|code| *code != 2034);
        assert!(found.contains(&2154), "{command}: {found:?}");
        assert!(
            found.iter().all(|code| *code >= 2000),
            "{command}: {found:?}"
        );
    }
    for command in ["coproc ()", "coproc N (ls", "coproc N x (ls)"] {
        let found = codes(Shell::Bash, command);
        assert!(
            found.iter().any(|code| *code < 2000),
            "{command}: {found:?}"
        );
    }
}

/// bash reads commands where the parentheses of a `$((` close apart. dash reads an expression up to the
/// next `))`, and refuses a script without one.
#[test]
fn dash_reads_an_expression_in_each_expansion_with_two_parentheses() {
    for script in [
        "echo $((echo a # shellcheck disable=SC2086\n) )",
        "echo \"$(\\\n(echo a\n# shellcheck disable=SC2086\n)\n)\"",
        "echo $((1 + 2 # shellcheck disable=SC2086 :)\n))",
        "cat <<E\n$(( (1) # shellcheck disable=SC2086 )\n) \\\n)\nE",
    ] {
        for shell in [Shell::Sh, Shell::Dash, Shell::BusyboxSh] {
            let found = codes(shell, script);
            assert!(found.contains(&1072), "{shell:?}: {script}: {found:?}");
        }
        let found = codes(Shell::Bash, script);
        assert!(!found.contains(&1072), "{script}: {found:?}");
    }
    // These are commands in dash too.
    for script in [
        "((echo a # shellcheck disable=SC2086\n) )",
        "echo $( (echo a # shellcheck disable=SC2086\n))",
        "echo $((1 + $(echo 2 # shellcheck disable=SC2086\n)))",
    ] {
        let found = codes(Shell::Dash, script);
        assert!(!found.contains(&1072), "{script}: {found:?}");
    }
}

/// Each `$(..)` with the directive in it was looked at for each `$(..)` around it. This took over half a
/// minute.
#[test]
fn a_directive_deep_in_expansions_takes_no_longer() {
    let depth = 1000;
    let (open, close) = (": $(".repeat(depth), ")".repeat(depth));
    let script = format!("{open}a # shellcheck disable=SC2086\n{close}");
    let started = std::time::Instant::now();
    assert!(codes(Shell::Bash, &script).contains(&1126));
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
}

/// The text of a `trap` in `$'..'` has places of its own, which are those of other lines here.
#[test]
fn a_misplaced_directive_in_a_trap_changes_no_other_directive() {
    let script =
        "trap $'a\\n# shellcheck disable=SC2086' EXIT\n# shellcheck disable=SC2086\necho $1";
    assert_eq!(codes(Shell::Bash, script), [1126]);
    let index = "trap 'a[$(b # shellcheck disable=SC2086\n)]=2' EXIT";
    assert_eq!(codes(Shell::Bash, index), [1126]);
    // The second text is as long as the first, but has no directive.
    let two = "trap 'a # shellcheck disable=2' EXIT\ntrap '((a b))                 ' INT";
    assert_eq!(codes(Shell::Bash, two), [1126, 1105]);
}

/// A system that writes down what it is asked, and gives another text each time.
struct Changing {
    text: fn(usize, Option<bool>) -> String,
    read: RefCell<Vec<(Option<bool>, String)>>,
    found: Cell<usize>,
}

impl System for Changing {
    fn read_file(&self, external_sources: Option<bool>, file: &str) -> Result<String, String> {
        let mut read = self.read.borrow_mut();
        read.push((external_sources, file.to_string()));
        assert!(read.len() < 9, "the parser reads on and on: {read:?}");
        Ok((self.text)(read.len(), external_sources))
    }

    /// Another place each time, too.
    fn find_source(&self, _: &str, _: Option<bool>, paths: &[String], name: &str) -> String {
        self.found.set(self.found.get() + 1);
        format!("{}{name}.{}", paths.concat(), self.found.get())
    }
}

/// Bash and dash don't know the operators of the first list, and compare the texts of the second.
/// ShellCheck takes these for operators too.
#[test]
fn a_dash_of_a_word_processor_is_one_where_an_operator_belongs() {
    for (test, expected) in [
        ("[ \"$1\" –eq 1 ]", vec![1100]),
        ("[[ \"$1\" —eq 1 ]]", vec![1100]),
        ("[ –f \"$1\" ]", vec![1100]),
        ("[ ! ‐f \"$1\" ]", vec![1100]),
        ("[ \"$1\" −eq 1 ]", vec![1100]),
        ("[ -é \"$1\" ]", vec![2058]),
        ("[ \"$1\" -éq 1 ]", vec![2057]),
        ("[ – = \"$1\" ]", vec![]),
        ("[ -é = \"$1\" ]", vec![]),
        ("[ –f != \"$1\" ]", vec![]),
        ("[ \"$1\" = –f ]", vec![]),
        ("[[ -é || \"$1\" ]]", vec![2078]),
        ("[ — ]", vec![2078]),
        ("[ –f \\\n ]", vec![2078]),
        ("[[ –f \\\n\\\n ]]", vec![2078]),
        ("[ –f \\\n = \"$1\" ]", vec![]),
        ("[ –f \\\n \"$1\" ]", vec![1100]),
        ("[ –f \"=\" –f ]", vec![2050]),
        ("[ –f \\= \"$1\" ]", vec![]),
        ("[ \\( –f \\) ]", vec![2078]),
        ("[ –f 2>/dev/null ]", vec![2078]),
        ("[ –f = ]", vec![1100]),
        ("[ –f 2>/dev/null \"$1\" ]", vec![1100]),
    ] {
        assert_eq!(codes(Shell::Bash, test), expected, "{test}");
    }
    // The shell refuses the test, and what stands below it is still read.
    for (test, expected) in [
        ("[ \"$1\" –a \"$2\" ]", vec![1100, 2166]),
        ("[ \"$1\" —o \"$2\" ]", vec![1100, 2166]),
        ("[ \\( –f –f \\) ]", vec![1100]),
    ] {
        let mut expected = expected;
        expected.push(2086);
        assert_eq!(
            codes(Shell::Bash, &format!("{test}\necho $1")),
            expected,
            "{test}"
        );
    }
}

/// Each shell takes a word where no operator can stand for a text, whatever it looks like: bash,
/// dash, busybox, ksh93, mksh, yash and zsh agree on these, but that zsh has no `\<`.
#[test]
fn a_word_like_an_operator_is_a_text_where_none_belongs() {
    let words = ["-f", "-n", "-foo", "-é", "–f", "\\)", "foo", "\"$1\"", "!"];
    let tests = |left: &str, operator: &str| -> String {
        let forms = words.map(|right| {
            let test = format!("{left} {operator} {right}");
            format!(
                "[ {test} ]\n[ ! {test} ]\n[ \\( {test} \\) ]\n[ {test} -a \"$2\" ]\n\
                 [ {left} \\\n {operator} {right} 2>/dev/null ]\n"
            )
        });
        forms.concat()
    };
    for shell in [Shell::Bash, Shell::Dash, Shell::Ksh] {
        for left in &words[..8] {
            for operator in ["=", "!=", "\"=\"", "\\<", "-nt"] {
                let codes = codes(shell, &format!("{}echo $1", tests(left, operator)));
                let is_read = codes.last() == Some(&2086) && !codes.contains(&1100);
                assert!(is_read, "{shell:?} {left} {operator}");
            }
        }
    }
    let text_before_a = "[ -f -a \"$1\" ]";
    let regex = "[ -f =~ \"$1\" ]";
    assert!(is_analysed(Shell::Bash, text_before_a) && is_analysed(Shell::Ksh, regex));
    for (shell, test) in [
        (Shell::Dash, text_before_a),
        (Shell::BusyboxSh, text_before_a),
        (Shell::Bash, regex),
        (Shell::Dash, regex),
    ] {
        assert!(!is_analysed(shell, test), "{shell:?} {test}");
    }
}

/// `/etc/rc.common` of `OpenWrt` sources the script, and reads these variables.
#[test]
fn rc_common_reads_and_sets_variables_of_the_script() {
    for (shebang, expected) in [
        ("#!/bin/sh /etc/rc.common", vec![2034, 2154]),
        ("#! /bin/sh /etc/rc.common", vec![2034, 2154]),
        ("#!/bin/sh", vec![2034, 2034, 2034, 2154, 2154]),
    ] {
        let script =
            format!("{shebang}\nSTART=95\nUSE_PROCD=1\nNAME=x\necho \"$initscript\" \"$other\"\n");
        let mut found = codes(Shell::Sh, &script);
        found.retain(|code| [2034, 2154].contains(code));
        found.sort_unstable();
        assert_eq!(found, expected, "{shebang}");
    }
    // `START` is gone when the function or the subshell ends.
    for (command, warnings) in [
        ("start_service() { local START=95; }", 1),
        ("start_service() { local START; START=95; }", 1),
        ("start_service() { typeset START=95; }", 1),
        ("(START=95)", 1),
        ("start_service() { local x; }; START=95; echo \"$x\"", 0),
        (
            "start_service() { SERVICE_DAEMONIZE=1; service_start /bin/x; }",
            0,
        ),
    ] {
        let codes = codes(Shell::Sh, &format!("#!/bin/sh /etc/rc.common\n{command}\n"));
        let found = codes.iter().filter(|code| **code == 2034).count();
        assert_eq!(found, warnings, "{command}: {codes:?}");
    }
    // Bash makes a variable of the whole script with `-g`.
    for (command, warnings) in [
        ("declare -g START=95", 0),
        ("typeset -g START=95", 0),
        ("local -g START=95", 0),
        ("declare -g -i START=95", 0),
        ("declare -i START=95", 1),
        ("declare +g START=95", 1),
    ] {
        let script = format!("#!/bin/sh /etc/rc.common\nstart_service() {{ {command}; }}\n");
        let codes = codes(Shell::Bash, &script);
        let found = codes.iter().filter(|code| **code == 2034).count();
        assert_eq!(found, warnings, "{command}: {codes:?}");
    }
    let codes = codes(Shell::Sh, "#!/bin/sh /opt/rc.common\nSTART=95\n");
    assert!(codes.contains(&2034), "{codes:?}");
}

/// The codes, and what was read under which name.
fn codes_with_sources(
    script: &str,
    text: fn(usize, Option<bool>) -> String,
) -> (Vec<i64>, Vec<(Option<bool>, String)>) {
    let system = Rc::new(Changing {
        text,
        read: RefCell::default(),
        found: Cell::default(),
    });
    let spec = CheckSpec {
        script: format!("#!/bin/bash\n{script}\n"),
        check_sourced: true,
        ..CheckSpec::default()
    };
    let shared: Rc<dyn System> = Rc::<Changing>::clone(&system);
    let result = check_script_as(shared, &spec, None);
    let codes = result.comments.iter().map(|c| c.comment.code).collect();
    (codes, system.read.take())
}

/// The parser reads a script again behind a directive in the wrong place. A pipe has nothing to give then, and a file that changes each time can have
/// such a directive each time.
#[test]
fn a_sourced_file_is_read_once_in_a_check() {
    let first_only = |count, _: Option<bool>| ["", "value=1"][usize::from(count == 1)].to_string();
    let always_new = |count, _: Option<bool>| {
        format!("# {count}\n{{ a\n# shellcheck disable=SC2086\n}}\nvalue=1")
    };
    let misplaced = "{ echo \"$value\"\n# shellcheck disable=SC2086\n}";
    for (rest, codes) in [
        (misplaced.to_string(), [1123].as_slice()),
        (format!(". ./a.sh\n{misplaced}"), &[1123]),
        (format!("!\n{misplaced}\n)"), &[1123, 1089]),
    ] {
        for text in [first_only, always_new] {
            let (found, read) = codes_with_sources(&format!(". ./a.sh\n{rest}"), text);
            assert_eq!(read, [(None, "./a.sh.1".to_string())], "{rest:?}");
            let last = found.iter().copied().filter(|code| codes.contains(code));
            assert_eq!(last.collect::<Vec<_>>(), codes, "{rest:?}: {found:?}");
            assert!(!found.contains(&2154), "{rest:?}: {found:?}");
        }
    }
}

/// Which file a name stands for, and whether it can be read, depends on the directives. So the first
/// answer is not the one for the same name below other directives.
#[test]
fn each_directive_for_a_source_counts_in_each_pass() {
    let script = ". ./a.sh\n# shellcheck source-path=x\n. ./a.sh\n\
                  # shellcheck external-sources=false\n. ./a.sh\n{ a\n# shellcheck disable=2\n}";
    let (codes, read) = codes_with_sources(script, |_, _| String::new());
    let expected = [
        (None, "./a.sh.1".to_string()),
        (None, "x./a.sh.2".to_string()),
        (Some(false), "./a.sh.3".to_string()),
    ];
    assert_eq!((codes, read.as_slice()), (vec![1123], &expected[..]));
}

/// A file can have two texts in one check. A directive that is in the wrong place in the first one
/// can be in its proper place in the other.
#[test]
fn a_misplaced_directive_changes_no_other_text_of_a_file() {
    let text = |_, external_sources: Option<bool>| {
        let (command, end) = if external_sources.is_none() {
            ("{", "}      ")
        } else {
            (":", "echo $1")
        };
        format!("{command} a\n# shellcheck disable=SC2086\n{end}\n")
    };
    let script = ". ./a.sh\n# shellcheck external-sources=false\n. ./a.sh";
    let (codes, read) = codes_with_sources(script, text);
    assert_eq!(read.len(), 2, "{read:?}");
    assert_eq!(codes, [0; 0]);
}

/// Each shell passes these braces to `git`.
#[test]
fn the_braces_of_a_git_revision_are_meant() {
    for (word, warnings) in [
        ("HEAD^{tree}", 0),
        ("v1^{} HEAD^2^{commit}", 0),
        ("HEAD^{/fix}", 0),
        ("stash@{0} @{u}", 0),
        ("\"$1\"@{$2} \"$1\"@{${2}}", 0),
        ("$(git rev-parse HEAD^{tree})", 0),
        ("a{b}", 2),
        ("HEAD^{tree}}", 1),
        ("HEAD^{tree", 1),
        ("HEAD@{2 days ago}", 2),
        // With the argument `stash`, git gets `stash{0}` and `$@{0}`.
        ("$@{0}", 2),
        ("\\$@{0}", 0),
        ("`git rev-parse stash@{\\$n}`", 0),
    ] {
        let codes = codes(Shell::Sh, &format!("git show {word}"));
        let found = codes.iter().filter(|code| **code == 1083).count();
        assert_eq!(found, warnings, "{word}: {codes:?}");
    }
}

/// ShellCheck gives these findings too, but for a directive behind an assignment, which it takes for
/// a comment. It leaves out the tree of a file that it refuses.
#[test]
fn a_refused_sourced_file_is_reported() {
    let codes = |shell: &str, library: &'static str| {
        let spec = CheckSpec {
            script: format!("#!/bin/{shell}\n. ./a.sh\necho \"$value\"\n"),
            check_sourced: true,
            ..CheckSpec::default()
        };
        let system = MockSystem::new(&[("./a.sh", library)]);
        let result = check_script_as(Rc::new(system), &spec, None);
        let found = result.comments.iter().map(|c| c.comment.code);
        found.collect::<Vec<_>>()
    };
    for library in [
        "((1 + 2 # shellcheck disable=2\n))\nvalue=1\n",
        "(\\\n(1 + 2 # shellcheck disable=2\n))\nvalue=1\n",
        "f() ((1 + 2 # shellcheck disable=2\n))\nvalue=1\n",
        "((1 + 2\n# shellcheck disable=2\rx\n))\nvalue=1\n",
        "((a = 1)); ((x=1 # shellcheck disable=2\n))\nvalue=1\n",
    ] {
        assert_eq!(codes("bash", library), [1094, 2154], "{library:?}");
        // dash reads commands.
        assert!(!codes("sh", library).contains(&1094), "{library:?}");
    }
    for library in [
        "value=1; echo $((1 + 2 # shellcheck disable=2\n))\n",
        "value=1; cat <<E\n$((1 + 2 # shellcheck disable=2\n)\\\n)\nE\n",
        "value=1; a[$((1 + 2 # shellcheck disable=2\n))]=2\n",
        "value=1; a[$((x=1 # shellcheck disable=2\n))]=2\n",
        // An index that is no expression ends the parse of its file, and not of the script.
        "value=1; a[(]=1\n",
    ] {
        for shell in ["bash", "sh"] {
            assert_eq!(codes(shell, library), [1094, 2154], "{shell}: {library:?}");
        }
    }
    let with_a_comment = codes("bash", "value=1; ((1 + 2 # a comment\n))\n");
    let is_refused = |code| [1094, 2154].contains(code);
    assert!(!with_a_comment.iter().any(is_refused), "{with_a_comment:?}");
    // An error in backticks or in the argument of `trap` does not end the parse around it. It hides the
    // findings in there.
    for library in [
        "value=1; : `((1 + 2 # shellcheck disable=2\n))`\n",
        "value=1; trap '((1 + 2 # shellcheck disable=2\n))' EXIT\n",
    ] {
        assert_eq!(codes("bash", library), [0; 0], "{library:?}");
    }
}

/// A `disable=` of the script hides the end of the parse, and a directive in the wrong place changes
/// nothing about that.
#[test]
fn a_directive_can_disable_the_end_of_the_parse() {
    let without_a_directive =
        "# shellcheck disable=1072,1073,1009\n:\necho $((1 ? a = 2 : 3))\nif a; then";
    assert_eq!(codes(Shell::Bash, without_a_directive), [0; 0]);
    for (code, rest) in [(1089, ")"), (1070, "{ a; } b"), (1088, "echo a(b)")] {
        let script =
            |comment: &str| format!("# shellcheck disable={code}\n:\necho $1 # {comment}\n{rest}");
        let with_a_comment = codes(Shell::Bash, &script("a"));
        assert!(!with_a_comment.contains(&code), "{code}");
        let mut found = codes(Shell::Bash, &script("shellcheck disable=2"));
        assert!(found.contains(&1126), "{code}");
        found.retain(|code| *code != 1126);
        assert_eq!(found, with_a_comment, "{code}");
    }
}

/// What the shell refuses is still an error, and the directive does not become a command.
#[test]
fn a_directive_is_no_command() {
    for script in [
        "if a; then\n# shellcheck disable=SC2086\nfi\n",
        "{\n# shellcheck disable=SC2086\n}\n",
        "a && # shellcheck disable=SC2086\n",
        "a | # shellcheck disable=SC2086\n",
        "f() # shellcheck disable=SC2086\n",
    ] {
        for shell in [Shell::Dash, Shell::Bash] {
            assert!(codes(shell, script).contains(&1072), "{shell:?}: {script}");
        }
    }
}

/// Every shell sets `a` to nothing in each of these. Only in the second list can the next word
/// have been meant as its value.
#[test]
fn an_empty_assignment_before_another_gets_no_warning() {
    let warnings = |script: &str| {
        let codes = codes(Shell::Bash, script);
        codes.iter().filter(|&&code| code == 1007).count()
    };
    for script in [
        "a= b=",
        "a= b=1 c= d=\"$x\"",
        "f() { local a= b=C; }",
        "a= b=1 command",
        "a= \\\n  b=1",
        "a= b[1]=2",
        "a= b[$i]=2",
        "a= b+=2",
        "a= 2>/dev/null",
        "a= >file",
    ] {
        assert_eq!(warnings(script), 0, "{script}");
    }
    for script in [
        "a= value",
        "a= -x=1",
        "a= \"b=1\"",
        "a= $b=1",
        "a= 1b=2",
        "a= b[1]",
        "a= <(ls)",
        "a= command --set b=1",
        "a= b= command",
        "CDPATH= cd x",
        "a= '<<f'",
        "a= \"<<\"b=1",
        "a= <",
        "a= b=1; if",
    ] {
        assert_eq!(warnings(script), 1, "{script}");
    }
}

/// Bash prints `f`, and the name of the file.
#[test]
fn the_function_and_the_file_that_run_now_need_no_index() {
    for (script, warnings) in [
        ("f() { echo \"$FUNCNAME\"; }; f", 0),
        ("cd \"$(dirname \"${BASH_SOURCE}\")\" || exit", 0),
        ("echo \"$PIPESTATUS\"", 1),
        ("a=(b c); echo \"$a\"", 1),
        // Bash prints `one` alone.
        ("unset FUNCNAME; FUNCNAME=(one two); echo \"$FUNCNAME\"", 1),
    ] {
        let codes = codes(Shell::Bash, script);
        let found = codes.iter().filter(|code| **code == 2128).count();
        assert_eq!(found, warnings, "{script}: {codes:?}");
    }
    // An array like any other there.
    let codes = codes(Shell::Ksh, "BASH_SOURCE=(a b); echo \"$BASH_SOURCE\"");
    assert!(codes.contains(&2128), "{codes:?}");
}

/// The array of a function or a subshell is gone when that ends.
#[test]
fn an_array_is_one_in_its_own_scope_only() {
    let found = |shell, script: &str| {
        let mut codes = codes(shell, script);
        codes.retain(|code| [2128, 2178, 2179].contains(code));
        codes
    };
    for (script, expected) in [
        (
            "f() { local a=(1 2); }; g() { local a=x; echo \"$a\"; }",
            vec![],
        ),
        (
            "f() { local -a a; a=(1 2); }; g() { a=x; echo \"$a\"; }",
            vec![],
        ),
        ("f() { declare a=(1 2); }; a=x; a+=y; echo \"$a\"", vec![]),
        ("(a=(1 2)); a=x; echo \"$a\"", vec![]),
        ("f() { (a=(1 2)); a=x; echo \"$a\"; }", vec![]),
        ("a=(1 2); f() { local a=x; echo \"$a\"; }", vec![]),
        // Bash prints `1` alone for each of these.
        ("a=(1 2); f() { local a; a=x; }; f; echo \"$a\"", vec![2128]),
        ("a=(1 2); (a=(x y); unset a); echo \"$a\"", vec![2128]),
        ("f() { a=(1 2); }; f; echo \"$a\"", vec![2128]),
        ("f() { declare -g a=(1 2); }; f; echo \"$a\"", vec![2128]),
        ("f() { local a=(1 2); echo \"$a\"; }", vec![2128]),
        ("f() { local a=(1 2); (echo \"$a\"); }", vec![2128]),
        // It is still the array, with another first element.
        ("f() { local a=(1 2); local a=x; }", vec![2178]),
        ("f() { local a=(1 2); a=x; }", vec![2178]),
        ("f() { local a=(1 2); a+=x; }", vec![2179]),
        // A new variable that is an array by its flag or by the one that it takes the value of.
        ("a=x; f() { local -a a=x; echo \"$a\"; }", vec![2128]),
        ("f() { local -a a=x; }; a=x; echo \"$a\"", vec![]),
        (
            "a=(1 2); f() { local -I a=x; echo \"$a\"; }",
            vec![2178, 2128],
        ),
        ("a=(1 2); f() { declare -I a; echo \"$a\"; }", vec![2128]),
        (
            "shopt -s localvar_inherit; a=(1 2); f() { local a=x; echo \"$a\"; }",
            vec![2178, 2128],
        ),
        (
            "f() { local a=(1 2); local -a a+=x; echo \"$a\"; }",
            vec![2179, 2128],
        ),
        (
            "(shopt -s localvar_inherit); a=(1 2); f() { local a; a=x; echo \"$a\"; }",
            vec![],
        ),
        (
            "x=$(shopt -s localvar_inherit); a=(1 2); f() { local a; a=x; echo \"$a\"; }",
            vec![],
        ),
        // The variable of the script, behind the local one.
        (
            "f() { (a=(1 2); local a=(3 4); declare -g a=x); }; f",
            vec![2178],
        ),
        (
            "f() { local a=x; declare -g a=(1 2); echo \"$a\"; }; f",
            vec![],
        ),
        (
            "f() { local a=x; declare -g a=(1 2); }; f; echo \"$a\"",
            vec![2128],
        ),
        (
            "f() { local a=(3 4); declare -g a=x; echo \"${a[@]}\"; }; f; echo \"$a\"",
            vec![],
        ),
        (
            "f() { local a=x; (declare -g a=(1 2)); }; f; echo \"$a\"",
            vec![],
        ),
        (
            "f() { local a=x; (declare -g a=(1 2); declare -g a+=x); }; f; echo \"$a\"",
            vec![2179],
        ),
        (
            "(f() { local a=x; declare -g a=(1 2); }; f); a=x; echo \"$a\"",
            vec![],
        ),
    ] {
        assert_eq!(found(Shell::Bash, script), expected, "{script}");
    }
    // The `typeset` of ksh93 is for functions with the keyword.
    for (script, expected) in [
        ("function f { typeset a; a=(1 2); }; f; echo \"$a\"", vec![]),
        ("f() { typeset a; a=(1 2); }; f; echo \"$a\"", vec![2128]),
    ] {
        assert_eq!(found(Shell::Ksh, script), expected, "{script}");
    }
}

/// How the scripts use an array without an index.
fn array_warnings(script: &str) -> Vec<i64> {
    let codes = codes(Shell::Bash, script).into_iter();
    codes.filter(|c| matches!(c, 2128 | 2178 | 2179)).collect()
}

/// Each script ran in bash, with `declare -p a` in the place of the `echo`. The warnings say where
/// `a` is an array.
#[test]
fn an_array_is_one_on_the_paths_that_make_it_one() {
    for (script, expected) in [
        (
            "a=(1 2); f() { : <(local a=x); echo \"$a\"; }; f",
            vec![2128],
        ),
        (": <(a=(1 2)); a=x; echo \"$a\"", vec![]),
        (": >(a=(1 2)); a=x; echo \"$a\"", vec![]),
        ("f() { local a=x; : <(a=(1 2)); echo \"$a\"; }; f", vec![]),
        ("a=(1 2); f() { cat <(local a=x; echo \"$a\"); }; f", vec![]),
        ("a=(1 2); unset a; a=x; echo \"$a\"", vec![]),
        ("a=(1 2); unset -v a; a+=x; echo \"$a\"", vec![]),
        ("a=(1 2); f() { unset a; }; f; a=x; echo \"$a\"", vec![]),
        (
            "a=(1 2); f() { unset a; }; a=x; echo \"$a\"",
            vec![2178, 2128],
        ),
        (
            "if true; then a=(1 2); else a=x; fi; echo \"$a\"",
            vec![2128],
        ),
        (
            "case $# in 0) a=(1 2);; *) a=x;; esac; echo \"$a\"",
            vec![2128],
        ),
        ("for i in 1 2; do echo \"$a\"; a=(1 2); done", vec![2128]),
        (
            "for i in 1; do a=(1 2); unset a; done; a=x; echo \"$a\"",
            vec![],
        ),
        (
            "while true; do a=(1 2); break; done; echo \"$a\"",
            vec![2128],
        ),
        ("f() { echo \"$a\"; }; f; a=(1 2)", vec![]),
        ("f() { echo \"$a\"; }; a=(1 2); f", vec![2128]),
        (
            "f() { a=x; }; g() { local a=(1 2); f; echo \"$a\"; }; g",
            vec![2178, 2128],
        ),
        (
            "f() { a=(1 2); }; g() { local a; f; echo \"$a\"; }; g",
            vec![2128],
        ),
        (
            "f() { a=(1 2); }; g() { local a; f; }; g; a=x; echo \"$a\"",
            vec![],
        ),
        (
            "f() { unset a; }; g() { local a=(1 2); f; a=x; echo \"$a\"; }; g",
            vec![],
        ),
        ("a=(1 2); a=x f; echo \"$a\"", vec![2128]),
        ("a=(1 2); a=x; echo \"$a\"", vec![2178, 2128]),
        ("a=(1 2); a[0]=x; echo \"$a\"", vec![2128]),
        ("a[1]=x; echo \"$a\"", vec![2128]),
        ("a=x; a[1]=y; echo \"$a\"", vec![2128]),
        ("a=x; a+=(y); echo \"$a\"", vec![2128]),
        ("read -ra a <<< \"1 2\"; echo \"$a\"", vec![2128]),
        ("mapfile -t a <<< \"1\"; echo \"$a\"", vec![2128]),
        ("a=(1 2); read -r a <<< \"1 2\"; echo \"$a\"", vec![]),
        ("declare -A a; a[k]=v; echo \"$a\"", vec![2128]),
        ("a=(1 2); true | a=x; echo \"$a\"", vec![2178, 2128]),
        ("true | a=(1 2); a=x; echo \"$a\"", vec![]),
        ("shopt -s lastpipe; true | a=(1 2); echo \"$a\"", vec![2128]),
        ("a=(1 2); { a=x; } & echo \"$a\"", vec![2178, 2128]),
        ("f() { return; a=(1 2); }; f; a=x; echo \"$a\"", vec![]),
        ("a=(1 2); echo \"${a:0:1}\"", vec![]),
        ("a=(1 2); echo \"${a%2}\"", vec![]),
    ] {
        assert_eq!(array_warnings(script), expected, "{script}");
    }
    // Without the data flow, the order of the lines decides.
    let without = "# shellcheck extended-analysis=false\n";
    for (script, expected) in [
        ("a=x; echo \"$a\"; a=(1 2)", vec![]),
        ("a=(1 2); echo \"$a\"", vec![2128]),
        ("a=(1 2); f() { local a=x; echo \"$a\"; }", vec![]),
    ] {
        assert_eq!(
            array_warnings(&format!("{without}{script}")),
            expected,
            "{script}"
        );
    }
}

/// The option decides where the declaration runs. Each script ran in bash.
#[test]
fn a_local_variable_inherits_an_array_where_the_option_is_on() {
    for (script, expected) in [
        (
            "a=(1 2); shopt -s localvar_inherit; shopt -u localvar_inherit; f() { local a=x; echo \"$a\"; }; f",
            vec![],
        ),
        (
            "a=(1 2); f() { local a=x; echo \"$a\"; }; f; shopt -s localvar_inherit",
            vec![],
        ),
        (
            "a=(1 2); on() { shopt -s localvar_inherit; }; f() { local a=x; echo \"$a\"; }; f",
            vec![],
        ),
        (
            "a=(1 2); on() { shopt -s localvar_inherit; }; f() { local a=x; echo \"$a\"; }; on; f",
            vec![2178, 2128],
        ),
        (
            "a=(1 2); f() { (shopt -s localvar_inherit; local a=x; echo \"$a\"); }; f",
            vec![2178, 2128],
        ),
        (
            "a=(1 2); f() { (shopt -s localvar_inherit); local a=x; echo \"$a\"; }; f",
            vec![],
        ),
        (
            "a=(1 2); f() { : <(shopt -s localvar_inherit); local a=x; echo \"$a\"; }; f",
            vec![],
        ),
        (
            "a=(1 2); shopt -s localvar_inherit; f() { (shopt -u localvar_inherit; local a=x; echo \"$a\"); }; f",
            vec![],
        ),
        (
            "a=(1 2); shopt -s localvar_inherit nullglob; f() { local a=x; echo \"$a\"; }; f",
            vec![2178, 2128],
        ),
        (
            "a=(1 2); builtin shopt -s localvar_inherit; f() { local a=x; echo \"$a\"; }; f",
            vec![2178, 2128],
        ),
        (
            "a=(1 2); shopt localvar_inherit; f() { local a=x; echo \"$a\"; }; f",
            vec![],
        ),
        (
            "a=(1 2); if true; then shopt -s localvar_inherit; fi; f() { local a=x; echo \"$a\"; }; f",
            vec![2178, 2128],
        ),
        (
            "a=(1 2); shopt -s localvar_inherit; f() { local a=x; shopt -u localvar_inherit; local a; echo \"$a\"; }; f",
            vec![2178, 2128],
        ),
    ] {
        assert_eq!(array_warnings(script), expected, "{script}");
    }
}

/// Each shell runs the `echo`. ShellCheck stops at the test.
#[test]
fn a_test_that_is_wrong_does_not_hide_what_follows() {
    for (test, errors) in [
        ("[ a b ]", [1072, 1073].as_slice()),
        ("[ a = b", &[1072, 1073]),
        ("[ a = b]", &[1020, 1072, 1073]),
        ("[ -z ]", &[1019, 1072, 1073]),
        ("[-f a]", &[1020, 1035, 1072, 1073]),
        ("[*?]", &[1020, 1035, 1072, 1073]),
        ("[ = b ]", &[1072, 1073, 1108]),
        ("[ a == b\n]", &[1080]),
        ("[ a ] b", &[1140]),
        ("[ a ] ]", &[1140]),
        ("[ a ] -o [ b ]", &[1139]),
    ] {
        for shell in [Shell::Sh, Shell::Bash, Shell::Dash, Shell::Ksh] {
            for (before, after) in [("", "\n"), ("if ", "; then :; fi\n"), ("(", ")\n")] {
                let codes = codes(shell, &format!("{before}{test}{after}echo $x"));
                for code in errors.iter().chain(&[2086, 2154]) {
                    assert!(codes.contains(code), "{test}: {codes:?}");
                }
                for advice_on_a_name in [2211, 2276, 2283, 2284, 2288] {
                    assert!(!codes.contains(&advice_on_a_name), "{test}: {codes:?}");
                }
            }
        }
    }
}

/// Both `echo` get their warnings, and each test its own errors.
#[test]
fn every_wrong_test_in_a_script_has_its_errors() {
    let codes = codes(
        Shell::Bash,
        "[ a b ]\necho $x\n[ \"$([ c d ]; echo $y)\" = e f ]",
    );
    let times = |code| codes.iter().filter(|other| **other == code).count();
    assert_eq!([1072, 1073, 2154].map(times), [3, 3, 2], "{codes:?}");
}

/// The parser reads a test only at a plain `[`, so nothing else says what is wrong here.
#[test]
fn a_comparison_behind_a_quoted_bracket_is_still_reported() {
    for (script, warnings) in [("\"[\" = b ]", 1), ("\\[ = b ]", 1), ("[ = b ]", 0)] {
        let codes = codes(Shell::Bash, script);
        let found = codes.iter().filter(|code| **code == 2283).count();
        assert_eq!(found, warnings, "{script}: {codes:?}");
    }
}

/// The words are read twice: as a test and as a command.
#[test]
fn a_comment_on_a_word_of_a_wrong_test_comes_once() {
    for test in ["[ $10 ] b", "[ a b $10 ]", "[ $10 = a b ]"] {
        let script = format!("#!/bin/bash\n{test}\n");
        let parsed = rshellcheck_core::script::parser::parse_script_with("-", &script, false, None);
        let is_the_comment = |code: &i64| *code == 1037;
        let found = parsed.notes.iter().map(|note| note.code);
        assert_eq!(found.filter(is_the_comment).count(), 1, "{test}");
    }
}

#[test]
fn a_directive_on_a_wrong_test_does_not_hide_what_follows() {
    let script = "# shellcheck disable=SC1072,SC1073\n[ a b ]\necho $x";
    assert_eq!(codes(Shell::Bash, script), [2154, 2086]);
}

/// No shell runs the `echo` of these.
#[test]
fn a_test_that_no_command_can_be_still_ends_the_parse() {
    for test in [
        "[ a (b) ]",
        "[[ a b ]]",
        "[ a \"b ]",
        "[ a ] b (c)",
        "if[ a b ]",
    ] {
        let codes = codes(Shell::Bash, &format!("{test}\necho $1"));
        assert!(!codes.contains(&2086), "{test}: {codes:?}");
    }
    assert_eq!(codes(Shell::Bash, "[ a = b ]\necho $1"), [2050, 2086]);
}

/// Each level was read twice at the level around it.
#[test]
fn wrong_tests_inside_each_other_take_no_longer_than_others() {
    for (open, close) in [
        ("[ a \"$( ", " )\" ]"),
        ("[ a = b \"$( ", " )\" ]"),
        ("[ a ] \"$( ", " )\""),
    ] {
        let script = format!("{}[ a b ]{}", open.repeat(40), close.repeat(40));
        let codes = codes(Shell::Bash, &script);
        let errors = codes.iter().filter(|code| matches!(code, 1073 | 1140));
        assert_eq!(errors.count(), 41, "{open}");
    }
}

/// `find` runs a shell under any name and path, and `-o` binds each test of a name the same.
#[test]
fn find_knows_every_shell_and_every_test_of_a_name() {
    for shell in ["/bin/sh", "/usr/bin/env bash", "zsh", "busybox ash", "mksh"] {
        let script = format!("find . -exec {shell} -c 'rm {{}}' \\;");
        assert!(codes(Shell::Bash, &script).contains(&2156), "{script}");
        let script = format!("find . -exec {shell} -c 'rm \"$1\"' _ {{}} \\;");
        assert!(!codes(Shell::Bash, &script).contains(&2156), "{script}");
    }
    assert!(!codes(Shell::Bash, "find . -exec csharp -c 'rm {}' \\;").contains(&2156));
    for test in ["-name", "-path", "-ipath", "-lname", "-ilname", "-regex"] {
        let script = format!("find . {test} a -o {test} b -print");
        assert!(codes(Shell::Bash, &script).contains(&2146), "{script}");
        let script = format!("find . \\( {test} a -o {test} b \\) -print");
        assert!(!codes(Shell::Bash, &script).contains(&2146), "{script}");
    }
}

/// Each expression ran in the last version of each shell. `!` is where the shell refuses it.
#[test]
fn only_a_variable_can_be_assigned_to() {
    let shells = [
        Dialect::Bash,
        Dialect::Dash,
        Dialect::BusyboxSh,
        Dialect::Ksh,
        Dialect::Mksh,
        Dialect::Yash,
        Dialect::Bosh,
    ];
    for (expression, refused) in [
        ("2 = 3", "!!!!!!!"),
        ("a % 2 = 0", "!!!!!!!"),
        ("a ? a % 2 = 0 : 1", "!!!!!!!"),
        ("a ? 1 : b = 2", "!!!.!!."),
        ("a ? 1 : (b = 2)", "......."),
        ("a ? b = 2 : 1", "......."),
        ("(a) = 2", "!!!!..!"),
        ("a + b = 2", "!!!!!!."),
        ("! b = 2", "!!!!!!."),
        ("a++ = 2", "!!!!!!!"),
        ("a = 2 = 3", "!!!!!!!"),
        ("$# = 2", "!!!!!!!"),
        ("2$n = 2", "!!!!!!!"),
        ("$n = 2", "......."),
        ("x$n = 2", "......."),
        ("a = b = 2", "......."),
        ("a <= b", "......."),
    ] {
        for (shell, mark) in shells.iter().zip(refused.chars()) {
            let found = codes_as(Some(*shell), &format!("x=$(({expression})); echo \"$x\""));
            assert_eq!(
                found.contains(&9004),
                mark == '!',
                "{shell:?}: {expression}"
            );
            assert!(!found.contains(&1102), "{shell:?}: {expression}");
        }
    }
}

/// `${a.b}` is a variable of ksh93. The rest ran in 27 versions of the shells, and each refuses it.
#[test]
fn text_behind_a_name_is_no_expansion() {
    for bad in [
        "a b", "a ", "a;b", "a!", "a&b", "a|b", "a\"b\"", "1 b", "@ b", "!a b", "#a b", "a[0] b",
        "a.b",
    ] {
        let script = format!("a=1; b=2; echo \"${{{bad}}}\" \"$a$b\"\n");
        assert!(codes(Shell::Bash, &script).contains(&9005), "{script}");
    }
    for good in [
        "a", "a:-b c", "a#* }", "a/ /b", "a^^", "a@Q", "!a*", "!a@", "#a", "#", "a[0]", "a[@]:1",
        "a: -1", "@:1", "a:=;",
    ] {
        let script = format!("a=1; echo \"${{{good}}}\" \"$a\"\n");
        assert!(!codes(Shell::Bash, &script).contains(&9005), "{script}");
    }
    let indirection = codes(Shell::Bash, "a=1; n=1; echo \"${a_$n}\" \"$a\"");
    assert!(
        indirection.contains(&2082) && !indirection.contains(&9005),
        "{indirection:?}"
    );
    assert!(!codes(Shell::Ksh, "a=(b=1); echo \"${a.b}\"\n").contains(&9005));
}

/// Bash ends each with a syntax error.
#[test]
fn a_coprocess_is_no_function() {
    for script in [
        "coproc f() { a; }",
        "coproc function f { a; }",
        "coproc n f() { a; }",
    ] {
        assert!(codes(Shell::Bash, script).contains(&9003), "{script}");
    }
    for script in ["coproc f { a; }", "coproc { a; }", "coproc f (a)"] {
        assert!(!codes(Shell::Bash, script).contains(&9003), "{script}");
    }
}

/// The shell expands the redirection in each call, with the arguments of the call.
#[test]
fn a_function_reads_its_arguments_in_its_redirections() {
    assert!(codes(Shell::Bash, "f() { echo; } >\"$1\"\nf\n").contains(&2120));
    assert!(!codes(Shell::Bash, "f() { echo; } >\"$1\"\nf a\n").contains(&2120));
    assert!(!codes(Shell::Bash, "f() { echo; }\nf >\"$1\"\n").contains(&2120));
}

/// Bash prints the value of each variable, or sets it, through another name.
#[test]
fn a_variable_can_be_reached_by_its_name() {
    for script in [
        "f() { local -n r=$1; r=5; }; f x; echo \"$x\"",
        "f() { local -n r=$1; echo \"$r\"; }; y=3; f y",
        "x=1; declare -n r=x; echo \"$r\"",
        "xv=1; n=v; eval \"$n=\\$x$n\"; echo \"$v\"",
        "declare -n r=x; r=1; echo \"$x\"",
        "f() { local -n r=$1; r=(1 2); }; f a; echo \"${a[@]}\"",
        "f() { echo \"${!1}\"; }; v=2; f v",
        "f() { printf -v \"$1\" %s 5; }; f x; echo \"$x\"",
        "f() { read -r \"$1\"; }; f x; echo \"$x\"",
        "f() { : \"${!1:=5}\"; }; f x; echo \"$x\"",
        "f() { eval \"$1=5\"; }; f x; echo \"$x\"",
        "f() { g \"$1\"; }; g() { local -n r=$1; r=5; }; f x; echo \"$x\"",
        "f() { local -n r=$1; shift; local -n s=$1; r=$s; }; a=1; f b a; echo \"$b\"",
        "f() { printf -v \"$2\" %s \"$1\"; }; f a x; echo \"$x\"",
        "f() { local n=$2; local m=$n; printf -v \"$m\" 5; }; f a x; echo \"$x\"",
        "f() { local n; for n in \"$@\"; do printf -v \"$n\" 5; done; }; f a x; echo \"$x$a\"",
        "f() { local n=a; read -r n <<<\"$1\"; printf -v \"$n\" 5; }; f x; echo \"$x\"",
        "f() { printf -v \"$3\" 5; }; f \"$@\" x; echo \"$x\"",
        "f() { g a \"$1\"; }; g() { printf -v \"$2\" 5; }; f x; echo \"$x\"",
        "f() { g \"$@\"; }; g() { printf -v \"$2\" 5; }; f a x; echo \"$x\"",
        // The script itself shows the name.
        "f() { local n=x; printf -v \"$n\" 5; }; f; echo \"$x\"",
        "n=x; printf -v \"$n\" 5; echo \"$x\"",
        "n=x; f() { printf -v \"$n\" 5; }; f; echo \"$x\"",
        "f() { printf -v \"$1\" 5; }; n=x; f \"$n\"; echo \"$x\"",
        "for n in x y; do printf -v \"$n\" 5; done; echo \"$x$y\"",
        "names=(x y); for n in \"${names[@]}\"; do printf -v \"$n\" 5; done; echo \"$x$y\"",
        "n=x; x=1; echo \"${!n}\"",
        "f() { local n=; g \"$1\"; printf -v \"$n\" 5; }; g() { n=$1; }; f x; echo \"$x\"",
        "declare -n r=x; declare -n s=r; s=1; echo \"$x\"",
        "declare -n r; x=1; r=x; echo \"$r\"",
        "f() { local -n r; r=$1; echo \"$r\"; }; x=1; f x",
        "x=1; y=1; declare -n r; for r in x y; do echo \"$r\"; done",
        "declare -n r=a; for r in x y; do r=1; done; echo \"$x$y\"",
        "declare -n r; if [ $# = 0 ]; then r=x; else r=y; fi; r=5; echo \"$x$y\"",
        "declare -n r; r=x; r=5; unset -n r; declare -n r; r=y; r=5; echo \"$x$y\"",
        "f() { local -n r; g; r=5; }; g() { r=x; }; f; echo \"$x\"",
        "declare -n r=x; r=y; printf -v \"$r\" 5; echo \"$y\"",
        "f() { echo \"${!1}\"; }; a=(1 2); f \"a[@]\"",
        "f() { local -n r=$1; read -r r; }; f x; echo \"$x\"",
        "f() { local -n r=$1; g r; }; g() { printf -v \"$1\" 5; }; f x; echo \"$x\"",
    ] {
        let found = codes(Shell::Bash, script);
        assert!(
            !found.contains(&2034) && !found.contains(&2154),
            "{script}: {found:?}"
        );
    }
    for (script, code) in [
        ("f() { local -n r=$1; }; f x", 2034),
        // A declaration neither reads nor sets the variable.
        ("declare -n r=x; echo \"$x\"", 2154),
        // Only the first word is a name.
        ("declare -n r; r=x; r=y; echo \"$y\"", 2154),
        (
            "f() { local -n r=$1; r=y; }; g() { local -n r; r=$1; }; f x; echo \"$y\"",
            2154,
        ),
        (
            "f() { local -n r=$1; echo \"$r\"; }; f x; echo \"$x\"",
            2154,
        ),
        ("f() { local -n r=$1; r=5; }; x=1; f x", 2034),
        ("declare -n r=x; declare -n r=y", 2034),
        // The function always sets the same variable.
        (
            "f() { local n=x; printf -v \"$n\" 5; }; f y; echo \"$x$y\"",
            2154,
        ),
        ("n=x; f() { printf -v \"$n\" 5; }; f y; echo \"$x$y\"", 2154),
        // Reading a variable sets nothing, and setting it reads nothing.
        ("f() { echo \"${!1}\"; }; f x; echo \"$x\"", 2154),
        ("f() { echo \"${!1:-a}\"; }; f x; echo \"$x\"", 2154),
        ("f() { printf -v \"$1\" %s 5; }; x=1; f x", 2034),
        ("f() { read -r \"$1\"; }; x=1; f x", 2034),
        ("f() { echo \"$1\"; }; v=2; f v", 2034),
        (
            "f() { local -n r=$1; unused=1; r=1; }; f x; echo \"$x\"",
            2034,
        ),
        ("f() { local -n r=$1; r=1; }; f x; echo \"$y\"", 2154),
        // The other arguments are no names.
        (
            "f() { printf -v \"$1\" %s \"$2\"; }; f x y; echo \"$x$y\"",
            2154,
        ),
        (
            "f() { local n=$1; printf -v \"$n\" %s \"$2\"; }; f x y; echo \"$x$y\"",
            2154,
        ),
        (
            "f() { g \"$2\" \"$1\"; }; g() { printf -v \"$2\" 5; }; f x y; echo \"$x$y\"",
            2154,
        ),
        (
            "f() { local -n r=$1; echo \"$r$2\"; }; x=1; y=1; f x y",
            2034,
        ),
        (
            "f() { read -rp \"$1\" answer; echo \"$answer\"; }; f x; echo \"$x\"",
            2154,
        ),
    ] {
        assert!(codes(Shell::Bash, script).contains(&code), "{script}");
    }
}

/// Bash sets the variable that the whole text names.
#[test]
fn a_name_can_have_text_around_it() {
    for script in [
        "f() { printf -v \"${1}_a\" 5; }; f x; echo \"$x_a\"",
        "f() { local n=a_$1; printf -v \"${n}_b\" 5; }; f x; echo \"$a_x_b\"",
        "f() { eval \"$1_a=5\"; }; f x; echo \"$x_a\"",
        "f() { eval \"${1}_a=\\$$2\"; }; y=1; f x y; echo \"$x_a$y\"",
        "f() { local c=\"export $1=5\"; eval \"$c\"; }; f x; echo \"$x\"",
        "f() { printf -v \"$1_$2\" 5; }; f a b; echo \"$a_b\"",
        "f() { declare -g \"$1=5\"; }; f x; echo \"$x\"",
        "f() { declare -g \"$1=$#\"; }; f x; echo \"$x\"",
        "f() { declare -g \"$1=$((1 + 1))\"; }; f x; echo \"$x\"",
        "f() { printf -v \"$1$#\" 5; }; f x; echo \"$x1\"",
        "f() { declare -g \"$1 5\"; }; f x=5; echo \"$x\"",
        "f() { declare -g \"$1\"; }; f x=5; echo \"$x\"",
        "f() { printf -v \"$1[0]\" 5; }; f x; echo \"${x[0]}\"",
        "for n in {x,y}_a; do printf -v \"$n\" 5; done; echo \"$x_a$y_a\"",
        "for n in {1..3}; do printf -v \"x$n\" 5; done; echo \"$x1$x2\"",
        "for n in {a..c}; do printf -v \"x$n\" 5; done; echo \"$xa$xb\"",
        "f() { local n=; printf -v \"${n}x\" 5; }; f; echo \"$x\"",
        "f() { local n=x; g; printf -v \"$n\" 5; }; g() { n=y; }; f; echo \"$y\"",
        "f() { local n=; g; printf -v \"$n\" 5; }; g() { h; }; h() { n=y; }; f; echo \"$y\"",
        "f() { local n=x; g; }; g() { printf -v \"$n\" 5; }; f; echo \"$x\"",
        "f() { local n=${1:-x}; printf -v \"$n\" 5; }; f y; echo \"$y\"",
        "n=x; eval \"echo; $n=5\"; echo \"$x\"",
        "n=x; eval \"$n=5 y$n=6\"; echo \"$x$yx\"",
        "b=5; n=b; eval \"a=\\$$n\"; echo \"$a\"",
        "n=x; eval \"read -r $n\" <<<5; echo \"$x\"",
        "n=x; eval \"printf -v $n 5\"; echo \"$x\"",
        "n=x; eval \": \\${$n:=5}\"; echo \"$x\"",
        "n=x; eval \"(($n = 5))\"; echo \"$x\"",
        "n=x; eval \"local=1 $n=5\"; echo \"$x\"",
        "c='x=1; y=2'; eval \"$c\"; echo \"$x$y\"",
        "n=x; (printf -v \"$n\" 5; echo \"$x\")",
        "g() { echo \"$x\"; }; n=x; (printf -v \"$n\" 5; g)",
        "f() { printf -v \"$1\" 5; }; (f x; echo \"$x\")",
        "f() { printf -v \"$1\" 5; }; y=$(f x); f x; echo \"$x$y\"",
        "f() (g x; echo \"$x\"); g() { printf -v \"$1\" 5; }; f",
        "f() { set -e \"$2\"; printf -v \"$1\" 5; }; f x y; echo \"$y\"",
        "f() { set - \"$2\"; printf -v \"$1\" 5; }; f x y; echo \"$y\"",
    ] {
        let found = codes(Shell::Bash, script);
        assert!(!found.contains(&2154), "{script}: {found:?}");
    }
    for script in [
        "f() { printf -v \"${1}_a\" 5; }; f x; echo \"$x_a$x\"",
        "f() { eval \"$1_a=5\"; }; f x; echo \"$x_a$x\"",
        // The function has an `n` of its own.
        "n=a; f() { local n=; printf -v \"${n}x\" 5; }; f; echo \"$x$ax\"",
        "f() { local n=x; g; printf -v \"$n\" 5; }; g() { local n=y; }; f; echo \"$x$y\"",
        "f() { local n=x; printf -v \"$n\" 5; }; g() { n=y; }; g; f; echo \"$x$y\"",
        "f() { printf -v \"$1$2\" 5; }; f a b; f c d; echo \"$ab$cd$ad\"",
        "for n in {1..3}; do printf -v \"x$n\" 5; done; echo \"$x1$x_a\"",
        "f() { printf -v \"$1$#\" 5; }; f x; echo \"$x1$x_a\"",
        // The code only reads the variable, or has its name as a text.
        "f() { local v; eval \"v=\\$$1\"; echo \"$v\"; }; f x; echo \"$x\"",
        "n=x; eval \"echo \\${$n}\"; echo \"$x\"",
        "n=x; eval \"echo $n\"; echo \"$x\"",
        "n=x; eval \"printf %s $n\"; echo \"$x\"",
        "n=x; eval \"y=$n\"; echo \"$x\"",
        // A subshell keeps the variable.
        "n=x; y=$(printf -v \"$n\" 5); echo \"$x$y\"",
        "n=x; true | printf -v \"$n\" 5; echo \"$x\"",
        "n=x; cat <(printf -v \"$n\" 5); echo \"$x\"",
        "f() { printf -v \"$1\" 5; }; y=$(f x); echo \"$x$y\"",
        "(declare -n r; r=x; r=5); echo \"$x\"",
        "f() { set -e; printf -v \"$1\" 5; }; f x y; echo \"$x$y\"",
        "f() { set +eo pipefail; printf -v \"$1\" 5; }; f x y; echo \"$x$y\"",
        "n=x; echo \"$x\"; (printf -v \"$n\" 5; echo \"$x\")",
        "n=x; (printf -v \"$n\" 5; echo \"$x\"); echo \"$x\"",
    ] {
        assert!(codes(Shell::Bash, script).contains(&2154), "{script}");
    }
}

/// An option of `set` gives a function no arguments.
#[test]
fn only_other_words_than_the_options_of_set_are_arguments() {
    let lacks_arguments = |set: &str| {
        codes(Shell::Bash, &format!("f() {{ {set}; echo \"$1\"; }}\nf")).contains(&2120)
    };
    for set in [
        "set -e",
        "set +e",
        "set -eo pipefail",
        "set +o pipefail",
        "set -",
        "set +",
    ] {
        assert!(lacks_arguments(set), "{set}");
    }
    for set in [
        "set x",
        "set -- -x",
        "set -e x",
        "set -o pipefail x",
        "set - x",
        "set $x",
    ] {
        assert!(!lacks_arguments(set), "{set}");
    }
}

/// Bash runs each of the first, where a `]` or `]]` of its own still comes. It misses that one in the
/// others.
#[test]
fn a_word_in_a_test_can_end_with_brackets() {
    let is_refused = |test: &str| {
        let found = codes(Shell::Bash, &format!("if {test}; then echo; fi"));
        found.contains(&1072)
    };
    for test in [
        "[[ a[b[0]] -gt 1 ]]",
        "[[ 1 -lt a[b[0]] ]]",
        "[[ -v a[b[0]] ]]",
        "[[ a[b[$i]] -gt 1 ]]",
        "[[ a[m[k]] -gt 1 ]]",
        "[[ a[b[0]]+1 -gt 1 ]]",
        "[[ a[b[c[0]]] -gt 1 ]]",
        "[[ $x = [a]] ]]",
        "[[ $x = a] ]]",
        "[[ $x = a]] ]]",
        "[[ a] = $x ]]",
        "[[ a]] = $x ]]",
        "[[ a] == a] && ( x ) ]]",
        "[[ a] == a] &&( x ) ]]",
        "[[ a] == b ||( x ) ]]",
        "[[ a] != <(:) ]]",
        "[[ ( a] == a] ) || ( x && y ) ]]",
        "[[ $x = [[:alpha:]] ]]",
        "[[ $x = b[[:alpha:]] ]]",
        "[[ $x = b[[:alpha:]]] ]]",
        "[[ $x == *[[] ]]",
        "[[ $x == *[]] ]]",
        "[[ $x == *[]a] ]]",
        "[[ $x = \"$y\"] ]]",
        "[ a[b[0]] = x ]",
        "[ $x = a] ]",
        "[ a] = $x ]",
        "[ $x = [a]] ]",
        "[ $x = \"$y\"] ]",
        "[[ $x = a] && $y = \"]]\" ]]",
    ] {
        assert!(!is_refused(test), "{test}");
    }
    for test in [
        "[[ -n $x]]",
        "[[ $x = b]]",
        "[[ $x = a[0]]]",
        "[[ $x = b]] && [[ $y = c ]]",
        "[ \"$x\" = b]",
        "[ \"$x\" = b] && [ $y = c ]",
        "[ -n $x]",
        "[[ $x = b]] || echo \" ]] \"",
        "[ $x = b] # ]",
    ] {
        assert!(is_refused(test), "{test}");
    }
}

/// Bash reads the `#!` line of a sourced file as a comment.
#[test]
fn the_shebang_of_a_sourced_file_sets_no_options() {
    let codes = |script: &str, sourced: &str| -> Vec<i64> {
        let spec = CheckSpec {
            script: format!("#!/bin/bash\n{script}\n"),
            ..CheckSpec::default()
        };
        let files = MockSystem::new(&[("./lib.sh", sourced)]);
        check_script_as(Rc::new(files), &spec, None)
            .comments
            .iter()
            .map(|comment| comment.comment.code)
            .collect()
    };
    let monitor = "shopt -s lastpipe; . ./lib.sh; echo a | read -r x; echo \"$x\"";
    assert!(!codes(monitor, "#!/bin/bash -m\n:\n").contains(&2031));
    assert!(codes(monitor, "#!/bin/bash\nset -m\n").contains(&2031));
    // Without `set -e` the script goes on in the wrong directory.
    let errexit = ". ./lib.sh; cd /a; rm b";
    assert!(codes(errexit, "#!/bin/bash -e\n:\n").contains(&2164));
    assert!(!codes(errexit, "#!/bin/bash\nset -e\n").contains(&2164));
    let noglob = ". ./lib.sh; a='*'; echo $a";
    assert!(codes(noglob, "#!/bin/bash -f\n:\n").contains(&2086));
}

/// Dash and busybox stop at the `[` with a syntax error.
#[test]
fn an_array_in_an_expression_is_reported_where_the_shell_has_none() {
    for script in ["echo \"$((a[1] + 1))\"", "x=$((a[1] = 4)); echo \"$x\""] {
        for shell in [Shell::Sh, Shell::Dash, Shell::BusyboxSh] {
            assert!(codes(shell, script).contains(&3054), "{shell:?}: {script}");
        }
        assert!(!codes(Shell::Bash, script).contains(&3054), "{script}");
    }
}

/// Each caller has another variable `a`.
#[test]
fn a_function_sees_the_variable_of_each_caller() {
    let counts = |script: &str, code| {
        let found = codes(Shell::Bash, script);
        found.into_iter().filter(|found| *found == code).count()
    };
    for (script, code, count) in [
        (
            "f() { a=${b[0]}; }\ng() { a=(); f; }\nh() { local a; f; }\ng; h; echo \"${a[@]}\"\n",
            2178,
            1,
        ),
        (
            "f() { echo \"$a\"; }\nh() { local a=1; f; }\na=(1 2); f; h\n",
            2128,
            1,
        ),
        (
            "f() { echo \"$a\"; }\nh() { local a=(1); f; echo \"${a[@]}\"; }\na=1; f; h\n",
            2128,
            1,
        ),
        (
            "f() { echo \"$a\"; }\nh() { local a=(1); echo \"${a[@]}\"; }\na=1; f; h\n",
            2128,
            0,
        ),
        // With an `exit` in a function.
        (
            "f() { [ -n \"$1\" ] || exit; echo \"$a\"; }\nh() { local a=1; f 1; }\na=(1 2); f 1; h\n",
            2128,
            1,
        ),
        // The `local a` of `f` is another variable again.
        (
            "f() { local a=1; echo \"$a\"; }\nh() { local a=2; f; echo \"$a\"; }\na=(1 2); f; h; echo \"${a[@]}\"\n",
            2178,
            0,
        ),
        // Both are numbers.
        (
            "f() { echo $a; }\nh() { local a=1; f; }\na=2; f; h\n",
            2086,
            0,
        ),
        (
            "f() { echo $a; }\nh() { local a=1; f; }\na='x y'; f; h\n",
            2086,
            1,
        ),
    ] {
        assert_eq!(counts(script, code), count, "{script}");
    }
}

/// Bash names the `{1,`, and the `;` behind it is not wrong.
#[test]
fn an_open_brace_list_stops_the_parser_behind_its_last_element() {
    for (list, column) in [("{1,", 18), ("{,", 17), ("{a,b", 19), ("{n}", 17)] {
        let spec = CheckSpec {
            script: format!("for ((i=0; i<{list}; i++)); do echo; done\n"),
            ..CheckSpec::default()
        };
        let bash = Some(Dialect::from(Shell::Bash));
        let comments = check_script_as(Rc::new(NoExternalSources), &spec, bash).comments;
        let stop = comments.iter().find(|found| found.comment.code == 1072);
        assert_eq!(stop.map(|found| found.start.column), Some(column), "{list}");
    }
}

/// zsh, ksh and yash print 0 for the first and 3 for the second.
#[test]
fn a_division_of_whole_numbers_loses_the_rest_also_in_zsh() {
    for (script, is_reported) in [
        ("echo $((6 / 8 * 4))", true),
        ("echo $((6.0 / 8 * 4))", false),
        ("echo $((6 / 8. * 4))", false),
        ("echo $((${#PWD} / (2 + 1) * 4))", true),
        ("typeset -i n=6; echo $((n / 8 * 4))", true),
        ("n=6.0; echo $((n / 8 * 4))", false),
        ("echo $(($1 / 8 * 4))", false),
    ] {
        for dialect in [Dialect::Zsh, Dialect::Ksh] {
            let codes = codes_as(Some(dialect), script);
            assert_eq!(codes.contains(&2017), is_reported, "{dialect:?}: {script}");
        }
    }
}

/// Also without the flow of the values, which has its own list.
#[test]
fn the_file_that_runs_now_is_the_first_element() {
    for extended_analysis in [None, Some(ExtendedAnalysisMode::None)] {
        let spec = CheckSpec {
            script: "#!/bin/bash\necho \"$BASH_SOURCE $FUNCNAME\"\necho \"$BASH_VERSINFO\"\n"
                .into(),
            extended_analysis,
            ..CheckSpec::default()
        };
        let result = check_script_as(Rc::new(NoExternalSources), &spec, None);
        let places = result.comments.iter().map(|comment| {
            let place = &comment.start;
            (comment.comment.code, place.line)
        });
        assert_eq!(places.collect::<Vec<_>>(), [(2128, 3)]);
    }
}

#[test]
fn a_shell_without_a_command_does_not_get_it_from_a_function_that_cannot_run() {
    for (script, code, is_reported) in [
        ("shopt() { :; }; shopt -s x", 3044, false),
        ("shopt() { :; }; command shopt -s x", 3044, true),
        ("exec -c echo hi", 3038, true),
        ("exec -c ls", 3038, true),
        ("exec echo hi", 3038, false),
        ("jobs --lp", 3045, true),
        ("jobs -lp", 3045, false),
    ] {
        let codes = codes(Shell::Dash, script);
        assert_eq!(codes.contains(&code), is_reported, "{script}: {codes:?}");
    }
}

/// zsh runs the second group of a function before a `return` or an `exit` in the first one leaves
/// it. Outside of a function, `exit` leaves at once.
#[test]
fn an_always_group_runs_before_the_function_ends() {
    for (script, unreachable) in [
        ("f() { { return; } always { echo a; }; }; f; echo b", 0),
        ("f() { { exit; } always { echo a; }; }; f", 0),
        (
            "f() { { { exit; } always { echo a; }; echo b; } always { echo c; }; }; f",
            1,
        ),
        ("f() { { return; } always { echo a; }; echo b; }; f", 1),
        (
            "f() { { [ -e x ] && return; } always { echo a; }; echo b; }; f",
            0,
        ),
        ("{ exit; } always { echo a; }; echo b", 1),
        ("{ (exit); } always { echo a; }; echo b", 0),
    ] {
        let codes = codes_as(Some(Dialect::Zsh), script);
        let found = codes.iter().filter(|code| **code == 2317).count();
        assert_eq!(found, unreachable, "{script}: {codes:?}");
    }
    let value_after = |script: &str| codes_as(Some(Dialect::Zsh), script).contains(&2170);
    assert!(value_after(
        "f() { { x=1; return; } always { x=a; }; }; f; [ $x -eq x ]"
    ));
    // The second group of the outer block runs too.
    let nested = "f() { { { exit; } always { a; }; b; } always { [ -e c ]; echo $?; }; }; f";
    assert!(codes_as(Some(Dialect::Zsh), nested).contains(&2319));
}

#[test]
fn a_here_document_in_a_trap_has_its_place_in_the_script() {
    use rshellcheck_core::interface::Position as FilePosition;
    use rshellcheck_core::script::parser::ParseSpec;
    use rshellcheck_core::script::parser::parse_script_detailed;
    for (script, word, text) in [
        ("trap 'cat <<E\nx\nE\n' EXIT\n", "E", "x\nE"),
        ("trap \"cat <<\\$E\nx\n\\$E\n\" EXIT\n", "\\$E", "x\n\\$E"),
        ("echo \"`cat <<\\\\E\nx\nE\n`\"\n", "\\\\E", "x\nE"),
        ("cat <<E\nx\nE\n", "E", "x\nE"),
        ("cat <<''\nx\n\n", "''", "x\n"),
    ] {
        let spec = ParseSpec {
            script: script.into(),
            ..ParseSpec::default()
        };
        let parsed = parse_script_detailed(&spec);
        let [document] = &parsed.here_documents[..] else {
            panic!("{script}: {:?}", parsed.here_documents);
        };
        let at = |place: &FilePosition| {
            let number = |one_based: i64| usize::try_from(one_based - 1).unwrap();
            let lines_before = script.split_inclusive('\n').take(number(place.line));
            lines_before.map(str::len).sum::<usize>() + number(place.column)
        };
        for ((start, end), expected) in [(&document.word, word), (&document.text, text)] {
            assert_eq!(&script[at(start)..at(end)], expected, "{script}");
        }
        assert!(document.has_end_token, "{script}");
    }
    let spec = ParseSpec {
        script: "cat <<''\n".into(),
        ..ParseSpec::default()
    };
    assert!(!parse_script_detailed(&spec).here_documents[0].has_end_token);

    let documents = |script: &str| {
        let spec = ParseSpec {
            script: script.into(),
            ..ParseSpec::default()
        };
        parse_script_detailed(&spec).here_documents
    };
    // The text of the trap has no places of its own, and both documents are there.
    let both = documents("trap $'cat <<A\\nx\\nA\\ncat <<B\\ny\\nB\\n' EXIT\n");
    let ends: Vec<_> = both.iter().map(|document| &document.end_token).collect();
    assert_eq!(ends, ["A", "B"]);
    // Each trap in the trap starts on a first line of its own.
    let both = documents(
        "trap $'trap $\\'a\\\\ncat <<A\\\\nx\\\\nA\\\\n\\' INT; trap $\\'a\\\\ncat <<B\\\\ny\\\\nB\\\\n\\' TERM' EXIT\n",
    );
    let ends: Vec<_> = both.iter().map(|document| &document.end_token).collect();
    assert_eq!(ends, ["A", "B"]);
    // The parser reads an index twice.
    assert_eq!(documents("a[$(cat <<E\n1\nE\n)]=x\n").len(), 1);
    assert_eq!(documents("let $(cat <<E\n1\nE\n)\n").len(), 1);
    assert_eq!(documents("let \"a[$(cat <<E\n1\nE\n)]=7\"\n").len(), 1);
    // The parser finds this one in the second reading, when the quotes are gone.
    assert_eq!(documents("let 'a[$(cat <<E\n1\nE\n)]=7'\n").len(), 1);
    // The comment makes it read the word again.
    assert_eq!(documents("let $(cat <<E\n1\nE\n) # c\n").len(), 1);
    // The parser stops in the text of the first one.
    let both = documents("cat <<A <<'B'\n$(( \nA\n");
    let ends: Vec<_> = both.iter().map(|document| &document.end_token).collect();
    assert_eq!(ends, ["A", "B"]);
    // The end token of the shell, also where the parser never comes to the text.
    let open = documents("cat <<'a'b $(\n");
    assert_eq!(open[0].end_token, "ab");
    // It also reads the text of backticks on its own, here one that it refuses.
    assert_eq!(documents("`<<F $((l\n`\n").len(), 1);
    // A document without text starts where it ends.
    let empty = &documents("echo `cat <<E\\\n`\n")[0].text;
    assert_eq!(
        (empty.0.line, empty.0.column),
        (empty.1.line, empty.1.column)
    );
}

/// ksh93 refuses a script with one of the first four, also where it never runs them.
#[test]
fn ksh_has_no_case_modification() {
    for (expansion, expected) in [
        ("${a^}", 1),
        ("${a,,}", 1),
        ("${a[1]^^b}", 1),
        ("${a[b[0]]^}", 1),
        ("${@^}", 1),
        ("${a#^}", 0),
        // The `]` and the `^` are a part of the text behind `:-`.
        ("${a[0]:-x]^}", 0),
        ("${a[0]:-\nx]^}", 0),
        ("${a/b/c}", 0),
        ("${!a}", 0),
    ] {
        let mut found = codes(Shell::Ksh, &format!("echo \"{expansion}\""));
        found.retain(|code| (3001..=3099).contains(code));
        assert_eq!(found.len(), expected, "{expansion}: {found:?}");
        assert!(found.iter().all(|code| *code == 3059), "{expansion}");
    }
}

/// bash, ksh and mksh leave the other elements of `a` as they are. zsh, osh and yash replace it.
#[test]
fn an_array_stays_one_when_a_command_writes_its_first_element() {
    for (script, in_bash, in_osh) in [
        ("a=(1 2); read -r a; echo \"$a\"", &[][..], &[][..]),
        ("a=(1 2); read -r a; a+=b; echo \"$a\"", &[2179], &[]),
        ("a=(1 2); read -r a; a=b; echo \"$a\"", &[2178], &[]),
        ("a=(1 2); read -r a; a+=(b); echo \"$a\"", &[2128], &[2128]),
        ("a=(1 2); a=5; echo \"$a\"", &[2178, 2128], &[2178]),
        ("a=(1 2); printf -v a 5; echo \"$a\"; a+=6", &[2179], &[]),
    ] {
        for (dialect, expected) in [(Dialect::Bash, in_bash), (Dialect::Osh, in_osh)] {
            let mut found = codes_as(Some(dialect), script);
            found.retain(|code| [2128, 2178, 2179].contains(code));
            assert_eq!(found, expected, "{dialect:?}: {script}");
        }
    }
}

/// Before `local a`, a function writes to the `a` of the function that called it. After it, to its
/// own.
#[test]
fn a_function_writes_to_the_variable_of_its_caller_until_it_has_its_own() {
    let outer = "outer() { local a=old; inner; echo \"$a\"; }";
    for (inner, expected) in [
        ("a=(1 2); local a", &[2128][..]),
        ("a=(1 2); local a=3; a=4", &[2128]),
        ("local a=3; a=4", &[]),
        ("local a=(1 2)", &[]),
        ("local a; a=(1 2)", &[]),
        ("a=(1 2)", &[2128]),
        ("(a=(1 2))", &[]),
        ("deeper; local a=3", &[2128]),
        ("local a; deeper", &[]),
    ] {
        let script = format!("{outer}; inner() {{ {inner}; }}; deeper() {{ a=(1 2); }}; outer");
        let mut found = codes_as(Some(Dialect::Bash), &script);
        found.retain(|code| [2128, 2178, 2179].contains(code));
        // The assignment of an array to a variable that holds text is no mistake.
        assert_eq!(found, expected, "{script}");
    }
}

/// Without the data flow, an array of a subshell or a function ends with it all the same.
#[test]
fn an_array_ends_with_its_scope_without_the_data_flow() {
    for (script, expected) in [
        ("a=text; (a=(1 2)); echo \"$a\"", false),
        ("a=text; f() { local a=(1 2); }; f; echo \"$a\"", false),
        ("a=(1 2); f() { local a=text; echo \"$a\"; }; f", false),
        ("a=(1 2); f() { local a=text; }; f; echo \"$a\"", true),
        ("a=(1 2); (a=(3)); echo \"$a\"", true),
        ("f() { a=(1 2); }; f; echo \"$a\"", true),
        ("f() { (local a=x); a=(1 2); }; f; echo \"$a\"", true),
        ("f() { local a=(1 2); (local a=x); echo \"$a\"; }; f", true),
        ("a=(1 2); f() { (local a; echo \"$a\"); }; f", false),
        ("f() { local a=(1 2); local a; echo \"$a\"; }; f", true),
        ("a=(1 2); f() { local a; echo \"$a\"; }; f", false),
        ("a=(1 2); f() { local -I a; echo \"$a\"; }; f", true),
        (
            "shopt -s localvar_inherit; a=(1 2); f() { local a; echo \"$a\"; }; f",
            true,
        ),
        (
            "(shopt -s localvar_inherit); a=(1 2); f() { local a; echo \"$a\"; }; f",
            false,
        ),
        ("f() { local -a a; a+=(1 2); echo \"$a\"; }; f", true),
        ("f() { local -a a; read -r a <<<x; echo \"$a\"; }; f", false),
        ("f() { local -a a; a[1]=1; }; f; echo \"$a\"", false),
        ("f() { local -a a; echo \"$a\"; }; f", true),
        (
            "f() { local a=x; declare -ga a=(1 2); echo \"$a\"; }; f",
            false,
        ),
        (
            "f() { local a; declare -ga a=(1 2); }; f; echo \"$a\"",
            true,
        ),
        (
            "f() { local a; (declare -ga a=(1 2); echo \"$a\"); }; f; echo \"$a\"",
            false,
        ),
    ] {
        let script = format!("# shellcheck extended-analysis=false\n{script}");
        let found = codes_as(Some(Dialect::Bash), &script).contains(&2128);
        assert_eq!(found, expected, "{script}");
    }
}

/// `exit` leaves the function after the `always` group, also with a command behind it.
#[test]
fn a_dead_command_after_exit_does_not_go_on_after_always() {
    for (first, is_dead) in [
        ("exit", true),
        ("exit; :", true),
        ("return; :", true),
        ("a && exit; :", false),
        ("if a; then exit; else return; fi; :", true),
    ] {
        let script = format!("f() {{ {{ {first}; }} always {{ b; }}; echo after; }}; f");
        let spec = CheckSpec {
            script: script.clone(),
            ..CheckSpec::default()
        };
        let result = check_script_as(Rc::new(NoExternalSources), &spec, Some(Dialect::Zsh));
        let at = i64::try_from(script.find("echo after").unwrap()).unwrap() + 1;
        let found = result
            .comments
            .iter()
            .any(|found| found.comment.code == 2317 && found.start.column == at);
        assert_eq!(found, is_dead, "{script}");
    }
}

/// ShellCheck loses the number when it leaves the function with the `local`.
#[test]
fn a_number_in_the_local_of_a_caller_needs_no_quotes() {
    for (script, expected) in [
        (
            "get() { b=$((1)); echo $b; }\nset_it() { local b=$1; get; echo \"$b\"; }",
            false,
        ),
        (
            "get() { b=$((1)); echo $b; }\nset_it() { b=$1; get; echo \"$b\"; }",
            false,
        ),
        (
            "get() { echo $b; }\nset_it() { local b=$1; get; echo \"$b\"; }",
            true,
        ),
    ] {
        let found = codes_as(Some(Dialect::Bash), script).contains(&2086);
        assert_eq!(found, expected, "{script}");
    }
}

/// In code for `eval`, also through a variable, only some words set `m`.
#[test]
fn code_in_a_variable_sets_a_name_where_the_shell_does() {
    for (code, sets) in [
        ("m=1", true),
        ("a=\"b c\" m=1", true),
        ("a=(1 2) m=1", true),
        ("if true; then m=1; fi", true),
        ("f(){ m=1; }; f", true),
        ("case a in a) m=1;; esac", true),
        ("export m=1", true),
        ("echo \"$((m=1))\"", true),
        (": \"${m:=1}\"", true),
        ("read -r a m", true),
        ("printf -v m a", true),
        ("for m in 1; do :; done", true),
        ("eval \"m=1\"", true),
        ("m=1 true; m=2", true),
        ("echo m=1", false),
        ("m=1 true", false),
        ("(m=1)", false),
        ("true | read m", false),
        ("trap \"m=1\" EXIT", false),
        ("true; echo m=1", false),
        ("echo $(true) m=1", false),
        ("((a)); echo m=1", false),
        ("echo ${a} m=1", false),
        ("echo a\\ m=1", false),
        ("echo \"a; m=1\"", false),
        ("eval \"echo m=1\"", false),
        ("export a=\"x m=1\"", false),
        ("env m=1 true", false),
        ("a-m=1", false),
        ("for i in m=1; do :; done", false),
    ] {
        let script = format!("code='{code}'; eval \"$code\"; echo \"$m\"");
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&2154);
        assert_eq!(warns, !sets, "{code}");
        let script = format!("eval '{code}'; echo \"$m\"");
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&2154);
        assert_eq!(warns, !sets, "eval '{code}'");
    }
}

/// `eval` puts its arguments behind each other before it reads them.
#[test]
fn the_arguments_of_eval_are_one_command() {
    for (script, sets) in [
        ("n=m; eval \"$n=1\"", true),
        ("n=m; eval -- \"$n=1\"", true),
        ("n=m; eval export \"$n=1\"", true),
        ("n=m; builtin eval -- \"$n=1\"", true),
        ("f() { builtin eval -- \"$1=\\$2\"; }; f m 1", true),
        ("n=m; eval a=1 \"$n=1\"", true),
        ("n=m; eval m \"=1\"", false),
        ("n=m; eval echo \"$n=1\"", false),
        ("n=m; eval echo m=1", false),
        ("n=m; eval \"$n=1\" true", false),
        ("n=m; eval \"echo $n; $n=1\"", true),
        ("n=m; eval \"echo $n; x=1\"", false),
        ("n=m; eval \"eval $n=1\"", true),
        ("n=m; eval \"$n=1 | cat\"", false),
        ("n=m; eval \"echo '(('; echo $n\"", false),
        ("f() { eval \"$1; y=2\"; }; f m=1", true),
        ("f() { printf -v \"$1\" 5; }; eval 'f m'", true),
        ("f() { eval \"$1 m=1\"; }; f export", true),
        ("f() { eval \"$1 m=1\"; }; f echo", false),
        ("f() { eval \"read $1 x\" <<<5; }; f '-p m'", false),
        ("f() { eval \"$1 m=1; $2\"; }; f 'if true; then' fi", true),
        ("f() { eval \"($1)\"; }; f m=1", false),
        ("f() { eval \"eval '$1'\"; }; f m=1", true),
        ("f() { eval \"export $1\"; }; f 'x=5 m=6'", true),
        ("f() { eval \"read -r $1\" <<<5; }; f 'x m'", true),
        ("n=m; eval \"env $n=1 true\"", false),
        ("n=m; eval \"($n=1)\"", false),
        ("n=m; eval \"if true; then $n=1; fi\"", true),
    ] {
        let script = format!("{script}; echo \"$m\"");
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
}

/// Code for `eval` reads a variable where it expands one, or calculates with its name.
#[test]
fn code_for_eval_reads_what_it_expands() {
    for (script, reads) in [
        ("m=1; eval 'echo $m'", true),
        ("m=1; eval 'echo $((m + 1))'", true),
        ("m=1; eval \"eval 'echo \\$m'\"", true),
        ("m=1; n=m; eval \"echo \\$$n\"", true),
        ("m=1; n=m; eval \"echo \\${$n}\"", true),
        ("m=1; f() { eval \"echo $1\"; }; f '$m'", true),
        ("m=1; f() { eval \"$1\"; }; f 'echo $m'", true),
        ("m=1; f() { echo \"${!1}\"; }; eval 'f m'", true),
        (
            "m=1; f() { c='echo \"$NAME\"'; eval \"${c//NAME/$1}\"; }; f m",
            true,
        ),
        (
            "m=1; f() { c='echo \"$m$NAME\"'; eval \"${c//NAME/${1:-x}}\"; }; f",
            true,
        ),
        ("m=1; eval 'echo m'", false),
        ("m=1; n=m; eval \"echo $n\"", false),
        ("m=1; eval \"echo '\\$m'\"", false),
        ("m=1; eval 'echo \\$m'", false),
    ] {
        let warns = codes_as(Some(Dialect::Bash), script).contains(&2034);
        assert_eq!(warns, !reads, "{script}");
    }
}

/// What an expansion does to a name decides which variable the shell sets.
#[test]
fn a_changed_name_is_the_name_of_another_variable() {
    for (script, sets) in [
        ("f() { printf -v \"${1#pre}\" 5; }; f prem", true),
        // The shell refuses a name with another text around it.
        ("f() { printf -v \"$1\" 5; }; f ' m'", false),
        ("f() { printf -v \"$1\" 5; }; f 'm '", false),
        ("f() { printf -v \"$1\" 5; }; f -m", false),
        ("f() { read -r \"$1\" <<<5; }; f ' m'", false),
        ("f() { declare -g \"$1=5\"; }; f ' m'", false),
        ("f() { eval \"$1=5\"; }; f ' m'", true),
        ("f() { printf -v \"$1\" 5; }; f 'm[0]'", true),
        ("f() { printf -v \"${1#pre}\" 5; }; f m", true),
        ("f() { printf -v \"${1#m}\" 5; }; f m", false),
        ("f() { printf -v \"${1%%x}\" 5; }; f mx", true),
        ("f() { printf -v \"${1,,}\" 5; }; f M", true),
        ("f() { printf -v \"${1/m/n}\" 5; }; f m", false),
        ("f() { printf -v \"${1/n/m}\" 5; }; f n", true),
        ("f() { printf -v \"${1/n/$2}\" 5; }; f n m", true),
        ("f() { printf -v \"${1/m/$2}\" 5; }; f m n", false),
        ("f() { printf -v \"${1//[^a-z]/_}\" 5; }; f m", true),
        ("f() { printf -v \"${1##*/}\" 5; }; f a/b/m", true),
        ("f() { n=$1-x; printf -v \"${n%-*}\" 5; }; f m", true),
        ("f() { printf -v \"${1:0:1}\" 5; }; f mist", true),
        ("f() { printf -v \"${1#$2}\" 5; }; f m", false),
        ("f() { printf -v \"${1^^}\" 5; }; f m", false),
        ("f() { n=pre_$1; printf -v \"${n#pre_}\" 5; }; f m", true),
        ("f() { n=${1#a_}; printf -v \"${n%_b}\" 5; }; f a_m_b", true),
        ("f() { printf -v \"${1:-m}\" 5; }; f", true),
        ("f() { eval \"m$1=5\"; }; f", true),
        // The script doesn't show what the variable of that name holds.
        ("n=m; eval \"DISK=${!n}\"; echo \"$DISK\"", false),
        ("f() { printf -v \"x_${1/a/b}\" 5; }; f a", false),
        // More numbers than there is time to try.
        (
            "printf -v \"m$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$#$# z\" 5",
            false,
        ),
    ] {
        let script = format!("{script}; echo \"$m\"");
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
    let long = "m1111111111111111111111111111111111111111y";
    let script = format!("printf -v \"m{} z\" 5; echo \"${long}\"", "$#".repeat(32));
    assert!(codes(Shell::Bash, &script).contains(&2154));
}

/// `echo ref` prints a text. Only a function can do something with the variable of that name.
#[test]
fn a_command_gets_a_text_and_a_function_a_name() {
    for (command, sets) in [("echo", false), ("grep", false), ("f", true)] {
        let script = format!("declare -n r=m; {command} r; echo \"$m\"");
        let warns = codes(Shell::Bash, &script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
    let declares = "eval 'declare -A a'; a[x]=1";
    assert!(codes(Shell::Bash, declares).contains(&2034));
}

/// Another `declare -n r` leaves the variable that `r` stands for.
#[test]
fn a_reference_keeps_its_variable() {
    for (script, sets) in [
        ("declare -n r=x; declare -n r; r=m", false),
        ("declare -n r=m; declare -n r; r=5", true),
        ("r=m; declare -n r; r=5", true),
        ("declare -n r=x; unset -n r; declare -n r; r=m; r=5", true),
        ("f() { local r; local -n r; r=m; r=5; }; f", true),
    ] {
        let script = format!("{script}; echo \"$m\"");
        let warns = codes(Shell::Bash, &script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
}

/// A `local` of the same name hides a reference from the commands behind it.
#[test]
fn a_local_variable_can_hide_a_reference() {
    for (function, sets) in [
        ("local r=v", false),
        ("local r; r=v", false),
        ("local r; (r=v)", false),
        ("local r; read -r r", false),
        ("local r; g r", false),
        ("declare r=v", false),
        ("r=v", true),
        ("g r", true),
        ("r=v; local r=w", true),
        ("if [ \"$1\" ]; then local r; fi; r=v", true),
        ("(local r); r=v", true),
        ("local r; declare -n r=m; r=v", true),
        ("declare -g r=v", true),
    ] {
        let script = format!(
            "declare -n r=m; g() {{ local -n q=$1; q=v; }}; f() {{ {function}; }}; f; echo \"$m\""
        );
        let warns = codes(Shell::Bash, &script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
    // The value is still that of the reference.
    let reads = "m=1; declare -n r=m; f() { local r=$r; echo \"$r\"; }; f";
    assert!(!codes(Shell::Bash, reads).contains(&2034));
}

/// Zsh runs `() { ..; } a b` with arguments and local variables of its own.
#[test]
fn a_function_without_a_name_is_a_function() {
    let warns = |script: &str| codes_as(Some(Dialect::Zsh), script).contains(&2154);
    assert!(!warns("() { eval \"$1=5\"; } m; echo \"$m\""));
    assert!(!warns(
        "f() { () { eval \"$1=5\"; } \"$1\"; }; f m; echo \"$m\""
    ));
    assert!(warns("() { eval \"$1=5\"; } x; echo \"$m\""));
    // What is local ends with the function.
    for (script, is_an_array) in [
        ("() { local x=(1 2); }; x=a; echo \"$x\"", false),
        ("x=(1 2); () { local x=a; }; x=text; echo \"$x\"", true),
        ("() { x=(1 2); }; x=a; echo \"$x\"", true),
    ] {
        let warns = codes_as(Some(Dialect::Zsh), script).contains(&2178);
        assert_eq!(warns, is_an_array, "{script}");
    }
}

/// The operand of an expansion can have any text on a line of its own.
#[test]
fn a_line_in_an_expansion_is_no_expansion() {
    for script in [
        "echo \"${a:-\nx^}\"",
        "echo \"${a:-\nx/b}\"",
        "echo \"${a:-\n!x}\"",
    ] {
        let found = codes(Shell::Dash, script);
        assert!(
            !found.iter().any(|code| (3053..3061).contains(code)),
            "{script}: {found:?}"
        );
    }
    assert!(codes(Shell::Dash, "echo \"${a^\n}\"").contains(&3059));
}

/// Yash and ksh take the start of a name for the option, if only one has it.
#[test]
fn a_shortened_option_has_to_fit_one_option() {
    for (dialect, name, is_errexit) in [
        (Dialect::Yash, "er", false),
        (Dialect::Yash, "err", false),
        (Dialect::Yash, "erre", true),
        (Dialect::Yash, "errexit", true),
        (Dialect::Yash, "noerre", false),
        (Dialect::Ksh, "e", false),
        (Dialect::Ksh, "er", true),
        (Dialect::Ksh, "errr", false),
        (Dialect::Bash, "erre", false),
    ] {
        let script = format!("set -o {name}\ncd /a\necho");
        // `cd` can fail without an end of the script.
        let warns = codes_as(Some(dialect), &script).contains(&2164);
        assert_eq!(warns, !is_errexit, "{dialect:?} {name}");
    }
    let refused =
        |name: &str| codes_as(Some(Dialect::Yash), &format!("set -o {name}")).contains(&3040);
    assert_eq!(
        ["er", "errex", "nocl", "noc"].map(refused),
        [true, false, false, true]
    );
    // `noglob` is `glob` switched off.
    for (dialect, name, is_noglob) in [
        (Dialect::Ksh, "noglob", true),
        (Dialect::Ksh, "noglo", false),
        (Dialect::Ksh, "glob", false),
        (Dialect::Yash, "noglob", true),
        (Dialect::Yash, "nog", true),
        (Dialect::Bash, "noglob", true),
    ] {
        let warns = codes_as(Some(dialect), &format!("set -o {name}\nrm *")).contains(&2035);
        assert_eq!(warns, !is_noglob, "{dialect:?} {name}");
    }
}

/// With `set -e`, `((0))` ends the script and runs the trap.
#[test]
fn a_calculation_is_work_for_an_exit_trap() {
    for (work, warns) in [("((0))", false), ("[[ a = b ]]", false), ("", true)] {
        let script = format!("set -e\ntrap 'rm f' INT\ntrap 'rm f' EXIT\n{work}\ntrap - EXIT\n");
        assert_eq!(
            codes(Shell::Bash, &script).contains(&9002),
            warns,
            "{script}"
        );
    }
}

/// A subshell starts with the array of the script, also behind a local variable of that name.
#[test]
fn a_global_array_is_one_in_a_subshell_of_a_function() {
    for (value, is_an_array) in [("(1 2)", true), ("1", false)] {
        let script =
            format!("a={value}; f() {{ local a=x; (declare -g a=text); }}; f; echo \"${{a[0]}}\"");
        for has_flow in [true, false] {
            let script = format!("# shellcheck extended-analysis={has_flow}\n{script}\n");
            assert_eq!(
                codes(Shell::Bash, &script).contains(&2178),
                is_an_array,
                "{script}"
            );
        }
    }
}

/// ksh refuses the command, and the parse stops with both documents still without a text.
#[test]
fn a_refused_here_document_is_still_in_the_list() {
    use rshellcheck_core::script::parser::ParseSpec;
    use rshellcheck_core::script::parser::parse_script_detailed;
    let spec = ParseSpec {
        script: "#!/bin/ksh\necho $(cat <<E <<F)\n1\nE\n2\nF\n".into(),
        ..ParseSpec::default()
    };
    let documents = parse_script_detailed(&spec).here_documents;
    let ends: Vec<_> = documents
        .iter()
        .map(|document| &document.end_token)
        .collect();
    assert_eq!(ends, ["E", "F"]);
}

/// `() { ..; } "$1"` hands the argument of the function around it to the one without a name.
#[test]
fn an_argument_of_a_function_without_a_name_is_read_outside_of_it() {
    for (script, reads) in [
        ("f() { () { :; } \"$1\"; }; f", true),
        ("f() { () { echo \"$1\"; } a; }; f", false),
        ("f() { () { echo \"$1\"; } \"$1\"; }; f", true),
    ] {
        let warns = codes_as(Some(Dialect::Zsh), script).contains(&2120);
        assert_eq!(warns, reads, "{script}");
    }
}

/// Each row was run in bash 5.2 and 5.3: whether `x` has a value behind the command. Where the row
/// names more shells, those give the same answer.
#[test]
fn a_variable_has_a_value_behind_each_command_that_sets_it() {
    const ALL: &[Dialect] = &[Dialect::Bash, Dialect::Ksh, Dialect::Mksh, Dialect::Dash];
    const KORN: &[Dialect] = &[Dialect::Bash, Dialect::Ksh, Dialect::Mksh];
    const BASH: &[Dialect] = &[Dialect::Bash];
    for (shells, command, sets) in [
        (ALL, "read -r x", true),
        (ALL, "command read -r x", true),
        (ALL, "command -p read -r x", true),
        (ALL, "command -- read -r x", true),
        (ALL, "command -v read x", false),
        (ALL, "command -pv read x", false),
        (KORN, "read -r -d x y", false),
        (KORN, "read -rd x y", false),
        (KORN, "read -d '' -r x", true),
        (KORN, "read -ra x", true),
        (BASH, "builtin command read -r x", true),
        (BASH, "command builtin read -r x", true),
        (BASH, "command mapfile -t x", true),
        (BASH, "mapfile -d x y", false),
        (BASH, "printf -v x a", true),
        (BASH, "command printf -v x a", true),
        (BASH, "command wait -n -p x", true),
        (ALL, "command getopts a x -a", true),
        (ALL, "command export x=5", true),
        (ALL, "command readonly x=5", true),
        (BASH, "command declare x=5", true),
        (ALL, "export \"x=$HOME\"", true),
        (BASH, "declare \"x=$HOME\"", true),
        (BASH, "declare x\\=5", true),
        (BASH, "declare \"x+=5\"", true),
        (KORN, "command let x=5", true),
    ] {
        for shell in shells {
            let script = format!("{command}; echo \"$x\"");
            let warns = codes_as(Some(*shell), &script).contains(&2154);
            assert_eq!(warns, !sets, "{shell:?}: {script}");
        }
    }
}

/// Whether `$x` gives other arguments than `"$x"` in bash 5.2 and 5.3, where `read` gets `a b` and
/// `HOME` has a space. Without a value, `$x` gives no argument at all.
#[test]
fn a_command_behind_command_changes_the_value() {
    for (script, differs) in [
        ("x=5; command read -r x; echo $x", true),
        ("x=5; command export \"x=$HOME\"; echo $x", true),
        ("x='a b'; command export x=5; echo $x", false),
        ("x='a b'; command declare x=5; echo $x", false),
        ("x='a b'; command unset x; echo $x", true),
        ("x='a b'; command -v export x=5; echo $x", true),
    ] {
        let warns = codes_as(Some(Dialect::Bash), script).contains(&2086);
        assert_eq!(warns, differs, "{script}");
    }
}

/// bash 5.2 and 5.3 give an array behind each command that should warn.
#[test]
fn a_command_that_fills_an_array_makes_one() {
    for (command, is_an_array) in [
        ("readarray -t x", true),
        ("command readarray -t x", true),
        ("read -ra x", true),
        ("read -r x", false),
    ] {
        let script = format!("{command}; x=\"a b\"; echo \"$x\"");
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&2178);
        assert_eq!(warns, is_an_array, "{script}");
    }
}

/// Checks that the script sets `m` as bash 5.2 and 5.3 do, where `echo "$m"` comes behind it.
fn assert_sets_m(scripts: &[(&str, bool)]) {
    for (script, sets) in scripts {
        let warns = codes(Shell::Bash, &format!("{script}; echo \"$m\"")).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
}

/// Whether bash 5.2 and 5.3 do anything with the `old` in `m`, whatever way its name is written.
#[test]
fn a_declaration_uses_a_value_where_it_passes_it_on() {
    for (declaration, uses) in [
        ("declare NAME=new", false),
        ("declare NAME", false),
        ("readonly NAME=new", false),
        ("typeset -r NAME", false),
        ("declare NAME+=new", true),
        ("readonly NAME+=new", true),
        ("declare -p NAME", true),
        ("declare -x NAME", true),
        ("export NAME", true),
        ("command export NAME", true),
        ("export -n NAME", true),
    ] {
        for name in ["m", "\"$n\"", "\"${n}\""] {
            let declaration = declaration.replace("NAME", name);
            let script = format!("n=m; m=old; {declaration}; echo \"$n\"");
            let warns = codes(Shell::Bash, &script).contains(&2034);
            assert_eq!(warns, !uses, "{script}");
        }
    }
    // The value has the `+=` in it, or the text that the function gets.
    for (script, uses) in [
        ("n=m+=new; m=old; declare \"$n\"", true),
        ("n=m=new; m=old; declare \"$n\"", false),
        ("f() { declare -g \"$1=new\"; }; m=old; f m", false),
        ("f() { declare -g \"$1+=new\"; }; m=old; f m", true),
        ("f() { export \"$1\"; }; m=old; f m", true),
    ] {
        let warns = codes(Shell::Bash, script).contains(&2034);
        assert_eq!(warns, !uses, "{script}");
    }
}

/// The text of `n` is the one that the shell gave it last, in bash 5.2 and 5.3.
#[test]
fn a_name_has_the_text_that_the_variable_holds_there() {
    assert_sets_m(&[
        (r#"n=m; n=out; printf -v "$n" 5"#, false),
        (r#"n=out; n=m; printf -v "$n" 5"#, true),
        (
            r#"n=out; if [ "$#" = 0 ]; then n=m; fi; printf -v "$n" 5"#,
            true,
        ),
        (r#"n=out; n=m true; printf -v "$n" 5"#, false),
        (r#"n=o; n+=ut; printf -v "$n" 5"#, false),
        (r#"n=; n+=m; printf -v "$n" 5"#, true),
        (r#"a=out; n=$a; a=m; printf -v "$n" 5"#, false),
        (r#"a=m; n=$a; a=out; printf -v "$n" 5"#, true),
        (r#"f() { printf -v "$n" 5; }; n=out; f; n=m"#, false),
        (r#"f() { printf -v "$n" 5; }; n=out; f; n=m; f"#, true),
        (r#"f() { local n=m; }; n=out; f; printf -v "$n" 5"#, false),
        (r#"f() { n=m; }; n=out; f; printf -v "$n" 5"#, true),
        (r#"for n in out; do printf -v "$n" 5; done; n=m"#, false),
        (
            r#"n=out; while [ "$n" != m ]; do n=m; done; printf -v "$n" 5"#,
            true,
        ),
        (
            r#"n=; for i in 1; do n=${n}m; done; printf -v "$n" 5"#,
            true,
        ),
        (
            r#"f() { if [ "$1" ]; then n=m; f; else printf -v "$n" 5; fi; }; n=out; f 1"#,
            true,
        ),
        (r#"export "n=m"; printf -v "$n" 5"#, true),
        (r#": "${n:=m}"; printf -v "$n" 5"#, true),
    ]);
}

/// What a subshell does with a name or a variable ends with it.
#[test]
fn a_name_from_a_subshell_stays_in_the_subshell() {
    assert_sets_m(&[
        (r#"n=out; (n=m); printf -v "$n" 5"#, false),
        (r#"n=out; echo x | { n=m; }; printf -v "$n" 5"#, false),
        (r#"n=out; f() { (n=m); }; f; printf -v "$n" 5"#, false),
        (r#"f() { printf -v "$n" 5; }; n=m; (f)"#, false),
        (r#"f() { g; }; g() { printf -v "$n" 5; }; n=m; (f)"#, false),
        (
            r#"f() { g; }; g() { printf -v "$n" 5; }; n=m; (f); f"#,
            true,
        ),
    ]);
}

/// Only the element with that number or key names the variable.
#[test]
fn an_element_of_an_array_can_be_a_name() {
    assert_sets_m(&[
        (r#"names=(out m); printf -v "${names[0]}" 5"#, false),
        (r#"names=(out m); printf -v "${names[1]}" 5"#, true),
        (r#"names=(out m); printf -v "$names" 5"#, false),
        (r#"names=(m out); printf -v "$names" 5"#, true),
        (r#"names=(out m); i=1; printf -v "${names[$i]}" 5"#, true),
        (r#"i=1; names=(m out); printf -v "${names[i-1]}" 5"#, true),
        (r#"names=(out m); printf -v "${names[-1]}" 5"#, true),
        (
            r#"names=(out); names[1]=m; printf -v "${names[0]}" 5"#,
            false,
        ),
        (
            r#"names=(out); names+=(m); printf -v "${names[1]}" 5"#,
            true,
        ),
        (r#"names=(out m); names=x; printf -v "${names[1]}" 5"#, true),
        (r#"names=([3]=m [0]=out); printf -v "${names[3]}" 5"#, true),
        (r#"names=([3]=m [0]=out); printf -v "${names[0]}" 5"#, false),
        (r#"names=([3]=out m); printf -v "${names[4]}" 5"#, true),
        (
            r#"declare -A names=([a]=out [b]=m); printf -v "${names[a]}" 5"#,
            false,
        ),
        (
            r#"declare -A names=([a]=out [b]=m); printf -v "${names[b]}" 5"#,
            true,
        ),
        (
            r#"names=(out m); for n in "${names[@]}"; do printf -v "$n" 5; done"#,
            true,
        ),
    ]);
}

/// A write through `ref` sets `m` only while `ref` stands for it.
#[test]
fn a_reference_stands_for_a_variable_until_the_script_ends_that() {
    assert_sets_m(&[
        ("declare -n ref=m; ref=5", true),
        ("declare -n ref=m; declare +n ref; ref=5", false),
        ("declare -n ref=m; typeset +n ref; read -r ref <<<5", false),
        ("declare -n ref=m; unset -n ref; ref=5", false),
        (
            r#"declare -n ref=m; if [ "$#" = 1 ]; then declare +n ref; fi; ref=5"#,
            true,
        ),
        ("declare -n ref=m; (declare +n ref); ref=5", true),
        ("f() { declare +n ref; }; declare -n ref=m; f; ref=5", true),
        (
            "declare -n ref=m; declare +n ref; declare -n ref=m; ref=5",
            true,
        ),
        ("declare -n ref=other; declare -n ref=m; ref=5", true),
        ("declare -n ref=other; declare -n other=m; ref=5", true),
        ("declare -n ref=m; (ref=5)", false),
        ("declare -n ref=m; (ref=5); ref=6", true),
        ("declare -n ref=m; f() { ref=5; }; (f)", false),
        ("declare -n ref=m; f() { ref=5; }; f", true),
        ("f() { local -n r=$1; (r=5); }; f m", false),
    ]);
}

/// A name can have an index behind it, and a value only for `declare`.
#[test]
fn the_shell_refuses_a_name_with_more_behind_it() {
    assert_sets_m(&[
        (r#"n=m; printf -v "$n bad" 5"#, false),
        (r#"n=m; printf -v "$n[1" 5"#, false),
        (r#"n=m; printf -v "$n[0]" 5"#, true),
        (r#"n=m; read -r "$n=x" <<<5"#, false),
        (r#"n=m; declare "$n=5""#, true),
        (r#"n=m; declare "$n bad=5""#, false),
        (r#"n=m; builtin mapfile -d "$n" out </dev/null"#, false),
        (r#"n=m; builtin mapfile "$n" <<<5"#, true),
    ]);
}

/// `$'..'` has a character for each escape, and a function in the code its own variables.
#[test]
fn code_for_eval_can_have_escapes_and_functions() {
    assert_sets_m(&[
        (r#"code=$'m=5\x20true'; eval "$code""#, false),
        (r#"code='m=5 true'; eval "$code""#, false),
        (r#"code=$'m=5\x3btrue'; eval "$code""#, true),
        (r#"n=$'\x6d'; printf -v "$n" 5"#, true),
        (r#"code='f() { local m=5; }; f'; eval "$code""#, false),
        (r#"code='f() { m=5; }; f'; eval "$code""#, true),
        ("eval 'f() { local m; m=5; }; f'", false),
        ("eval 'f() { local m; }; f; m=5'", true),
        ("eval 'f() { declare -g m=5; }; f'", true),
    ]);
}

/// bash 5.2 and 5.3 find a value in `m` only where the shell that sets `n` to it can come.
#[test]
fn a_subshell_sets_the_variable_for_itself() {
    for (script, sets) in [
        ("n=out; (n=m); printf -v \"$n\" 5; echo \"$m\"", false),
        (
            "n=out; echo x | { n=m; }; printf -v \"$n\" 5; echo \"$m\"",
            false,
        ),
        (
            "n=out; f() { (n=m); }; f; printf -v \"$n\" 5; echo \"$m\"",
            false,
        ),
        ("n=out; (n=m; printf -v \"$n\" 5; echo \"$m\")", true),
        ("n=out; (n=m; (printf -v \"$n\" 5; echo \"$m\"))", true),
        (
            "g() { printf -v \"$n\" 5; echo \"$m\"; }; (n=m; g); g",
            true,
        ),
        (
            "f() { if [ \"$1\" ]; then (n=m; f); else printf -v \"$n\" 5; echo \"$m\"; fi; }; f 1",
            true,
        ),
        ("n=m; printf -v \"$n\" 5; echo \"$m\"", true),
    ] {
        let warns = codes_as(Some(Dialect::Bash), script).contains(&2154);
        assert_eq!(warns, !sets, "{script}");
    }
}

/// bash 5.2.21 says `b\[0\]: syntax error` where `a` is no associative array at that place.
#[test]
fn an_array_is_associative_where_its_declaration_counts() {
    let test = "[[ a[b[0]] -gt 0 ]]";
    for (script, stops) in [
        (
            format!("declare -A a; f() {{ local -a a=(1 2) b=(0); {test}; }}; f"),
            true,
        ),
        (
            format!("f() {{ local -A a; a[x]=1; }}; f; a=(1 2) b=(0); {test}"),
            true,
        ),
        (
            format!("declare -A a=([x]=1); f() {{ local -a b=(0); {test}; }}; f"),
            false,
        ),
        (format!("declare -A a=([x]=1); b=(0); {test}"), false),
        (
            format!("g() {{ {test}; }}; f() {{ local -A a=([q]=1); g; }}; b=(0); f"),
            false,
        ),
    ] {
        let warns = codes_as(Some(Dialect::Bash), &script).contains(&9006);
        assert_eq!(warns, stops, "{script}");
    }
}

/// bash, dash, ksh, zsh and busybox give `x` the text of `:=` only where it is empty or unset.
#[test]
fn a_default_changes_a_variable_without_a_value() {
    for (script, is_split) in [
        ("x=; : \"${x:=a b}\"; echo $x", true),
        ("unset x; : \"${x:=a b}\"; echo $x", true),
        ("unset x; : \"${x=a b}\"; echo $x", true),
        ("x=5; : \"${x:=a b}\"; echo $x", false),
        ("x=$#; : \"${x:=a b}\"; echo $x", false),
        ("x=5; [ \"$1\" ] && x=; : \"${x:=a b}\"; echo $x", true),
        ("x=5; [ \"$1\" ] && x=; : \"${x:=6}\"; echo $x", false),
        ("x=; y='a b'; : \"${x:=$y}\"; echo $x", true),
        ("x=; y=5; : \"${x:=$y}\"; echo $x", false),
    ] {
        let warns = codes(Shell::Bash, script).contains(&2086);
        assert_eq!(warns, is_split, "{script}");
    }
}

/// The name or the code that `echo` and `printf` give, in bash 5.2 and 5.3.
#[test]
fn a_name_can_come_from_the_output_of_echo_and_printf() {
    assert_sets_m(&[
        ("n=m; printf -v \"$(printf 'x%s' \"$n\")\" 5", false),
        ("n=m; printf -v \"$(printf '%s' \"$n\")\" 5", true),
        ("n=m; printf -v \"$(printf '%s\\n' \"$n\")\" 5", true),
        ("n=m; printf -v \"$(echo \"$n\")\" 5", true),
        ("n=m; printf -v \"$(echo \"x$n\")\" 5", false),
        ("n=m; printf -v \"$(echo $n)\" 5", true),
        ("n=m; eval \"$(printf '%s=5' \"$n\")\"", true),
        ("n=m; eval \"$(printf '%s=%d' \"$n\" 5)\"", true),
        ("n=m; eval \"$(printf 'x_%s=5' \"$n\")\"", false),
        ("n=m; eval \"$(printf '%s=5;' x \"$n\")\"", true),
        ("n=m; eval \"$(printf 'x=%s; %s=5' \"$n\")\"", false),
        ("n=m; eval \"$(echo \"$n=5\")\"", true),
        // Only the line feeds at the end go.
        ("n=m; printf -v \"$(printf '%s\\n\\n' \"$n\")\" 5", true),
        ("n=m; printf -v \"$(printf '%s\\n' \"$n\" x)\" 5", false),
        ("n=x; printf -v \"$(printf '%s\\n' m \"$n\")\" 5", false),
        ("n=x; eval \"$(printf '%s=5\\n' m \"$n\")\"", true),
        ("n=$'m\\n'; printf -v \"$(printf '%s' \"$n\")\" 5", true),
        ("n=$'m\\n'; printf -v \"$(echo \"$n\")\" 5", true),
        ("n=$'m\\n' e=; printf -v \"$(echo \"$n$e\")\" 5", true),
        ("e=; printf -v \"$(printf 'm\\n%s' \"$e\")\" 5", true),
        ("n=$'m\\n'; printf -v \"$(printf '%sx' \"$n\")\" 5", false),
        ("n=$'m\\n'; printf -v \"$(printf 'x%s' \"$n\")\" 5", false),
        ("n=$'m\\n'; printf -v \"$n\" 5", false),
        (
            "n=$'m\\n'; printf -v \"$(printf '%s' \"$n\" | tr a-z a-z)\" 5",
            true,
        ),
        // The words of the command itself, and not of the one before it.
        ("printf -v \"$(builtin printf '%s' m)\" 5", true),
        ("printf -v \"$(command echo m)\" 5", true),
        ("n=m; printf -v \"$(builtin echo \"x$n\")\" 5", false),
        // An option of `echo` isn't printed, and can come from a variable.
        ("printf -v \"$(echo -n m)\" 5", true),
        ("printf -v \"$(echo -n -e m)\" 5", true),
        ("n=m; printf -v \"$(echo -n \"x$n\")\" 5", false),
        ("printf -v \"$(echo -n x; echo m)\" 5", false),
        ("printf -v \"$(echo -x m)\" 5", false),
        ("f=-n; printf -v \"$(echo \"$f\" m)\" 5", true),
        ("f=-e; printf -v \"$(echo \"$f\" m)\" 5", true),
        ("f=n; printf -v \"$(echo \"-$f\" m)\" 5", true),
        ("f=-n; printf -v \"$(echo \"$f\" \"$f\" m)\" 5", true),
        ("f=-n; eval \"$(echo \"$f\" m=5)\"", true),
        ("f=-n k=m; printf -v \"$(echo \"$f\" \"x$k\")\" 5", false),
        ("f=x; printf -v \"$(echo \"$f\" m)\" 5", false),
        ("f='-n x'; printf -v \"$(echo \"$f\" m)\" 5", false),
        ("f=-n; printf -v \"$(echo x \"$f\" m)\" 5", false),
        ("f=-n; printf -v \"$(echo \"$f\" x; echo m)\" 5", false),
        // The `%` of an escape is no sign for a value.
        ("n=m; printf -v \"$(printf '\\x25s' \"$n\")\" 5", false),
        ("n=m; printf -v \"$(printf '\\45s' \"$n\")\" 5", false),
        ("n=5; printf -v \"$(printf '\\x6d' \"$n\")\" 5", true),
        ("n=5; eval \"$(printf '\\x6d=%s' \"$n\")\"", true),
        // One command behind another.
        ("n=m; printf -v \"$(printf 'x%s' \"$n\"; :)\" 5", false),
        ("n=m; printf -v \"$(printf '%s' \"$n\"; :)\" 5", true),
        ("n=m; printf -v \"$(:; echo \"$n\")\" 5", true),
        ("n=m; printf -v \"$(printf x; echo \"$n\")\" 5", false),
        ("n=m; printf -v \"$(echo x; echo \"$n\")\" 5", false),
        ("n=m; eval \"`echo \"x$n=5\"`\"", false),
        ("eval \"$(echo m=5)\"", true),
        ("eval \"$(echo x m=5)\"", false),
        (
            "n=m; f() { printf '%s' \"$1\"; }; printf -v \"$(f \"$n\")\" 5",
            true,
        ),
        (
            "n=m; printf -v \"$(printf '%s' \"$n\" | tr a-z a-z)\" 5",
            true,
        ),
        // The escapes and options count for the text that a variable holds.
        ("printf -v \"$(printf '\\0m')\" 5", true),
        ("n='m=5\\x20true'; eval \"$(echo -e \"$n\")\"", false),
        ("n='m=5\\x20true'; eval \"$(echo -n \"$n\")\"", true),
        (
            "n='m=5\\x20true' f=-e; eval \"$(echo \"$f\" \"$n\")\"",
            false,
        ),
        ("n='x\\nm=5'; eval \"$(echo -e \"$n\")\"", true),
        ("n='x\\nm=5'; eval \"$(echo \"$n\")\"", false),
        ("n='x\\nm=5'; eval \"$(echo -e -E \"$n\")\"", false),
        ("n='%s'; printf -v \"$(printf \"$n\" m)\" 5", true),
        ("n='\\x6d'; printf -v \"$(printf '%b' \"$n\")\" 5", true),
        ("n='\\x6d'; printf -v \"$(printf '%s' \"$n\")\" 5", false),
        ("n=m; eval \"$(printf '%s=%q' \"$n\" 'a b')\"", true),
        ("n='x;m=5'; eval \"$(printf 'y=%s' \"$n\")\"", true),
        ("n='x;m=5'; eval \"$(printf 'y=%q' \"$n\")\"", false),
        // The arguments of a function.
        ("f() { eval \"$(echo \"$1=5\")\"; }; f m", true),
        ("f() { eval \"$(echo \"$1=5\")\"; }; f x", false),
        ("f() { eval \"$(echo \"x$1=5\")\"; }; f \"$@\"", false),
        ("n=é; printf -v \"${n/é/m}\" 5", true),
    ]);
}

/// `$r` gives what the variable holds that `r` stands for, and not its name, in bash 5.2 and 5.3.
#[test]
fn a_name_can_come_from_what_a_reference_stands_for() {
    assert_sets_m(&[
        ("declare -n r=m; printf -v \"$r\" 5", false),
        ("t=m; declare -n r=t; printf -v \"$r\" 5", true),
        ("declare -n r=m; printf -v r 5", true),
        ("r=m; printf -v \"$r\" 5", true),
        ("r=m; f() { local -n r=x; }; f; printf -v \"$r\" 5", true),
    ]);
}

/// Bash 5.2 and 5.3 only show the variable, or a function, for these.
#[test]
fn a_declaration_that_shows_something_sets_nothing() {
    for name in ["m", "\"$n\""] {
        for (command, sets) in [
            ("declare -p", false),
            ("declare -f", false),
            ("typeset -F", false),
            ("readonly -p", false),
            ("export -f", false),
            ("declare", true),
            ("readonly", true),
            ("declare -r", true),
        ] {
            assert_sets_m(&[(&format!("n=m; {command} {name}"), sets)]);
        }
    }
}

/// `print -l ${(k)parameters}` of zsh 5.9 has each of these but `match`, which `=~` fills in.
#[test]
fn zsh_has_variables_of_its_own() {
    for script in [
        "[[ ab =~ \"(.)\" ]] && echo \"$match[1]\"",
        "echo \"${funcsourcetrace[1]}\"",
        "false; echo \"$status\"",
        "echo \"$path[1]\"",
        "echo \"$commands[ls]\"",
    ] {
        assert!(
            !codes_as(Some(Dialect::Zsh), script).contains(&2154),
            "{script}"
        );
        assert!(codes(Shell::Bash, script).contains(&2154), "{script}");
    }
    for script in ["WORDCHARS=x", "path=(/bin)", "RPROMPT=x"] {
        assert!(
            !codes_as(Some(Dialect::Zsh), script).contains(&2034),
            "{script}"
        );
        assert!(codes(Shell::Bash, script).contains(&2034), "{script}");
    }
}

/// `test ref = x` compares texts. Only `test -v ref` asks for the variable that `ref` stands for.
#[test]
fn a_test_reads_a_reference_behind_v() {
    for (test, reads) in [
        ("test -v ref", true),
        ("test 1 = 1 -a -v ref", true),
        ("test ref = other", false),
        ("test -n ref", false),
    ] {
        let script = format!("missing=5; declare -n ref=missing; {test}");
        let warns = codes(Shell::Bash, &script).contains(&2034);
        assert_eq!(warns, !reads, "{script}");
    }
}

/// `a=(1 2)` gives bash 5.2 and 5.3 the key `1` where the array is associative, and else two elements.
#[test]
fn an_array_needs_keys_where_it_is_associative() {
    for (script, needs_keys) in [
        ("declare -A a=(1 2); echo \"${a[1]}\"", true),
        ("declare -A a; a=(1 2); echo \"${a[1]}\"", true),
        ("f() { local -A a=(1 2); echo \"${a[1]}\"; }; f", true),
        ("declare -A a; f() { a=(1 2); }; f; echo \"${a[1]}\"", true),
        (
            "f() { local -A a; a[x]=1; echo \"${a[x]}\"; }; f; a=(1 2); echo \"${a[1]}\"",
            false,
        ),
        (
            "declare -A a; a[x]=1; f() { local -a a=(1 2); echo \"${a[1]}\"; }; f",
            false,
        ),
        (
            "a=(1 2); echo \"${a[1]}\"; unset a; declare -A a; a[x]=1",
            false,
        ),
    ] {
        let warns = codes(Shell::Bash, script).contains(&2190);
        assert_eq!(warns, needs_keys, "{script}");
    }
}
