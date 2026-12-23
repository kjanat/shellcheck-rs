//! The syntax errors of [`rshellcheck_core::syntax_error`], through the public API.

use rshellcheck_core::parser::{ParseSpec, parse_script_detailed};
use rshellcheck_core::syntax_error::{Construct, ErrorKind};
use rshellcheck_core::{CheckSpec, ParsedScript, Shell, SyntaxError, check_script};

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
fn a_nul_ends_the_quoted_part_of_a_here_document_word() {
    for (word, end) in [("$'E\\x00F'", "E"), ("$'a\\0b'c", "ac")] {
        let script = format!("cat <<{word}\nbody\n{end}\necho after\n");
        assert_eq!(syntax_error_in(&script), None, "{word}");
    }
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

#[test]
fn an_arithmetic_command_is_two_subshells_in_a_shell_without_one() {
    let script = "(( (1*)+1 ))\necho next\n";
    for shell in [Shell::Bash, Shell::Ksh] {
        assert!(!stops(shell, script), "{shell:?}");
    }
    for shell in [Shell::Sh, Shell::Dash, Shell::BusyboxSh] {
        assert!(stops(shell, script), "{shell:?}");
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
