//! The syntax errors of [`rshellcheck_core::script::syntax_error`], through the public API.

use rshellcheck_core::CheckSpec;
use rshellcheck_core::ParsedScript;
use rshellcheck_core::Shell;
use rshellcheck_core::SyntaxError;
use rshellcheck_core::check_script;
use rshellcheck_core::script::parser::ParseSpec;
use rshellcheck_core::script::parser::parse_script_detailed;
use rshellcheck_core::script::syntax_error::Construct;
use rshellcheck_core::script::syntax_error::ErrorKind;

/// Scripts apart by a line `---`. A script line starts with two spaces, and a line that starts with
/// `>` holds the error of the line above it.
const SCRIPTS_WITH_THEIR_ERRORS: &str = include_str!("syntax_errors.txt");

fn syntax_error_in(script: &str) -> Option<SyntaxError> {
    parse_script_detailed(&ParseSpec {
        script: script.to_string(),
        shell_flag_specified: true,
        shell_hint: Some(Shell::Bash),
        ..ParseSpec::default()
    })
    .syntax_error
}

fn with_its_error(script: &str) -> String {
    let error = syntax_error_in(script);
    let mut shown = String::new();
    let mut line_start = 0;
    for line in script.split_inclusive('\n') {
        shown.push_str("  ");
        shown.push_str(line);
        let line_end = line_start + line.len();
        if let Some(error) = &error
            && (line_start..line_end).contains(&error.byte_range.start)
        {
            let marker = format!(
                "> {}{} SC{} {:?}{}\n",
                " ".repeat(error.byte_range.start - line_start),
                "^".repeat(error.byte_range.len()),
                error.code,
                error.kind,
                if error.stops_the_shell {
                    ""
                } else {
                    ", the shell goes on"
                },
            );
            shown.push_str(&marker);
        }
        line_start = line_end;
    }
    if error.is_none() {
        shown.push_str("> no error\n");
    }
    shown
}

#[test]
fn a_syntax_error_blames_the_opening_or_the_token_that_breaks_the_script() {
    let actual: Vec<String> = SCRIPTS_WITH_THEIR_ERRORS
        .split("---\n")
        .map(|described| {
            let script: String = described
                .split_inclusive('\n')
                .filter_map(|line| line.strip_prefix("  "))
                .collect();
            with_its_error(&script)
        })
        .collect();
    let actual = actual.join("---\n");
    assert_eq!(actual, SCRIPTS_WITH_THEIR_ERRORS);
}

/// The shell reads both forms of the script as the same.
#[test]
fn a_line_continuation_in_a_keyword_changes_nothing_in_the_error() {
    for script in [
        // The opening keyword.
        "if a; then b; else i\\\nf c; then d; fi",
        "if a; th\\\nen\n# shellcheck disable=SC2086\nfi",
        "ca\\\nse x in a) b;; c d) e",
        "func\\\ntion f() if a; then b",
        "fo\\\nr @f in a; do b; done",
        "sel\\\nect @f in a; do b; done",
        "for\\\n @f in a; do b; done",
        "fo\\\nr x of a b; do c; done",
        // The closing keyword.
        "a; do\\\nne",
        "while a; b; do\\\nne",
        "while a; b; done\\\n; c",
        "case x in a) b;; c d) e;; es\\\nac",
        "if a; then b; else\n# shellcheck disable=SC2086\nf\\\ni",
        // A word in the place of a `do` or an `in`.
        "for x in a; d\\\none",
        "for x in a; do\\\nne",
        "for x in a; d\\\no\\\nn\\\ne # c",
        "for x; don\\\ne",
        "select x in a; do\\\nne",
        "for ((i=0;;)); d\\\none",
        "for ((i=0;;)) do\\\nne",
        "for x i\\\nf a; do b; done",
        "select x i\\\nf a; do b; done",
        "case x i\\\nf a) b;; esac",
        "for x in a; d\\\n",
        "for x in a; d\\\n b; done",
        "for x in a; do\\\n{ b; }; done",
    ] {
        let without_continuations = |text: &str| text.replace("\\\n", "");
        let described = |script: &str| {
            let error = syntax_error_in(script).unwrap();
            let start = without_continuations(&script[..error.byte_range.start]).len();
            let blamed = without_continuations(&script[error.byte_range]);
            (error.kind, error.code, error.stops_the_shell, start, blamed)
        };
        let whole = without_continuations(script);
        assert_eq!(described(script), described(&whole), "{script}");
    }
    let before_a_keyword = "if a; then b\n# shellcheck disable=SC2086\nf\\\ni";
    assert_eq!(syntax_error_in(before_a_keyword), None);
    // The first backslash escapes the second one, so the word ends with the line.
    let error = syntax_error_in("for x of\\\\\nb; do c; done").unwrap();
    assert_eq!(error.byte_range, 6..10);
}

