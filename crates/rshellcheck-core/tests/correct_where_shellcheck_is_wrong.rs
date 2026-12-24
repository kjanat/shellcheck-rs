//! Scripts where the port and ShellCheck 0.12.0 gave a wrong or a missing warning.

use rshellcheck_core::CheckSpec;
use rshellcheck_core::Shell;
use rshellcheck_core::check_script;

fn codes(shell: Shell, script: &str) -> Vec<i64> {
    check_script(&CheckSpec {
        script: format!("{script}\n"),
        shell_type_override: Some(shell),
        ..CheckSpec::default()
    })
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

/// `010` is 10 in ksh and zsh, and 8 in bash.
#[test]
fn a_leading_zero_is_read_as_the_shell_reads_it() {
    let script = "[[ $a -eq 10 && $a -eq 010 ]]";
    assert!(codes(Shell::Bash, script).contains(&2333));
    assert!(!codes(Shell::Ksh, script).contains(&2333));
    assert!(!codes(Shell::Bash, &format!("#!/bin/zsh\n{script}")).contains(&2333));
    let script = "echo $((a == 8 && a == 010))";
    assert!(!codes(Shell::Dash, script).contains(&2334));
    assert!(codes(Shell::Ksh, script).contains(&2334));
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
