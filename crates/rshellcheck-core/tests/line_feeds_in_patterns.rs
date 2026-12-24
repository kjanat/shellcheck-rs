//! `mkRegex` patterns match within one line: `^` and `$` match at each line, and `.` and a negated
//! class end at a line feed.

use rshellcheck_core::{CheckSpec, Shell, check_script};

/// Scripts with the codes that ShellCheck 0.12.0 gives, one for each check with such a pattern.
const SCRIPTS: &[(Shell, &str, &[i64])] = &[
    (Shell::Bash, "echo 'a `b\nc` d'", &[]),
    (Shell::Bash, "echo 'a\n`b` c'", &[2016]),
    (Shell::Bash, "runc exec ctr sh '-c\n' 'echo $HOME'", &[]),
    (Shell::Bash, "p=\"a'\nb\"; rm $p", &[2089, 2090, 2086]),
    (
        Shell::Bash,
        "x=$(echo \"$a\" | sed '\ns/a/b/')",
        &[2034, 2001, 2154],
    ),
    (Shell::Bash, "echo ${a[1\n][2]}", &[2154, 2086]),
    (Shell::Sh, "echo '\n-e' x", &[3037]),
    (Shell::BusyboxSh, "echo '\n-s' x", &[3036]),
    (Shell::Bash, "echo ${x:\n+$y}", &[2154]),
    (Shell::Bash, "Foo=1; echo $Foo ${foo\n-x}", &[2086]),
    (Shell::Bash, "cd '/a\n'", &[]),
    (Shell::Bash, "[ $x -gt '1.5\n' ]", &[2154, 2086, 2072, 2170]),
    (Shell::Bash, "mkdir -p -m 0755 'x/y\n../b'", &[]),
    (Shell::Bash, "grep 'foo*\n*'", &[2022]),
    (Shell::Bash, "printf '%y\n*d' 1", &[2183]),
    (Shell::Sh, "set '-e\no'", &[]),
];

#[test]
fn a_pattern_matches_within_one_line() {
    for (shell, script, expected) in SCRIPTS {
        let result = check_script(&CheckSpec {
            script: format!("{script}\n"),
            shell_type_override: Some(*shell),
            ..CheckSpec::default()
        });
        let codes: Vec<i64> = result
            .comments
            .iter()
            .map(|comment| comment.comment.code)
            .collect();
        assert_eq!(codes, *expected, "{script:?}");
    }
}