#[test]
fn a_parsed_script_gives_the_error_and_then_the_comments_of_one_parse() {
    for script in ["echo $a\n", "echo $a\nfi\n", "if a; then\n"] {
        let spec = CheckSpec {
            script: script.to_string(),
            shell_type_override: Some(Shell::Bash),
            ..CheckSpec::default()
        };
        let parsed = ParsedScript::parse(&spec);
        assert_eq!(parsed.syntax_error(), syntax_error_in(script).as_ref());
        assert_eq!(parsed.output().root.is_some(), script.starts_with("echo"));
        assert_eq!(parsed.check(), check_script(&spec));
    }
}

/// The text of backticks and of a `trap` is parsed on its own, and the comments on a failure there
/// ask no directive on the command. See PARITY-NOTES.md, item 15.
#[test]
fn a_directive_hides_the_syntax_error_with_its_comments() {
    let error_in = |script: &str| {
        let spec = CheckSpec {
            script: script.to_string(),
            shell_type_override: Some(Shell::Bash),
            ..CheckSpec::default()
        };
        let parsed = ParsedScript::parse(&spec);
        let error = parsed
            .syntax_error()
            .map(|error| (&script[error.byte_range.clone()], error.code));
        let has_the_comment = parsed.output().notes.iter().any(|note| note.code == 1072);
        assert_eq!(error.is_some(), has_the_comment, "{script}");
        error.map(|(blamed, code)| (blamed.to_string(), code))
    };
    let with = |command: &str| error_in(&format!("echo hi\n{command}\n"));
    let under = |directive: &str, command: &str| {
        // One for the whole script hides them.
        let first = format!("# shellcheck disable={directive}\necho hi\n{command}\n");
        assert_eq!(error_in(&first), None, "{first}");
        with(&format!("# shellcheck disable={directive}\n{command}"))
    };
    for (command, blamed, code) in [
        ("x=`'`", "'", 1073),
        ("x=`echo \\`'\\``", "'", 1073),
        ("x=`cat <<E\n$(')\nE\n`", "'", 1073),
        ("cat <<E\n`'`\nE", "'", 1073),
        ("trap \"'\" EXIT", "'", 1073),
        ("x=`if a\nfi`", "if", 1049),
    ] {
        let found = |code| Some((blamed.to_string(), code));
        assert_eq!(with(command), found(code), "{command}");
        assert_eq!(under("SC1072", command), found(code), "{command}");
        // SC1072 stands in for the code that this directive disables.
        assert_eq!(under("all", command), found(1072), "{command}");
    }
    // An array index is parsed after the script, where the directive is out of scope.
    assert_eq!(under("all", "a[`'`]=1"), Some(("'".to_string(), 1073)));
    for command in ["x=$(')", "cat <<E\n$(')\nE", "a[$(')]=1", "x=<(')"] {
        assert_eq!(with(command), Some(("'".to_string(), 1073)), "{command}");
        assert_eq!(under("all", command), None, "{command}");
    }
    // The second pair of backticks never closes. A directive for the whole script hides the
    // comments on the first only if the script parses.
    assert_eq!(
        error_in("#shellcheck disable=all\n`'``"),
        Some(("'".to_string(), 1072))
    );
}

/// A directive for the whole script hides the failure of a sub-parse, and the error after it is
/// the first one whose comments are shown.
#[test]
fn a_hidden_syntax_error_does_not_hide_the_one_after_it() {
    for (directive, commands, blamed, code) in [
        ("SC1072,SC1073,SC1009", "echo hi\nx=`'`\nfi", "fi", 1089),
        ("SC1072", "x=`'`\nfi", "fi", 1089),
        ("SC1072", "x=`'`\ny=`'`\nfi", "fi", 1089),
        ("SC1072", "trap \"it's\" EXIT\n)", ")", 1089),
        ("SC1072", "x=`'`\na (b", "(", 1088),
        ("SC1072", "x=`'`\na\n&& b", "&&", 1133),
        ("SC1072", "x=`'`\ny=`fi`", "fi", 1089),
        ("SC1072", "x=`y=\\`fi\\`; '`", "fi", 1089),
        // The text past the last command gets two comments, and a directive can hide one of them.
        ("SC1070", "a\n&& b", "&&", 1133),
        ("SC1070", "x=`a\n&& b`", "&&", 1133),
        ("SC1070", "case x in x) a ;; esac\n&& b", "&&", 1133),
        ("SC1133", "a\n&& b", "&&", 1070),
        // A script that does not parse gets the comments on all errors in its backticks.
        ("SC1072", "x=`'`\nif a; then", "'", 1073),
    ] {
        let script = format!("# shellcheck disable={directive}\n{commands}\n");
        let error = syntax_error_in(&script).expect(&script);
        let found = (&script[error.byte_range], error.code);
        assert_eq!(found, (blamed, code), "{script}");
    }
}

/// Each pair of errors, each directive and each place of it: the typed error is there where a
/// comment says that the parse stopped.
#[test]
fn the_typed_error_is_there_with_the_comment_on_the_stop() {
    let errors = [
        "x=`'`",
        "x=$(')",
        "x=`a\n&& b`",
        "x=`fi`",
        "trap \"'\" EXIT",
        "cat <<E\n`'`\nE",
        "cat <<E\n$(')\nE",
        "a[`'`]=1",
        "a\n&& b",
        "fi",
        "a (b",
    ];
    let directives = [
        "all",
        "SC1072",
        "SC1073",
        "SC1072,SC1073,SC1009",
        "SC1070",
        "SC1133",
        "SC1070,SC1133",
        "SC1000-SC1071",
        "SC1070,SC1088,SC1089",
    ];
    for first in errors {
        for second in errors {
            for directive in directives {
                let directive = format!("# shellcheck disable={directive}\n");
                for script in [
                    format!("{directive}{first}\n{second}\n"),
                    format!("echo hi\n{directive}{first}\n{second}\n"),
                    format!("echo hi\n{first}\n{directive}{second}\n"),
                ] {
                    let parsed = parse_script_detailed(&ParseSpec {
                        script: script.clone(),
                        ..ParseSpec::default()
                    });
                    let notes = parsed.output.notes.iter();
                    let codes: Vec<i64> = notes.map(|note| note.code).collect();
                    let has_any = |wanted: &[i64]| codes.iter().any(|code| wanted.contains(code));
                    let error = parsed.syntax_error;
                    if has_any(&[1070, 1072, 1088, 1089]) {
                        assert!(error.is_some(), "{script}\n{codes:?}");
                    } else if !has_any(&[1133]) {
                        assert_eq!(error, None, "{script}\n{codes:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_open_constructs_and_the_stop_are_bytes_of_the_script() {
    let script = "é=1\nif a; then\n\techo \"$(b\n";
    let error = syntax_error_in(script).unwrap();
    let open: Vec<(Construct, &str)> = error
        .open_constructs
        .iter()
        .map(|open| (open.construct, script[open.start..].lines().next().unwrap()))
        .collect();
    assert_eq!(
        open,
        [
            (Construct::IfExpression, "if a; then"),
            (Construct::ThenClause, "then"),
            (Construct::SimpleCommand, "echo \"$(b"),
            (Construct::DoubleQuotedString, "\"$(b"),
            (Construct::CommandSubstitution, "$(b"),
        ]
    );
    assert_eq!(&script[error.byte_range], "$(");
    assert_eq!(error.stopped_at, script.len());
}

#[test]
fn an_error_at_the_end_of_backticks_stops_at_the_closing_backtick() {
    for script in ["echo `echo 'x`\n", "echo `echo 'x\\\n`\n"] {
        let error = syntax_error_in(script).unwrap();
        assert_eq!(error.stopped_at, script.rfind('`').unwrap(), "{script}");
    }
}

#[test]
fn a_word_behind_a_test_is_blamed_behind_the_redirections() {
    for script in ["[ a ] b", "[ a ] >out b", "[ a >out ] 2>&1 b"] {
        let error = syntax_error_in(script).expect(script);
        assert_eq!(error.stopped_at, script.len() - 1, "{script}");
    }
}

#[test]
fn a_here_document_names_the_line_that_nearly_ends_it() {
    let script = "cat <<\"END TEXT\"\nhello\n  END TEXT\necho after\n";
    let ErrorKind::UnterminatedHereDocument {
        end_token,
        near_miss,
        ..
    } = syntax_error_in(script).unwrap().kind
    else {
        panic!("another kind of error");
    };
    assert_eq!(end_token, "END TEXT");
    let line_start = script.find("  END TEXT").unwrap();
    assert_eq!(near_miss, Some(line_start + 2..line_start + 10));
}

#[test]
fn a_here_document_ends_at_its_word_with_the_carriage_return() {
    let error = syntax_error_in("cat <<EOF\r\nbody\n").unwrap();
    assert!(
        matches!(&error.kind, ErrorKind::UnterminatedHereDocument { end_token, .. } if end_token == "EOF\r")
    );
    assert_eq!(error.to_string(), "missing here-document end `EOF\\r`");
}

#[test]
fn the_escapes_in_a_here_document_word_read_as_in_bash() {
    for (word, end) in [
        (r"$'E\x00F'", "E"),
        (r"$'a\0b'c", "ac"),
        (r"$'\uZZZZ\UZ\xZ'", r"\uZZZZ\UZ\xZ"),
        (r"$'\u41\u00e9\U0001F600'", "A\u{e9}\u{1F600}"),
        (r"$'\x41\x414\x{41}\x{4142}z'", "AA4ABz"),
        (r"$'\xc3\xa9'", "\u{e9}"),
        (r"$'\uFFFD'", "\u{fffd}"),
        (r"$'\1012\502'", "A2B"),
        (r"$'\q\8\c'", r"\q\8\c"),
        (r"$'\cA\c?\c\\x'", "\u{1}\u{7f}\u{1c}x"),
        (
            r#"$'\a\b\e\E\f\t\v\\\'\"\?'"#,
            "\u{7}\u{8}\u{1b}\u{1b}\u{c}\t\u{b}\\'\"?",
        ),
    ] {
        let script = format!("cat <<{word}\nbody\n{end}\necho after\n");
        assert_eq!(syntax_error_in(&script), None, "{word}");
    }
}

#[test]
fn a_here_document_word_with_other_bytes_than_utf_8_matches_no_line() {
    for (word, line) in [
        ("$'\\xff'", "\u{fffd}"),
        ("$'\\xff\u{fffd}'", "\u{fffd}\u{fffd}"),
        ("$'\\xff\\uFFFD'", "\u{fffd}\u{fffd}"),
        ("$'\\ud800\u{fffd}'", "\u{fffd}\u{fffd}"),
        // ShellCheck ends this one at the first line of the body.
        ("$'\\xff\u{fffd}'", "$'xff\u{fffd}'\n\u{fffd}\u{fffd}"),
    ] {
        let script = format!("cat <<{word}\n{line}\necho 'after\n");
        let error = syntax_error_in(&script).unwrap();
        assert!(
            matches!(error.kind, ErrorKind::UnterminatedHereDocument { .. }),
            "{script}"
        );
        assert!(!error.stops_the_shell, "{script}");
    }
}

/// bash and dash read on for the word without its quotes, and take a quote that nothing closes for
/// text. Both warn or say nothing, and end with 0.
#[test]
fn a_here_document_that_only_shellcheck_ends_goes_on() {
    for (script, end) in [
        ("cat <<'a'b\n'a'b\necho 'x\n", "ab"),
        ("cat <<'a'b\n'a'b \necho 'x\n", "ab"),
        ("cat <<-\"a\"'b'\n\t\"a\"'b'\necho 'x\n", "ab"),
        ("cat <<\\\\E\nE\necho 'x\n", "\\E"),
        // The line `ab` ends the first document alone.
        ("cat <<'a'b <<'a'b\nab\n'a'b\n'a'b\necho 'x\n", "ab"),
    ] {
        for shell in [Shell::Bash, Shell::Dash] {
            let error = parse_script_detailed(&ParseSpec {
                script: script.to_string(),
                shell_flag_specified: true,
                shell_hint: Some(shell),
                ..ParseSpec::default()
            })
            .syntax_error
            .unwrap();
            let ErrorKind::UnterminatedHereDocument { end_token, .. } = &error.kind else {
                panic!("{script}: {error:?}");
            };
            assert_eq!(end_token, end, "{script}");
            assert!(!error.stops_the_shell, "{script}");
        }
    }
    // `$'E'` is `E` in bash and `$E` in dash.
    let script = "cat <<$'E'\n$'E'\necho 'x\n";
    assert!(!stops(Shell::Bash, script) && !stops(Shell::Dash, script));
    // The `)` is text of the document, so nothing closes the substitution.
    assert!(stops(Shell::Bash, "x=$(cat <<'a'b\n'a'b\n)\n"));
}

fn stops(shell: Shell, script: &str) -> bool {
    parse_script_detailed(&ParseSpec {
        script: script.to_string(),
        shell_flag_specified: true,
        shell_hint: Some(shell),
        ..ParseSpec::default()
    })
    .syntax_error
    .is_some_and(|error| error.stops_the_shell)
}

#[test]
fn an_arithmetic_expansion_stops_each_shell_except_bash() {
    let script = "echo $(( (1*)+1 ))\necho next\n";
    assert!(!stops(Shell::Bash, script));
    for shell in [Shell::Sh, Shell::Dash, Shell::Ksh, Shell::BusyboxSh] {
        assert!(stops(shell, script), "{shell:?}");
    }
}

/// What bash 5.3, ksh 93u+m 1.0.10, dash 0.5.13 and busybox 1.37 do: `true` where the shell stops.
#[test]
fn an_error_in_nested_text_stops_the_shells_that_parse_it_with_the_script() {
    for (script, bash, ksh, dash) in [
        ("cat <<EOF\n$(echo '\nEOF\n", false, false, true),
        ("cat <<EOF\n$(if a)\nEOF\n", false, false, true),
        ("cat <<EOF\n`if a`\nEOF\n", false, false, true),
        ("cat <<EOF\n$(echo `if a`)\nEOF\n", false, false, true),
        ("cat <<EOF\n${a\nEOF\n", false, false, true),
        ("cat <<EOF\n$(( (1*)+1 ))\nEOF\n", false, false, false),
        ("cat <<EOF\n$((1+)\nEOF\n", false, false, true),
        ("echo `if a`\n", false, true, true),
        ("echo `echo \"a`\n", false, true, true),
        ("echo `a |`\n", false, true, true),
        ("echo `fi`\n", false, true, false),
        ("echo `a; fi; b`\n", false, true, false),
        ("echo `cat <<EOF\n$(if a)\nEOF\n`\n", false, false, true),
        ("trap 'if a' EXIT\n", false, false, false),
        ("a[(]=1\n", false, true, true),
        ("a[1 + (2]=1\n", false, true, true),
        ("a[1+]=1\n", false, true, false),
        ("echo $[1+]\n", false, false, false),
        ("echo $[(1+]\n", false, true, true),
        ("echo $(( (1*)+1 ))\n", false, true, true),
        ("echo $(( $(if a) ))\n", true, true, true),
        ("echo $[ $(if a) ]\n", true, true, true),
        ("(( $(if a) ))\n", true, true, true),
        ("echo $(( `if a` ))\n", false, true, true),
        ("a[$(if a)]=1\n", true, true, true),
        ("a['('+]=1\n", false, true, false),
        ("a[\\(+]=1\n", false, true, false),
        ("a[\"(\"+]=1\n", false, true, false),
        ("( echo $(( (1*)+1 )) )\n", false, false, false),
        ("echo $(echo $(( (1*)+1 )))\n", false, false, false),
        ("echo `echo $(( (1*)+1 ))`\n", false, false, false),
        ("(( (1*)+1 ))\n", false, true, true),
        ("( (( (1*)+1 )) )\n", false, false, true),
    ] {
        let script = format!("{script}echo after\n");
        let verdicts = [
            Shell::Bash,
            Shell::Ksh,
            Shell::Sh,
            Shell::Dash,
            Shell::BusyboxSh,
        ]
        .map(|shell| stops(shell, &script));
        assert_eq!(verdicts, [bash, ksh, dash, dash, dash], "{script}");
    }
}

#[test]
fn double_brackets_stop_only_a_shell_that_knows_them() {
    for script in ["[[ $a $operator $b ]]; echo c", "[[ $a\necho c"] {
        for shell in [Shell::Bash, Shell::Ksh] {
            assert!(stops(shell, script), "{shell:?} {script}");
        }
        for shell in [Shell::Sh, Shell::Dash, Shell::BusyboxSh] {
            assert!(!stops(shell, script), "{shell:?} {script}");
        }
    }
}

#[test]
fn a_syntax_error_reads_as_a_sentence() {
    let messages = [
        "echo \"a\n",
        "fi\n",
        "if a\nfi\n",
        "if a; then\nfi\n",
        "a |\n",
        "a >\n",
        "a <<\n",
        "a\n&& b\n",
        "echo a (b)\n",
    ]
    .map(|script| syntax_error_in(script).unwrap().to_string());
    assert_eq!(
        messages,
        [
            "missing `\"` to close this `\"`",
            "`fi` without a matching `if`",
            "missing `then`",
            "missing command after `then`",
            "missing command after `|`",
            "missing file name after `>`",
            "missing word after `<<`",
            "`&&` at the start of a line",
            "unexpected `(`",
        ]
    );
}
