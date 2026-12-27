//! Sanctioned deviations: where the port is deliberately *not* bug-compatible.
//!
//! The gate's whole value is that any difference from the oracle is a defect, so
//! deviating from it needs more than an opinion. A hand-written list of scripts
//! would also rot on contact with the fuzzer, which invents new spellings of the
//! same shape faster than anyone can enumerate them.
//!
//! So a deviation is not recognised by matching text. It is recognised by a
//! *class*, and each class is decided by evidence the harness can gather at
//! comparison time — by examining the AST or asking the shell itself. If the evidence is unavailable (no such shell installed), the
//! difference counts as a divergence: this fails closed, never open.
//!
//! A class that asks the oracle about a twin of the script can get no answer: the
//! oracle ran out of time, or it crashed. That is no evidence for either side.
//! [`decided`] reports it, and the run counts a script without an answer.
//!
//! Adding a deviation means adding a class here, an entry in `PARITY-NOTES.md`
//! explaining what upstream does and why the port refuses to, and a test in the
//! port pinning the better behaviour.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::io::Write;
use std::process::Command;
use std::process::Stdio;

use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::analyzer_lib::StackData;
use rshellcheck_core::ast::Token;
use rshellcheck_core::data::shell_from_filename;
use rshellcheck_core::interface::Position;
use rshellcheck_core::parser::ParseSpec;
use rshellcheck_core::parser::parse_script_detailed;
use rshellcheck_core::syntax_error::ErrorKind;
use rshellcheck_core::syntax_error::SyntaxError;

use crate::CommentKey;
use crate::ReplacementKey;
use crate::oracle::Oracle;

mod directives;
mod equal_scripts;

/// The codes ShellCheck emits when a script does not parse: SC1073 names the
/// construct, SC1009 the enclosing one, SC1072 ends the run. Nothing else is
/// reported, and no analysis happens.
const FATAL_PARSE_CODES: [i64; 3] = [1073, 1009, 1072];

/// What ShellCheck says of a here document that no line ends: SC1044 where no line holds the end
/// token, SC1041 and SC1042 where one holds it with something else.
const UNTERMINATED_HERE_DOCUMENT: [i64; 3] = [1044, 1041, 1042];

/// SC1017 reports a carriage return.
const CARRIAGE_RETURN: i64 = 1017;
const CARRIAGE_RETURN_MESSAGE: &str = "Literal carriage return. Run script through tr -d '\\r' .";

/// What ShellCheck says of a here document that no line ends, where one holds the end token in
/// another case.
const END_TOKEN_IN_ANOTHER_CASE: i64 = 1043;

/// ShellCheck's note on a space after the end token of a here document, which it ends there.
const SPACE_AFTER_END_TOKEN: i64 = 1118;

pub struct Deviation {
    /// Stable id, quoted in gate/fuzz output and in `PARITY-NOTES.md`.
    pub id: &'static str,
    /// What the port does instead, in one line.
    pub what: &'static str,
}

const FALSE_PARSE_ERROR: Deviation = Deviation {
    id: "upstream-false-parse-error",
    what: "the shell accepts this script, so the port analyses it instead of \
           rejecting the whole file",
};

const INTERPRETER_PATH_TYPO: Deviation = Deviation {
    id: "interpreter-path-typo",
    what: "the port diagnoses a likely misspelling in the interpreter directory",
};

const FUNCTION_TAIL_CD: Deviation = Deviation {
    id: "upstream-function-tail-cd",
    what: "upstream exempts a directory change by its place in a function, the port by \
           whether its status reaches the end",
};

const COMPLETED_PARSE_NOTES: Deviation = Deviation {
    id: "completed-statement-notes",
    what: "parse notes from complete top-level statements survive a later fatal parse",
};
const UNCLOSED_TEST_QUOTE: Deviation = Deviation {
    id: "unclosed-test-quote",
    what: "the port identifies an unterminated quote instead of a missing test operator",
};

const ADDED_DIALECT: Deviation = Deviation {
    id: "added-dialect",
    what: "the shebang or shell= directive names a dialect upstream lacks, so the port \
           checks the script as that dialect's upstream floor",
};

const SIGNAL_ONLY_CLEANUP_TRAP: Deviation = Deviation {
    id: "signal-only-cleanup-trap",
    what: "the port warns that a cleanup trap handles signals without EXIT",
};

const REFUSED_BY_BASH: Deviation = Deviation {
    id: "refused-by-bash",
    what: "bash refuses this script, and the port says so where upstream has no error",
};

const STABLE_TRAP_VARIABLES: Deviation = Deviation {
    id: "stable-trap-variables",
    what: "the port withholds SC2064 for trap variables assigned before the trap and never \
           written after it",
};

const EQUAL_CONSTANTS: Deviation = Deviation {
    id: "equal-constants",
    what: "the port withholds \"always true\" and \"always false\" where the value can equal both \
           constants",
};

const SPLIT_KEYWORD: Deviation = Deviation {
    id: "split-keyword",
    what: "the port reads a keyword that a line continuation splits, as the shell does",
};

const LATER_STOP: Deviation = Deviation {
    id: "later-parse-stop",
    what: "the shell refuses this script too, but reads past the place where upstream stops, and the \
           port stops where the shell does",
};

const BACKTICKS_OVER_LINES: Deviation = Deviation {
    id: "backticks-over-lines",
    what: "the port gives SC2016 for a command in backticks over several lines, as upstream does \
           for the same text on one line",
};

const GUARD_AFTER_LINE_FEED: Deviation = Deviation {
    id: "guard-after-line-feed",
    what: "the port gives SC2154 where a `-` or a `?` after a line feed in an expansion is no \
           default",
};

const BATS_TEST_WITHOUT_NAME: Deviation = Deviation {
    id: "bats-test-without-name",
    what: "bats reads no test without a name and bash refuses the text, so the port rejects the \
           file",
};

const LETTERS_OUTSIDE_ASCII: Deviation = Deviation {
    id: "letters-outside-ascii",
    what: "the port takes a letter outside ASCII in the name of a variable where the shell does; \
           upstream takes one that has a case for every shell, and calls its expansion wrong",
};

const BACKTICKS_END_HERE_DOCUMENT: Deviation = Deviation {
    id: "backticks-end-here-document",
    what: "the port ends a here document where the backticks around its word close, as dash and \
           bash do, and upstream takes the lines below for its body",
};

const TEXT_OVER_LINES: Deviation = Deviation {
    id: "text-over-lines",
    what: "the port reads a text over several lines as one text, and upstream takes one of its \
           lines for all of it",
};

const BRACE_LIST_WITH_A_DOLLAR: Deviation = Deviation {
    id: "brace-list-with-a-dollar",
    what: "the port withholds SC2051 and SC2175 where the `$` next to `..` is text in one of several \
           elements in braces, which are no range",
};

const SHORT_ESCAPE: Deviation = Deviation {
    id: "short-escape",
    what: "the port reads the escape after a short one in $'..', as the shell does, and upstream \
           leaves its backslash",
};

const RETURN_OUTSIDE_A_FUNCTION: Deviation = Deviation {
    id: "return-outside-a-function",
    what: "bash goes on after a `return` that has nothing to return from, so the port calls \
           the command behind it reachable",
};

const EMPTY_BEFORE_ANOTHER: Deviation = Deviation {
    id: "empty-assignment-before-another",
    what: "in `a= b=1` and `a= 2>/dev/null` nothing behind the space can be the value of `a`, \
           so the port has no SC1007",
};

const ENV_SPLIT_SHEBANG: Deviation = Deviation {
    id: "env-split-shebang",
    what: "the port reads the options, quotes and variables of `env -S` in a shebang as env does; \
           upstream takes the operand of an option or a variable for the program",
};

const UNICODE_MINUS: Deviation = Deviation {
    id: "unicode-minus",
    what: "the port names a Unicode dash in arithmetic, where upstream reads a command or stops",
};

const LATE_HERE_DOCUMENT: Deviation = Deviation {
    id: "late-here-document",
    what: "the port reads the body of a here document in an array index or in another here \
           document, and upstream drops it",
};

/// The codes upstream emits for an unknown interpreter: SC1071 for a shell on
/// its refusal list, SC1008 for any other shebang, SC1103 for a `shell=`
/// directive.
const UNKNOWN_INTERPRETER_CODES: [i64; 3] = [1071, 1008, 1103];

/// The shell the parser assumes before it reads the script: the one `--shell`
/// names, else the one the file name's extension implies, as
/// `checker::check_script_as` decides it for the port's own run.
pub fn shell_hint(filename: &str, shell: Option<&str>) -> Option<Shell> {
    shell
        .and_then(crate::parse_dialect)
        .map(Dialect::floor)
        .or_else(|| shell_from_filename(filename))
}

fn parsed_root(script: &str, filename: &str) -> Option<rshellcheck_core::ast::Token> {
    let hint = shell_from_filename(filename);
    rshellcheck_core::parser::parse_script_with(filename, script, false, hint)
        .root
        .or_else(|| {
            let first = script.lines().next()?;
            rshellcheck_core::parser::parse_script_with(
                filename,
                &format!("{first}\n"),
                false,
                hint,
            )
            .root
        })
}

/// The lines of a script up to its shebang, which can stand below comments and blank lines. The
/// first line where the script has no shebang.
fn up_to_the_shebang(script: &str, filename: &str) -> Option<String> {
    use rshellcheck_core::ast::InnerToken;
    let hint = shell_from_filename(filename);
    let end_of_shebang = |text: &str| {
        let parsed = rshellcheck_core::parser::parse_script_with(filename, text, false, hint);
        let mut shebang_id = None;
        parsed.root?.visit_preorder(&mut |token| {
            if let InnerToken::T_Script { shebang, .. } = &*token.inner {
                shebang_id = Some(shebang.id());
            }
        });
        let (_, end) = parsed.positions.get(&shebang_id?)?;
        usize::try_from(end.line).ok()
    };
    let first = script.lines().next()?;
    // The first line of a script that does not parse is enough, as in `parsed_root`.
    let lines = end_of_shebang(script).or_else(|| end_of_shebang(&format!("{first}\n")))?;
    let lines: Vec<_> = script.lines().take(lines).collect();
    Some(format!("{}\n", lines.join("\n")))
}

fn upstream_refuses_body(root: &rshellcheck_core::ast::Token) -> bool {
    use rshellcheck_core::ast::Annotation;
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::T_Annotation { annotations, token } = &*root.inner else {
        return false;
    };
    if annotations
        .iter()
        .any(|a| matches!(a, Annotation::ShellOverride(_)))
    {
        return false;
    }
    let InnerToken::T_Script { shebang, .. } = &*token.inner else {
        return false;
    };
    let InnerToken::T_Literal(sb) = &*shebang.inner else {
        return false;
    };
    rshellcheck_core::parser::is_valid_shell(&rshellcheck_core::ast_lib::executable_from_shebang(
        sb,
    )) == Some(false)
}

fn added_dialect(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    if shell.is_some() {
        return None;
    }
    let root = parsed_root(script, filename)?;
    let dialect = rshellcheck_core::analyzer_lib::named_dialect(&root).filter(|d| d.is_added())?;
    let flagged: Vec<_> = oracle
        .iter()
        .filter(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
        .collect();
    if flagged.len() > 1
        || port
            .iter()
            .any(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
    {
        return None;
    }
    // Upstream checks the body where it takes another word of the shebang for the shell.
    let refused = upstream_refuses_body(&root) && !flagged.iter().any(|flag| flag.code == 1008);
    let consistent = flagged.first().is_none_or(|flag| match flag.code {
        1071 => refused && (flag.line, flag.column) == (1, 1),
        1008 => !refused && (flag.line, flag.column) == (1, 1),
        _ => !refused,
    });
    if !consistent {
        return None;
    }
    let floor_name = Dialect::from(dialect.floor()).name();
    let floor = oracle_on_a_twin(runner?, script, filename, Some(floor_name))?;
    // The oracle gives SC1103 for the floor too, and the others for the script up to the shebang.
    if let Some(flag) = flagged.first() {
        let is_given = if flag.code == 1103 {
            floor.contains(flag)
        } else {
            let shebang = up_to_the_shebang(script, filename)?;
            oracle_on_a_twin(runner?, &shebang, filename, None)?.contains(flag)
        };
        if !is_given {
            return None;
        }
    }
    // Upstream still checks the shebang of a body it refuses, and the comments before the
    // first command. It must find there what it finds for the floor, and nothing else.
    let header = 1 + script
        .lines()
        .skip(1)
        .take_while(|line| line.trim_start().is_empty() || line.trim_start().starts_with('#'))
        .count();
    let is_in_header = |k: &CommentKey| usize::try_from(k.line).is_ok_and(|line| line <= header);
    // It also reports the carriage returns there where the script disables SC1017.
    let is_silenced = |k: &CommentKey| is_a_silenced_carriage_return(script, &root, k);
    let given = oracle
        .iter()
        .filter(|k| !flagged.contains(k) && !is_silenced(k));
    let expected = floor.iter().filter(|k| is_in_header(k) && !is_silenced(k));
    if refused && !given.eq(expected) {
        return None;
    }
    let policy = rshellcheck_core::dialect_policy::Policy::of(dialect, &root);
    Some(
        floor
            .into_iter()
            .filter(|k| k.code != 1103 && policy.keeps(k.code))
            .collect(),
    )
}

/// The oracle's findings for the shell that the port reads in a shebang with `env -S`, where only the
/// oracle calls it unrecognized. The evidence is that it does so for the shebang alone, and that the
/// port takes the words behind `env` for a shell that both tools know, or for a variable.
fn env_split_shebang(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_unrecognized = |k: &&CommentKey| k.code == 1008 && (k.line, k.column) == (1, 1);
    let flag = oracle.iter().find(is_unrecognized)?;
    if shell.is_some() || port.iter().any(|k| k.code == flag.code) {
        return None;
    }
    let header = up_to_the_shebang(script, filename)?;
    let shebang = header.lines().last()?.trim_start().strip_prefix("#!")?;
    let (program, _) = shebang.trim_start().split_once(char::is_whitespace)?;
    let name = rshellcheck_core::ast_lib::executable_from_shebang(shebang);
    let is_a_shell = rshellcheck_core::parser::is_valid_shell(&name) == Some(true);
    if program.rsplit('/').next() != Some("env") || !(is_a_shell || name.is_empty()) {
        return None;
    }
    if !oracle_on_a_twin(runner?, &header, filename, None)?.contains(flag) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    oracle_on_a_twin(runner?, script, filename, Some(floor))
}

/// Whether a directive for the whole script disables this code, also in the oracle's parse error.
fn is_disabled(code: i64, root: &rshellcheck_core::ast::Token) -> bool {
    rshellcheck_core::ast_lib::is_annotation_ignoring_code(code, root)
}

/// Whether a finding is the SC1017 of a carriage return in a script that disables SC1017. The oracle
/// gives those above the directive unless the whole script parses.
fn is_a_silenced_carriage_return(
    script: &str,
    root: &rshellcheck_core::ast::Token,
    k: &CommentKey,
) -> bool {
    *k == carriage_return_at((k.line, k.column))
        && is_disabled(CARRIAGE_RETURN, root)
        && byte_at(script, k.line, k.column).is_some_and(|at| script[at..].starts_with('\r'))
}

/// The findings that only the port has, and the script up to where the last of their statements is
/// complete. `None` unless all of them are parse notes, and nothing else differs before the parse
/// error of both tools.
fn completed_statements<'a, 'b>(
    script: &'a str,
    filename: &str,
    shell: Option<&str>,
    port: &'b [CommentKey],
    oracle: &[CommentKey],
) -> Option<(Vec<&'b CommentKey>, &'a str)> {
    if !oracle.iter().any(|k| k.code == 1072) {
        return None;
    }
    let extra: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
    if extra.is_empty()
        || extra
            .iter()
            .any(|k| !(1000..2000).contains(&k.code) || FATAL_PARSE_CODES.contains(&k.code))
        || !port.iter().filter(|k| !extra.contains(k)).eq(oracle.iter())
    {
        return None;
    }
    let prefix = completed_prefix(script, filename, shell, &extra)?;
    Some((extra, prefix))
}

/// Whether every finding that only the port has is a parse note on a complete statement before the
/// parse error of both tools. The evidence is the oracle's own answer on the script up to there: it
/// parses that text, and gives each of the notes as often as the port does.
fn completed_statement_notes(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    // Demand a prefix that the oracle parses, and on which it reproduces every
    // extra finding exactly. Never waive an arbitrary added SC1xxx diagnostic.
    let Some((extra, prefix)) = completed_statements(script, filename, shell, port, oracle) else {
        return false;
    };
    // The oracle refuses a dialect that it lacks. `added_dialect` compares with its answer for the
    // floor of that dialect, so this asks for the floor too. A parse note needs no data flow
    // analysis, which takes most of ShellCheck's time on a long script.
    let floor = parsed_root(prefix, filename)
        .and_then(|root| rshellcheck_core::analyzer_lib::named_dialect(&root))
        .filter(|dialect| dialect.is_added())
        .map(|dialect| Dialect::from(dialect.floor()).name());
    runner
        .and_then(|runner| {
            runner.without_extended_analysis(|| {
                oracle_on_a_twin(runner, prefix, filename, shell.or(floor))
            })
        })
        .is_some_and(|answer| {
            !answer.iter().any(|k| FATAL_PARSE_CODES.contains(&k.code))
                && extra.iter().all(|k| times(&answer, k) == times(port, k))
        })
}

/// Whether the notes of [`completed_statement_notes`] are those of the port alone for a letter
/// outside ASCII. The oracle gives SC1090 for `source "$é"`, whose `$é` it reads as an expansion,
/// and the port gives SC1091 for the file. The evidence is that the script up to where the
/// statements are complete differs in such letters and in nothing else, and that the port gives
/// each of the notes there as often as in the script.
fn completed_statement_letters(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    if !script.contains(rshellcheck_core::parser::is_cased_letter_outside_ascii) {
        return false;
    }
    let explained = || {
        let (extra, prefix) = completed_statements(script, filename, shell, port, oracle)?;
        let keys = crate::port_keys(prefix, filename, shell).ok()?;
        let answer = oracle_on_a_twin(runner?, prefix, filename, shell)?;
        let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
        if keys.iter().chain(&answer).any(is_fatal)
            || !extra.iter().all(|k| times(&keys, k) == times(port, k))
        {
            return None;
        }
        // The oracle refuses a dialect that it lacks for the prefix too.
        let classes = [&LETTERS_OUTSIDE_ASCII, &ADDED_DIALECT];
        explain(&classes, prefix, filename, shell, &keys, &answer, runner)
    };
    explained().is_some_and(|classes| classes.iter().any(|c| c.id == LETTERS_OUTSIDE_ASCII.id))
}

/// The script up to where the last statement with one of `notes` is complete. `None` where the
/// port does not give all of them there.
///
/// Each prefix is parsed with an `if` after it that has no command, so the parser stops there or
/// before and gives only the notes of complete top-level statements. It keeps such a note whatever
/// follows. So the prefixes that give all of `notes` come after those that do not, and a binary
/// search finds the first one. A parse of each prefix in turn takes time that grows with the square
/// of the length. Without the `if` the order fails at an array index that is no expression: the
/// parser reads those last, in a script that it has read to the end, and then gives no notes.
/// A cut inside `&&` breaks the order too: `echo $10 &` is complete and `echo $10 &&` is not. The
/// search ends at a prefix that gives all of `notes` there too.
fn completed_prefix<'a>(
    script: &'a str,
    filename: &str,
    shell: Option<&str>,
    notes: &[&CommentKey],
) -> Option<&'a str> {
    let hint = shell_hint(filename, shell);
    let gives_each_note = |end: &usize| {
        let stopped = format!("{}\nif\n", &script[..*end]);
        let parsed =
            rshellcheck_core::parser::parse_script_with(filename, &stopped, shell.is_some(), hint);
        notes.iter().all(|k| {
            parsed.notes.iter().any(|note| {
                note.code == k.code
                    && note.start.line == k.line
                    && reported_place(script, &note.start) == Some((k.line, k.column))
            })
        })
    };
    let ends: Vec<usize> = script
        .match_indices([';', '\n', '&'])
        .map(|(start, separator)| start + separator.len())
        .collect();
    let end = *ends.get(ends.partition_point(|end| !gives_each_note(end)))?;
    Some(&script[..end])
}

fn unclosed_test_quote(script: &str, port: &[CommentKey], oracle: &[CommentKey]) -> bool {
    let is_the_stop = |k: &&CommentKey| k.code == 1072;
    let removed: Vec<_> = oracle
        .iter()
        .filter(is_the_stop)
        .filter(|k| !port.contains(k))
        .collect();
    let added: Vec<_> = port
        .iter()
        .filter(is_the_stop)
        .filter(|k| !oracle.contains(k))
        .collect();
    if removed.len() != 1 || added.len() != 1 {
        return false;
    }
    let old = removed[0];
    let new = added[0];
    if old.code != 1072
        || new.code != 1072
        || old.level != new.level
        || old.fix != new.fix
        || !matches!(
            old.message.as_str(),
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again."
                | "Expected a test operator. Fix any mentioned problems and try again."
                | "Unexpected operator. Fix any mentioned problems and try again."
                | " Fix any mentioned problems and try again."
        )
        || !matches!(
            new.message.as_str(),
            "Expected end of single quoted string. Fix any mentioned problems and try again."
                | "Expected end of double quoted string. Fix any mentioned problems and try again."
        )
        || !oracle
            .iter()
            .any(|k| k.code == 1073 && k.message.contains("test expression"))
    {
        return false;
    }
    // A report counts a tab as one column.
    let eof = script.chars().fold((1, 1), |(line, col), c| match c {
        '\n' => (line + 1, 1),
        _ => (line, col + 1),
    });
    if (new.line, new.column) != eof || (new.end_line, new.end_column) != eof {
        return false;
    }
    // Independent syntax-only shell evidence, never execute the input.
    let Ok(mut child) = Command::new("bash")
        .args(["--noprofile", "--norc", "-n"])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let Some(mut input) = child.stdin.take() else {
        return false;
    };
    if input.write_all(script.as_bytes()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }
    drop(input);
    child.wait_with_output().is_ok_and(|out| {
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr)
                .contains("unexpected EOF while looking for matching")
    })
}

/// The oracle's findings with the port's SC1072 in place of its own, for what else differs.
fn with_the_stop_of(port: &[CommentKey], oracle: &[CommentKey]) -> Vec<CommentKey> {
    let stop = port.iter().find(|k| k.code == 1072 && !oracle.contains(k));
    let replaced = |k: &CommentKey| match stop {
        Some(stop) if k.code == 1072 && !port.contains(k) => stop.clone(),
        _ => k.clone(),
    };
    oracle.iter().map(replaced).collect()
}

/// Upstream's second function-body exemption: `child` is followed by exactly
/// one more statement, a bare `return` or `exit`, or one passing `$?`.
fn precedes_status_passthrough(
    commands: &[rshellcheck_core::ast::Token],
    child: &rshellcheck_core::ast::Token,
) -> bool {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast_lib::get_literal_string;
    let Some(at) = commands.iter().position(|t| t.id() == child.id()) else {
        return false;
    };
    let [next] = &commands[at + 1..] else {
        return false;
    };
    let InnerToken::T_Pipeline {
        separators,
        commands: stages,
    } = &*next.inner
    else {
        return false;
    };
    let [stage] = stages.as_slice() else {
        return false;
    };
    let InnerToken::T_Redirecting { redirs, cmd } = &*stage.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner else {
        return false;
    };
    if !separators.is_empty() || !redirs.is_empty() || !assignments.is_empty() {
        return false;
    }
    let Some((name, args)) = words.split_first() else {
        return false;
    };
    if !matches!(get_literal_string(name).as_deref(), Some("return" | "exit")) {
        return false;
    }
    match args {
        [] => true,
        [arg] => {
            if let InnerToken::T_NormalWord(parts) = &*arg.inner
                && let [part] = parts.as_slice()
                && let InnerToken::T_DollarBraced { braced: false, op } = &*part.inner
            {
                get_literal_string(op).as_deref() == Some("?")
            } else {
                false
            }
        }
        _ => false,
    }
}

/// The SC2164 findings that only the port gives, and the ones that only the oracle gives.
/// `None` where nothing or anything else differs.
fn only_sc2164_differs<'a>(
    port: &'a [CommentKey],
    oracle: &'a [CommentKey],
) -> Option<(Vec<&'a CommentKey>, Vec<&'a CommentKey>)> {
    let extra: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
    let missing: Vec<_> = oracle.iter().filter(|k| !port.contains(k)).collect();
    if (extra.is_empty() && missing.is_empty())
        || extra.iter().chain(&missing).any(|k| k.code != 2164)
    {
        return None;
    }
    let remaining = port.iter().filter(|k| !extra.contains(k));
    remaining
        .eq(oracle.iter().filter(|k| !missing.contains(k)))
        .then_some((extra, missing))
}

/// Whether `command` is a `cd`, a `pushd` or a `popd`.
fn changes_directory(command: &rshellcheck_core::ast::Token) -> bool {
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
        return false;
    };
    words
        .first()
        .and_then(rshellcheck_core::ast_lib::get_literal_string)
        .is_some_and(|name| matches!(name.as_str(), "cd" | "pushd" | "popd"))
}

// Recognize the upstream predicate AND an ancestor that can overwrite the
// command's status. Match the precise diagnostic span; never waive SC2164 by code.
//
// The other way round, an SC2164 that only the oracle gives must stand at a command whose
// status a function with a subshell as its body returns, as in `f() ( cd dir )`.
fn function_tail_cd(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> bool {
    use rshellcheck_core::ast::InnerToken;
    let Some((extra, missing)) = only_sc2164_differs(port, oracle) else {
        return false;
    };
    // Dash returns the status of the `cd` from `x=$(cd dir) >$(cmd)`, and bash the one of `cmd`.
    // A difference counts only in a dialect that is known to do what it needs.
    let params = std::cell::LazyCell::new(|| port_parameters(script, filename, shell));
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let Some(root) = parsed.root else {
        return false;
    };
    let (parents, tokens) = rshellcheck_core::analyzer_lib::build_maps(&root);
    extra.iter().chain(&missing).all(|finding| {
        tokens.values().any(|command| {
            if !changes_directory(command) {
                return false;
            }
            let Some((start, end)) = parsed.positions.get(&command.id()) else {
                return false;
            };
            if reported_place(script, start) != Some((finding.line, finding.column))
                || reported_place(script, end) != Some((finding.end_line, finding.end_column))
            {
                return false;
            }
            if missing.contains(finding) {
                return ends_a_subshell_function(command, &parents, &tokens, params.as_ref());
            }
            let mut child = command;
            let mut overwritten = false;
            while let Some(parent) = parents.get(&child.id()).and_then(|id| tokens.get(id)) {
                let follows = |commands: &[rshellcheck_core::ast::Token]| {
                    commands.iter().any(|t| t.id() == child.id())
                        && commands.last().is_some_and(|t| t.id() != child.id())
                };
                match &*parent.inner {
                    InnerToken::T_BraceGroup(commands) => {
                        if parents
                            .get(&parent.id())
                            .and_then(|id| tokens.get(id))
                            .is_some_and(|t| matches!(&*t.inner, InnerToken::T_Function { .. }))
                        {
                            return overwritten
                                && (commands.last().is_some_and(|t| t.id() == child.id())
                                    || precedes_status_passthrough(commands, child));
                        }
                        overwritten |= follows(commands);
                    }
                    InnerToken::T_Subshell(commands) | InnerToken::T_Pipeline { commands, .. } => {
                        overwritten |= follows(commands);
                    }
                    InnerToken::T_IfExpression { clauses, elses } => {
                        overwritten |=
                            clauses.iter().any(|(_, body)| follows(body)) || follows(elses);
                    }
                    InnerToken::T_CaseExpression { cases, .. } => {
                        overwritten |= cases.iter().any(|(kind, _, body)| {
                            follows(body)
                                || (*kind != rshellcheck_core::ast::CaseType::CaseBreak
                                    && body.iter().any(|t| t.id() == child.id()))
                        });
                    }
                    InnerToken::T_DollarExpansion(commands)
                    | InnerToken::T_Backticked(commands) => {
                        overwritten |= follows(commands)
                            || assignment_with_the_status_of(
                                parent,
                                &parents,
                                &tokens,
                                |redirection| {
                                    takes_the_status(redirection, params.as_ref()) == Some(true)
                                },
                            )
                            .is_none();
                    }
                    InnerToken::T_Banged(_)
                    | InnerToken::T_Backgrounded(_)
                    | InnerToken::T_KshCoprocess(_)
                    | InnerToken::T_CoProc { .. }
                    | InnerToken::T_SelectIn { .. }
                    | InnerToken::T_ForIn { .. }
                    | InnerToken::T_ForArithmetic { .. }
                    | InnerToken::T_WhileExpression { .. }
                    | InnerToken::T_UntilExpression { .. } => overwritten = true,
                    InnerToken::T_Function { .. } => return false,
                    _ => {}
                }
                child = parent;
            }
            false
        })
    })
}

/// The dialect that the port reads a script as, also where it stops in it.
fn port_dialect(script: &str, filename: &str, shell: Option<&str>) -> Dialect {
    let spec = rshellcheck_core::parser::ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_hint: shell_from_filename(filename),
        ..rshellcheck_core::parser::ParseSpec::default()
    };
    rshellcheck_core::parser::parse_script_as(&spec, shell.and_then(crate::parse_dialect)).dialect
}

/// The command whose status is the status of `substitution`: `x=$(cd dir)` and no more. The
/// substitution is the whole value of the only assignment, and no command name follows. Bash
/// and dash return the status of the `cd` there, so an SC2164 for it corrects nothing. A
/// redirection that runs a command takes the status in some shells: a command with one that
/// `takes_it` accepts is refused.
///
/// The port follows more shapes, such as `x=a$(cd dir)b` and `x=$(true) y=$(cd dir)`. Its unit
/// tests hold those: an SC2164 for one of them would be sanctioned here.
fn assignment_with_the_status_of<'a>(
    substitution: &rshellcheck_core::ast::Token,
    parents: &rshellcheck_core::idhash::IdMap<rshellcheck_core::ast::Id, rshellcheck_core::ast::Id>,
    tokens: &'a rshellcheck_core::idhash::IdMap<
        rshellcheck_core::ast::Id,
        rshellcheck_core::ast::Token,
    >,
    takes_it: impl Fn(&rshellcheck_core::ast::Token) -> bool,
) -> Option<&'a rshellcheck_core::ast::Token> {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast::Token;
    let parent = |t: &Token| parents.get(&t.id()).and_then(|id| tokens.get(id));
    let only = |parts: &[Token], part: &Token| matches!(parts, [one] if one.id() == part.id());
    let mut part = substitution;
    let mut up = parent(part);
    if let Some(quoted) = up
        && let InnerToken::T_DoubleQuoted(parts) = &*quoted.inner
    {
        if !only(parts, part) {
            return None;
        }
        part = quoted;
        up = parent(quoted);
    }
    let word = up?;
    let (Some(assignment), InnerToken::T_NormalWord(parts)) = (parent(word), &*word.inner) else {
        return None;
    };
    let (Some(command), InnerToken::T_Assignment { indices, value, .. }) =
        (parent(assignment), &*assignment.inner)
    else {
        return None;
    };
    let status_is_taken = parent(command).is_some_and(|redirecting| {
        matches!(
            &*redirecting.inner,
            InnerToken::T_Redirecting { redirs, .. } if redirs.iter().any(takes_it)
        )
    });
    let returned = only(parts, part)
        && indices.is_empty()
        && value.id() == word.id()
        && !status_is_taken
        && matches!(
            &*command.inner,
            InnerToken::T_SimpleCommand { assignments, words }
                if words.is_empty() && only(assignments, assignment)
        );
    returned.then_some(command)
}

/// Whether `redirection` of a command without a name leaves its own status in `dialect`. `None`
/// when it runs a command and no run of that shell settles what the status is. The port says which
/// commands never run, as the one in `n=a; .. >"${n:-$(cmd)}"`.
fn takes_the_status(
    redirection: &rshellcheck_core::ast::Token,
    params: Option<&rshellcheck_core::analyzer_lib::Parameters>,
) -> Option<bool> {
    use rshellcheck_core::Dialect;
    use rshellcheck_core::ast::InnerToken;
    let dialect = params.map(|params| params.dialect);
    let never_runs = |op| {
        params.is_some_and(|params| {
            let redirecting = params.parent(redirection).map(|t| &*t.inner);
            matches!(redirecting, Some(InnerToken::T_Redirecting { cmd, .. })
                if rshellcheck_core::analytics::leaves_its_word_out(params, cmd, op))
        })
    };
    let mut answers = Vec::new();
    let mut pending = vec![redirection];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. } => {
                answers.push(dialect.and_then(Dialect::redirection_takes_the_status));
            }
            InnerToken::T_ProcSub { op, .. } => {
                answers.push(dialect.and_then(|d| d.process_substitution_takes_the_status(op)));
            }
            InnerToken::T_DollarBraced { op, .. } if never_runs(op) => {}
            _ => t.inner.for_each_child(|c| pending.push(c)),
        }
    }
    if answers.contains(&Some(true)) {
        return Some(true);
    }
    (!answers.contains(&None)).then_some(false)
}

/// Whether the status of `command` is the status of a function whose body is a subshell, as
/// in `f() ( cd dir )`. ShellCheck exempts the last `cd` of a body in braces only. Every
/// construct on the way up must hand the status on, and any other one refuses.
fn ends_a_subshell_function(
    command: &rshellcheck_core::ast::Token,
    parents: &rshellcheck_core::idhash::IdMap<rshellcheck_core::ast::Id, rshellcheck_core::ast::Id>,
    tokens: &rshellcheck_core::idhash::IdMap<
        rshellcheck_core::ast::Id,
        rshellcheck_core::ast::Token,
    >,
    params: Option<&rshellcheck_core::analyzer_lib::Parameters>,
) -> bool {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast::Token;
    let mut child = command;
    while let Some(parent) = parents.get(&child.id()).and_then(|id| tokens.get(id)) {
        let last = |commands: &[Token]| commands.last().is_some_and(|t| t.id() == child.id());
        let hands_on = match &*parent.inner {
            InnerToken::T_Function { body, .. } => {
                let group = match &*child.inner {
                    InnerToken::T_Redirecting { cmd, .. } => cmd,
                    _ => child,
                };
                return body.id() == child.id()
                    && matches!(&*group.inner, InnerToken::T_Subshell(_));
            }
            InnerToken::T_Redirecting { cmd, .. } => cmd.id() == child.id(),
            InnerToken::T_Pipeline { commands, .. } => commands.len() == 1,
            InnerToken::T_Subshell(commands) | InnerToken::T_BraceGroup(commands) => last(commands),
            InnerToken::T_IfExpression { clauses, elses } => {
                clauses.iter().any(|(_, body)| last(body)) || last(elses)
            }
            InnerToken::T_AndIf { rhs, .. } | InnerToken::T_OrIf { rhs, .. } => {
                rhs.id() == child.id()
            }
            InnerToken::T_DollarExpansion(commands) | InnerToken::T_Backticked(commands) => {
                let returned =
                    assignment_with_the_status_of(parent, parents, tokens, |redirection| {
                        takes_the_status(redirection, params) != Some(false)
                    });
                match returned.filter(|_| last(commands)) {
                    Some(assignment) => {
                        child = assignment;
                        continue;
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if !hands_on {
            return false;
        }
        child = parent;
    }
    false
}

fn port_parameters(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<rshellcheck_core::analyzer_lib::Parameters> {
    let dialect = shell.and_then(crate::parse_dialect);
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    Some(rshellcheck_core::analyzer_lib::make_parameters_as(
        parsed.root?,
        parsed.positions,
        dialect,
        shell_from_filename(filename),
        None,
    ))
}

/// The warnings that a check of the port withholds on purpose.
type WithheldWarnings = fn(
    &rshellcheck_core::analyzer_lib::Parameters,
) -> Vec<rshellcheck_core::interface::PositionedComment>;

/// The classes of warnings the port withholds, with their codes and what lists them.
const WITHHELD: [(&Deviation, &[i64], WithheldWarnings); 3] = [
    (
        &STABLE_TRAP_VARIABLES,
        &[2064],
        rshellcheck_core::checks::commands::withheld_trap_warnings,
    ),
    (
        &EQUAL_CONSTANTS,
        &[2055, 2056, 2252, 2333, 2334],
        rshellcheck_core::analytics::withheld_equal_constant_warnings,
    ),
    (
        &BRACE_LIST_WITH_A_DOLLAR,
        &[2051, 2175],
        rshellcheck_core::checks::shell_support::withheld_brace_expansion_warnings,
    ),
];

/// The oracle's findings without those of `codes` that the port lacks and withholds itself, as
/// often as the oracle gives them. `None` where none qualifies.
fn without_withheld(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    codes: &[i64],
    warnings: WithheldWarnings,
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
fn without_empty_before_another(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<Vec<CommentKey>> {
    use rshellcheck_core::ast::InnerToken;
    let is_missing = |k: &CommentKey| k.code == 1007 && !port.contains(k);
    if !oracle.iter().any(is_missing) {
        return None;
    }
    let hint = shell_hint(filename, shell);
    let parsed =
        rshellcheck_core::parser::parse_script_with(filename, script, shell.is_some(), hint);
    let mut starts = Vec::new();
    parsed.root.as_ref()?.visit_preorder(&mut |token: &Token| {
        if matches!(
            &*token.inner,
            InnerToken::T_Assignment { .. } | InnerToken::T_FdRedirect { .. }
        ) && let Some((start, _)) = parsed.positions.get(&token.id())
        {
            starts.extend(reported_place(script, start));
        }
    });
    let is_false = |k: &CommentKey| {
        let behind_the_operator = byte_at(script, k.line, k.column)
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

/// The port's findings without those of a code that upstream lacks. `None` where none qualifies.
type Without = fn(
    &str,
    &str,
    Option<&str>,
    &[CommentKey],
    &[CommentKey],
    Option<&Oracle>,
) -> Option<Vec<CommentKey>>;

fn without_cleanup_traps(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    if !port.iter().any(|k| k.code == 9002 && !oracle.contains(k)) {
        return None;
    }
    let params = port_parameters(script, filename, shell)?;
    let reported = crate::json1_keys(
        &rshellcheck_core::analytics::cleanup_trap_warnings(&params),
        script,
        filename,
    )
    .ok()?;
    let rest: Vec<_> = port
        .iter()
        .filter(|k| k.code != 9002 || oracle.contains(k) || !reported.contains(k))
        .cloned()
        .collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The port's findings without each SC9003 that the oracle lacks, that the port's own check finds
/// at that place, and that bash confirms there. `None` where none qualifies.
fn without_refusals(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    if !port.iter().any(|k| k.code == 9003 && !oracle.contains(k)) {
        return None;
    }
    let reported = crate::port_keys(script, filename, shell).ok()?;
    let is_added = |k: &&CommentKey| k.code == 9003 && !oracle.contains(k) && reported.contains(k);
    let added: Vec<_> = port.iter().filter(is_added).collect();
    // bash stops at a carriage return after `))`. Both tools report it, so the evidence for the
    // rest is the script without the one at the end of each line.
    let script = &script.replace("\r\n", "\n");
    let ours = where_bash_stops(script, &places_of(script, filename, shell), &added);
    let rest: Vec<_> = port.iter().filter(|k| !ours.contains(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The first error of bash for a text, with its line.
fn first_error(text: &str) -> Option<(i64, String)> {
    let message = crate::syntax_errors::bash_refusal(text).ok().flatten()?;
    let (line, _) = message.strip_prefix("bash: line ")?.split_once(':')?;
    Some((line.parse().ok()?, message))
}

/// Whether bash gives `error` first for the text up to the end of `part`, and not for the text
/// up to its start: bash reads from the start, so the error is in that part.
fn arises_in(text: &str, error: &(i64, String), part: &std::ops::Range<usize>) -> bool {
    first_error(&text[..part.start]).as_ref() != Some(error)
        && first_error(&text[..part.end]).as_ref() == Some(error)
}

/// The findings that bash confirms: those of [`first_errors_in`] for the script, and for each
/// assignment that is a word of a command. Bash reads `declare a=([k]=(1))` without an error and
/// refuses the assignment when the command runs, so the evidence for a finding in such a word is
/// the script with spaces for all but that word.
fn where_bash_stops<'key>(
    script: &str,
    places: &Places,
    findings: &[&'key CommentKey],
) -> Vec<&'key CommentKey> {
    let lines = Lines::of(script);
    let place = |k: &CommentKey| {
        Some(lines.byte_at(k.line, k.column)?..lines.byte_at(k.end_line, k.end_column)?)
    };
    let located: Vec<_> = findings
        .iter()
        .filter_map(|k| Some((place(k)?, *k)))
        .collect();
    let mut confirmed = first_errors_in(script, places, located.clone());
    for word in &places.assigned_words {
        let is_open = |(at, k): &(std::ops::Range<usize>, &CommentKey)| {
            word.start <= at.start && at.end <= word.end && !confirmed.contains(k)
        };
        let inside: Vec<_> = located.iter().filter(|f| is_open(f)).cloned().collect();
        if inside.is_empty() {
            continue;
        }
        let alone = with_spaces_for(script, &(word.end..script.len()));
        let alone = with_spaces_for(&alone, &(0..word.start));
        confirmed.extend(first_errors_in(&alone, places, inside));
    }
    confirmed
}

/// The findings in whose text bash gives its first error. Bash stops there and names a line and
/// no column, so the evidence is the script cut off at the end of the finding, which gives the
/// same error, and cut off at its start, which does not. Where bash needs the word after the
/// finding, as after `time`, the cuts are at the end and the start of that word, and the error
/// must change when the finding is taken out. The line that bash names is one of the finding, or
/// the one of the next word, where only line continuations stand between the two.
///
/// To reach the next finding, bash reads the script again with `:` in place of what it refused.
/// An error that is no finding's goes the same way, with the smallest command around it.
fn first_errors_in<'key>(
    script: &str,
    places: &Places,
    mut pending: Vec<(std::ops::Range<usize>, &'key CommentKey)>,
) -> Vec<&'key CommentKey> {
    let commands = &places.commands;
    pending.sort_by_key(|(at, _)| (at.start, at.end));
    let around = |at: &std::ops::Range<usize>| {
        let mut around: Vec<_> = commands
            .iter()
            .filter(|c| c.start <= at.start && at.end <= c.end)
            .collect();
        around.sort_by_key(|c| c.len());
        around
    };
    let mut text = script.to_string();
    let mut confirmed = Vec::new();
    // Each round confirms a finding or takes a command out.
    for _ in 0..=pending.len() + commands.len() {
        if pending.is_empty() {
            break;
        }
        let Some(error) = first_error(&text) else {
            break;
        };
        // Bash read the lines before the error. It names the line of the word where it stops, and
        // after `time \` that word is on the next line.
        let last_line = |at: &std::ops::Range<usize>, k: &CommentKey| {
            k.end_line + next_word(&text, at.end).map_or(0, |(_, lines)| lines)
        };
        pending.retain(|(at, k)| last_line(at, k) >= error.0);
        let is_on_the_line = |k: &CommentKey| (k.line..=k.end_line).contains(&error.0);
        let is_up_to_the_next_word = |at: &std::ops::Range<usize>, k: &CommentKey| {
            (k.line..=last_line(at, k)).contains(&error.0)
        };
        // The error can be that of the next word alone, and then it stays when the finding is
        // out. At a later word it is no error of the finding, though it changes: without its `if`,
        // bash stops at the `then`.
        let needs_the_next_word = |at: &std::ops::Range<usize>| {
            let Some((word, _)) = next_word(&text, at.end) else {
                return false;
            };
            let without = [with_a_colon_for(&text, at), with_spaces_for(&text, at)];
            around(at).iter().any(|command| word.start < command.end)
                && arises_in(&text, &error, &word)
                && without
                    .iter()
                    .any(|text| first_error(text).as_ref() != Some(&error))
        };
        let found = pending
            .iter()
            .position(|(at, k)| is_on_the_line(k) && arises_in(&text, &error, at))
            .or_else(|| {
                pending
                    .iter()
                    .position(|(at, k)| is_up_to_the_next_word(at, k) && needs_the_next_word(at))
            });
        let out = if let Some(found) = found {
            let (at, finding) = pending.remove(found);
            confirmed.push(finding);
            let command = around(&at).into_iter().next();
            let end = command.map_or(text.len(), |c| c.end);
            // The finding is at the `(` of an array inside another. Bash refuses all of it.
            let whole = |array: &&std::ops::Range<usize>| array.start == at.start;
            let array = places.arrays.iter().find(whole);
            let refused = array
                .filter(|array| array.end <= end)
                .unwrap_or(&at)
                .clone();
            // What bash says next must not come from what is left of the refused text.
            let repaired = with_a_colon_for(&text, &refused);
            let next = pending.iter().map(|(next, _)| next.start);
            let up_to = next
                .filter(|start| (refused.end..end).contains(start))
                .min();
            let is_left = first_error(&repaired)
                .is_some_and(|after| first_error(&repaired[..up_to.unwrap_or(end)]) == Some(after));
            match (is_left, command) {
                (false, _) => refused,
                (true, Some(command)) => command.clone(),
                (true, None) => break,
            }
        } else {
            // The error is no finding's. Bash read the findings before it.
            pending.retain(|(at, k)| {
                !is_up_to_the_next_word(at, k)
                    || first_error(&text[..at.start]).as_ref() == Some(&error)
            });
            if pending.is_empty() {
                break;
            }
            let Some(command) = command_of_the_error(&text, &error, commands) else {
                break;
            };
            command.clone()
        };
        if out.is_empty() {
            break;
        }
        text = with_a_colon_for(&text, &out);
        pending.retain(|(at, _)| at.end <= out.start || out.end <= at.start);
    }
    confirmed
}

/// The word or the operator that bash reads next from `start` on, and how many lines the line
/// continuations before it join to the one of `start`. `None` where the line ends first.
fn next_word(text: &str, start: usize) -> Option<(std::ops::Range<usize>, i64)> {
    let mut start = start;
    let mut lines = 0;
    let rest = loop {
        let rest = text.get(start..)?;
        if rest.starts_with([' ', '\t']) {
            start += 1;
        } else if rest.starts_with("\\\n") {
            start += 2;
            lines += 1;
        } else {
            break rest;
        }
    };
    let is_in_an_operator = |c: char| "|&;()<>".contains(c);
    let is_an_operator = rest.starts_with(is_in_an_operator);
    let is_past_it = |(at, c): (usize, char)| {
        c.is_ascii_whitespace()
            || is_in_an_operator(c) != is_an_operator
            || rest[at..].starts_with("\\\n")
    };
    let length = rest
        .char_indices()
        .find(|next| is_past_it(*next))
        .map_or(rest.len(), |(at, _)| at);
    (length > 0).then_some((start..start + length, lines))
}

/// The smallest command in whose text bash gives `error`. The ends of the commands are in the
/// order of the script, so half of them go with each question to bash.
fn command_of_the_error<'command>(
    text: &str,
    error: &(i64, String),
    commands: &'command [std::ops::Range<usize>],
) -> Option<&'command std::ops::Range<usize>> {
    let mut ends: Vec<usize> = commands.iter().map(|c| c.end).collect();
    ends.sort_unstable();
    ends.dedup();
    let before = ends.partition_point(|end| first_error(&text[..*end]).as_ref() != Some(error));
    let end = *ends.get(before)?;
    let mut around: Vec<_> = commands
        .iter()
        .filter(|c| c.start < end && end <= c.end)
        .collect();
    around.sort_by_key(|c| c.len());
    around
        .into_iter()
        .find(|c| first_error(&text[..c.start]).as_ref() != Some(error))
}

/// The text with spaces in place of a part of it. Each character keeps its bytes and each line
/// its number. A line continuation stays one: what follows it is not at the start of a line.
fn with_spaces_for(text: &str, part: &std::ops::Range<usize>) -> String {
    let mut blanked = String::with_capacity(part.len());
    let mut characters = text[part.clone()].chars();
    while let Some(c) = characters.next() {
        // A `\` escapes the character after it, which can be another `\`.
        let escaped = (c == '\\').then(|| characters.next()).flatten();
        match (c, escaped) {
            (_, Some('\n')) => blanked.push_str("\\\n"),
            ('\n', _) => blanked.push('\n'),
            _ => {
                let bytes = c.len_utf8() + escaped.map_or(0, char::len_utf8);
                blanked.push_str(&" ".repeat(bytes));
            }
        }
    }
    let mut text = text.to_string();
    text.replace_range(part.clone(), &blanked);
    text
}

/// As [`with_spaces_for`], with `:` for the first character: a command that does nothing.
fn with_a_colon_for(text: &str, part: &std::ops::Range<usize>) -> String {
    let mut text = with_spaces_for(text, part);
    if !text[part.clone()].starts_with('\n') && !part.is_empty() {
        text.replace_range(part.start..=part.start, ":");
    }
    text
}

/// Where the port reads commands in a script, and assignments among their words.
#[derive(Default)]
struct Places {
    /// Each command of a list: a pipeline with what negates it, joins it to others with `&&` and
    /// `||`, or puts it in the background.
    commands: Vec<std::ops::Range<usize>>,
    /// Each assignment that is a word of a command, as after `declare`.
    assigned_words: Vec<std::ops::Range<usize>>,
    /// Each array, from its `(` to its `)`, as the port read it: with what is quoted, substituted
    /// or commented inside it.
    arrays: Vec<std::ops::Range<usize>>,
}

fn places_of(script: &str, filename: &str, shell: Option<&str>) -> Places {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let lines = Lines::of(script);
    let place = |token: &rshellcheck_core::ast::Token| {
        let (from, to) = parsed.positions.get(&token.id())?;
        Some(lines.byte_of(from)?..lines.byte_of(to)?)
    };
    let mut places = Places::default();
    let Some(root) = &parsed.root else {
        return places;
    };
    // The text of each open token with what is inside it: the position of `a && b` is that of
    // its `&&`. A token closes after all inside it, so one walk does.
    let open = std::cell::RefCell::new(Vec::<Option<std::ops::Range<usize>>>::new());
    let words = std::cell::RefCell::new(std::collections::HashSet::new());
    root.visit_stack(
        &mut |token| {
            open.borrow_mut().push(place(token));
            if let InnerToken::T_SimpleCommand { words: of_it, .. } = &*token.inner {
                let is_assigned = |w: &&rshellcheck_core::ast::Token| {
                    matches!(&*w.inner, InnerToken::T_Assignment { .. })
                };
                let assigned = of_it.iter().filter(is_assigned);
                words
                    .borrow_mut()
                    .extend(assigned.map(rshellcheck_core::ast::Token::id));
            }
        },
        &mut |token| {
            let mut open = open.borrow_mut();
            let Some(span) = open.pop().flatten() else {
                return;
            };
            if let Some(outer) = open.last_mut() {
                let so_far = outer.get_or_insert(span.clone());
                *so_far = so_far.start.min(span.start)..so_far.end.max(span.end);
            }
            if matches!(&*token.inner, InnerToken::T_Array(_)) && !span.is_empty() {
                places.arrays.push(span.clone());
            }
            let is_a_command = matches!(
                &*token.inner,
                InnerToken::T_Pipeline { .. }
                    | InnerToken::T_Banged(_)
                    | InnerToken::T_AndIf { .. }
                    | InnerToken::T_OrIf { .. }
                    | InnerToken::T_Backgrounded(_)
            );
            let of_its_kind = if is_a_command {
                &mut places.commands
            } else if words.borrow().contains(&token.id()) {
                &mut places.assigned_words
            } else {
                return;
            };
            of_its_kind.extend((!span.is_empty()).then_some(span));
        },
    );
    places
}

/// The lines of a script, to find the byte of a line and a column without reading the script
/// again for each.
struct Lines<'script> {
    script: &'script str,
    /// Where each line starts, and whether a column of it is a byte: no tab and only ASCII.
    starts: Vec<(usize, bool)>,
}

impl<'script> Lines<'script> {
    fn of(script: &'script str) -> Self {
        let mut starts = Vec::new();
        let mut start = 0;
        for line in script.split('\n') {
            starts.push((start, line.is_ascii() && !line.contains('\t')));
            start += line.len() + 1;
        }
        Self { script, starts }
    }

    /// Where a line starts, its text, and whether a column of it is a byte.
    fn line(&self, line: i64) -> Option<(usize, &'script str, bool)> {
        let index = usize::try_from(line).ok()?.checked_sub(1)?;
        let &(start, is_plain) = self.starts.get(index)?;
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.script.len(), |next| next.0 - 1);
        Some((start, &self.script[start..end], is_plain))
    }

    /// The byte of the script at a line and a column of a report. A column past the end of its
    /// line is the end of that line.
    fn byte_at(&self, line: i64, column: i64) -> Option<usize> {
        let (start, text, is_plain) = self.line(line)?;
        let column = usize::try_from(column).ok()?.checked_sub(1)?;
        let in_the_line = if is_plain {
            column.min(text.len())
        } else {
            text.char_indices()
                .nth(column)
                .map_or(text.len(), |(at, _)| at)
        };
        Some(start + in_the_line)
    }

    /// The line and the column of a report for a byte of the script.
    fn place_at(&self, byte: usize) -> Option<(i64, i64)> {
        let line = self.starts.partition_point(|&(start, _)| start <= byte);
        let &(start, is_plain) = self.starts.get(line.checked_sub(1)?)?;
        let before = self.script.get(start..byte)?;
        let column = if is_plain {
            before.len()
        } else {
            before.chars().count()
        };
        Some((i64::try_from(line).ok()?, i64::try_from(column).ok()? + 1))
    }

    /// The byte of the script at a position of the parser, where a tab reaches to the next
    /// multiple of 8.
    fn byte_of(&self, position: &Position) -> Option<usize> {
        let (_, text, is_plain) = self.line(position.line)?;
        if is_plain {
            return self.byte_at(position.line, position.column.max(1));
        }
        let characters: Vec<char> = text.chars().collect();
        let column = i64::try_from(index_at_column(&characters, position.column)).ok()? + 1;
        self.byte_at(position.line, column)
    }
}

/// The byte of the script at a line and a column of a report. A column past the end of its line
/// is the end of that line.
fn byte_at(script: &str, line: i64, column: i64) -> Option<usize> {
    Lines::of(script).byte_at(line, column)
}

/// The port's findings without each SC2016 on a text of several lines that the oracle lacks, and
/// gives when the same text is on one line.
fn without_backticks_over_lines(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| k.code == 2016 && k.line < k.end_line && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    let is_ours = |k: &CommentKey| {
        is_added(k)
            && on_one_line(script, k).is_some_and(|(twin, finding)| {
                runner
                    .and_then(|runner| oracle_on_a_twin(runner, &twin, filename, Some(floor)))
                    .is_some_and(|keys| keys.contains(&finding))
            })
    };
    let rest: Vec<_> = port.iter().filter(|k| !is_ours(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The script with a space for each line break in the single-quoted text of a finding, and the
/// finding there. `None` where that text has no backticks.
fn on_one_line(script: &str, finding: &CommentKey) -> Option<(String, CommentKey)> {
    let start = byte_at(script, finding.line, finding.column)?;
    // The closing quote can be the last character of the script.
    let end = byte_at(script, finding.end_line, finding.end_column - 1)? + 1;
    let text = script.get(start..end)?;
    if !(text.starts_with('\'') && text.ends_with('\'') && text.contains('`')) {
        return None;
    }
    let twin = format!(
        "{}{}{}",
        &script[..start],
        text.replace('\n', " "),
        &script[end..]
    );
    let moved = CommentKey {
        end_line: finding.line,
        end_column: finding.column + i64::try_from(text.chars().count()).ok()?,
        ..finding.clone()
    };
    Some((twin, moved))
}

/// The port's findings without each SC2154 that the oracle lacks for an expansion where a `-` or
/// a `?` starts a line. Upstream's pattern for a default matches at the start of each line of
/// what follows the name. The evidence is the oracle's answer with `_` for that character: it
/// must be its answer for the script and the finding, as often as the port has it.
fn without_guards_after_a_line_feed(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| k.code == 2154 && k.line < k.end_line && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    let ask = |text: &str| oracle_on_a_twin(runner?, text, filename, Some(floor));
    let given = ask(script)?;
    let is_ours = |k: &CommentKey| {
        is_added(k)
            && without_guards(script, k)
                .and_then(|twin| ask(&twin))
                .is_some_and(|answer| {
                    let (found, rest): (Vec<_>, Vec<_>) =
                        answer.into_iter().partition(|given| given == k);
                    found.len() == times(port, k) && rest == given
                })
    };
    let rest: Vec<_> = port.iter().filter(|k| !is_ours(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// What the port finds without the body of each here document that upstream drops. It gets that from
/// the script with blanks in place of these bodies. The evidence is that what it finds besides, or no
/// more, in the script itself comes from them: a finding inside one or on a variable that one uses.
fn without_late_here_documents(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    _: &[CommentKey],
    _: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let params = port_parameters(script, filename, shell)?;
    let mut bodies = Vec::new();
    let mut tokens = HashSet::new();
    for part in late_here_document_bodies(&params.root) {
        let (start, end) = params.token_positions.get(&part.id())?;
        bodies.push((reported_place(script, start)?, reported_place(script, end)?));
        part.visit_preorder(&mut |token| {
            tokens.insert(token.id());
        });
    }
    if bodies.is_empty() {
        return None;
    }
    let used: HashSet<&str> = params
        .variable_flow
        .iter()
        .filter_map(|data| match data {
            StackData::Reference(_, token, name) if tokens.contains(&token.id()) => {
                Some(name.as_str())
            }
            _ => None,
        })
        .collect();
    let own = crate::port_keys(script, filename, shell).ok()?;
    let without_bodies = with_blanks_at(script, &bodies)?;
    let rest = crate::port_keys(&without_bodies, filename, shell).ok()?;
    let is_in_a_body = |key: &CommentKey| {
        let (start, end) = ((key.line, key.column), (key.end_line, key.end_column));
        bodies.iter().any(|body| body.0 <= start && end <= body.1)
    };
    // Upstream drops a body that it has parsed, so what its parser finds in there stays.
    let mut upstream = Vec::new();
    let mut rest = rest.into_iter().peekable();
    for key in own
        .iter()
        .filter(|key| key.code < 2000 && is_in_a_body(key))
    {
        let place = |key: &CommentKey| (key.line, key.column, key.code);
        while let Some(before) = rest.next_if(|other| place(other) < place(key)) {
            upstream.push(before);
        }
        upstream.push(key.clone());
    }
    upstream.extend(rest);
    // SC2030 stands at a change in a subshell, and SC2031 at the use that gets another value.
    let is_lost_for_a_body = |key: &CommentKey| {
        let rest = key.message.strip_prefix("Modification of ");
        let name = rest.and_then(|rest| Some(rest.split_once(" is local")?.0));
        key.code == 2030
            && own.iter().any(|at| {
                let is_of_it = |name| at.message.starts_with(&format!("{name} was modified"));
                at.code == 2031 && name.is_some_and(is_of_it) && is_in_a_body(at)
            })
    };
    // A variable that a body uses is not unused, and only the first use of one without a value
    // gets SC2154.
    let ends_with_a_use = |key: &CommentKey| {
        let name = key.message.split(' ').next();
        [2034, 2154].contains(&key.code) && name.is_some_and(|name| used.contains(name))
    };
    let explains =
        |more: &[CommentKey], fewer: &[CommentKey], is_ours: &dyn Fn(&CommentKey) -> bool| {
            more.iter()
                .all(|key| times(more, key) <= times(fewer, key) || is_ours(key))
        };
    if own == upstream
        || !explains(&own, &upstream, &|key| {
            is_in_a_body(key) || is_lost_for_a_body(key)
        })
        || !explains(&upstream, &own, &ends_with_a_use)
        || !port.iter().all(|key| own.contains(key))
    {
        return None;
    }
    // Another class can have taken some of the port's findings out.
    upstream.retain(|key| port.contains(key) || !own.contains(key));
    let kept = own.iter().filter(|key| port.contains(key));
    kept.eq(port).then_some(upstream)
}

/// The parts of the body of each here document that upstream leaves without one: those in an index
/// that the parser reads again, and those in the body of another here document.
fn late_here_document_bodies(root: &Token) -> Vec<Token> {
    use rshellcheck_core::ast::InnerToken;
    let mut bodies = Vec::new();
    root.visit_preorder(&mut |token| {
        let read_late = match &*token.inner {
            InnerToken::T_HereDoc { body, .. } => body,
            InnerToken::T_Assignment { indices, .. }
            | InnerToken::T_IndexedElement { indices, .. }
            | InnerToken::TA_Variable { indices, .. } => indices,
            _ => return,
        };
        for text in read_late {
            text.visit_preorder(&mut |token| {
                if let InnerToken::T_HereDoc { body, .. } = &*token.inner {
                    bodies.extend(body.iter().cloned());
                }
            });
        }
    });
    bodies
}

/// The script with `_` for each `-` or `?` that `^(\[.*\])?:?[-?]` finds at the start of a later
/// line in the expansion of a finding. `None` where it finds none.
fn without_guards(script: &str, finding: &CommentKey) -> Option<String> {
    let start = byte_at(script, finding.line, finding.column)?;
    let end = byte_at(script, finding.end_line, finding.end_column - 1)? + 1;
    let text = script.get(start..end)?;
    if !(text.starts_with("${") && text.ends_with('}')) {
        return None;
    }
    let mut guards = Vec::new();
    for (feed, _) in text.match_indices('\n') {
        let line_start = start + feed + 1;
        let line = script[line_start..end].lines().next().unwrap_or_default();
        // After no index, or after each `]` that can close one.
        let after_an_index = line
            .match_indices(']')
            .filter(|_| line.starts_with('['))
            .map(|(bracket, _)| bracket + 1);
        for at in std::iter::once(0).chain(after_an_index) {
            let rest = &line[at..];
            let guard = at + usize::from(rest.starts_with(':'));
            if line[guard..].starts_with(['-', '?']) {
                guards.push(line_start + guard);
            }
        }
    }
    if guards.is_empty() {
        return None;
    }
    let mut twin = script.to_string();
    for guard in guards {
        twin.replace_range(guard..=guard, "_");
    }
    Some(twin)
}

/// A bats `@test` without a name, where the port rejects a script.
struct NamelessTest {
    /// Where `@test` starts, and the `{` after it.
    start: usize,
    brace: usize,
    /// The port's SC1073 at the `@test`, and its SC1072 at the `{`.
    refusal: CommentKey,
    stop: CommentKey,
}

/// An error in one place, as both tools give SC1072 and SC1073.
fn error_at(code: i64, line: i64, column: i64, message: &str) -> CommentKey {
    CommentKey {
        line,
        column,
        end_line: line,
        end_column: column,
        level: "error".to_string(),
        code,
        message: message.to_string(),
        fix: None,
    }
}

impl NamelessTest {
    /// The test at which the port rejects the script. Bats reads a test only where a name stands
    /// before the `{`: `@test[[:blank:]]+(.*[^[:blank:]])[[:blank:]]+\{(.*)$`.
    fn of(script: &str, port: &[CommentKey]) -> Option<Self> {
        let message = "Couldn't parse this bats @test. Fix to allow more checks.";
        let refusal = port
            .iter()
            .find(|k| k.code == 1073 && k.message == message)?;
        let start = byte_at(script, refusal.line, refusal.column)?;
        let line = script[start..].lines().next()?;
        let after = line.strip_prefix("@test")?;
        let body = after.trim_start_matches([' ', '\t']);
        if body.len() == after.len()
            || !body.starts_with('{')
            || body.contains(" {")
            || body.contains("\t{")
        {
            return None;
        }
        let before = line.len() - body.len();
        Some(Self {
            start,
            brace: start + before,
            refusal: error_at(1073, refusal.line, refusal.column, message),
            stop: error_at(
                1072,
                refusal.line,
                refusal.column + i64::try_from(before).ok()?,
                " Fix any mentioned problems and try again.",
            ),
        })
    }

    /// The classes of what else differs between the port's findings, which reject the script at
    /// the test, and those of the oracle where it rejects the script at the same place. The twin
    /// has an `if` without a command for the `@test`. SC1009 names what is around the statement
    /// that fails, so the oracle gives for the twin the one that the port must give.
    fn explain_as_an_if(
        &self,
        classes: &[&'static Deviation],
        script: &str,
        filename: &str,
        shell: Option<&str>,
        port: &[CommentKey],
        runner: &Oracle,
    ) -> Option<Vec<&'static Deviation>> {
        let mut twin = script.to_string();
        twin.replace_range(self.start..self.start + "@test".len(), "if;  ");
        let (line, column) = (self.refusal.line, self.refusal.column);
        let for_the_if = |k: &CommentKey| {
            if *k == self.refusal {
                let message = "Couldn't parse this if expression. Fix to allow more checks.";
                error_at(1073, line, column, message)
            } else if *k == self.stop {
                let message = "Expected a command. Fix any mentioned problems and try again.";
                error_at(1072, line, column + 2, message)
            } else {
                k.clone()
            }
        };
        let port: Vec<_> = port.iter().map(for_the_if).collect();
        let answer = oracle_on_a_twin(runner, &twin, filename, shell)?;
        agree_or_explain(
            classes,
            &twin,
            filename,
            shell,
            &port,
            &answer,
            Some(runner),
        )
    }

    /// Whether bash refuses the test, alone, and says so. An error elsewhere in the script says
    /// nothing about it, and `bash -n` reads no text in backticks. The test ends at the first `}`
    /// where the oracle reads the text from the `{` on as a whole.
    fn is_refused_by_bash(
        &self,
        script: &str,
        filename: &str,
        shell: Option<&str>,
        runner: &Oracle,
    ) -> bool {
        script[self.brace..]
            .match_indices('}')
            .map(|(at, _)| self.brace + at + 1)
            .find(|end| {
                oracle_on_a_twin(runner, &script[self.brace..*end], filename, shell)
                    .is_some_and(|answer| !codes(&answer).contains(&1072))
            })
            .is_some_and(|end| {
                let refusal = crate::syntax_errors::bash_refusal(&script[self.start..end]);
                matches!(refusal, Ok(Some(_)))
            })
    }
}

/// The classes of what else differs, where the port alone rejects the file at a bats `@test`
/// without a name, and bash refuses the text of that test. Two twins of the script give the
/// evidence. With another statement that fails there, the oracle must find what the port finds.
/// With the name `a`, both tools can read the file. The oracle must find the same as without the
/// name, and what it finds is compared with the port.
fn bats_test_without_name(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let runner = runner?;
    let test = NamelessTest::of(script, port)?;
    // Only a file that fails has an SC1009, and the oracle reads this one.
    let is_of_the_failure =
        |k: &CommentKey| *k == test.refusal || *k == test.stop || k.code == 1009;
    let only_the_port_rejects = port.contains(&test.stop)
        && !codes(oracle).contains(&1072)
        && port
            .iter()
            .all(|k| is_of_the_failure(k) || times(port, k) == times(oracle, k));
    if !only_the_port_rejects || !test.is_refused_by_bash(script, filename, shell, runner) {
        return None;
    }
    let mut explained = test.explain_as_an_if(classes, script, filename, shell, port, runner)?;
    let twin = format!("{}a {}", &script[..test.brace], &script[test.brace..]);
    let answer = oracle_on_a_twin(runner, &twin, filename, shell)?;
    // The name and its space take two columns.
    let column = test.stop.column;
    let place = |at_line: i64, at: i64| {
        if at_line == test.stop.line && at >= column {
            (at - 2).max(column)
        } else {
            at
        }
    };
    let without_the_name = answer.iter().map(|k| CommentKey {
        column: place(k.line, k.column),
        end_column: place(k.end_line, k.end_column),
        fix: k.fix.as_ref().map(|replacements| {
            replacements
                .iter()
                .map(|r| ReplacementKey {
                    column: place(r.line, r.column),
                    end_column: place(r.end_line, r.end_column),
                    ..r.clone()
                })
                .collect()
        }),
        ..k.clone()
    });
    if !without_the_name.eq(oracle.iter().cloned()) {
        return None;
    }
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let rest = agree_or_explain(
        classes,
        &twin,
        filename,
        shell,
        &keys,
        &answer,
        Some(runner),
    )?;
    explained.extend(rest);
    Some(explained)
}

/// Whether a character can stand in the name of a function, for the port and for upstream.
fn is_in_a_function_name(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || "_#:+?-./^@,".contains(character)
        || rshellcheck_core::parser::is_cased_letter_outside_ascii(character)
}

/// The text without the blanks and the line continuations at its start, which `spacing` skips.
fn after_spacing(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        match rest.strip_prefix("\\\n") {
            Some(next_line) => rest = next_line,
            None => return rest,
        }
    }
}

/// The words that name a function and hold a letter outside ASCII that has a case: each one
/// before a `(` or after `function`. Both tools take the letter there, as bash does, and look
/// for parameters after any `(` (SC1065).
fn function_names_with_a_case(script: &str) -> HashSet<&str> {
    let mut names = HashSet::new();
    let mut follows_function = false;
    let mut rest = script;
    loop {
        let end = rest
            .find(|c| !is_in_a_function_name(c))
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        // Only after such a word, so that no spacing is read more than once.
        if word
            .chars()
            .any(rshellcheck_core::parser::is_cased_letter_outside_ascii)
            && (follows_function || after_spacing(tail).starts_with('('))
        {
            names.insert(word);
        }
        let Some(separator) = tail.chars().next() else {
            return names;
        };
        follows_function = word == "function" && [' ', '\t'].contains(&separator);
        rest = if follows_function {
            after_spacing(tail)
        } else {
            &tail[separator.len_utf8()..]
        };
    }
}

/// `text` with another letter for each letter outside ASCII that has a case, except in a word
/// that is one of `names`. Such a word still names a variable after `$`, `${`, `for` or
/// `select`, and before `=` or `[`. A letter right after one of `kept_after` stays too. With
/// `only_after`, only a word right after that character changes.
fn with_other_letters(
    text: &str,
    names: &HashSet<&str>,
    kept_after: &[char],
    only_after: Option<char>,
    other: impl Fn(char) -> char,
) -> String {
    let mut changed = String::with_capacity(text.len());
    let mut rest = text;
    let mut follows_loop = false;
    loop {
        let end = rest
            .find(|c| !is_in_a_function_name(c))
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        let names_a_variable =
            follows_loop || changed.ends_with(['$', '{', '!']) || tail.starts_with(['=', '[']);
        let is_elsewhere = only_after.is_some_and(|c| !changed.ends_with(c));
        if is_elsewhere || names.contains(word) && !names_a_variable {
            changed.push_str(word);
        } else {
            let mut is_kept = changed.ends_with(kept_after);
            changed.extend(word.chars().map(|c| {
                let stays = std::mem::take(&mut is_kept)
                    || !rshellcheck_core::parser::is_cased_letter_outside_ascii(c);
                if stays { c } else { other(c) }
            }));
        }
        let Some(separator) = tail.chars().next() else {
            return changed;
        };
        follows_loop = ["for", "select"].contains(&word) && [' ', '\t'].contains(&separator);
        rest = if follows_loop {
            after_spacing(tail)
        } else {
            &tail[separator.len_utf8()..]
        };
        changed.push_str(&tail[..tail.len() - rest.len()]);
    }
}

/// What both tools say about the letter after a `&` (SC1132), a quote (SC1011, SC1078 and SC1079)
/// or a `$"` (SC1135) where it has a case, and don't say about one without. It is no name there.
const CODES_BEFORE_A_LETTER: [i64; 5] = [1132, 1011, 1078, 1079, 1135];

/// `aé references arguments, but none are ever passed` and the finding at its call.
const CODES_WITH_THE_NAME_OF_A_FUNCTION: [i64; 2] = [2119, 2120];

/// The letters outside ASCII with a case that a twin of a script changes.
struct ChangedLetters<'script> {
    script: &'script str,
    /// The words that name a function.
    names: HashSet<&'script str>,
    /// The characters with a letter after them that stays.
    kept_after: &'static [char],
    /// The codes that both tools must give at the same places for the script itself, because the
    /// twin has another letter there.
    apart: &'static [i64],
    /// The letters of the twin where the shell takes these letters in names: ASCII letters, so
    /// that both tools take the names. Empty where the shell takes none, and the twin has letters
    /// without a case.
    ascii: HashMap<char, char>,
    /// Whether the shell takes the letters in names, but not in `$é`.
    needs_braces: bool,
}

impl<'script> ChangedLetters<'script> {
    /// A letter after a `\` is part of no name of a variable: both tools read an escape there, or
    /// the name of a command that is no alias.
    const AFTER_A_BACKSLASH: &'static [char] = &['\\'];

    /// All letters that can be part of a name. Where the shell takes them, the twin has another
    /// name in ASCII, also for a function, except in yash: SC3033 is about that name. `None` where
    /// the script leaves no ASCII letter for one of them.
    fn all(script: &'script str, dialect: Dialect) -> Option<Self> {
        let takes_names = dialect.takes_letters_outside_ascii_in_names();
        let needs_braces = takes_names && !dialect.takes_letters_outside_ascii_without_braces();
        Some(Self {
            script,
            names: if takes_names && !needs_braces {
                HashSet::new()
            } else {
                function_names_with_a_case(script)
            },
            kept_after: Self::AFTER_A_BACKSLASH,
            apart: if takes_names {
                &[]
            } else {
                &CODES_BEFORE_A_LETTER
            },
            ascii: if takes_names {
                unused_ascii_letters(script)?
            } else {
                HashMap::new()
            },
            needs_braces,
        })
    }

    /// All but the letters that the [`CODES_BEFORE_A_LETTER`] are about, so that the comparison
    /// covers these codes too, also behind a loop that ends the port's reading of the script.
    fn in_names(self) -> Self {
        Self {
            kept_after: &['\\', '\'', '"', '`', '&'],
            apart: &[],
            ..self
        }
    }

    /// The text with the letters of the twin, except in the names.
    fn with_twins(&self, text: &str, names: &HashSet<&str>, kept_after: &[char]) -> String {
        let change = |text: &str, only_after, other: &dyn Fn(char) -> char| {
            with_other_letters(text, names, kept_after, only_after, other)
        };
        let twin_of = |letter: char| {
            let ascii = self.ascii.get(&letter).copied();
            ascii.unwrap_or_else(|| without_case(letter))
        };
        if self.needs_braces {
            // `$é` is text, as `$日` is.
            let text = change(text, Some('$'), &without_case);
            change(&text, None, &twin_of)
        } else {
            change(text, None, &twin_of)
        }
    }

    /// The text with the neighbour of each of the letters.
    fn with_neighbours(&self, text: &str, kept_after: &[char]) -> String {
        with_other_letters(
            text,
            &self.names,
            kept_after,
            None,
            neighbour_with_the_same_case,
        )
    }

    /// The script with the letters of the twin.
    fn twin(&self) -> String {
        self.with_twins(self.script, &self.names, self.kept_after)
    }

    /// The script with the neighbour of each of the letters.
    fn neighbour(&self) -> String {
        self.with_neighbours(self.script, self.kept_after)
    }

    /// The findings with the letters of the twin in their messages. Where the shell takes the
    /// letters, a word in a message is the name of a variable, also where a function has the same
    /// name, but for the codes about a function.
    fn for_the_twin(&self, keys: &[CommentKey]) -> Vec<CommentKey> {
        let takes_names = !self.ascii.is_empty();
        let none = HashSet::new();
        Self::renamed(keys, |code, message| {
            let names = if takes_names && !CODES_WITH_THE_NAME_OF_A_FUNCTION.contains(&code) {
                &none
            } else {
                &self.names
            };
            self.with_twins(message, names, Self::AFTER_A_BACKSLASH)
        })
    }

    /// The findings with the neighbour of each of the letters in their messages.
    fn for_the_neighbour(&self, keys: &[CommentKey]) -> Vec<CommentKey> {
        Self::renamed(keys, |_, message| {
            self.with_neighbours(message, Self::AFTER_A_BACKSLASH)
        })
    }

    /// The findings with their messages changed. SC1001 names the letter after a `\`. A message
    /// about a letter of the script that stays changes too, so the script stays a difference.
    fn renamed(keys: &[CommentKey], change: impl Fn(i64, &str) -> String) -> Vec<CommentKey> {
        keys.iter()
            .map(|k| CommentKey {
                message: if k.code == 1001 {
                    k.message.clone()
                } else {
                    change(k.code, &k.message)
                },
                ..k.clone()
            })
            .collect()
    }
}

/// An ASCII letter that a script does not have, for each letter outside ASCII with a case in it.
/// The pairs of a small and a capital letter stay pairs. `None` where too few are left, or where
/// two letters would get the same one.
fn unused_ascii_letters(script: &str) -> Option<HashMap<char, char>> {
    let mut unused = ('a'..='z')
        .rev()
        .filter(|c| !script.contains([*c, c.to_ascii_uppercase()]));
    let mut pairs: HashMap<String, char> = HashMap::new();
    let mut letters = HashMap::new();
    for letter in script.chars() {
        if letters.contains_key(&letter)
            || !rshellcheck_core::parser::is_cased_letter_outside_ascii(letter)
        {
            continue;
        }
        let small = match pairs.entry(letter.to_lowercase().collect()) {
            Entry::Occupied(pair) => *pair.get(),
            Entry::Vacant(pair) => *pair.insert(unused.next()?),
        };
        let ascii = if letter.is_lowercase() {
            small
        } else {
            small.to_ascii_uppercase()
        };
        if letters.values().any(|other| *other == ascii) {
            return None;
        }
        letters.insert(letter, ascii);
    }
    Some(letters)
}

/// A letter that has no case, for each letter.
const fn without_case(_: char) -> char {
    '日'
}

/// The letter next to this one that has the same case, or the letter itself where none is.
fn neighbour_with_the_same_case(letter: char) -> char {
    let code = u32::from(letter);
    [code + 1, code.saturating_sub(1)]
        .into_iter()
        .filter_map(char::from_u32)
        .find(|other| {
            rshellcheck_core::parser::is_cased_letter_outside_ascii(*other)
                && other.is_lowercase() == letter.is_lowercase()
        })
        .unwrap_or(letter)
}

/// Whether the rules of the dialect that a script names keep a code of the floor.
fn named_dialect_keeps(script: &str, filename: &str, code: i64) -> bool {
    parsed_root(script, filename).is_none_or(|root| {
        rshellcheck_core::analyzer_lib::named_dialect(&root).is_none_or(|dialect| {
            rshellcheck_core::dialect_policy::Policy::of(dialect, &root).keeps(code)
        })
    })
}

/// Whether a finding is an SC3049 on a text with a letter outside ASCII that has a case.
fn is_a_signal_with_a_case(script: &str, k: &CommentKey) -> bool {
    k.code == 3049
        && byte_at(script, k.line, k.column)
            .zip(byte_at(script, k.end_line, k.end_column))
            .and_then(|(start, end)| script.get(start..end))
            .is_some_and(|text| {
                text.contains(rshellcheck_core::parser::is_cased_letter_outside_ascii)
            })
}

/// The places of each `$` that starts an expansion for the oracle alone, in the words of the
/// commands that can be a `trap`. The port reads the letter outside ASCII after it as text.
fn dollars_in_traps(script: &str, filename: &str, shell: Option<&str>) -> BTreeSet<usize> {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let lines = Lines::of(script);
    let mut dollars = BTreeSet::new();
    let Some(root) = &parsed.root else {
        return dollars;
    };
    root.visit_preorder(&mut |token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
            return;
        };
        let is_trap = |word| {
            rshellcheck_core::ast_lib::get_literal_string(word).is_some_and(|name| name == "trap")
        };
        if !words.iter().any(is_trap) {
            return;
        }
        for word in words {
            let place = parsed.positions.get(&word.id());
            let Some((from, to)) =
                place.and_then(|(from, to)| lines.byte_of(from).zip(lines.byte_of(to)))
            else {
                continue;
            };
            let text = &script[from..to];
            let starts_an_expansion = |at: usize| {
                let backslashes = text[..at].bytes().rev().take_while(|b| *b == b'\\').count();
                backslashes % 2 == 0
                    && text[at + 1..]
                        .starts_with(rshellcheck_core::parser::is_cased_letter_outside_ascii)
            };
            dollars.extend(
                text.match_indices('$')
                    .filter(|(at, _)| starts_an_expansion(*at))
                    .map(|(at, _)| from + at),
            );
        }
    });
    dollars
}

/// The SC3049 that a script must have on each text with a letter outside ASCII that has a case:
/// those of the oracle for the script with a `\` before each `$` that starts an expansion for the
/// oracle alone, at their places in the script. The findings of the port have no part in it.
/// `None` where the oracle can't read that script.
fn signals_with_a_case(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    ask: impl Fn(&str) -> Option<Vec<CommentKey>>,
) -> Option<Vec<CommentKey>> {
    let takes_the_letter =
        port_dialect(script, filename, shell).takes_letters_outside_ascii_without_braces();
    let dollars = if takes_the_letter {
        BTreeSet::new()
    } else {
        dollars_in_traps(script, filename, shell)
    };
    let findings = if dollars.is_empty() {
        oracle.to_vec()
    } else {
        let mut twin = script.to_string();
        for at in dollars.iter().rev() {
            twin.insert(*at, '\\');
        }
        let answer = ask(&twin)?;
        if codes(&answer).contains(&1072) != codes(oracle).contains(&1072) {
            return None;
        }
        answer
    };
    let place = |at: usize| {
        let start = script[..at].rfind('\n').map_or(0, |end| end + 1);
        let line = script[..at].matches('\n').count() + 1;
        let column = script[start..at].chars().count() + 1;
        Some((i64::try_from(line).ok()?, i64::try_from(column).ok()?))
    };
    let dollars: Vec<_> = dollars.into_iter().filter_map(place).collect();
    // From the first `\` on, each one moved what comes after it.
    let without = |line: i64, column: i64| {
        dollars
            .iter()
            .filter(|(on, _)| *on == line)
            .fold(
                column,
                |column, (_, at)| {
                    if *at < column { column - 1 } else { column }
                },
            )
    };
    Some(
        findings
            .into_iter()
            .map(|k| CommentKey {
                column: without(k.line, k.column),
                end_column: without(k.end_line, k.end_column),
                ..k
            })
            .filter(|k| is_a_signal_with_a_case(script, k))
            .collect(),
    )
}

/// The classes of what else differs, where the oracle takes a letter outside ASCII in the name
/// of a variable because it has a case. The twin of the script has a letter without a case for
/// each one, or an ASCII letter where the shell takes the letter in a name. The port must answer
/// the same for both. The oracle must answer the same for another
/// letter with a case, so its answer depends on the case alone, and what it answers for the twin
/// is compared with the port. A code that is apart is no part of the difference: both tools must
/// give the same ones for the script itself.
fn explain_letters(
    classes: &[&'static Deviation],
    letters: &ChangedLetters,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let script = letters.script;
    let twin = letters.twin();
    let neighbour = letters.neighbour();
    if twin == script || neighbour == script {
        return None;
    }
    let ask = |text: &str, shell: Option<&str>| oracle_on_a_twin(runner?, text, filename, shell);
    // Where the oracle refuses the dialect, its answers for the floor tell how it reads the
    // letters.
    let refuses = shell.is_none()
        && oracle
            .iter()
            .any(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code));
    let told = if refuses {
        let parameters = port_parameters(script, filename, shell);
        Some(parameters.map_or("bash", |p| Dialect::from(p.shell).name()))
    } else {
        shell
    };
    let for_the_script = if refuses {
        ask(script, told)?
    } else {
        oracle.to_vec()
    };
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    // SC3049 is about the case of a letter in the name of a signal, and the twin can have none.
    // Both tools must give the same.
    let ask_told = |text: &str| ask(text, told);
    let is_a_signal = |k: &&CommentKey| is_a_signal_with_a_case(script, k) && !keys.contains(k);
    let mut signals = signals_with_a_case(script, filename, told, &for_the_script, ask_told)?;
    if refuses && !named_dialect_keeps(script, filename, 3049) {
        signals.clear();
    }
    let agrees = |k: &CommentKey| times(&signals, k) == times(port, k);
    if !port.iter().chain(&signals).filter(is_a_signal).all(agrees) {
        return None;
    }
    let rest: Vec<_> = port.iter().filter(|k| !is_a_signal(k)).cloned().collect();
    let only = |apart: bool, keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_one = |k: &&CommentKey| letters.apart.contains(&k.code) == apart;
        keys.iter().filter(is_one).cloned().collect()
    };
    if only(false, &keys) != letters.for_the_twin(&only(false, &rest)) {
        return None;
    }
    if ask(&neighbour, shell)? != letters.for_the_neighbour(oracle) {
        return None;
    }
    let answer = ask(&twin, shell)?;
    // The oracle reads both letters the same way, and the difference has another cause.
    let for_the_twin = if refuses {
        ask(&twin, told)?
    } else {
        answer.clone()
    };
    let reads_them_the_same =
        letters.for_the_twin(&only(false, &for_the_script)) == only(false, &for_the_twin);
    if reads_them_the_same || only(true, port) != only(true, &for_the_script) {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The evidence of [`explain_letters`] for one of the ways to change the letters. Each one is
/// enough.
fn letters_with_a_case(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    if !script.contains(rshellcheck_core::parser::is_cased_letter_outside_ascii) {
        return None;
    }
    let explain = |letters: &ChangedLetters| {
        explain_letters(classes, letters, filename, shell, port, oracle, runner)
    };
    let dialect = port_dialect(script, filename, shell);
    let all = ChangedLetters::all(script, dialect)?;
    if dialect.takes_letters_outside_ascii_in_names() {
        // An ASCII letter has a case too, so the twin needs no letter that stays.
        return explain(&all);
    }
    let in_names = ChangedLetters::all(script, dialect)?.in_names();
    explain(&in_names).or_else(|| {
        let is_another = all.twin() != in_names.twin();
        is_another.then(|| explain(&all)).flatten()
    })
}

/// The interpreter to ask about a script: the one for the shell that the port checks it as, so
/// that `--shell`, a `shell=` directive, the shebang and the extension count as they do there.
/// `None` for a dialect beyond upstream's, whose shell this harness does not ask, for a shell that
/// the port does not know, and for a script that the port can't parse.
pub fn interpreter(script: &str, filename: &str, shell: Option<&str>) -> Option<&'static str> {
    let parameters = port_parameters(script, filename, shell)?;
    if parameters.dialect.is_added() || names_an_unknown_shell(script, filename, shell) {
        return None;
    }
    Some(match parameters.shell {
        Shell::Bash => "bash",
        Shell::Sh | Shell::Dash => "dash",
        Shell::Ksh => "ksh",
        Shell::BusyboxSh => "busybox",
    })
}

/// Whether the script names a shell that the port does not know. Both tools read it as bash then,
/// and what bash does is no evidence for that shell.
fn names_an_unknown_shell(script: &str, filename: &str, shell: Option<&str>) -> bool {
    if let Some(name) = shell {
        return crate::parse_dialect(name).is_none();
    }
    parsed_root(script, filename).is_some_and(|root| {
        let name = rshellcheck_core::analyzer_lib::get_candidate(&root);
        !name.is_empty() && Dialect::from_name(&name).is_none()
    })
}

/// Does `interpreter` consider `script` syntactically valid? `-n` reads and
/// parses without running anything.
///
/// `None` means no answer is available — the interpreter is not installed, or
/// could not be run — which callers must treat as "not sanctioned".
fn shell_accepts(script: &str, interpreter: &str) -> Option<bool> {
    let args: &[&str] = if interpreter == "busybox" {
        &["sh", "-n"]
    } else {
        &["-n"]
    };
    crate::shells::shell_parses(interpreter, args, script)
}

/// The twin of a script where the oracle misses the end of a here document only for the spelling of
/// its word: quotes around a part of it or before a carriage return, an escaped backslash, or a
/// line continuation in it or right after it. Also the places where a line of the script goes on,
/// as [`in_the_script`] takes them. `None` where the oracle finds something else that the port
/// lacks, or finds more often.
fn here_document_end(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<(String, Vec<(i64, i64)>)> {
    let root = parsed_root(script, filename)?;
    let found = codes(oracle);
    let is_given = |code| found.contains(&code) || is_disabled(code, &root);
    if !is_given(1072) || !(is_given(1044) || is_given(1041)) {
        return None;
    }
    let is_the_refusal = |key: &CommentKey| {
        UNTERMINATED_HERE_DOCUMENT.contains(&key.code)
            || FATAL_PARSE_CODES.contains(&key.code)
            || is_a_silenced_carriage_return(script, &root, key)
    };
    if !oracle
        .iter()
        .all(|key| is_the_refusal(key) || times(oracle, key) <= times(port, key))
    {
        return None;
    }
    let (joined, joins) = without_continued_words(script, filename, shell)?;
    let twin = here_document_twin(&joined, filename, shell)
        .or_else(|| (!joins.is_empty()).then_some(joined))?;
    Some((twin, joins))
}

/// A here-document word that upstream reads differently than the shell: where it stands, the end
/// token of the shell, whether the shell leaves the body as it is, and the text of that body.
struct MisreadWord {
    lines: std::ops::RangeInclusive<usize>,
    start: usize,
    stop: usize,
    end: String,
    is_quoted: bool,
    is_dashed: bool,
    body: Option<(Position, Position)>,
}

/// The here-document words of a script that upstream reads differently than the shell. The port
/// has upstream's end token where no line ends the document for the shell or for upstream, and such
/// a word is none of them.
fn misread_words(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    lines: &[Vec<char>],
) -> Option<Vec<MisreadWord>> {
    use rshellcheck_core::ast::Dashed;
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast::Quoted;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut documents = Vec::new();
    parsed.root?.visit_preorder(&mut |token| {
        if let InnerToken::T_HereDoc { .. } = &*token.inner {
            documents.push(token.clone());
        }
    });
    let mut words = Vec::new();
    for document in documents {
        let InnerToken::T_HereDoc {
            dashed,
            quoted,
            delim,
            body,
        } = &*document.inner
        else {
            continue;
        };
        let (from, to) = parsed.positions.get(&document.id())?;
        let first = usize::try_from(from.line).ok()?.checked_sub(1)?;
        let last = usize::try_from(to.line).ok()?.checked_sub(1)?;
        let start = index_at_column(lines.get(first)?, from.column);
        let stop = index_at_column(lines.get(last)?, to.column);
        let spelled: String = if first == last {
            lines[first].get(start..stop)?.iter().collect()
        } else {
            let mut pieces = vec![lines[first].get(start..)?];
            pieces.extend(lines[first + 1..last].iter().map(Vec::as_slice));
            pieces.push(lines[last].get(..stop)?);
            pieces.join(&'\n').into_iter().collect()
        };
        let is_quoted = *quoted == Quoted::Quoted;
        if delim.contains('\n') || upstream_end_token(&spelled) == (delim.clone(), is_quoted) {
            continue;
        }
        words.push(MisreadWord {
            lines: first..=last,
            start,
            stop,
            end: delim.clone(),
            is_quoted,
            is_dashed: *dashed == Dashed::Dashed,
            body: body
                .first()
                .and_then(|text| parsed.positions.get(&text.id()).cloned()),
        });
    }
    Some(words)
}

/// The script without the line continuations in and right after the here-document words that
/// upstream misreads, and the place of each backslash that went, as a report gives it. `None`
/// where a line of such a word ends in something else than a backslash.
fn without_continued_words(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<(i64, i64)>)> {
    let lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let mut continued = Vec::new();
    for word in misread_words(script, filename, shell, &lines)? {
        continued.extend(*word.lines.start()..*word.lines.end());
    }
    let mut joined = String::new();
    let mut joins = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let text: String = line.iter().collect();
        if continued.contains(&index) {
            joined.push_str(text.strip_suffix('\\')?);
            joins.push((
                i64::try_from(index).ok()? + 1,
                i64::try_from(line.len()).ok()?,
            ));
        } else {
            joined.push_str(&text);
            if index + 1 < lines.len() {
                joined.push('\n');
            }
        }
    }
    Some((joined, joins))
}

/// A finding on a script without the line continuations at `joins`, at its place in the script
/// with them. What followed a backslash stands on the next line, and so does what is at or after
/// any other column in `joins`.
fn in_the_script(key: CommentKey, joins: &[(i64, i64)]) -> CommentKey {
    with_each_place(key, |line, column| {
        for (joined, backslash) in joins {
            if *line == *joined && *column >= *backslash {
                *column -= backslash - 1;
                *line += 1;
            } else if *line > *joined {
                *line += 1;
            }
        }
    })
}

/// A finding with each line and column of it and of its fix changed.
fn with_each_place(mut key: CommentKey, place: impl Fn(&mut i64, &mut i64)) -> CommentKey {
    place(&mut key.line, &mut key.column);
    place(&mut key.end_line, &mut key.end_column);
    for replacement in key.fix.iter_mut().flatten() {
        place(&mut replacement.line, &mut replacement.column);
        place(&mut replacement.end_line, &mut replacement.end_column);
    }
    key
}

/// The script with each here-document word that upstream misreads spelled as upstream reads it
/// right: in one pair of quotes, padded with spaces to the length of the word. A word before a
/// carriage return gets backslashes in place of the quotes. Where an escaped
/// backslash leaves no room for the quotes, the twin has the end token without its backslashes,
/// in the word and on the line that ends the document. `None` where no word changes, or where one
/// can't keep its length. A tab in a word moves the columns after it.
fn here_document_twin(script: &str, filename: &str, shell: Option<&str>) -> Option<String> {
    let mut lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let mut is_changed = false;
    for word in misread_words(script, filename, shell, &lines)? {
        let (line, range) = (*word.lines.start(), word.start..word.stop);
        // The shell expands the body after a word without quotes, and only a line continuation
        // makes upstream misread such a word.
        let is_on_one_line =
            line == *word.lines.end() && !lines[line][range.clone()].contains(&'\t');
        if !is_on_one_line || !word.is_quoted {
            return None;
        }
        if lines[line][range.clone()].ends_with(&['\r']) {
            let twin = word_before_a_carriage_return(&word.end, range.len())?;
            is_changed = true;
            lines[line].splice(range, twin.chars());
            continue;
        }
        let mut end = word.end.clone();
        if end.chars().count() + 2 > range.len() {
            end = end.replace('\\', "");
            end_with(&mut lines, &word.body?, word.is_dashed, &word.end, &end)?;
        }
        let twin = in_one_pair_of_quotes(&end, range.len())?;
        is_changed |= lines[line][range.clone()] != twin[..];
        lines[line].splice(range, twin);
    }
    let lines: Vec<String> = lines.iter().map(|line| line.iter().collect()).collect();
    is_changed.then(|| lines.join("\n"))
}

/// A word for the end token `end` that both tools read the same, with spaces up to `length`. `None`
/// where it has no room.
fn in_one_pair_of_quotes(end: &str, length: usize) -> Option<Vec<char>> {
    let mut word: Vec<char> = format!("'{end}'").chars().collect();
    let is_possible = !end.contains(['\'', '\r', '\n']) && word.len() <= length;
    word.resize(length, ' ');
    is_possible.then_some(word)
}

fn syntax_error_of(script: &str, filename: &str, shell: Option<&str>) -> Option<SyntaxError> {
    parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    })
    .syntax_error
}

/// As [`here_document_twin`], for a script that the port refuses. Where it finds no end of a here
/// document, it says so at the word. That word can end at another column in the twin, so both ends
/// come with it, as a report gives them. `None` for a word over several lines or with a tab.
fn twin_of_a_refused_script(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, [(i64, i64); 2])> {
    let error = syntax_error_of(script, filename, shell)?;
    let ErrorKind::UnterminatedHereDocument { end_token, .. } = error.kind else {
        // Another construct has no end. The commands before it can hold such a word.
        let open = error.open_constructs.first().map(|open| open.start);
        let stop = open.unwrap_or(error.byte_range.start);
        let read = script.get(..stop)?.rfind('\n')? + 1;
        let twin = here_document_twin(&script[..read], filename, shell)?;
        return Some((twin + &script[read..], [(0, 0); 2]));
    };
    let word = open_here_document_word(script, filename, shell, &error.byte_range, &end_token)?;
    let written = &script[word.clone()];
    if written.contains(['\n', '\t']) || upstream_end_token(written).0 == end_token {
        return None;
    }
    let length = written.chars().count();
    let needed = end_token.chars().count() + 2;
    let quoted = in_one_pair_of_quotes(&end_token, length.max(needed))?;
    let quoted: String = quoted.into_iter().collect();
    let mut twin = script.to_string();
    twin.replace_range(word.clone(), &quoted);
    let lines = Lines::of(script);
    let (line, column) = lines.place_at(word.start)?;
    let end_in_the_twin = (line, column + i64::try_from(needed).ok()?);
    Some((twin, [end_in_the_twin, lines.place_at(word.end)?]))
}

/// The word of the here document without an end at `blamed`, as bytes of the script: where the port
/// reports it, or behind the `<<` of an index in `((..))`, where a report names no word.
fn open_here_document_word(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    blamed: &std::ops::Range<usize>,
    end_token: &str,
) -> Option<std::ops::Range<usize>> {
    let keys = crate::port_keys(script, filename, shell).ok()?;
    let missing = keys.iter().find(|key| {
        UNTERMINATED_HERE_DOCUMENT.contains(&key.code) || key.code == END_TOKEN_IN_ANOTHER_CASE
    });
    if let Some(key) = missing {
        let start = byte_at(script, key.line, key.column)?;
        return Some(start..byte_at(script, key.end_line, key.end_column)?);
    }
    let text = script.get(blamed.start..)?.strip_prefix("<<")?;
    let text = text.strip_prefix('-').unwrap_or(text);
    let text = text.trim_start_matches([' ', '\t']);
    let word = text.split([' ', '\t', '\n', ';', '|', '&', '<', '>', ')']);
    let word = word.into_iter().next()?;
    let start = script.len() - text.len();
    (word.replace(['\'', '"'], "") == end_token).then_some(start..start + word.len())
}

/// Gives the here document with the text at `body` the end token `renamed` in place of `end`, on
/// the line that ends it. `None` where that line is not the end token alone, where the new token is
/// empty, or where a line of the body is the new token and would end the document before.
fn end_with(
    lines: &mut [Vec<char>],
    body: &(Position, Position),
    is_dashed: bool,
    end: &str,
    renamed: &str,
) -> Option<()> {
    let (from, to) = body;
    let first = usize::try_from(from.line).ok()?.checked_sub(1)?;
    // The text reaches past the line feed of its last line, or to the end of the script.
    let after = usize::try_from(to.line).ok()?.checked_sub(1)?;
    let last = if to.column == 1 {
        after.checked_sub(1)?
    } else {
        after
    };
    let token = |line: &[char]| -> usize {
        let tabs = line.iter().take_while(|character| **character == '\t');
        if is_dashed { tabs.count() } else { 0 }
    };
    let is = |line: &[char], text: &str| line[token(line)..].iter().copied().eq(text.chars());
    let is_free = lines
        .get(first..last)?
        .iter()
        .all(|line| !is(line, renamed));
    if renamed.is_empty() || !is_free || !is(lines.get(last)?, end) {
        return None;
    }
    let line = &mut lines[last];
    line.splice(token(line).., renamed.chars());
    Some(())
}

/// The end token that upstream's `unquote` makes of the word after `<<`, and whether it reads the
/// word as quoted: without its quotes where it starts and ends with the same one, else without its
/// backslashes.
fn upstream_end_token(word: &str) -> (String, bool) {
    let characters: Vec<char> = word.chars().collect();
    match characters[..] {
        [first, ref inner @ .., last] if first == last && "\"'".contains(first) => {
            (inner.iter().collect(), true)
        }
        _ if word.contains('\\') => (word.replace('\\', ""), true),
        _ => (word.to_string(), false),
    }
}

/// Where a line of a twin comes from: a line of the script and the number of its characters that
/// stand on earlier lines of the twin, or the twin alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TwinLine {
    Script { line: i64, before: i64 },
    Added,
}

/// Where a twin ends a here document that backticks leave open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndToken {
    /// Before the closing backtick. dash and bash end the document where the backticks close, so
    /// the twin is the same script to them.
    InTheBackticks,
    /// Below the line of the closing backtick, where the oracle starts the body.
    BelowTheLine,
}

/// A script with more lines.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Twin {
    text: String,
    /// The text for the question where a here document ends: the same lines, without the here
    /// documents that the port does not read. The same length keeps the columns.
    probe: String,
    /// Where each line comes from.
    lines: Vec<TwinLine>,
    /// Whether two here documents of the script have the same end token.
    shares_an_end_token: bool,
}

/// A here document of a script.
struct HereDocument {
    end: String,
    /// The place of the word after `<<`.
    word: (Position, Position),
    /// The end of the backticks right around it, where it has no body.
    close: Option<Position>,
    /// Where nothing reads its body any more. `None` where the twin does not end it.
    stop: Option<(i64, i64)>,
}

/// The script with each here document that backticks leave open ended by its end token on a line
/// of its own. The parser gives such a document no body, and a document that ends inside the
/// backticks with nothing in it looks the same, so the twin has a line for it too.
/// [`is_read_as_an_end`] tells the two apart. `None` where the script has no such document, where
/// one has no end token to write, where a closing backtick is not at the place the parser gives, or
/// where another document with the same end token may be the one that ends at the line.
fn with_documents_ended(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    place: EndToken,
) -> Option<Twin> {
    let mut documents = here_documents(script, filename, shell)?;
    let at = |position: &Position| (position.line, position.column);
    for document in &mut documents {
        // A line feed after the word and before the closing backtick starts the body, unless the
        // commands in the backticks stop before it. Only the second twin is for those.
        if let Some(close) = &document.close
            && (place == EndToken::BelowTheLine || document.word.1.line == close.line)
        {
            document.stop = Some(at(close));
        }
    }
    let lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let probe = without_other_documents(&lines, &documents)?;
    // The end tokens to write before a closing backtick, by its line and its place there.
    let mut ends = std::collections::BTreeMap::<(usize, usize), Vec<String>>::new();
    for (own, document) in documents.iter().enumerate() {
        let (Some(close), Some(_)) = (&document.close, document.stop) else {
            continue;
        };
        let (start, word) = &document.word;
        let index = usize::try_from(close.line).ok()?.checked_sub(1)?;
        let line = lines.get(index)?;
        let backtick = index_at_column(line, close.column).checked_sub(1)?;
        let is_there = line.get(backtick) == Some(&'`')
            && backtick.checked_sub(1).and_then(|before| line.get(before)) != Some(&'\\')
            && (word.line < close.line || index_at_column(line, word.column) <= backtick);
        // A document that starts before the added line, and that does not end before this one
        // starts, can be the one that ends at the line. SC1118 does not say which one does.
        let may_end_there = |other: &HereDocument| {
            let is_before = match place {
                EndToken::InTheBackticks => at(&other.word.0) < at(close),
                EndToken::BelowTheLine => other.word.0.line <= close.line,
            };
            other.end == document.end && is_before && other.stop.is_none_or(|stop| stop > at(start))
        };
        let is_shared = documents
            .iter()
            .enumerate()
            .any(|(index, other)| index != own && may_end_there(other));
        let end = &document.end;
        // A `<<-` document takes the tabs off a line, so another token can end there.
        let is_writable = !end.is_empty() && !end.contains('\n') && !end.starts_with('\t');
        if !is_there || is_shared || !is_writable || !names_only(&probe, end, &documents) {
            return None;
        }
        ends.entry((index, backtick)).or_default().push(end.clone());
    }
    if ends.is_empty() {
        return None;
    }
    let mut tokens = std::collections::BTreeSet::new();
    let shares_an_end_token = !documents
        .iter()
        .all(|document| tokens.insert(&document.end));
    let (text, lines) = with_end_tokens(script, &ends, place)?;
    let (probe, _) = with_end_tokens(&probe, &ends, place)?;
    Some(Twin {
        text,
        probe,
        lines,
        shares_an_end_token,
    })
}

/// The script with the end tokens `ends`, each on a line of its own, and where each line comes
/// from. The keys are the line and the place of a closing backtick.
fn with_end_tokens(
    script: &str,
    ends: &std::collections::BTreeMap<(usize, usize), Vec<String>>,
    place: EndToken,
) -> Option<(String, Vec<TwinLine>)> {
    let mut twin = Vec::new();
    let mut origins = Vec::new();
    for (index, line) in script.split('\n').enumerate() {
        let line: Vec<char> = line.chars().collect();
        let number = i64::try_from(index).ok()? + 1;
        let mut start = 0;
        let mut below = Vec::new();
        for ((_, backtick), ends) in ends.range((index, 0)..(index + 1, 0)) {
            if place == EndToken::BelowTheLine {
                below.extend(ends.iter().cloned());
                continue;
            }
            twin.push(line[start..*backtick].iter().collect::<String>());
            origins.push(TwinLine::Script {
                line: number,
                before: i64::try_from(start).ok()?,
            });
            twin.extend(ends.iter().cloned());
            origins.extend(ends.iter().map(|_| TwinLine::Added));
            start = *backtick;
        }
        twin.push(line[start..].iter().collect());
        origins.push(TwinLine::Script {
            line: number,
            before: i64::try_from(start).ok()?,
        });
        origins.extend(below.iter().map(|_| TwinLine::Added));
        twin.extend(below);
    }
    Some((twin.join("\n"), origins))
}

/// The script with `< ` for each `<<` that starts none of `documents`. The oracle can read one of
/// those as a here document, since it parses the argument of `trap`, and the document could end at
/// a line of the twin. A redirection from a file stands in the same place. In a text that no tool
/// parses the change means nothing. `None` where the `<<` of a document is not right before its
/// word.
fn without_other_documents(lines: &[Vec<char>], documents: &[HereDocument]) -> Option<String> {
    let mut operators = std::collections::BTreeSet::new();
    for document in documents {
        let start = &document.word.0;
        let index = usize::try_from(start.line).ok()?.checked_sub(1)?;
        let line = lines.get(index)?;
        let before: String = line[..index_at_column(line, start.column)].iter().collect();
        let before = before.trim_end();
        let before = before.strip_suffix('-').unwrap_or(before);
        let before = before.strip_suffix("<<")?;
        operators.insert((index, before.chars().count()));
    }
    let mut script = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let mut text = line.clone();
        for start in 0..line.len() {
            let is_operator = line[start..].starts_with(&['<', '<'])
                && line.get(start + 2) != Some(&'<')
                && !line[..start].ends_with(&['<']);
            if is_operator && !operators.contains(&(index, start)) {
                text[start + 1] = ' ';
            }
        }
        script.push(text.into_iter().collect::<String>());
    }
    Some(script.join("\n"))
}

/// The here documents of a script, as the port reads them.
fn here_documents(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<HereDocument>> {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let root = parsed.root?;
    let mut found = Vec::new();
    let mut backticks = Vec::new();
    root.visit_preorder(&mut |token| match &*token.inner {
        InnerToken::T_HereDoc { .. } => found.push(token.clone()),
        InnerToken::T_Backticked(_) => backticks.push(token.clone()),
        _ => {}
    });
    // The backticks right around each document. A pair inside another comes after it.
    let mut pairs = std::collections::BTreeMap::new();
    for pair in &backticks {
        pair.visit_preorder(&mut |token| {
            if let InnerToken::T_HereDoc { .. } = &*token.inner {
                pairs.insert(token.id(), pair.id());
            }
        });
    }
    let mut documents = Vec::new();
    for token in found {
        let InnerToken::T_HereDoc { delim, body, .. } = &*token.inner else {
            continue;
        };
        let mut close = None;
        let mut stop = None;
        if let Some(last) = body.last() {
            let (_, end) = parsed.positions.get(&last.id())?;
            stop = Some((end.line, end.column));
        } else if let Some(pair) = pairs.get(&token.id()) {
            close = Some(parsed.positions.get(pair)?.1.clone());
        }
        documents.push(HereDocument {
            end: delim.clone(),
            word: parsed.positions.get(&token.id())?.clone(),
            close,
            stop,
        });
    }
    Some(documents)
}

/// Whether every `<<` of a script with a word that starts with `end`, without its quotes and
/// backslashes, is one of `documents` with an end token that starts so. The oracle can read another
/// one as a here document with this end token, since it takes every backslash out of a word.
fn names_only(script: &str, end: &str, documents: &[HereDocument]) -> bool {
    let plain = |text: &str| text.replace(['\'', '"', '\\'], "");
    let (text, word) = (plain(script), plain(end));
    let is_word = |start: usize| {
        let rest = &text[start..];
        rest.strip_prefix("<<").is_some_and(|rest| {
            let rest = rest.strip_prefix('-').unwrap_or(rest);
            rest.trim_start().starts_with(&word)
        })
    };
    let words = text.match_indices('<').filter(|(start, _)| is_word(*start));
    let is_named = |document: &&HereDocument| document.end.starts_with(end);
    words.count() == documents.iter().filter(is_named).count()
}

/// For each line of a twin that the script lacks, whether the oracle ends a here document there. The
/// evidence is SC1118, which the oracle gives for a space after an end token and for nothing else.
/// A line that it reads as a command, as text in quotes or as the body of another document gets no
/// such note. `ask_the_oracle` gets the twin with a space after each of those lines.
fn is_read_as_an_end(
    twin: &str,
    lines: &[TwinLine],
    ask_the_oracle: impl Fn(&str) -> Option<Vec<CommentKey>>,
) -> Option<Vec<bool>> {
    let spaced: Vec<String> = twin
        .split('\n')
        .zip(lines)
        .map(|(line, origin)| match origin {
            TwinLine::Added => format!("{line} "),
            TwinLine::Script { .. } => line.to_string(),
        })
        .collect();
    let answer = ask_the_oracle(&spaced.join("\n"))?;
    let is_noted = |(index, line): (usize, &String)| {
        // The note stands at the space.
        let place = (index + 1, line.chars().count());
        answer.iter().any(|key| {
            key.code == SPACE_AFTER_END_TOKEN
                && usize::try_from(key.line) == Ok(place.0)
                && usize::try_from(key.column) == Ok(place.1)
        })
    };
    Some(
        spaced
            .iter()
            .enumerate()
            .zip(lines)
            .filter(|(_, origin)| **origin == TwinLine::Added)
            .map(|(line, _)| is_noted(line))
            .collect(),
    )
}

/// The twin with only those of its own lines that the oracle reads as the end of a here document.
/// `None` where it reads none so, or where it reads one otherwise once the rest are gone.
///
/// A line that is left out is that of a document that ends inside its backticks, or that is still
/// open and can end at a later line. So `None` too where a line is left out and two documents have
/// the same end token.
fn with_ends_read(
    twin: Twin,
    ask_the_oracle: impl Fn(&str) -> Option<Vec<CommentKey>>,
) -> Option<(String, Vec<TwinLine>)> {
    let is_read = is_read_as_an_end(&twin.probe, &twin.lines, &ask_the_oracle)?;
    if !is_read.contains(&false) {
        return Some((twin.text, twin.lines));
    }
    if !is_read.contains(&true) || twin.shares_an_end_token {
        return None;
    }
    let (text, lines) = with_lines_read(&twin.text, &twin.lines, &is_read);
    let (probe, _) = with_lines_read(&twin.probe, &twin.lines, &is_read);
    let is_read = is_read_as_an_end(&probe, &lines, ask_the_oracle)?;
    (!is_read.contains(&false)).then_some((text, lines))
}

/// A twin without those of its own lines that have no `true` in `is_read`.
fn with_lines_read(twin: &str, lines: &[TwinLine], is_read: &[bool]) -> (String, Vec<TwinLine>) {
    let mut is_read = is_read.iter();
    let mut kept: Vec<(String, TwinLine)> = Vec::new();
    for (text, origin) in twin.split('\n').zip(lines) {
        match (origin, kept.last_mut()) {
            (TwinLine::Added, _) if is_read.next() != Some(&true) => {}
            // The rest of a line of the script, with nothing between the two any more.
            (TwinLine::Script { before, .. }, Some((start, TwinLine::Script { .. })))
                if *before > 0 =>
            {
                start.push_str(text);
            }
            _ => kept.push((text.to_string(), *origin)),
        }
    }
    let (texts, lines): (Vec<String>, Vec<TwinLine>) = kept.into_iter().unzip();
    (texts.join("\n"), lines)
}

/// A finding on a twin with the lines `lines`, at its place in the script. `None` where it touches
/// a line that only the twin has.
fn out_of_the_twin(mut key: CommentKey, lines: &[TwinLine]) -> Option<CommentKey> {
    let place = |line: &mut i64, column: &mut i64| {
        let index = usize::try_from(*line).ok()?.checked_sub(1)?;
        let TwinLine::Script {
            line: number,
            before,
        } = lines.get(index)?
        else {
            return None;
        };
        *line = *number;
        *column += before;
        Some(())
    };
    place(&mut key.line, &mut key.column)?;
    place(&mut key.end_line, &mut key.end_column)?;
    for replacement in key.fix.iter_mut().flatten() {
        place(&mut replacement.line, &mut replacement.column)?;
        place(&mut replacement.end_line, &mut replacement.end_column)?;
    }
    Some(key)
}

/// The word that both tools read as `end` in quotes, where `end` has the carriage return after the
/// word. The oracle looks for the quotes with that carriage return at the end, so it keeps them,
/// but it takes the backslashes out. So the word has one before each character that needs it, and
/// before others up to `length`. Spaces before a short word make up for the rest.
/// `None` where `length` is too short, and for an empty word and one with a backslash or another
/// carriage return.
fn word_before_a_carriage_return(end: &str, length: usize) -> Option<String> {
    let plain = end.strip_suffix('\r')?;
    if plain.is_empty() || plain.contains(['\\', '\r']) {
        return None;
    }
    let is_special = |c: char| c.is_whitespace() || "|&;<>()$`\"'#{}[]".contains(c);
    let special = plain.chars().filter(|c| is_special(*c)).count();
    let mut spare = length.checked_sub(end.chars().count() + special)?;
    let mut word = String::new();
    for character in plain.chars() {
        if is_special(character) {
            word.push('\\');
        } else if spare > 0 {
            spare -= 1;
            word.push('\\');
        }
        word.push(character);
    }
    word.push('\r');
    Some(" ".repeat(spare) + &word)
}

/// Where the first `# shellcheck` directive of a line starts.
fn directive_in(line: &str) -> Option<usize> {
    let is_a_directive = |text: &str| {
        let key = text[1..].trim_start_matches([' ', '\t']);
        key.strip_prefix("shellcheck")
            .is_some_and(|rest| rest.starts_with([' ', '\t']))
    };
    let mut hashes = line.match_indices('#').map(|(hash, _)| hash);
    hashes.find(|hash| is_a_directive(&line[*hash..]))
}

/// The place of each carriage return behind a `# shellcheck` directive that no line feed follows,
/// the first one of its line.
fn carriage_returns_in_directives(script: &str) -> Vec<(i64, i64)> {
    let place = |text: &str| {
        let hash = directive_in(text)?;
        let at = hash + text[hash..].find('\r')?;
        let is_at_the_line_feed = text[at..] == *"\r\n";
        (!is_at_the_line_feed).then(|| text[..at].chars().count())
    };
    (1..)
        .zip(script.split_inclusive('\n'))
        .filter_map(|(line, text)| Some((line, i64::try_from(place(text)?).ok()? + 1)))
        .collect()
}

/// The place of the carriage return at `first` and of each one behind it on its line.
fn carriage_returns_from(script: &str, first: (i64, i64)) -> Vec<(i64, i64)> {
    let line = usize::try_from(first.0 - 1).ok();
    let text = line.and_then(|line| script.split('\n').nth(line));
    (1..)
        .zip(text.unwrap_or_default().chars())
        .filter(|(column, character)| *character == '\r' && *column >= first.1)
        .map(|(column, _)| (first.0, column))
        .collect()
}

/// The place of each carriage return behind a backslash that no line feed follows.
fn carriage_returns_behind_backslashes(script: &str) -> Vec<(i64, i64)> {
    let places = |(line, text): (i64, &str)| -> Vec<(i64, i64)> {
        text.match_indices("\\\r")
            .filter(|(at, _)| !text[at + 2..].starts_with('\n'))
            .filter_map(|(at, _)| i64::try_from(text[..at].chars().count()).ok())
            .map(|before| (line, before + 2))
            .collect()
    };
    (1..)
        .zip(script.split_inclusive('\n'))
        .flat_map(places)
        .collect()
}

/// What stands for a carriage return in `${..}` in the twin: a vertical tab. The oracle keeps it and
/// the backslash, as the shell keeps the carriage return and the backslash. Neither character is
/// part of a name or, unlike a dot, one that SC2004 takes for an operator.
const TEXT_FOR_A_CARRIAGE_RETURN: &str = "\u{b}";

/// The script with that text in each of those places.
fn with_text_at(script: &str, places: &[(i64, i64)]) -> Option<String> {
    let mut twin = script.to_string();
    for (line, column) in places {
        let at = byte_at(script, *line, *column)?;
        twin.replace_range(at..=at, TEXT_FOR_A_CARRIAGE_RETURN);
    }
    Some(twin)
}

/// Blanks in place of a text. A tab stays one, so the columns stay the same.
fn blanks_for(text: &str) -> String {
    let blank = |character| if character == '\t' { '\t' } else { ' ' };
    text.chars().map(blank).collect()
}

/// The script with blanks from each of those places to the end of its line.
fn with_blanks_from(script: &str, places: &[(i64, i64)]) -> Option<String> {
    let mut twin = script.to_string();
    for (line, column) in places.iter().rev() {
        let start = byte_at(script, *line, *column)?;
        let end = script[start..]
            .find('\n')
            .map_or(script.len(), |at| start + at);
        twin.replace_range(start..end, &blanks_for(&script[start..end]));
    }
    Some(twin)
}

/// The oracle ends the name after `function` at a `#`. This is the script with `@` for `#` in those
/// names, and the port's findings on it. `None` where the script has no such name, where the port
/// reports something else for the script itself, or where bash refuses a name.
fn twin_without_hashes(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
) -> Option<(String, Vec<CommentKey>)> {
    let mut names: Vec<&str> = names_with_a_hash(script)
        .into_iter()
        .map(|name| &script[name])
        .collect();
    if names.is_empty() {
        return None;
    }
    // A name can start with another one.
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names.dedup();
    let without_hash = |text: &str| {
        names.iter().fold(text.to_string(), |text, name| {
            text.replace(name, &name.replace('#', "@"))
        })
    };
    let twin = without_hash(script);
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let is_the_same = keys.iter().cloned().eq(port.iter().map(|k| CommentKey {
        message: without_hash(&k.message),
        ..k.clone()
    }));
    let bash_accepts =
        |name: &&str| shell_accepts(&format!("function {name} {{ :; }}\n"), "bash") == Some(true);
    (is_the_same && names.iter().all(bash_accepts)).then_some((twin, keys))
}

/// Whether the oracle reads the `#` in each of those names as the start of a comment, and reports
/// nothing else than that explains.
fn reads_hashes_as_comments(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    runner: &Oracle,
) -> bool {
    let mut with_comments = script.to_string();
    for name in names_with_a_hash(script).into_iter().rev() {
        if let Some(hash) = script[name.clone()].find('#') {
            // A space before the comment, and one character less in it: the end of the file
            // stays in its column.
            let hash = name.start + hash;
            let dropped = script[hash + 1..]
                .chars()
                .next()
                .filter(|next| !matches!(next, '\n' | '\r'));
            let end = hash + 1 + dropped.map_or(0, char::len_utf8);
            let comment = if dropped.is_some() { " #" } else { " " };
            with_comments.replace_range(hash..end, comment);
        }
    }
    oracle_on_a_twin(runner, &with_comments, filename, shell).is_some_and(|keys| keys == oracle)
}

/// Where the names with a `#` that follow the word `function` are.
fn names_with_a_hash(script: &str) -> Vec<std::ops::Range<usize>> {
    let mut names = Vec::new();
    let mut follows_function = false;
    let mut start = 0;
    for word in script.split(char::is_whitespace) {
        if follows_function {
            let end = word
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_#:+?-./^@,[]*=!".contains(c)))
                .unwrap_or(word.len());
            if word[..end].contains('#') && !word.starts_with('#') {
                names.push(start..start + end);
            }
        }
        follows_function = word == "function" || (follows_function && word.is_empty());
        start += word.len();
        start += script[start..].chars().next().map_or(0, char::len_utf8);
    }
    names
}

/// The line and column that a report gives for a position of the parser. A tab is one column there.
fn reported_place(script: &str, position: &Position) -> Option<(i64, i64)> {
    let line: Vec<char> = script
        .split('\n')
        .nth(usize::try_from(position.line).ok()?.checked_sub(1)?)?
        .chars()
        .collect();
    let index = index_at_column(&line, position.column);
    Some((position.line, i64::try_from(index).ok()? + 1))
}

/// The index of the character at a 1-based column, where a tab reaches to the next multiple of 8.
fn index_at_column(line: &[char], column: i64) -> usize {
    let mut here = 1;
    line.iter()
        .position(|character| {
            let is_there = here >= column;
            here += if *character == '\t' {
                8 - (here - 1) % 8
            } else {
                1
            };
            is_there
        })
        .unwrap_or(line.len())
}

/// How often a finding is among others.
fn times(keys: &[CommentKey], finding: &CommentKey) -> usize {
    keys.iter().filter(|k| *k == finding).count()
}

/// `[[ $a == \]]b ]]` for `[[ $a == ]]b ]]`, and `[[ ""-foo == $a ]]` for `[[ -foo == $a ]]`.
fn words_of_a_test(
    script: &str,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::ConditionType::DoubleBracket;
    use rshellcheck_core::ast::InnerToken;
    let starts_with = |word: &Token, text: &str| {
        let start = span(word).and_then(|(start, _)| byte_at(script, start.0, start.1));
        start.is_some_and(|start| script[start..].starts_with(text))
    };
    let (first, last, words) = match &*token.inner {
        InnerToken::TC_Binary {
            typ: DoubleBracket,
            op,
            lhs,
            rhs,
        } => {
            // Upstream reads any text as a regular expression.
            let operand = (op != "=~").then_some(rhs);
            (lhs, rhs, std::iter::once(lhs).chain(operand).collect())
        }
        // After `!` stands another test.
        InnerToken::TC_Unary {
            typ: DoubleBracket,
            op,
            token: operand,
        } if op != "!" => (operand, operand, vec![operand]),
        InnerToken::TC_Nullary {
            typ: DoubleBracket,
            token: operand,
        } => (operand, operand, vec![operand]),
        _ => return Vec::new(),
    };
    let spelling = |word: &Token, probe: &str, quote| {
        // Upstream reads `]#b ]]; then a; fi` as the end of the test and a comment. It misses the
        // `then`, a `}` or another end somewhere below.
        let hides_a_line = starts_with(word, "]#") || starts_with(word, "]]#");
        let end = if hides_a_line {
            (i64::MAX, 0)
        } else {
            span(last)?.1
        };
        Some(Spelling {
            probe: probe.to_string(),
            edits: vec![Edit::before(span(word)?.0, quote)],
            advice: if hides_a_line {
                &[
                    1019, 1027, 1033, 1046, 1047, 1050, 1056, 1058, 1061, 1062, 1140,
                ]
            } else {
                // What upstream misses at an operator, and behind the `]` where the test ends for it.
                &[1019, 1027, 1033, 1050, 1140]
            },
            place: (span(first)?.0, end),
        })
    };
    let is_compared = |word: &Token| {
        matches!(&*token.inner, InnerToken::TC_Binary { .. })
            && word.id() == first.id()
            && rshellcheck_core::ast_lib::get_literal_string(word).is_some_and(|text| {
                let letters = text.strip_prefix('-').unwrap_or_default();
                !letters.is_empty() && letters.chars().all(|c| c.is_ascii_alphabetic())
            })
            && starts_with(word, "-")
    };
    let mut found = Vec::new();
    for word in words {
        if starts_with(word, "]") {
            found.push(spelling(word, "[[ a != ]]b && ! ]c == ]d ]]\n", "\\"));
        } else if is_compared(word) {
            found.push(spelling(word, "[[ -foo != a ]]\n", "\"\""));
        }
    }
    found
}

fn codes(keys: &[CommentKey]) -> Vec<i64> {
    keys.iter().map(|k| k.code).collect()
}

const CLASSES: &[&Deviation] = &[
    &LETTERS_OUTSIDE_ASCII,
    &BACKTICKS_END_HERE_DOCUMENT,
    &SPLIT_KEYWORD,
    &TEXT_OVER_LINES,
    &SHORT_ESCAPE,
    &UNICODE_MINUS,
    &RETURN_OUTSIDE_A_FUNCTION,
    &EMPTY_BEFORE_ANOTHER,
    &INTERPRETER_PATH_TYPO,
    &SIGNAL_ONLY_CLEANUP_TRAP,
    &REFUSED_BY_BASH,
    &BACKTICKS_OVER_LINES,
    &GUARD_AFTER_LINE_FEED,
    &LATE_HERE_DOCUMENT,
    &STABLE_TRAP_VARIABLES,
    &BRACE_LIST_WITH_A_DOLLAR,
    &EQUAL_CONSTANTS,
    &ADDED_DIALECT,
    &COMPLETED_PARSE_NOTES,
    &ENV_SPLIT_SHEBANG,
    &UNCLOSED_TEST_QUOTE,
    &FUNCTION_TAIL_CD,
    &BATS_TEST_WITHOUT_NAME,
    &LATER_STOP,
    &FALSE_PARSE_ERROR,
];

/// The id of the class that has this one, for an id that another process printed.
pub fn id_of(id: &str) -> Option<&'static str> {
    CLASSES
        .iter()
        .map(|class| class.id)
        .find(|class| *class == id)
}

/// Is this difference one the port is entitled to?
///
/// `filename` is the name the port checked the script under, so a dialect its
/// extension selects holds for the evidence too; pass `"-"` for none.
///
/// Returns every class that took part, outermost first. An empty list means
/// the difference stands.
///
/// The parse-error class: the oracle rejects the file outright, the port does
/// not, and the shell being checked agrees with the port that the script parses.
/// Whatever else the oracle reported before it gave up, the port must report
/// too. A script no shell accepts is not covered, and neither is any difference
/// that leaves the oracle's fatal codes in the port's own output. What the port
/// finds in the rest of the file is compared too: the oracle answers for a twin
/// of the script that it does parse, and a script without a twin is not covered.
pub fn sanctioned(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Vec<&'static Deviation> {
    explain(CLASSES, script, filename, shell, port, oracle, runner)
        .filter(|classes| {
            classes.is_empty() || is_confirmed(script, filename, shell, oracle, runner)
        })
        .unwrap_or_default()
}

/// Whether the oracle gives these findings on the script when it is asked again. Many classes leave
/// out what it finds in only one of two scripts, or do not look at every field of its findings.
/// That says something of the script only if the findings are the oracle's own. A class that needs
/// no oracle can do without one.
fn is_confirmed(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    runner.is_none_or(|runner| {
        oracle_on_a_twin(runner, script, filename, shell).is_some_and(|answer| answer == oracle)
    })
}

/// The classes of [`sanctioned`], or ShellCheck's reason where it gave no answer to a question
/// that a class asked about the script.
///
/// Such a difference is not decided. Counting it as a divergence would blame the port for a
/// ShellCheck that ran out of time, and the same script would be sanctioned in the next run. So the
/// first question without an answer is also the last one that the classes ask about the script.
pub fn decided(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: &Oracle,
) -> Result<Vec<&'static Deviation>, String> {
    let classes = sanctioned(script, filename, shell, port, oracle, Some(runner));
    runner.take_unanswered_probe().map_or(Ok(classes), |why| {
        Err(format!(
            "on a variant of the script that a deviation class asks about: {why}"
        ))
    })
}

/// The classes without one of them.
fn except(classes: &[&'static Deviation], class: &Deviation) -> Vec<&'static Deviation> {
    let is_another = |c: &&'static Deviation| c.id != class.id;
    classes.iter().copied().filter(is_another).collect()
}

fn agree_or_explain(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    if port == oracle {
        Some(Vec::new())
    } else {
        explain(classes, script, filename, shell, port, oracle, runner)
    }
}

/// The classes of what else differs on a twin of the script, which the oracle reads as the port
/// reads the script.
type OnATwin = fn(
    &[&'static Deviation],
    &str,
    &str,
    Option<&str>,
    &[CommentKey],
    &[CommentKey],
    Option<&Oracle>,
) -> Option<Vec<&'static Deviation>>;

const ON_A_TWIN: [(&Deviation, OnATwin); 15] = [
    (&SPLIT_KEYWORD, keywords_over_lines),
    (&FALSE_PARSE_ERROR, hash_in_a_function_name),
    (&FALSE_PARSE_ERROR, nothing_to_negate),
    (&FALSE_PARSE_ERROR, quoted_here_document),
    (&FALSE_PARSE_ERROR, here_document_ended_early),
    (&FALSE_PARSE_ERROR, directives::without_a_command),
    (&FALSE_PARSE_ERROR, refused_carriage_returns),
    (&FALSE_PARSE_ERROR, arithmetic_over_lines),
    (&FALSE_PARSE_ERROR, spelled_for_upstream),
    (
        &BACKTICKS_END_HERE_DOCUMENT,
        here_document_ended_by_backticks,
    ),
    (&TEXT_OVER_LINES, equal_scripts::text_over_lines),
    (&SHORT_ESCAPE, equal_scripts::short_escapes),
    (&UNICODE_MINUS, equal_scripts::unicode_minus),
    (&LETTERS_OUTSIDE_ASCII, letters_with_a_case),
    (&RETURN_OUTSIDE_A_FUNCTION, return_outside_a_function),
];

fn explain(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let enabled = |d: &Deviation| classes.iter().any(|c| c.id == d.id);
    let with = |d: &'static Deviation, rest: Option<Vec<&'static Deviation>>| {
        rest.map(|ids| std::iter::once(d).chain(ids).collect())
    };
    for (class, on_a_twin) in ON_A_TWIN {
        if enabled(class)
            && let Some(rest) = on_a_twin(classes, script, filename, shell, port, oracle, runner)
        {
            return with(class, Some(rest));
        }
    }
    // SC9001 is a documented extension. Require the exact finding to be
    // reproducible from the shebang alone; unrelated body diagnostics must
    // still agree, or independently satisfy an existing structural sanction.
    let added_paths: Vec<_> = port
        .iter()
        .filter(|k| k.code == 9001 && !oracle.contains(k))
        .collect();
    if enabled(&INTERPRETER_PATH_TYPO) && !added_paths.is_empty() {
        let header_lines = usize::try_from(added_paths.iter().map(|k| k.end_line).max()?).ok()?;
        let header = format!(
            "{}\n",
            script
                .lines()
                .take(header_lines)
                .collect::<Vec<_>>()
                .join("\n")
        );
        let expected = crate::port_keys(&header, filename, shell).ok()?;
        if !added_paths.iter().all(|k| expected.contains(k)) {
            return None;
        }
        let remaining: Vec<_> = port
            .iter()
            .filter(|k| !added_paths.contains(k))
            .cloned()
            .collect();
        return with(
            &INTERPRETER_PATH_TYPO,
            agree_or_explain(classes, script, filename, shell, &remaining, oracle, runner),
        );
    }
    let additions = [
        (&SIGNAL_ONLY_CLEANUP_TRAP, without_cleanup_traps as Without),
        (&REFUSED_BY_BASH, without_refusals),
        (&BACKTICKS_OVER_LINES, without_backticks_over_lines),
        (&GUARD_AFTER_LINE_FEED, without_guards_after_a_line_feed),
        (&LATE_HERE_DOCUMENT, without_late_here_documents),
    ];
    for (class, without_added) in additions {
        if enabled(class)
            && let Some(rest) = without_added(script, filename, shell, port, oracle, runner)
        {
            // One pass takes out all that the class has evidence for.
            let others = except(classes, class);
            return with(
                class,
                agree_or_explain(&others, script, filename, shell, &rest, oracle, runner),
            );
        }
    }
    for (class, codes, warnings) in WITHHELD {
        if enabled(class)
            && let Some(rest) =
                without_withheld(script, filename, shell, port, oracle, codes, warnings)
        {
            return with(
                class,
                agree_or_explain(classes, script, filename, shell, port, &rest, runner),
            );
        }
    }
    if enabled(&EMPTY_BEFORE_ANOTHER)
        && let Some(rest) = without_empty_before_another(script, filename, shell, port, oracle)
    {
        return with(
            &EMPTY_BEFORE_ANOTHER,
            agree_or_explain(classes, script, filename, shell, port, &rest, runner),
        );
    }
    explain_as_a_whole(classes, script, filename, shell, port, oracle, runner)
}

/// The classes that explain all of a difference, or none of it.
fn explain_as_a_whole(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let enabled = |d: &Deviation| classes.iter().any(|c| c.id == d.id);
    let with = |d: &'static Deviation, rest: Option<Vec<&'static Deviation>>| {
        rest.map(|ids| std::iter::once(d).chain(ids).collect())
    };
    if enabled(&ADDED_DIALECT)
        && let Some(floor) = added_dialect(script, filename, shell, port, oracle, runner)
    {
        let others: Vec<_> = classes
            .iter()
            .copied()
            .filter(|c| c.id != ADDED_DIALECT.id)
            .collect();
        return with(
            &ADDED_DIALECT,
            agree_or_explain(&others, script, filename, shell, port, &floor, runner),
        );
    }
    if enabled(&ENV_SPLIT_SHEBANG)
        && let Some(floor) = env_split_shebang(script, filename, shell, port, oracle, runner)
    {
        let others = except(classes, &ENV_SPLIT_SHEBANG);
        return with(
            &ENV_SPLIT_SHEBANG,
            agree_or_explain(&others, script, filename, shell, port, &floor, runner),
        );
    }
    if enabled(&COMPLETED_PARSE_NOTES)
        && completed_statement_notes(script, filename, shell, port, oracle, runner)
    {
        return Some(vec![&COMPLETED_PARSE_NOTES]);
    }
    if enabled(&COMPLETED_PARSE_NOTES)
        && enabled(&LETTERS_OUTSIDE_ASCII)
        && completed_statement_letters(script, filename, shell, port, oracle, runner)
    {
        return Some(vec![&COMPLETED_PARSE_NOTES, &LETTERS_OUTSIDE_ASCII]);
    }
    if enabled(&UNCLOSED_TEST_QUOTE) && unclosed_test_quote(script, port, oracle) {
        let rest = with_the_stop_of(port, oracle);
        let others = agree_or_explain(classes, script, filename, shell, port, &rest, runner);
        return with(&UNCLOSED_TEST_QUOTE, others);
    }
    if enabled(&FUNCTION_TAIL_CD) && function_tail_cd(script, filename, shell, port, oracle) {
        return Some(vec![&FUNCTION_TAIL_CD]);
    }
    if enabled(&BATS_TEST_WITHOUT_NAME)
        && let Some(rest) =
            bats_test_without_name(classes, script, filename, shell, port, oracle, runner)
    {
        return with(&BATS_TEST_WITHOUT_NAME, Some(rest));
    }
    let is_later = || stops_later(script, filename, shell, port, oracle).unwrap_or(false);
    (enabled(&LATER_STOP) && is_later()).then(|| vec![&LATER_STOP])
}

/// Whether both tools refuse a script, and only the port stops where the shell does. The evidence is
/// that the shell refuses the script, and reads it as far as the port does: up to the port's stop, it
/// misses nothing but the rest. The two must find the same before the construct that the oracle
/// can't read. A script that the shell accepts has no such stop, so there the difference stands.
fn stops_later(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<bool> {
    let place_of = |keys: &[CommentKey], code: i64| {
        let mut found = keys.iter().filter(|k| k.code == code);
        found.next().map(|k| (k.line, k.column))
    };
    let (ours, theirs) = (place_of(port, 1072), place_of(oracle, 1072)?);
    // The port gives one of these where a script goes on behind its last command.
    let ours = ours
        .or_else(|| place_of(port, 1088))
        .or_else(|| place_of(port, 1089))?;
    let construct = place_of(oracle, 1073).unwrap_or(theirs).min(theirs);
    let before = |keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_before = |k: &&CommentKey| {
            !FATAL_PARSE_CODES.contains(&k.code) && (k.line, k.column) < construct
        };
        keys.iter().filter(is_before).cloned().collect()
    };
    let is_the_answer = crate::port_keys(script, filename, shell).ok()? == port;
    if ours <= theirs || before(port) != before(oracle) || !is_the_answer {
        return Some(false);
    }
    // A refused script has no tree, so its shebang or the option names the shell.
    let dialect = port_dialect(script, filename, shell);
    if dialect.is_added() {
        return Some(false);
    }
    let read = script.get(..byte_at(script, ours.0, ours.1)?)?;
    // Both answers must come from the same options: `extglob` changes what bash reads.
    let (is_refused, reads_on) = match dialect.floor() {
        Shell::Bash => (
            crate::syntax_errors::bash_refusal(script).ok()?.is_some(),
            crate::syntax_errors::bash_reads_to_the_end(read)?,
        ),
        Shell::Sh | Shell::Dash => (
            shell_accepts(script, "dash") == Some(false),
            crate::syntax_errors::dash_reads_to_the_end(read)?,
        ),
        Shell::Ksh | Shell::BusyboxSh => return Some(false),
    };
    Some(is_refused && reads_on)
}

/// The classes of what else differs, where the oracle misses a keyword that a line continuation
/// splits. The evidence is the oracle's answer on the twin of the script, which has those keywords
/// in one piece. The port must find the same in both. Every shell removes a line continuation
/// before it reads a word, so the twin is the same script to all of them.
fn keywords_over_lines(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, keywords) = twin_with_whole_keywords(script, filename, shell)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let moved = port.iter().map(|k| {
        let is_the_keyword = |keyword: &&SplitKeyword| {
            (k.line, k.column) == keyword.start && (k.end_line, k.end_column) == keyword.end
        };
        let mut k = k.clone();
        if let Some(keyword) = keywords.iter().find(is_the_keyword) {
            (k.end_line, k.end_column) = keyword.end_in_the_twin;
        }
        k
    });
    if !moved.eq(keys.iter().cloned()) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    let others = except(classes, &SPLIT_KEYWORD);
    // The oracle reads the keywords in the script too, as in `then\` and ` a`, and the difference
    // has another cause. It also gives one answer to both where it refuses the shell of the script.
    let has_another_cause =
        || agree_or_explain(&others, script, filename, shell, port, oracle, runner).is_some();
    if answer == oracle && has_another_cause() {
        return None;
    }
    agree_or_explain(&others, &twin, filename, shell, &keys, &answer, runner)
}

/// Lines and columns of a keyword that a line continuation splits.
#[derive(Debug, PartialEq, Eq)]
struct SplitKeyword {
    start: (i64, i64),
    end: (i64, i64),
    end_in_the_twin: (i64, i64),
}

/// The script with each keyword in one piece that a line continuation splits, or that stands right
/// before one. The keyword stays at its start, with a space after it, and spaces take the place of
/// its letters on later lines. So what follows it keeps its place. `None` without such a keyword.
/// The port says where the shell reads a keyword, and at which word it stops. The same letters can
/// stand in a comment or a string, where a line continuation joins nothing or the added space is
/// text.
fn twin_with_whole_keywords(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<SplitKeyword>)> {
    let parsed = parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    });
    let mut places = parsed.keywords;
    // A keyword that belongs to nothing stops the shell and is none that the parser read.
    let error = parsed.syntax_error.filter(|error| error.stops_the_shell);
    places.extend(error.and_then(|error| {
        let word = match &error.kind {
            ErrorKind::Unopened { closing, .. } => closing,
            ErrorKind::Unexpected { text } => text.as_str(),
            _ => return None,
        };
        let is_plain = word.chars().all(|c| c.is_ascii_lowercase());
        is_plain.then_some(error.byte_range)
    }));
    places.sort_by_key(|place| place.start);
    places.dedup();
    let mut twin = String::with_capacity(script.len());
    let mut keywords = Vec::new();
    let mut here = (1, 1);
    let mut copied = 0;
    for place in places {
        let written = script.get(place.clone())?;
        let keyword = written.replace("\\\n", "");
        if keyword == written && !script[place.end..].starts_with("\\\n") {
            continue;
        }
        // Upstream and the port read the `if` of `if\` and `#tag`, and the shell reads `if#tag`.
        if script[place.end..]
            .trim_start_matches("\\\n")
            .starts_with('#')
        {
            return None;
        }
        let before = script.get(copied..place.start)?;
        let start = past(here, before);
        here = past(start, written);
        copied = place.end;
        twin.push_str(before);
        twin.push_str(&keyword);
        twin.push(' ');
        let later = written.chars().skip_while(|c| *c != '\\');
        twin.extend(later.map(|c| if c.is_ascii_lowercase() { ' ' } else { c }));
        keywords.push(SplitKeyword {
            start,
            end: here,
            end_in_the_twin: past(start, &keyword),
        });
    }
    twin.push_str(&script[copied..]);
    (!keywords.is_empty()).then_some((twin, keywords))
}

/// The line and column after a text that starts at the given ones.
fn past(start: (i64, i64), text: &str) -> (i64, i64) {
    text.chars().fold(start, |(line, column), c| match c {
        '\n' => (line + 1, 1),
        _ => (line, column + 1),
    })
}

/// The classes of what else differs, where the oracle ends a function's name at a `#`.
fn hash_in_a_function_name(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, keys) = twin_without_hashes(script, filename, shell, port)?;
    if !reads_hashes_as_comments(script, filename, shell, oracle, runner?) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    // The names stand in a comment or a text, and the difference has another cause.
    if answer == oracle {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// Whether the script's own shell ends a here document where the backticks around its word close and
/// runs the command in them. dash, bash, ksh93, busybox sh and zsh do. mksh and lksh refuse the
/// script. oksh, loksh, posh and yash refuse the command in the backticks. No other shell was run,
/// and the port's reading has no evidence there.
fn ends_here_documents_with_backticks(script: &str, filename: &str, shell: Option<&str>) -> bool {
    let is_read_so = |dialect| {
        matches!(
            dialect,
            Dialect::Sh
                | Dialect::Dash
                | Dialect::Bash
                | Dialect::Ksh
                | Dialect::BusyboxSh
                | Dialect::Zsh
        )
    };
    !names_an_unknown_shell(script, filename, shell)
        && port_parameters(script, filename, shell)
            .is_some_and(|parameters| is_read_so(parameters.dialect))
}

/// The classes of what else differs, where the oracle takes the lines after a pair of backticks for
/// the body of a here document that the backticks leave open. The evidence is a twin that ends
/// each such document, and holds only for what each tool itself finds in the script. The oracle
/// must read each line that the twin adds as the end of a here document, so a line that it reads
/// otherwise is left out.
///
/// The first twin ends it inside the backticks. The port must find in that twin what it finds in
/// the script, and the oracle must not. What the two tools find in the twin must be equal, or
/// differ for another class. Where the oracle refuses the twin and the port does not, the refusal must
/// hide nothing that the oracle finds in the script.
///
/// The oracle reads no end token after text in the backticks that it does not parse, as in
/// `` `cat <<E)` ``. The second twin ends the document below the line, and the oracle's answer for
/// it must equal the port's for the script.
fn here_document_ended_by_backticks(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let in_the_script = |keys: &[CommentKey], lines: &[TwinLine]| {
        let placed = keys.iter().map(|key| out_of_the_twin(key.clone(), lines));
        placed.collect::<Option<Vec<_>>>()
    };
    // Once `added-dialect` has put the answer of the floor in place of a refusal of the dialect,
    // the answer for a twin is that of the floor too.
    let answer_for = |twin: &str| {
        if classes.iter().any(|class| class.id == ADDED_DIALECT.id) {
            oracle_on_a_twin(runner?, twin, filename, shell)
        } else {
            answer_for_a_twin(twin, filename, shell, runner?)
        }
    };
    let twin_with = |place| with_documents_ended(script, filename, shell, place);
    let in_the_backticks = twin_with(EndToken::InTheBackticks);
    let below_the_line = twin_with(EndToken::BelowTheLine);
    if in_the_backticks.is_none() && below_the_line.is_none()
        || !ends_here_documents_with_backticks(script, filename, shell)
    {
        return None;
    }
    // Nothing below compares the oracle's findings with the port's, so findings that are not the
    // oracle's for this script would pass. A refusal of the second twin by the oracle would explain
    // the same refusal of this script by the port, also where the port refuses nothing.
    let own = crate::port_keys(script, filename, shell).ok()?;
    if answer_for(script)? != oracle || !port.iter().all(|key| own.contains(key)) {
        return None;
    }
    let read = |twin| with_ends_read(twin, answer_for);
    if let Some((twin, lines)) = in_the_backticks.and_then(read) {
        let answer = answer_for(&twin)?;
        let keys = crate::port_keys(&twin, filename, shell).ok()?;
        // Where the oracle reads the script as it reads this twin, the twin shows nothing.
        let is_read_otherwise =
            in_the_script(&answer, &lines).is_none_or(|answer| answer != oracle);
        if is_read_otherwise
            && !hides_a_finding(port, oracle, &answer)
            && in_the_script(&keys, &lines).is_some_and(|keys| keys == port)
        {
            let others = except(classes, &BACKTICKS_END_HERE_DOCUMENT);
            let rest = agree_or_explain(&others, &twin, filename, shell, &keys, &answer, runner);
            if rest.is_some() {
                return rest;
            }
        }
    }
    let (twin, lines) = below_the_line.and_then(read)?;
    let answer = in_the_script(&answer_for(&twin)?, &lines)?;
    (answer == port).then(Vec::new)
}

/// Whether the oracle's refusal of a twin can hide what it finds in the script itself, and what the
/// port does not find. After a refusal the oracle says nothing of the rest of the script.
fn hides_a_finding(port: &[CommentKey], oracle: &[CommentKey], twin: &[CommentKey]) -> bool {
    let is_refused = |keys: &[CommentKey]| codes(keys).contains(&1072);
    let is_the_refusal = |key: &CommentKey| {
        FATAL_PARSE_CODES.contains(&key.code)
            || UNTERMINATED_HERE_DOCUMENT.contains(&key.code)
            || key.code == END_TOKEN_IN_ANOTHER_CASE
    };
    let is_silent = is_refused(oracle)
        && oracle
            .iter()
            .all(|key| is_the_refusal(key) || times(oracle, key) <= times(port, key));
    is_refused(twin) && !is_refused(port) && !is_silent
}

/// The oracle's answer for a twin of a script. The oracle refuses a dialect that upstream lacks, and
/// the answer that [`added_dialect`] puts in its place for the script is the one for the twin too:
/// that of the dialect's floor, without the codes the dialect drops.
fn answer_for_a_twin(
    twin: &str,
    filename: &str,
    shell: Option<&str>,
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    let answer = |shell: Option<&str>| oracle_on_a_twin(runner, twin, filename, shell);
    let root = parsed_root(twin, filename).filter(|_| shell.is_none());
    let added = root.as_ref().and_then(|root| {
        rshellcheck_core::analyzer_lib::named_dialect(root).filter(|dialect| dialect.is_added())
    });
    let (Some(root), Some(dialect)) = (root, added) else {
        return answer(shell);
    };
    let policy = rshellcheck_core::dialect_policy::Policy::of(dialect, &root);
    let mut floor = answer(Some(Dialect::from(dialect.floor()).name()))?;
    floor.retain(|key| key.code != 1103 && policy.keeps(key.code));
    Some(floor)
}

/// The classes of what else differs, where the oracle stops at a `!` that negates nothing and the
/// shell takes it. The evidence is the oracle's own answer on the twin of the script, which has a
/// command after each such `!`. What the port finds there, it must find in the script too.
fn nothing_to_negate(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
    let oracle_rejected =
        codes(oracle).contains(&1072) && oracle.iter().all(|k| is_fatal(k) || port.contains(k));
    if !oracle_rejected || port.iter().any(is_fatal) {
        return None;
    }
    let (twin, keys) = twin_with_commands(script, filename, shell, port, oracle, runner)?;
    // Otherwise the shell rejects it too (so the oracle was right), or there is
    // no shell to ask (so nothing is established).
    if shell_accepts(script, interpreter(script, filename, shell)?) != Some(true) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The classes of what else differs, where the oracle starts the body of a here document at a line
/// feed inside `$((..))` or `((..))` and the shell starts it below the line that ends them. The
/// evidence is the oracle's own answer on the twin of the script, which has a space for each such
/// line feed. What the port finds there, it must find in the script too.
fn arithmetic_over_lines(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
    let oracle_rejected = codes(oracle).contains(&1072)
        && oracle
            .iter()
            .all(|k| is_fatal(k) || times(oracle, k) <= times(port, k));
    if !oracle_rejected || port.iter().any(is_fatal) {
        return None;
    }
    let (twin, joins) = with_arithmetic_on_one_line(script, filename, shell)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let is_the_same = keys
        .iter()
        .map(|key| in_the_script(key.clone(), &joins))
        .eq(port.iter().cloned());
    // Otherwise the shell rejects it too (so the oracle was right), or there is
    // no shell to ask (so nothing is established).
    if !is_the_same || shell_accepts(script, interpreter(script, filename, shell)?) != Some(true) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The script with a space for each line feed inside `$((..))` or `((..))` that comes while a here
/// document waits for its body, and the places where a line of the script goes on, as
/// [`in_the_script`] takes them. The space means the same there. A line feed that a backslash
/// continues starts no body, and stays. `None` where no line feed changes, and where one is in
/// something else inside the parentheses, such as a command substitution, which can end a command.
fn with_arithmetic_on_one_line(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<(i64, i64)>)> {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast::Token;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let at = |position: &Position| (position.line, position.column);
    let place = |token: &Token| {
        let (start, end) = parsed.positions.get(&token.id())?;
        Some((at(start), at(end)))
    };
    let mut documents = Vec::new();
    let mut parentheses = Vec::new();
    parsed
        .root
        .as_ref()?
        .visit_preorder(&mut |token| match &*token.inner {
            InnerToken::T_HereDoc { .. } => documents.extend(place(token)),
            InnerToken::T_DollarArithmetic(content) | InnerToken::T_Arithmetic(content) => {
                let mut is_plain = true;
                content.visit_preorder(&mut |part| {
                    let is_arithmetic = matches!(
                        &*part.inner,
                        InnerToken::TA_Binary { .. }
                            | InnerToken::TA_Assignment { .. }
                            | InnerToken::TA_Variable { .. }
                            | InnerToken::TA_Expansion(_)
                            | InnerToken::TA_Sequence(_)
                            | InnerToken::TA_Parenthesis(_)
                            | InnerToken::TA_Trinary { .. }
                            | InnerToken::TA_Unary { .. }
                    );
                    let is_on_one_line = || place(part).is_some_and(|(from, to)| from.0 == to.0);
                    is_plain &= is_arithmetic || is_on_one_line();
                });
                parentheses.extend(place(token).map(|(start, end)| (start, end, is_plain)));
            }
            _ => {}
        });
    parentheses.sort_unstable();
    let mut joined = std::collections::BTreeSet::new();
    for (_, mut here) in documents {
        // The parentheses on the rest of the line, where nothing else goes over its end.
        while let Some((start, end, is_plain)) = parentheses
            .iter()
            .find(|(start, end, _)| *start >= here && start.0 == here.0 && end.0 > start.0)
        {
            if !is_plain {
                return None;
            }
            joined.extend(start.0..end.0);
            here = *end;
        }
    }
    let mut twin = String::new();
    let mut joins = Vec::new();
    let mut lines = script.split('\n').zip(1..).peekable();
    while let Some((line, number)) = lines.next() {
        twin.push_str(line);
        if joined.contains(&number) && !line.ends_with('\\') {
            twin.push(' ');
            // The next line starts after the space.
            joins.push((number, i64::try_from(line.chars().count()).ok()? + 2));
        } else if lines.peek().is_some() {
            twin.push('\n');
        }
    }
    (!joins.is_empty()).then_some((twin, joins))
}

/// The oracle's findings on a twin of a script. The twin gets the script's own file name, in a
/// directory of its own, so that a recognised extension selects the dialect there too. `None`
/// where the oracle's exit status does not fit its report.
fn oracle_on_a_twin(
    runner: &Oracle,
    twin: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Vec<CommentKey>> {
    let base = std::path::Path::new(filename).file_name()?.to_str()?;
    let name = format!("{}/{base}", runner.name());
    let (comments, status) = runner.probe(&name, twin, shell)?;
    // ShellCheck ends with 1 after a report with findings, and with 0 after one without.
    (status == i32::from(!comments.is_empty())).then(|| crate::oracle_keys(&comments))
}

/// The script with ` :` after each `!` that negates nothing, and the port's findings on it. The
/// status of `! :` is that of `!` alone. `None` where the script has no such `!`, or where the
/// port's findings on the twin are not those on the script, two columns further on behind a `!`.
/// The twin has a space after each `!`, so it lacks the SC1035 that both tools give for a missing
/// one. The oracle stops at the first `!` of the script, so its SC1035 for a later one is in its
/// answer on the script with a command after every other `!`. What else it finds there, the port
/// must find too. Without that answer the port gives the note alone, and there is no twin. Where the
/// port gives no SC1035 for a `!` without a space, the oracle must get past that `!` without one.
fn twin_with_commands(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<(String, Vec<CommentKey>)> {
    let bangs = empty_negations(script, filename, shell);
    if bangs.is_empty() {
        return None;
    }
    let twin = with_commands_after(script, &bangs)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    // The other `!`, and the oracle's answer with a command after each of them.
    let answer_at = |at: (i64, i64)| {
        let others: Vec<_> = bangs.iter().copied().filter(|bang| *bang != at).collect();
        // With no other `!`, the oracle has answered for this text.
        let keys = if others.is_empty() {
            Some(oracle.to_vec())
        } else {
            with_commands_after(script, &others)
                .and_then(|twin| oracle_on_a_twin(runner?, &twin, filename, shell))
        };
        keys.map(|keys| (others, keys))
    };
    let oracle_gives = |k: &CommentKey| {
        answer_at((k.line, k.column - 1)).is_some_and(|(others, keys)| {
            let ours: Vec<_> = port.iter().map(|k| in_the_twin(&others, k)).collect();
            let is_ours = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code) || ours.contains(k);
            keys.iter().all(is_ours) && times(&keys, &in_the_twin(&others, k)) == times(port, k)
        })
    };
    let is_noted_at = |keys: &[CommentKey], (line, column): (i64, i64)| {
        let is_the_note =
            |k: &CommentKey| k.code == 1035 && (k.line, k.column - 1) == (line, column);
        keys.iter().any(is_the_note)
    };
    let has_a_space = |(line, column): (i64, i64)| {
        byte_at(script, line, column + 1)
            .is_some_and(|after| script[after..].starts_with([' ', '\t']))
    };
    let oracle_gives_none = |bang: (i64, i64)| {
        answer_at(bang).is_some_and(|(others, keys)| {
            let bang = (bang.0, columns_in_the_twin(&others, bang, bang).0);
            let is_past = |k: &CommentKey| k.code == 1072 && (k.line, k.column) > bang;
            keys.iter().any(is_past) && !is_noted_at(&keys, bang)
        })
    };
    let is_a_lost_note = |bang: &(i64, i64)| {
        !has_a_space(*bang) && !is_noted_at(port, *bang) && !oracle_gives_none(*bang)
    };
    if bangs.iter().any(is_a_lost_note) {
        return None;
    }
    // Both tools must give the note as often as the other.
    let is_the_oracles = |k: &CommentKey| match times(oracle, k) {
        0 => oracle_gives(k),
        given => given == times(port, k),
    };
    let is_the_missing_space = |k: &&CommentKey| {
        k.code == 1035 && bangs.contains(&(k.line, k.column - 1)) && is_the_oracles(k)
    };
    let expected = port
        .iter()
        .filter(|k| !is_the_missing_space(k))
        .map(|k| in_the_twin(&bangs, k));
    expected.eq(keys.iter().cloned()).then_some((twin, keys))
}

/// The script with ` :` after each `!` of `bangs`. `None` where one of them is not at a `!`.
fn with_commands_after(script: &str, bangs: &[(i64, i64)]) -> Option<String> {
    let end_of = |&(line, column): &(i64, i64)| {
        let start = byte_at(script, line, column)?;
        script[start..].starts_with('!').then_some(start + 1)
    };
    let mut ends: Vec<usize> = bangs.iter().map(end_of).collect::<Option<_>>()?;
    ends.sort_unstable();
    let mut twin = script.to_string();
    for end in ends.into_iter().rev() {
        twin.insert_str(end, " :");
    }
    Some(twin)
}

/// A finding and its fix at their place in the twin that has ` :` after each `!` of `bangs`.
fn in_the_twin(bangs: &[(i64, i64)], k: &CommentKey) -> CommentKey {
    let columns = |start, end| columns_in_the_twin(bangs, start, end);
    moved_to(k, columns, |_, _| 0)
}

/// A finding and its fix, with the start and end columns that `columns` gives for a range. Each
/// replacement gets the precedence that `deeper` adds for its range.
fn moved_to(
    k: &CommentKey,
    columns: impl Fn((i64, i64), (i64, i64)) -> (i64, i64),
    deeper: impl Fn((i64, i64), (i64, i64)) -> i64,
) -> CommentKey {
    let (column, end_column) = columns((k.line, k.column), (k.end_line, k.end_column));
    let fix = k.fix.as_ref().map(|replacements| {
        let moved = |r: &crate::ReplacementKey| {
            let (start, end) = ((r.line, r.column), (r.end_line, r.end_column));
            let (column, end_column) = columns(start, end);
            crate::ReplacementKey {
                column,
                end_column,
                precedence: r.precedence + deeper(start, end),
                ..r.clone()
            }
        };
        replacements.iter().map(moved).collect()
    });
    CommentKey {
        column,
        end_column,
        fix,
        ..k.clone()
    }
}

/// The start and end column of a range in the twin, which has two more characters after each `!`
/// of `bangs`. A range that ends at such a `!` keeps its end.
fn columns_in_the_twin(
    bangs: &[(i64, i64)],
    (line, column): (i64, i64),
    (end_line, end_column): (i64, i64),
) -> (i64, i64) {
    let mut moved = (column, end_column);
    for &(at, bang) in bangs {
        let starts_after = line == at && column > bang;
        if starts_after {
            moved.0 += 2;
        }
        if end_line == at && (starts_after || end_column > bang + 1) {
            moved.1 += 2;
        }
    }
    moved
}

/// The line and column of each `!` that the port reads with nothing to negate.
fn empty_negations(script: &str, filename: &str, shell: Option<&str>) -> Vec<(i64, i64)> {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut bangs = Vec::new();
    let Some(root) = &parsed.root else {
        return bangs;
    };
    root.visit_preorder(&mut |token| {
        if let InnerToken::T_Banged(negated) = &*token.inner
            && let InnerToken::T_Pipeline { commands, .. } = &*negated.inner
            && commands.is_empty()
            && let Some((start, _)) = parsed.positions.get(&token.id())
        {
            bangs.extend(reported_place(script, start));
        }
    });
    bangs
}

/// A text of the script that upstream can't read, and what stands in its place in the twin.
struct Spelling {
    /// A script that uses the same form and ends with 0 in a shell that has it.
    probe: String,
    edits: Vec<Edit>,
    /// What upstream says about the form beside the error that stops it.
    advice: &'static [i64],
    /// Where the form starts and ends.
    place: Span,
}

/// A line and a column of a report.
type Place = (i64, i64);

/// Where a token starts and ends.
type Span = (Place, Place);

/// One replacement on one line.
struct Edit {
    /// The line and column where the replaced text starts.
    at: Place,
    replaced: Cow<'static, str>,
    by: Cow<'static, str>,
    /// Where the text of `by` stood, behind the blank that it starts with.
    carries: Option<Place>,
    /// The column from which on a position moves.
    moves_from: i64,
    /// Where the form starts, for its last edit. A range that starts before the form and ends with
    /// it holds the new text too.
    closes: Option<Place>,
    /// How much deeper in the tree the form stands in the twin. The precedence of a fix is the
    /// depth of its token.
    deeper: i64,
}

impl Edit {
    fn new(
        at: Place,
        replaced: impl Into<Cow<'static, str>>,
        by: impl Into<Cow<'static, str>>,
    ) -> Self {
        let replaced = replaced.into();
        Self {
            at,
            moves_from: at.1 + width(&replaced),
            replaced,
            by: by.into(),
            carries: None,
            closes: None,
            deeper: 0,
        }
    }

    /// `by` before the word that starts there. The word moves as a whole.
    fn before(at: Place, by: &'static str) -> Self {
        Self {
            moves_from: at.1 + 1,
            ..Self::new(at, "", by)
        }
    }

    fn closing(self, start: Place, deeper: i64) -> Self {
        Self {
            closes: Some(start),
            deeper,
            ..self
        }
    }
}

/// The classes of what else differs, where the oracle can't read one of the [`spellings`] that the
/// shell takes. The evidence is the oracle's own answer on the twin of the script, which has another
/// spelling of the same thing in each of those places. What the port finds there, it must find in
/// the script too. The shell must accept the script, and run each form: `-n` does not read
/// arithmetic, and dash takes `[[` for a command.
fn spelled_for_upstream(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
    let spellings = spellings(script, filename, shell)?;
    if spellings.is_empty() || port.iter().any(is_fatal) {
        return None;
    }
    let edits: Vec<&Edit> = spellings.iter().flat_map(|s| &s.edits).collect();
    let is_advice = |k: &CommentKey| {
        let holds = |(start, end)| (start..=end).contains(&(k.line, k.column));
        let gives = |form: &Spelling| form.advice.contains(&k.code) && holds(form.place);
        spellings.iter().any(gives)
    };
    let is_the_refusal = |k: &CommentKey| is_fatal(k) || is_advice(k);
    // Where the oracle refuses the script, the port must have the rest of its findings. Where it
    // reads something else there, they must be the ones that it gives for this script.
    let times = |keys: &[CommentKey], k: &CommentKey| keys.iter().filter(|o| *o == k).count();
    let is_explained = if codes(oracle).contains(&1072) {
        oracle
            .iter()
            .all(|k| is_the_refusal(k) || times(oracle, k) <= times(port, k))
    } else {
        oracle_on_a_twin(runner?, script, filename, shell)? == oracle
    };
    let twin = with_edits(script, &edits)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let moved = |k: &CommentKey| {
        let columns = |start, end| columns_after_edits(&edits, start, end);
        moved_to(k, columns, |start, end| {
            depth_after_edits(&edits, start, end)
        })
    };
    if !is_explained
        || !port.iter().map(moved).eq(keys.iter().cloned())
        || !self::spellings(&twin, filename, shell)?.is_empty()
    {
        return None;
    }
    let interpreter = interpreter(script, filename, shell)?;
    let runs = |s: &Spelling| crate::shells::shell_parses(interpreter, &[], &s.probe) == Some(true);
    if !accepts_where_it_runs(script, filename, shell, interpreter) || !spellings.iter().all(runs) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// Whether the shell accepts a script. `-n` runs no `shopt -s extglob`, so bash gets that option with
/// a script that sets it for certain. It runs no `alias` either, and an alias can change each line
/// below it.
fn accepts_where_it_runs(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    interpreter: &str,
) -> bool {
    let options = ["bash", "-O", "extglob", "-n"];
    !may_expand_aliases(script)
        && (shell_accepts(script, interpreter) == Some(true)
            || interpreter == "bash"
                && sets_extglob(script)
                && !may_undo_extglob(script, filename, shell)
                && crate::shells::shell_parses(options[0], &options[1..], script) == Some(true))
}

/// A text without quotes, backslashes and joined lines, in lower case: bash can read a text twice.
fn without_quotes(text: &str) -> String {
    let text = text.replace("\\\n", "").to_lowercase();
    text.replace(['\\', '\'', '"'], "")
}

/// Whether a script has aliases and a line that switches them on. Posix mode does that too.
fn may_expand_aliases(script: &str) -> bool {
    let text = without_quotes(script);
    let mut lines = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'));
    let switches_on = |line: &str| {
        let has = |words: [&str; 2]| words.iter().all(|word| line.contains(word));
        has(["shopt -s", "expand_aliases"])
            || has(["set -", "o posix"])
            || line.contains("posixly_correct=")
    };
    lines.any(switches_on) && text.replace("expand_aliases", "").contains("alias")
}

/// Whether bash runs `shopt -s extglob` on a line above everything but comments and commands that
/// can't keep it from that, and no other text names the option. Bash parses a whole line before it
/// runs any of it, so the option stands alone on its line.
fn sets_extglob(script: &str) -> bool {
    // The parser takes such characters for a space, or for nothing. Bash does neither.
    let is_odd = |c: char| {
        !matches!(c, ' ' | '\t' | '\n')
            && (c.is_whitespace() || c.is_control() || matches!(c, '\u{200b}' | '\u{feff}'))
    };
    let mut lines = script.lines();
    let is_known = |flag: &str| {
        flag.strip_prefix('-')
            .is_some_and(|flags| flags.bytes().all(|flag| b"eEux".contains(&flag)))
    };
    let shebang_is_plain = script.strip_prefix("#!").is_none_or(|rest| {
        let words = rest.lines().next().unwrap_or_default().split_whitespace();
        words
            .skip(1)
            .all(|word| is_known(word) || word.bytes().all(|c| c.is_ascii_alphanumeric()))
    });
    let is_harmless = |line: &&str| {
        let line = line.trim_start();
        line.is_empty() || line.starts_with('#') || is_harmless_command(line)
    };
    let option = lines.find(|line| !is_harmless(line));
    let text = without_quotes(script);
    shebang_is_plain
        && !script.contains(is_odd)
        && option.is_some_and(|line| is_shopt(line, true))
        // Posix mode reads some quotes in another way than `-n` does.
        && !text.contains("o posix")
        && !text.contains("posixly_correct")
        && text.matches("extglob").count() == 1
}

/// Whether a line is `shopt -s` or `shopt -u` with options that change no parsing but `extglob`.
fn is_shopt(line: &str, with_extglob: bool) -> bool {
    let harmless = [
        "checkwinsize",
        "dotglob",
        "globstar",
        "inherit_errexit",
        "lastpipe",
        "nocaseglob",
        "nocasematch",
        "nullglob",
    ];
    let words: Vec<&str> = line.split_whitespace().collect();
    let ["shopt", mode, options @ ..] = words.as_slice() else {
        return false;
    };
    let sets = options.contains(&"extglob");
    let is_known = |option: &&str| *option == "extglob" || harmless.contains(option);
    !options.is_empty()
        && options.iter().all(is_known)
        && sets == with_extglob
        && (*mode == "-s" || *mode == "-u" && !sets)
}

/// Whether a line is one command that can't stop the ones below it: a [`is_shopt`], a `set` of
/// options such as `errexit`, or an assignment of plain text. Another variable may be unset, and
/// then `nounset` stops bash. It sets `IFS` itself.
fn is_harmless_command(line: &str) -> bool {
    let is_name = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    };
    let line = line.trim_end();
    if let Some((name, value)) = line.split_once('=') {
        let is_plain = |c: u8| c.is_ascii_alphanumeric() || b"_-+.,:/%@".contains(&c);
        let quoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        let is_text = quoted.map_or_else(
            || value.bytes().all(is_plain),
            |text| text == "$IFS" || text.bytes().all(|c| c == b' ' || is_plain(c)),
        );
        let is_readonly = ["EUID", "PPID", "SHELLOPTS", "UID"].contains(&name);
        return is_name(name) && !name.starts_with("BASH") && !is_readonly && is_text;
    }
    let mut words = line.split_whitespace();
    if words.next() != Some("set") {
        return is_shopt(line, false);
    }
    let mut takes_name = false;
    let mut is_known = words.clone().next().is_some();
    for word in words {
        if std::mem::take(&mut takes_name) {
            is_known &= ["errexit", "errtrace", "nounset", "pipefail", "xtrace"].contains(&word);
            continue;
        }
        let flags = word.strip_prefix(['-', '+']).unwrap_or_default();
        let letters = flags.strip_suffix('o').unwrap_or(flags);
        takes_name = letters != flags;
        is_known &= !flags.is_empty() && letters.bytes().all(|flag| b"eEux".contains(&flag));
    }
    is_known && !takes_name
}

/// The literal words of a command from this one on. It can stand behind another one, such as
/// `builtin`.
fn words_from(name: &str, words: &[Token]) -> Vec<Option<String>> {
    let literal = rshellcheck_core::ast_lib::get_literal_string;
    let words = words.iter().map(literal);
    words
        .skip_while(|word| word.as_deref() != Some(name))
        .collect()
}

/// Whether a command of a script [`runs_a_hidden_text`], or is a `shopt` with a word that is not all
/// there to read. Two of them can name `extglob` where one writes it with an escape. No other text
/// may name `shopt`: it can become a command.
fn may_undo_extglob(script: &str, filename: &str, shell: Option<&str>) -> bool {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut is_hidden = false;
    let mut commands = 0;
    let mut names = 0;
    parsed.root.is_none_or(|root| {
        root.visit_preorder(&mut |token| {
            if let InnerToken::T_SimpleCommand { words, .. } = &*token.inner {
                let options = words_from("shopt", words);
                is_hidden |= runs_a_hidden_text(words) || options.iter().any(Option::is_none);
                commands += usize::from(!options.is_empty());
                let is_extglob = |word: &&Option<String>| word.as_deref() == Some("extglob");
                names += options.iter().filter(is_extglob).count();
            }
        });
        is_hidden || names > 1 || without_quotes(script).matches("shopt").count() != commands
    })
}

/// Whether a text is one assignment and nothing else.
fn is_one_assignment(text: &str) -> bool {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with("-", text, false, Some(Shell::Bash));
    let Some(root) = &parsed.root else {
        return false;
    };
    let mut token = root;
    loop {
        token = match &*token.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Script { commands, .. } | InnerToken::T_Pipeline { commands, .. } => {
                let [only] = commands.as_slice() else {
                    return false;
                };
                only
            }
            InnerToken::T_Redirecting { redirs, cmd } if redirs.is_empty() => cmd,
            InnerToken::T_SimpleCommand { assignments, words } => {
                return assignments.len() == 1 && words.is_empty();
            }
            _ => return false,
        };
    }
}

/// Whether a command runs a text while the script goes on, and that text is not all there to read:
/// an `eval` of more than one assignment, or a `trap` with an expansion in it. What an expansion in
/// the assignment gives counts as a part of its name or value.
fn runs_a_hidden_text(words: &[Token]) -> bool {
    let eval = words_from("eval", words);
    let evaluated = &words[(words.len() - eval.len() + 1).min(words.len())..];
    let expansion = |_: &_| Some("x".to_owned());
    let text = |word| rshellcheck_core::ast_lib::get_literal_string_ext(word, &expansion);
    let texts: Option<Vec<String>> = evaluated.iter().map(text).collect();
    let assigns = texts.is_some_and(|texts| is_one_assignment(&texts.join(" ")));
    let trap = words_from("trap", words);
    let is_late = |signal: &Option<String>| {
        let signal = signal.as_ref().map(|signal| signal.to_uppercase());
        signal.is_some_and(|signal| !["DEBUG", "ERR", "RETURN"].contains(&signal.as_str()))
    };
    let is_readable = |word: &Option<String>| {
        let word = word.as_deref();
        word.is_some_and(|word| !word.contains("eval"))
    };
    !eval.is_empty() && !assigns
        || !trap.iter().skip(2).all(is_late) && !trap.iter().all(is_readable)
}

/// The classes of what else differs, where the script has a `return` that fails in bash. The oracle
/// answers for a twin with `false` in its place. That also fails, and the oracle knows no more of
/// `false`, so the twin has a `;` for the `||` behind it. Each finding keeps its place. On the script
/// itself the oracle may only have more findings, of commands that nothing reaches.
///
/// Three other findings are about the `return`, and both tools have to agree about them: the ones of
/// its number, that nothing reaches the `echo` of `return 0 && echo`, and that no script which sources
/// this one can use a function.
fn return_outside_a_function(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let lost: Vec<_> = oracle.iter().filter(|key| !port.contains(key)).collect();
    if lost.is_empty() || lost.iter().any(|key| key.code != 2317) {
        return None;
    }
    let (twin, lists) = with_false_for_return(script, filename, shell)?;
    // What stood in the list of the `||` is now one level up.
    let depth = |start: Place, end: Place| {
        let holds = |list: &&Span| list.0 <= start && end <= list.1;
        lists.iter().filter(holds).map(|_| -1).sum()
    };
    let moved = |key: &CommentKey| moved_to(key, |start, end| (start.1, end.1), depth);
    let keys: Vec<_> = port.iter().map(moved).collect();
    let of_both: Vec<_> = oracle.iter().map(moved).collect();
    let on_the_twin = crate::port_keys(&twin, filename, shell).ok()?;
    let is_of_the_return =
        |key: &&CommentKey| matches!(key.code, 2151 | 2152 | 2317 | 2341) && of_both.contains(key);
    let is_of_the_end = |key: &&CommentKey| key.code == 2329 && !of_both.contains(key);
    let only_in =
        |these: &[CommentKey], those: &[CommentKey], is_expected: &dyn Fn(&&CommentKey) -> bool| {
            let mut only = these.iter().filter(|key| !those.contains(key));
            only.all(|key| is_expected(&key))
        };
    let probe = "return 1 2>/dev/null || exit 0\nexit 1\n";
    if interpreter(script, filename, shell)? != "bash"
        || !only_in(&keys, &on_the_twin, &is_of_the_return)
        || !only_in(&on_the_twin, &keys, &is_of_the_end)
        || crate::shells::shell_parses("bash", &[], probe) != Some(true)
    {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    if lost.iter().any(|key| answer.contains(key)) {
        return None;
    }
    let others = except(classes, &RETURN_OUTSIDE_A_FUNCTION);
    agree_or_explain(
        &others,
        &twin,
        filename,
        shell,
        &on_the_twin,
        &answer,
        runner,
    )
}

/// `false  1 2>/dev/null  ; exit 1` for `return 1 2>/dev/null || exit 1`, outside a function and a
/// Bats test, and where each list with such a `||` starts and ends. `None` where there is none.
pub fn with_false_for_return(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<Span>)> {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast_lib::get_literal_string;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let places = |token: &Token| {
        let (start, end) = parsed.positions.get(&token.id())?;
        Some((reported_place(script, start)?, reported_place(script, end)?))
    };
    let span = |token: &Token| {
        let (start, end) = places(token)?;
        let byte = |place: Place| byte_at(script, place.0, place.1);
        Some((byte(start)?, byte(end)?))
    };
    let has_return = |token: &Token| {
        matches!(
            &*token.inner,
            InnerToken::T_Function { .. } | InnerToken::T_BatsTest { .. }
        )
    };
    let around = std::cell::Cell::new(0);
    let mut edits: Vec<Option<(usize, &str, &str)>> = Vec::new();
    let mut lists = Vec::new();
    parsed.root.as_ref()?.visit_stack(
        &mut |token: &Token| {
            around.set(around.get() + usize::from(has_return(token)));
            if around.get() > 0 {
                return;
            }
            if let Some(word) = failing_return(token)
                && matches!(&*token.inner, InnerToken::T_SimpleCommand { .. })
            {
                let start = span(word).map(|(start, _)| (start, "return", "false "));
                edits.push(start.filter(|_| get_literal_string(word).is_some()));
            }
            if let InnerToken::T_OrIf { lhs, rhs } = &*token.inner
                && failing_return(lhs).is_some()
            {
                let between = span(lhs).zip(span(rhs)).and_then(|(lhs, rhs)| {
                    let at = script.get(lhs.1..rhs.0)?.find("||")?;
                    Some((lhs.1 + at, "||", " ;"))
                });
                edits.push(between);
                let list = places(lhs).zip(places(rhs));
                lists.extend(list.map(|(lhs, rhs)| (lhs.0, rhs.1)));
            }
        },
        &mut |token: &Token| around.set(around.get() - usize::from(has_return(token))),
    );
    let mut twin = script.to_string();
    let edits: Vec<_> = edits.into_iter().collect::<Option<_>>()?;
    for (at, from, to) in &edits {
        twin.get(*at..)?.starts_with(from).then_some(())?;
        twin.replace_range(*at..at + from.len(), to);
    }
    (!edits.is_empty()).then_some((twin, lists))
}

/// The word `return` of a command that is, or ends with, a `return`.
fn failing_return(token: &Token) -> Option<&Token> {
    use rshellcheck_core::ast::InnerToken;
    use rshellcheck_core::ast_lib::get_literal_string;
    let mut token = token;
    loop {
        token = match &*token.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            InnerToken::T_Pipeline { commands, .. } => match commands.as_slice() {
                [only] => only,
                _ => return None,
            },
            InnerToken::T_BraceGroup(commands) => commands.last()?,
            InnerToken::T_SimpleCommand { words, .. } => {
                let is = |word: &&Token, text| get_literal_string(word).as_deref() == Some(text);
                let name = words.iter().find(|word| !is(word, "builtin"))?;
                return is(&name, "return").then_some(name);
            }
            _ => return None,
        };
    }
}

/// The script with each edit. `None` where the text that an edit replaces is not there.
fn with_edits(script: &str, edits: &[&Edit]) -> Option<String> {
    let mut places = Vec::new();
    for edit in edits {
        let start = byte_at(script, edit.at.0, edit.at.1)?;
        script[start..].starts_with(&*edit.replaced).then_some(())?;
        places.push((start, *edit));
    }
    // The last edit of a form follows those inside the form.
    places.sort_by_key(|(start, _)| *start);
    let mut twin = script.to_string();
    for (start, edit) in places.into_iter().rev() {
        twin.replace_range(start..start + edit.replaced.len(), &edit.by);
    }
    Some(twin)
}

/// The columns that the text of an edit takes.
fn width(text: &str) -> i64 {
    text.chars().map(|_| 1).sum()
}

/// The start and end column of a range in the twin.
fn columns_after_edits(edits: &[&Edit], start: Place, end: Place) -> (i64, i64) {
    let holds = |edit: &&&Edit| {
        edit.carries
            .is_some_and(|from| from <= start && end <= (from.0, from.1 + width(&edit.by) - 1))
    };
    if let Some(index) = edits.iter().position(|edit| holds(&edit)) {
        // The text now stands behind the bracket, and behind what was put there before it.
        let edit = edits[index];
        let before = edits.iter().enumerate().filter(|(other, earlier)| {
            earlier.at.0 == edit.at.0
                && (earlier.at < edit.at || earlier.at == edit.at && *other < index)
        });
        let added: i64 = before
            .map(|(_, earlier)| width(&earlier.by) - width(&earlier.replaced))
            .sum();
        let from = edit.carries.map_or(0, |from| from.1);
        let distance = edit.at.1 + 1 + added - from;
        return (start.1 + distance, end.1 + distance);
    }
    let mut moved = (start.1, end.1);
    for edit in edits {
        let from = (edit.at.0, edit.moves_from);
        let added = width(&edit.by) - width(&edit.replaced);
        if start.0 == from.0 && start >= from {
            moved.0 += added;
        }
        let holds_the_edit = start >= from || edit.closes.is_some_and(|opening| start < opening);
        if end.0 == from.0 && (end > from || end == from && holds_the_edit) {
            moved.1 += added;
        }
    }
    moved
}

/// How much deeper in the tree a range stands in the twin.
fn depth_after_edits(edits: &[&Edit], start: Place, end: Place) -> i64 {
    let holds = |edit: &&&Edit| {
        let after = (edit.at.0, edit.moves_from);
        edit.closes
            .is_some_and(|opening| opening <= start && end <= after)
    };
    edits.iter().filter(holds).map(|edit| edit.deeper).sum()
}

/// The forms in a script that the port reads and upstream does not, each with a spelling that
/// upstream reads as the port reads the form. `None` where the port can't parse the script.
fn spellings(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<Spelling>> {
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let span = |token: &Token| {
        let (start, end) = parsed.positions.get(&token.id())?;
        Some((reported_place(script, start)?, reported_place(script, end)?))
    };
    let mut found = Vec::new();
    parsed.root?.visit_preorder(&mut |token| {
        found.extend(function_without_braces(script, token, &span));
        found.extend(test_as_a_command(token, &span));
        found.extend(redirection_in_a_test(script, token, &span));
        found.extend(lone_exclamation_mark(script, token, &span));
        found.extend(arithmetic_for_upstream(token, &span));
        found.extend(words_of_a_test(script, token, &span));
    });
    found.into_iter().collect()
}

/// A function whose body is another compound command than a group: `f() { if ..; fi; }` for
/// `f() if ..; fi`.
fn function_without_braces(
    script: &str,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::T_Function { keyword, body, .. } = &*token.inner else {
        return Vec::new();
    };
    let Some((example, closing)) = compound_command_like(body) else {
        return Vec::new();
    };
    let place = span(token).zip(span(body));
    let place = place.and_then(|((_, after), (start, _))| {
        Some((start, end_before(script, body, after, closing, span)?))
    });
    let header = if *keyword { "function f" } else { "f()" };
    let spelling = place.map(|(start, end)| Spelling {
        probe: format!("{header} {example}\nf\n"),
        edits: vec![
            Edit::new(start, "", " { "),
            Edit::new(end, "", "; } ").closing(start, 3),
        ],
        advice: if matches!(&*body.inner, InnerToken::T_Arithmetic(_)) {
            // Upstream reads the `((` as subshells, and after `function name` as parameters.
            &[1036, 1044, 1064, 1065, 1141]
        } else {
            &[1064]
        },
        place: (start, end),
    });
    vec![spelling]
}

/// A test that the port reads as a command: `command [ $a $op $b ]`. Upstream reads `[` as a command
/// only where something else stands before it.
fn test_as_a_command(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::T_SimpleCommand { assignments, words } = &*token.inner else {
        return Vec::new();
    };
    let is_bare = |token: &Token, text: &str| {
        rshellcheck_core::ast_lib::get_literal_string(token).as_deref() == Some(text)
            && span(token).is_some_and(|(start, end)| (start.0, start.1 + 1) == end)
    };
    let [bracket, .., end] = words.as_slice() else {
        return Vec::new();
    };
    if !assignments.is_empty() || !is_bare(bracket, "[") || !is_bare(end, "]") {
        return Vec::new();
    }
    let place = span(bracket).zip(span(end));
    let spelling = place.map(|((start, _), (_, end))| Spelling {
        probe: "o=-eq; [ 1 $o 1 ]\n".to_string(),
        edits: vec![Edit::before(start, "command ")],
        // SC1076 takes the `/` of `[ $op /bin ]` for arithmetic.
        advice: &[1076],
        place: (start, end),
    });
    vec![spelling]
}

/// The text of a token that stands on one line.
fn text_of(script: &str, (start, end): Span) -> Option<String> {
    let from = byte_at(script, start.0, start.1)?;
    let to = byte_at(script, end.0, end.1)?;
    (start.0 == end.0).then(|| script[from..to].to_string())
}

/// `[ $a -gt 0 ] 2>/dev/null` for `[ $a -gt 0 2>/dev/null ]`, with blanks where the redirection
/// stood.
fn redirection_in_a_test(
    script: &str,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::T_Redirecting { redirs, cmd } = &*token.inner else {
        return Vec::new();
    };
    if !matches!(&*cmd.inner, InnerToken::T_Condition { .. }) {
        return Vec::new();
    }
    let Some(test) = span(cmd) else {
        return vec![None];
    };
    let is_inside = |place: &Option<Span>| place.is_none_or(|(start, _)| start < test.1);
    let places = redirs.iter().map(span).filter(is_inside);
    let spelling = |place: Option<Span>| {
        let (start, end) = place?;
        let moved = text_of(script, (start, end)).filter(|_| start.0 == test.1.0)?;
        let blanks = " ".repeat(moved.chars().count());
        let mut behind = Edit::new(test.1, "", format!(" {moved}"));
        behind.carries = Some(start);
        Some(Spelling {
            probe: "[ 1 -gt 0 2>/dev/null ]\n".to_string(),
            edits: vec![Edit::new(start, moved, blanks), behind],
            // Upstream takes the redirection for an operator or an operand, or blames the word that
            // a test inside it stands in.
            advice: &[1019, 1027, 1035],
            place: test,
        })
    };
    places.map(spelling).collect()
}

/// `[ x ]` for `[ ! ]`: a test of one word.
fn lone_exclamation_mark(
    script: &str,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::InnerToken;
    let InnerToken::TC_Nullary { token: word, .. } = &*token.inner else {
        return Vec::new();
    };
    if rshellcheck_core::ast_lib::get_literal_string(word).as_deref() != Some("!") {
        return Vec::new();
    }
    let spelling = span(word).and_then(|place| {
        let text = text_of(script, place)?;
        let other = text.replace("\\!", "xx").replace('!', "x");
        Some(Spelling {
            probe: "[ ! ]\n".to_string(),
            edits: vec![Edit::new(place.0, text, other)],
            advice: &[],
            place,
        })
    });
    vec![spelling]
}

/// `a ? (b = 1) : c` for `a ? b = 1 : c`, `""a${n}` for `a${n}`, and `${n}b$((i))` for `${n}b[i]`.
fn arithmetic_for_upstream(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::ast::InnerToken;
    let spelling = |token: &Token, probe: &str, edits: fn(Place, Place) -> Vec<Edit>| {
        span(token).map(|(start, end)| Spelling {
            probe: probe.to_string(),
            edits: edits(start, end),
            advice: &[],
            place: (start, end),
        })
    };
    match &*token.inner {
        InnerToken::TA_Trinary { then, .. } => {
            let InnerToken::TA_Sequence(list) = &*then.inner else {
                return Vec::new();
            };
            let Some(probe) = probe_of_the_middle(list) else {
                return vec![None];
            };
            let in_parentheses = |start, end| {
                vec![
                    Edit::new(start, "", "("),
                    Edit::new(end, "", ")").closing(start, 1),
                ]
            };
            vec![spelling(then, &probe, in_parentheses)]
        }
        InnerToken::TA_Expansion(pieces) => {
            let is_name = |piece: &&Token| {
                matches!(&*piece.inner, InnerToken::T_Literal(text)
                    if text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
            };
            let name = pieces.first().filter(|_| pieces.len() > 1).filter(is_name);
            let probe = "n=b; ((a${n} = 2)); [ $ab = 2 ]\n";
            let name = name
                .map(|name| spelling(name, probe, |start, _| vec![Edit::before(start, "\"\"")]));
            let is_index = |piece: &&Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
            let probe = "n=a; ((${n}b[1] = 2)); [ ${ab[1]} = 2 ]\n";
            let expanded = |start, end: Place| {
                vec![
                    Edit::new(start, "[", "$(("),
                    Edit::new((end.0, end.1 - 1), "]", "))").closing(start, 1),
                ]
            };
            let indices = pieces.iter().filter(is_index);
            name.into_iter()
                .chain(indices.map(|index| spelling(index, probe, expanded)))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// A script that assigns to each operand that `1 ? a = b = 2, c = 3 : 4` assigns to, each in the
/// middle of a `?:` of its own. The shell takes only a variable there. `None` for an operand that
/// the port should not read there.
fn probe_of_the_middle(list: &[Token]) -> Option<String> {
    use rshellcheck_core::ast::InnerToken;
    let comma = if list.len() == 1 { "" } else { "3, " };
    let mut tests = vec![format!("[ \"$((1 ? {comma}2 : 4))\" = 2 ]")];
    for mut item in list {
        while let InnerToken::TA_Assignment { lhs, rhs, .. } = &*item.inner {
            let operand = operand_for_a_probe(lhs)?;
            tests.push(format!(
                "n=a && [ \"$((1 ? {comma}{operand} = 2 : 4))\" = 2 ]"
            ));
            item = rhs;
        }
    }
    // An error ends the shell, or the line and with it the script.
    Some(tests.join(" && ") + "\n")
}

/// The left side of an assignment, with `${n}` for each expansion in it and 1 for each index.
fn operand_for_a_probe(operand: &Token) -> Option<String> {
    use rshellcheck_core::ast::InnerToken;
    match &*operand.inner {
        InnerToken::TA_Variable { name, indices } => {
            Some(name_for_a_probe(name).to_string() + &"[1]".repeat(indices.len()))
        }
        InnerToken::TA_Expansion(pieces) => text_for_a_probe(pieces),
        _ => None,
    }
}

/// Bash makes some variables readonly, and a probe assigns to each one.
fn name_for_a_probe(name: &str) -> &str {
    match name {
        "UID" | "EUID" | "PPID" | "BASHOPTS" | "BASH_VERSINFO" | "SHELLOPTS" => "a",
        _ => name,
    }
}

fn text_for_a_probe(pieces: &[Token]) -> Option<String> {
    use rshellcheck_core::ast::InnerToken;
    let texts = pieces.iter().map(|piece| match &*piece.inner {
        InnerToken::T_Literal(text) => Some(name_for_a_probe(text).to_string()),
        InnerToken::TA_Sequence(_) => Some("[1]".to_string()),
        InnerToken::T_DollarBraced { op, .. } => {
            let parameter = rshellcheck_core::ast_lib::only_literal_string(op);
            // `${#a}` and `${#?}` are lengths, and `${#:+a}` is `$#` with an operator.
            let is_a_length = |of: &str| {
                of.chars().count() == 1
                    || of.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            };
            match parameter.as_str() {
                "?" | "$" | "#" => None,
                // Empty here, as in a script that started no background command.
                "!" => Some("${!}".to_string()),
                text if text.strip_prefix('#').is_some_and(is_a_length) => None,
                _ => Some("${n}".to_string()),
            }
        }
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_DollarBraceCommandExpansion { .. }
        | InnerToken::T_Backticked(_) => Some("${n}".to_string()),
        InnerToken::T_DoubleQuoted(text) | InnerToken::T_DollarDoubleQuoted(text) => {
            Some(format!("\"{}\"", text_for_a_probe(text)?))
        }
        _ => None,
    });
    texts.collect()
}

/// Where a compound command ends that `closing` ends. Its span can be that of its first keyword, and
/// the function around it ends at `after`, which is behind any spacing and comment. A finding on the
/// whole command spans the spacing too, so the end is there where no comment stands before it.
fn end_before(
    script: &str,
    command: &Token,
    after: Place,
    closing: &[&str],
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Place> {
    let mut inside = span(command)?.0;
    command.visit_preorder(&mut |token| {
        // A here document can stand behind the function.
        let end = span(token).map(|(_, end)| end).filter(|end| *end <= after);
        if token.id() != command.id()
            && let Some(end) = end
        {
            inside = inside.max(end);
        }
    });
    let from = byte_at(script, inside.0, inside.1)?;
    let text = script.get(from..byte_at(script, after.0, after.1)?)?;
    let is_spacing = |text: &str| {
        let text = text.replace("\\\n", "");
        let text = text.trim_start_matches([' ', '\t']);
        text.is_empty() || text.starts_with('#') && !text.contains('\n')
    };
    let ends = closing.iter().flat_map(|closing| {
        let ends = text.match_indices(closing);
        ends.map(|(at, _)| from + at + closing.len())
    });
    let end = ends
        .filter(|end| is_spacing(&script[*end..from + text.len()]))
        .min()?;
    if !script[end..from + text.len()].contains('#') {
        return Some(after);
    }
    let before = &script[..end];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next()?.chars().count() + 1;
    Some((i64::try_from(line).ok()?, i64::try_from(column).ok()?))
}

/// A command of the same kind as the body of a function, where the body is no group, and what ends
/// it. The command ends with 0 at once. Bash also takes braces around the commands of a `for` or
/// `select` loop.
fn compound_command_like(body: &Token) -> Option<(&'static str, &'static [&'static str])> {
    use rshellcheck_core::ast::InnerToken;
    Some(match &*body.inner {
        InnerToken::T_IfExpression { .. } => ("if :; then :; fi", &["fi"]),
        InnerToken::T_WhileExpression { .. } => ("while ! :; do :; done", &["done"]),
        InnerToken::T_UntilExpression { .. } => ("until :; do :; done", &["done"]),
        InnerToken::T_ForIn { .. } => ("for i in 1; do :; done", &["done", "}"]),
        InnerToken::T_ForArithmetic { .. } => ("for ((; 0; )); do :; done", &["done", "}"]),
        InnerToken::T_SelectIn { .. } => ("select i in; do :; done", &["done", "}"]),
        InnerToken::T_CaseExpression { .. } => ("case a in a) ;; esac", &["esac"]),
        InnerToken::T_Condition { .. } => ("[[ a ]]", &["]]"]),
        InnerToken::T_Arithmetic(_) => ("(( 2 > 1 ))", &["))"]),
        _ => return None,
    })
}

/// The classes of what else differs, where the oracle misses the end of a here document. The
/// evidence is the oracle's own answer on the twin of the script, where the port finds the same as
/// in the script.
fn quoted_here_document(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, joins) = here_document_end(script, filename, shell, port, oracle)?;
    let in_the_script = |key: &CommentKey| in_the_script(key.clone(), &joins);
    let script = (script, filename, shell);
    explain_on_a_twin(classes, script, &twin, &in_the_script, port, runner)
}

/// The classes of what else differs, where the oracle ends a here document at a line that is part
/// of the body for the shell, and reads the text below as commands. The evidence is the oracle's own
/// answer on the twin of the script, which only spells the word behind `<<` in another way. The port
/// finds the same there as in the script.
fn here_document_ended_early(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, [in_the_twin, end]) = here_document_twin(script, filename, shell)
        .map(|twin| (twin, [(0, 0); 2]))
        .or_else(|| twin_of_a_refused_script(script, filename, shell))?;
    // Where the oracle refuses the dialect, it says the same of both, and the word is not the reason.
    let answer = |script| answer_in_the_dialect(classes, script, filename, shell, runner?);
    if answer(script)? != oracle || answer(&twin)? == oracle {
        return None;
    }
    let in_the_script = |key: &CommentKey| {
        let mut key = key.clone();
        if (key.end_line, key.end_column) == in_the_twin {
            (key.end_line, key.end_column) = end;
        }
        key
    };
    let script = (script, filename, shell);
    explain_on_a_twin(classes, script, &twin, &in_the_script, port, runner)
}

/// The classes of what else differs between the port on a script and the oracle on its twin. The
/// port must find the same in both, where `in_the_script` gives a finding on the twin its place in
/// the script.
fn explain_on_a_twin(
    classes: &[&'static Deviation],
    (script, filename, shell): (&str, &str, Option<&str>),
    twin: &str,
    in_the_script: &dyn Fn(&CommentKey) -> CommentKey,
    port: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let keys = crate::port_keys(twin, filename, shell).ok()?;
    let reported = crate::port_keys(script, filename, shell).ok()?;
    if !keys.iter().map(in_the_script).eq(reported.iter().cloned()) {
        return None;
    }
    // Another class can have taken some of the port's findings out.
    let rest: Vec<_> = keys
        .into_iter()
        .filter(|key| port.contains(&in_the_script(key)))
        .collect();
    if !rest.iter().map(in_the_script).eq(port.iter().cloned()) {
        return None;
    }
    let answer = answer_for_a_twin(twin, filename, shell, runner?)?;
    agree_or_explain(classes, twin, filename, shell, &rest, &answer, runner)
}

/// The classes of what else differs, where the oracle stops at a carriage return and the shell
/// reads on: in a `# shellcheck` directive, where the whole line is a comment, and behind a
/// backslash in `${..}`, where it is text. The evidence is the oracle's own answer on the twin of
/// the script, which has blanks from there to the end of the line of the directive, and a vertical
/// tab for the carriage return in `${..}`. The port must find the same in the twin as in the
/// script, but for one SC1017 for each place, and none where the script disables it.
fn refused_carriage_returns(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    // Most scripts have no such place.
    if !script.contains('\r') {
        return None;
    }
    if answer_in_the_dialect(classes, script, filename, shell, runner?)? != oracle {
        return None;
    }
    let reported = crate::port_keys(script, filename, shell).ok()?;
    let (twin, rest) =
        twin_without_carriage_returns((script, filename, shell), &reported, port, oracle, runner?)?;
    // Neither shell takes the first parenthesis outside of a comment.
    let constructs = "# shellcheck disable=2086\r)\necho \"${x#\\\r}\" ${x#\\\r}\n";
    let reads_on = |shell| shell_accepts(constructs, shell) == Some(true);
    if !["bash", "dash"].into_iter().all(reads_on) {
        return None;
    }
    let answer = answer_in_the_dialect(classes, &twin, filename, shell, runner?)?;
    // Where the oracle refuses the dialect, it says the same of both.
    if answer == oracle {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &rest, &answer, runner)
}

/// The oracle's answer on a script or a twin of it. The oracle can stop before it refuses the
/// dialect, so the class for that one counts too. Once it does, the comparison is with the dialect's
/// floor.
fn answer_in_the_dialect(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    if classes.iter().any(|class| class.id == ADDED_DIALECT.id) {
        oracle_on_a_twin(runner, script, filename, shell)
    } else {
        answer_for_a_twin(script, filename, shell, runner)
    }
}

/// The script with a space for each character between the places in `ranges`, but for line feeds.
fn with_blanks_at(script: &str, ranges: &[(Place, Place)]) -> Option<String> {
    let lines = Lines::of(script);
    let mut blanks = Vec::new();
    for (start, end) in ranges {
        blanks.push(lines.byte_at(start.0, start.1)?..lines.byte_at(end.0, end.1)?);
    }
    let is_blank = |at: usize| blanks.iter().any(|range| range.contains(&at));
    let text = script.char_indices();
    let text = text.map(|(at, c)| if c != '\n' && is_blank(at) { ' ' } else { c });
    Some(text.collect())
}

/// The SC1017 of a carriage return.
fn carriage_return_at((line, column): (i64, i64)) -> CommentKey {
    CommentKey {
        line,
        column,
        end_line: line,
        end_column: column,
        level: "error".to_string(),
        code: CARRIAGE_RETURN,
        message: CARRIAGE_RETURN_MESSAGE.to_string(),
        fix: None,
    }
}

/// Whether the oracle reports each of these carriage returns in the script with that one alone, or
/// stops right behind it where no directive can hide the report: it forgets the one in an index in
/// `$((..))`. It says nothing of those behind the one where it stops. The others give way to blanks and to
/// [`TEXT_FOR_A_CARRIAGE_RETURN`]. `blanks` has the first one of each directive.
fn reports_each_alone(
    places: &[(i64, i64)],
    (script, filename, shell): (&str, &str, Option<&str>),
    behind_backslashes: &[(i64, i64)],
    blanks: &[(i64, i64)],
    runner: &Oracle,
) -> Option<bool> {
    let is_all_shown = !script.contains("disable=");
    for place in places {
        let mut others = behind_backslashes.to_vec();
        others.retain(|other| other != place);
        let is_in_its_directive = |(line, _): &(i64, i64)| *line == place.0;
        let is_in_a_directive = !behind_backslashes.contains(place);
        let mut elsewhere = blanks.to_vec();
        elsewhere.retain(|first| !(is_in_a_directive && is_in_its_directive(first)));
        let mut alone = with_blanks_from(&with_text_at(script, &others)?, &elsewhere)?;
        if is_in_a_directive && let Some(first) = blanks.iter().copied().find(is_in_its_directive) {
            let start = byte_at(&alone, first.0, first.1)?;
            let end = byte_at(&alone, place.0, place.1)?;
            let before = blanks_for(&alone[start..end]);
            alone.replace_range(start..end, &before);
        }
        let answer = answer_for_a_twin(&alone, filename, shell, runner)?;
        let is_the_stop = |k: &CommentKey| k.code == 1072 && (k.line, k.column - 1) == *place;
        let stops_there = is_all_shown && answer.iter().any(is_the_stop);
        if !stops_there && !answer.contains(&carriage_return_at(*place)) {
            return Some(false);
        }
    }
    Some(true)
}

/// The twin of [`refused_carriage_returns`], and what the port finds in it. `reported` is all that
/// the port finds in the script. Another class can have taken some of that out of `port`.
fn twin_without_carriage_returns(
    (script, filename, shell): (&str, &str, Option<&str>),
    reported: &[CommentKey],
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: &Oracle,
) -> Option<(String, Vec<CommentKey>)> {
    let mut in_directives = carriage_returns_in_directives(script);
    let mut behind_backslashes = carriage_returns_behind_backslashes(script);
    if in_directives.is_empty() && behind_backslashes.is_empty() {
        return None;
    }
    // Both tools can refuse the rest of the script. No directive for all of it counts then.
    let root = parsed_root(script, filename);
    let is_off = |code| root.as_ref().is_some_and(|root| is_disabled(code, root));
    let is_at = |place: (i64, i64), k: &CommentKey| {
        k.code == CARRIAGE_RETURN && (k.line, k.column) == place
    };
    let is_the_stop_at =
        |place: (i64, i64), k: &CommentKey| k.code == 1072 && (k.line, k.column - 1) == place;
    // SC1125 covers the rest of its line, and a text in quotes is no directive.
    let is_read =
        |place: &(i64, i64)| is_off(CARRIAGE_RETURN) || reported.iter().any(|k| is_at(*place, k));
    in_directives.retain(is_read);
    let all_in = |first: &(i64, i64)| carriage_returns_from(script, *first);
    let all_in_directives: Vec<_> = in_directives.iter().flat_map(all_in).collect();
    // Both tools stop at the one in `"a\<CR>b"`. One in a directive has nothing to do with the
    // backslash.
    behind_backslashes.retain(|place| {
        is_read(place)
            && !all_in_directives.contains(place)
            && !reported.iter().any(|k| is_the_stop_at(*place, k))
    });
    let mut places = [all_in_directives.as_slice(), &behind_backslashes].concat();
    places.sort_unstable();
    places.dedup();
    // Without a place the twin is the script itself.
    if places.is_empty() {
        return None;
    }
    let expected = places.iter().copied().map(carriage_return_at);
    let expected: Vec<_> = expected.filter(|_| !is_off(CARRIAGE_RETURN)).collect();
    let is_one = |k: &CommentKey| places.iter().any(|place| is_at(*place, k));
    if !port.iter().filter(|k| is_one(k)).eq(&expected) {
        return None;
    }
    let text = with_text_at(script, &behind_backslashes)?;
    let blanks = in_directives;
    let twin = with_blanks_from(&text, &blanks)?;
    let elsewhere = expected.iter().filter(|k| !oracle.contains(k));
    let elsewhere: Vec<_> = elsewhere.map(|k| (k.line, k.column)).collect();
    let of = (script, filename, shell);
    if !reports_each_alone(&elsewhere, of, &behind_backslashes, &blanks, runner)? {
        return None;
    }
    let without = |keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_left = |k: &&CommentKey| !is_one(k);
        keys.iter().filter(is_left).cloned().collect()
    };
    if without(reported) != crate::port_keys(&twin, filename, shell).ok()? {
        return None;
    }
    Some((twin, without(port)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The findings without those of the second list. Each of these takes one away.
    fn without_each(keys: &[CommentKey], taken: &[CommentKey]) -> Vec<CommentKey> {
        let mut left = keys.to_vec();
        for key in taken {
            if let Some(at) = left.iter().position(|other| other == key) {
                left.remove(at);
            }
        }
        left
    }

    pub(super) fn ids(deviations: &[&Deviation]) -> Vec<&'static str> {
        deviations.iter().map(|d| d.id).collect()
    }

    pub(super) fn key(code: i64) -> CommentKey {
        CommentKey {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 1,
            level: "error".to_string(),
            code,
            message: String::new(),
            fix: None,
        }
    }

    /// The json1 comment of `key`, for the file `@FILE@`.
    #[cfg(unix)]
    fn json1(key: &CommentKey) -> serde_json::Value {
        let replacement = |r: &crate::ReplacementKey| {
            serde_json::json!({
                "line": r.line,
                "endLine": r.end_line,
                "column": r.column,
                "endColumn": r.end_column,
                "insertionPoint": r.insertion_point,
                "precedence": r.precedence,
                "replacement": r.replacement,
            })
        };
        let fix = key.fix.as_ref().map(|replacements| {
            let replacements: Vec<_> = replacements.iter().map(replacement).collect();
            serde_json::json!({ "replacements": replacements })
        });
        serde_json::json!({
            "file": "@FILE@",
            "line": key.line,
            "endLine": key.end_line,
            "column": key.column,
            "endColumn": key.end_column,
            "level": key.level,
            "code": key.code,
            "message": key.message,
            "fix": fix,
        })
    }

    /// The part of a fake oracle's body that gives these findings for the script itself, where
    /// `--shell` is there as it is here.
    #[cfg(unix)]
    fn on_itself(
        scratch: &crate::oracle::testing::Scratch,
        (script, shell): (&str, Option<&str>),
        oracle: &[CommentKey],
    ) -> String {
        let itself = scratch.path().join("itself");
        std::fs::write(&itself, script).expect("write the script");
        let comments: Vec<_> = oracle.iter().map(json1).collect();
        let report = serde_json::json!({ "comments": comments });
        format!(
            "for file; do :; done\ncase $* in *--shell=*) named=true ;; *) named=false ;; esac\n\
             if [ $named = {} ] && cmp -s \"$file\" '{}'; then\n\
             sed \"s|@FILE@|$file|g\" <<'JSON'\n{report}\nJSON\nexit {}\nfi\n",
            shell.is_some(),
            itself.display(),
            i32::from(!oracle.is_empty())
        )
    }

    /// A stand-in for the oracle. It answers a script that holds `text` with `keys`, and ends
    /// with 2 where `fails`, else as ShellCheck ends. It finds nothing in any other script.
    #[cfg(unix)]
    pub(super) fn answering(
        scratch: &crate::oracle::testing::Scratch,
        itself: &str,
        answers: &[(&str, &[CommentKey], bool)],
    ) -> Oracle {
        let answer = |(text, keys, fails): &(&str, &[CommentKey], bool)| {
            let comments: Vec<_> = keys.iter().map(json1).collect();
            let report = serde_json::json!({ "comments": comments });
            let status = if *fails {
                2
            } else {
                i32::from(!keys.is_empty())
            };
            format!(
                "if grep -qF -e '{text}' \"$file\"; then\nsed \"s|@FILE@|$file|g\" <<'JSON'\n\
                 {report}\nJSON\nexit {status}\nfi\n"
            )
        };
        let answers: Vec<_> = answers.iter().map(answer).collect();
        let body = format!(
            "{itself}for file; do :; done\n{}echo '{{\"comments\":[]}}'",
            answers.concat()
        );
        crate::oracle::testing::fake_oracle(scratch.path(), &body)
    }

    /// The classes for a difference, where the oracle's answer to each probe is one of `answers`.
    #[cfg(unix)]
    pub(super) fn sanctions_with_answers(
        test: &str,
        (script, filename, shell): (&str, &str, Option<&str>),
        port: &[CommentKey],
        oracle: &[CommentKey],
        answers: &[(&str, &[CommentKey], bool)],
    ) -> Vec<&'static str> {
        let scratch = crate::oracle::testing::Scratch::new(test);
        let itself = on_itself(&scratch, (script, shell), oracle);
        let runner = answering(&scratch, &itself, answers);
        ids(&sanctioned(
            script,
            filename,
            shell,
            port,
            oracle,
            Some(&runner),
        ))
    }

    /// The floor of an added dialect is the oracle's answer, and so is the refusal of its shebang
    /// alone. A run that failed gives neither.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_gives_no_floor_for_an_added_dialect() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let sanctions = |floor_fails, shebang_fails| {
            let answers: [(&str, &[CommentKey], bool); 2] =
                [("echo", &port, floor_fails), ("", &oracle, shebang_fails)];
            sanctions_with_answers("probe-floor", (script, "-", None), &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false, false), ["added-dialect"]);
        assert_eq!(sanctions(true, false), [""; 0]);
        assert_eq!(sanctions(false, true), [""; 0]);
    }

    /// The oracle's SC2016 for the text on one line is the evidence. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_confirms_no_backticks_over_lines() {
        let script = "echo '`a\nb`'";
        let port = crate::port_keys(script, "a.bash", None).expect("port");
        let added: Vec<_> = port.iter().filter(|k| k.code == 2016).cloned().collect();
        let [finding] = added.as_slice() else {
            panic!("{port:?}");
        };
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2016).cloned().collect();
        let (_, on_one_line) = on_one_line(script, finding).expect("a twin");
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] =
                [("", std::slice::from_ref(&on_one_line), fails)];
            let script = (script, "a.bash", None);
            sanctions_with_answers("probe-backticks", script, &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["backticks-over-lines"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    /// Both answers about a `#` in a function's name are the oracle's: the one for the name as a
    /// comment, and the one for the twin. A run that failed gives neither.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_hash_in_a_function_name() {
        if shell_accepts("function a#b { :; }\n", "bash") != Some(true) {
            return;
        }
        let script = "#!/bin/bash\nfunction a#b {\n  echo\n}\na#b\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (twin, on_the_twin) = twin_without_hashes(script, "-", None, &port).expect("a twin");
        assert!(twin.contains("a@b"), "{twin}");
        // A code that is not one of a refusal, so that the answer of bash alone explains nothing.
        let oracle = [key(1073), key(1064), key(1072)];
        let sanctions = |comment_fails, twin_fails| {
            let answers: [(&str, &[CommentKey], bool); 2] = [
                ("a # {", &oracle, comment_fails),
                ("a@b", &on_the_twin, twin_fails),
            ];
            sanctions_with_answers("probe-hash", (script, "-", None), &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false, false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(true, false), [""; 0]);
        assert_eq!(sanctions(false, true), [""; 0]);
    }

    /// The oracle's answer on the twin of a here document is the evidence. A run that failed
    /// gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_closes_no_here_document() {
        let script = "\tcat <<'a'b >f\n$x\nab\necho $undefined\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let oracle = [key(1009), key(1073), key(1044), key(1072)];
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [("", &port, fails)];
            let script = (script, "-", shell);
            sanctions_with_answers("probe-here-document", script, &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    /// The oracle has to give the note on the complete statement, at its place, as often as the
    /// port does, and without a parse error. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_completed_note_needs_the_oracles_answer_for_its_statement() {
        let shell = Some("bash");
        for (script, statement) in [
            ("echo $10\nif\n", "echo $10\n"),
            // The oracle lacks this dialect, and checks the script as bash.
            ("#!/bin/zsh\necho $10\nif\n", "#!/bin/zsh\necho $10\n"),
        ] {
            let shell = shell.filter(|_| !script.starts_with('#'));
            let port = crate::port_keys(script, "-", shell).expect("port");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 1037).cloned().collect();
            assert_ne!(oracle, port);
            let on_the_statement = crate::port_keys(statement, "-", shell).expect("port");
            let others: Vec<_> = on_the_statement
                .iter()
                .filter(|k| k.code != 1037)
                .cloned()
                .collect();
            let mut shifted = on_the_statement.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            let twice = [&on_the_statement[..], &on_the_statement].concat();
            let fatal = [&on_the_statement[..], &[key(1072)]].concat();
            let is_sanctioned = |port: &[CommentKey], answer: &[CommentKey], fails| {
                let scratch = crate::oracle::testing::Scratch::new("probe-completed-note");
                // The answer for the whole script is no evidence.
                let answers = [("if", &[][..], false), ("echo $10", answer, fails)];
                let itself = on_itself(&scratch, (script, shell), &oracle);
                let runner = answering(&scratch, &itself, &answers);
                completed_statement_notes(script, "-", shell, port, &oracle, Some(&runner))
            };
            assert!(is_sanctioned(&port, &on_the_statement, false), "{script}");
            for answer in [&[], &others[..], &shifted, &twice, &fatal] {
                assert!(!is_sanctioned(&port, answer, false), "{script}: {answer:?}");
            }
            assert!(!is_sanctioned(&port, &on_the_statement, true), "{script}");
            assert!(
                !completed_statement_notes(script, "-", shell, &port, &oracle, None),
                "{script}"
            );
            let mut shifted = port.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            assert!(!is_sanctioned(&shifted, &on_the_statement, false));
            let mut unrelated = port;
            unrelated.push(key(1100));
            assert!(!is_sanctioned(&unrelated, &on_the_statement, false));
        }
    }

    #[test]
    fn the_oracle_gives_a_completed_note_on_its_statement_alone() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, shell, classes) in [
            (
                "echo $10\nif\n",
                Some("bash"),
                &["completed-statement-notes"][..],
            ),
            (
                "f() {\n\techo $10\n}\n. ./gone; if\n",
                None,
                &["completed-statement-notes"],
            ),
            (
                "echo $10\nopts[-]=1\ntrue\nif\n",
                None,
                &["completed-statement-notes"],
            ),
            (
                "#!/bin/zsh\necho $10\nif\n",
                None,
                &["added-dialect", "completed-statement-notes"],
            ),
        ] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    "-",
                    shell,
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(sanctions(&port), classes, "{script}");
            let mut shifted = port.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            assert_eq!(sanctions(&shifted), [""; 0], "{script}");
            let mut unrelated = port;
            unrelated.push(key(1100));
            assert_eq!(sanctions(&unrelated), [""; 0], "{script}");
        }
    }

    /// The oracle reads the `$é` in `source "$é"` as an expansion and gives SC1090 for the complete
    /// statement, where the port gives SC1091 for the file `$é`.
    #[test]
    fn a_completed_note_can_be_about_a_letter_outside_ascii() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let classes = ["completed-statement-notes", "letters-outside-ascii"];
        for (script, is_added) in [
            ("#!/bin/bash\nsource \"$é\"\nif\n", false),
            ("#!/bin/dash\necho $10; . $ß&. \"${}\"\ntime {", false),
            ("#!/bin/bash\nsource \"$é\"\n. \"$x\"\nif\n", false),
            ("#!/bin/mksh\n. \"$é\"\nif\n", true),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            let mut expected = vec!["added-dialect"];
            expected.retain(|_| is_added);
            expected.extend(classes);
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                expected,
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for port in changed(&port, &[1091]) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
            // The port must give each note as often as it does for the complete statements, and
            // miss none of them.
            for at in (0..port.len()).filter(|at| !oracle.contains(&port[*at])) {
                let mut twice = port.clone();
                twice.insert(at, port[at].clone());
                assert_eq!(
                    sanctions(&twice, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
        }
        // Without the class for the letters, the note is the port's alone.
        let script = "#!/bin/bash\nsource \"$é\"\nif\n";
        let (port, oracle) = both(script, None, &runner);
        for class in [&COMPLETED_PARSE_NOTES, &LETTERS_OUTSIDE_ASCII] {
            let others = except(CLASSES, class);
            let explained = explain(&others, script, "-", None, &port, &oracle, Some(&runner));
            assert!(explained.is_none(), "{}", class.id);
        }
    }

    /// The port's SC1037 on a script, and the prefix for it.
    fn prefix_for_sc1037(script: &str) -> Option<&str> {
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let notes: Vec<_> = port.iter().filter(|k| k.code == 1037).collect();
        assert_eq!(notes.len(), 1, "{script}: {port:?}");
        completed_prefix(script, "-", shell, &notes)
    }

    #[test]
    fn the_prefix_for_a_note_ends_with_its_statement() {
        for (complete, rest) in [
            ("echo $10\n", "if\n"),
            ("echo $10;", " if"),
            ("echo $10 &", " if"),
            ("true\necho \"$(a; b)\" $10;", " true; if\n"),
            ("f() {\n\techo $10 # a; b\n\ttrue\n}\n", "true\nif\n"),
            ("cat <<E; echo $10\na; b\nE\n", "true\nif\n"),
            // The parser reads an array index after the whole script, and fails on these.
            ("echo $10\n", "a[1 +]=x\ntrue\nif\n"),
            ("echo $10\n", "true\nopts[-]=1\nif\n"),
        ] {
            let script = format!("{complete}{rest}");
            assert_eq!(prefix_for_sc1037(&script), Some(complete), "{script}");
        }
        // No separator ends this statement.
        assert_eq!(prefix_for_sc1037("true; echo $10"), None);
    }

    /// A parse of every prefix takes as long as hundreds of parses of the script, and the search as
    /// long as a dozen.
    #[test]
    fn a_long_script_does_not_need_a_parse_of_every_prefix() {
        let lines = "true\n".repeat(1000);
        let function = format!("f() {{\necho $10\n{lines}}}\n");
        let last = format!("{lines}echo $10\n");
        for complete in [function, last] {
            let script = format!("{complete}if\n");
            let port = crate::port_keys(&script, "-", Some("bash")).expect("port");
            let notes: Vec<_> = port.iter().filter(|k| k.code == 1037).collect();
            let start = std::time::Instant::now();
            let parsed =
                rshellcheck_core::parser::parse_script_with("-", &script, true, Some(Shell::Bash));
            let limit = start.elapsed() * 100;
            assert!(parsed.root.is_none());
            let start = std::time::Instant::now();
            let prefix = completed_prefix(&script, "-", Some("bash"), &notes);
            assert!(start.elapsed() < limit, "{:?}", start.elapsed());
            assert_eq!(prefix, Some(complete.as_str()));
        }
    }

    /// ShellCheck reads a quote in the place of a test operator as a quoted operator, and has four
    /// messages where the quote never closes. Each is this class, and only with the rest of the
    /// findings equal.
    #[test]
    fn each_message_for_an_unclosed_test_quote_needs_the_exact_rest() {
        const END: &str = " Fix any mentioned problems and try again.";
        const NO_COMPARISON: &str =
            "Expected comparison operator (don't wrap commands in []/[[]]).";
        const NO_OPERATOR: &str = "Expected a test operator.";
        const WRONG_OPERATOR: &str = "Unexpected operator.";
        fn stop(keys: &mut [CommentKey]) -> &mut CommentKey {
            keys.iter_mut().find(|k| k.code == 1072).unwrap()
        }
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let shell = Some("bash");
        let runner = crate::oracle::test_oracle();
        for (script, message) in [
            ("[* '", NO_COMPARISON),
            ("[ o '-eq", ""),
            ("[o '- ", NO_OPERATOR),
            ("[o '-", NO_OPERATOR),
            ("[ o \"- ", NO_OPERATOR),
            ("[[ o '-\t", NO_OPERATOR),
            ("[ o\t'-eq", ""),
            ("\t[* '\t", NO_COMPARISON),
            ("[o '-\t", NO_OPERATOR),
            ("[o '-o ", WRONG_OPERATOR),
            ("[ o \"-a x", WRONG_OPERATOR),
            ("[[ o '-o b ]]", WRONG_OPERATOR),
        ] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            let mut oracle = port.clone();
            stop(&mut oracle).message = format!("{message}{END}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", shell, port, oracle, None))
            };
            assert_eq!(
                sanctions(&port, &oracle),
                ["unclosed-test-quote"],
                "{script}"
            );
            let mut shifted = port.clone();
            stop(&mut shifted).column += 1;
            assert_eq!(sanctions(&shifted, &oracle), [""; 0], "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle), [""; 0], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&port, &unrelated), [""; 0], "{script}");
            let mut other = oracle;
            stop(&mut other).message = format!("Expected test to end here.{END}");
            assert_eq!(sanctions(&port, &other), [""; 0], "{script}");
            // The message is the one that ShellCheck gives for this script.
            if let Some(runner) = &runner {
                let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
                let mut oracle = crate::oracle_keys(&comments);
                assert_eq!(stop(&mut oracle).message, format!("{message}{END}"));
                assert_eq!(
                    sanctions(&port, &oracle),
                    ["unclosed-test-quote"],
                    "{script}"
                );
            }
        }
    }

    #[test]
    fn quote_explanation_requires_an_unterminated_quote_and_exact_span() {
        let script = "[* '";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let mut oracle = port.clone();
        oracle.iter_mut().find(|k| k.code == 1072).unwrap().message =
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again.".into();
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        assert!(unclosed_test_quote(script, &port, &oracle));
        assert!(!unclosed_test_quote("echo ok", &port, &oracle));
        let mut shifted = port.clone();
        shifted.iter_mut().find(|k| k.code == 1072).unwrap().column += 1;
        assert!(!unclosed_test_quote(script, &shifted, &oracle));
        let sanctions =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", Some("bash"), port, &oracle, None));
        assert_eq!(sanctions(&port), ["unclosed-test-quote"]);
        assert_eq!(sanctions(&shifted), [""; 0]);
        let mut unrelated = port;
        unrelated.push(key(9999));
        assert_eq!(sanctions(&unrelated), [""; 0]);
    }

    #[cfg(unix)]
    #[test]
    fn an_unclosed_test_quote_after_a_completed_note_needs_both_classes() {
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let script = "echo $10\n[* '";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let mut oracle: Vec<_> = port.iter().filter(|k| k.code != 1037).cloned().collect();
        assert_ne!(oracle, port);
        oracle.iter_mut().find(|k| k.code == 1072).unwrap().message =
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again.".into();
        let note: Vec<_> = port.iter().filter(|k| k.code == 1037).cloned().collect();
        let scratch = crate::oracle::testing::Scratch::new("quote-after-a-note");
        let itself = on_itself(&scratch, (script, shell), &oracle);
        let runner = answering(&scratch, &itself, &[("echo $10", &note, false)]);
        let runner = Some(&runner);
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, runner)),
            ["unclosed-test-quote", "completed-statement-notes"]
        );
        for excluded in [&UNCLOSED_TEST_QUOTE, &COMPLETED_PARSE_NOTES] {
            let classes = without(&[excluded]);
            assert!(
                explain(&classes, script, "-", shell, &port, &oracle, runner).is_none(),
                "{}",
                excluded.id
            );
        }
        let mut unrelated = port;
        unrelated.push(key(9999));
        assert!(sanctioned(script, "-", shell, &unrelated, &oracle, runner).is_empty());
    }

    #[test]
    fn interpreter_path_extension_does_not_hide_other_differences() {
        let script = "#!/usr/bni/env bash\necho ok";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9001).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", Some("bash"), &port, &oracle, None)),
            ["interpreter-path-typo"]
        );
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(sanctioned(script, "-", Some("bash"), &unrelated, &oracle, None).is_empty());
        let mut shifted = port;
        for k in &mut shifted {
            if k.code == 9001 {
                k.line += 1;
            }
        }
        assert!(sanctioned(script, "-", Some("bash"), &shifted, &oracle, None).is_empty());
    }

    #[test]
    fn only_proven_function_tail_cd_differences_are_sanctioned() {
        for script in [
            "f() { if true; then cd /missing; echo continued; fi; }",
            "f() { for x in a b; do cd /missing; done; }",
            "f() { select x in a b; do cd /missing; done; }",
            "f() { cd /missing | cat; }",
            "function f{1|cd !()'t'|o;}",
            "f() { ! cd /missing; }",
            "r(){!cd;}",
            "!/zsh\nf(){!cd;}",
            "!/zsh\nfunction f{cd |o;}",
            "!/zsh\nf(){coproc select x in `` do cd<'';done }",
            "r(){coproc N select x in `` do cd<'';done;}",
            "f() { echo $(cd /missing); }",
            "f() { x=$(cd /missing; pwd); }",
            "f() { local x=$(cd /missing); }",
            "f() { x=$(cd /missing) true; }",
            "f() { x=$(cd /missing) >$(echo /dev/null); }",
            "f() { x=$(cd /missing) <<<\"$(true)\"; }",
            "f() { coproc { cd /missing; }; }",
            "f() { cd /missing & }",
            "f() { case x in x) cd /missing; echo continued;; esac; }",
            "f() { if true; then cd /missing; echo continued; fi; return; }",
            "f() { if true; then cd /missing; echo continued; fi; exit; }",
            "f() { if true; then cd /missing; echo continued; fi; return $?; }",
            "f() { for x in a b; do cd /missing; done; exit $?; }",
            "f() {\n\t(\n\t  cd\t/missing\n\t  echo continued\n\t)\n}",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
            assert!(
                function_tail_cd(script, "-", Some("bash"), &port, &oracle),
                "{script}"
            );
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert!(!function_tail_cd(
                script,
                "-",
                Some("bash"),
                &port,
                &unrelated
            ));
            let mut shifted = port;
            shifted
                .iter_mut()
                .filter(|k| k.code == 2164)
                .for_each(|k| k.column += 1);
            assert!(!function_tail_cd(
                script,
                "-",
                Some("bash"),
                &shifted,
                &oracle
            ));
        }
        for script in [
            "f() { printf x | cd /missing; }",
            "cd /missing; echo continued",
            "f() { cd /missing; echo continued; }",
            "f() { if true; then cd /missing; echo continued; fi; return 0; }",
            "f() { if true; then cd /missing; echo continued; fi; return > out; }",
            "f() { if true; then cd /missing; echo continued; fi; echo x; return; }",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
            assert!(
                !function_tail_cd(script, "-", Some("bash"), &port, &oracle),
                "{script}"
            );
        }
    }

    /// The shell runs each script, and ends with the status of `f`. A 0 means that the script lost the
    /// failure of its `cd`, so SC2164 must stand there. `IF_EMPTY` runs its substitution where `n` is
    /// empty, and `IF_SET` where it has a value.
    fn assert_sc2164_follows(shell: &str, scripts: &[&str], is_lost: bool) {
        const IF_EMPTY: &str = "f() { x=$(cd /missing) >\"${n:-$(echo /dev/null)}\"; }; ";
        const IF_SET: &str = "f() { x=$(cd /missing)${n:+$(true)}; }; ";
        for script in scripts {
            let script = script.replace("IF_EMPTY ", IF_EMPTY);
            let script = script.replace("IF_SET ", IF_SET) + "\n";
            let keys = crate::port_keys(&script, "-", Some(shell)).expect("port");
            assert_eq!(codes(&keys).contains(&2164), is_lost, "{shell}: {script}");
            // Bash before 5.1 has no `wait -p`, and before 5.0 no `localvar_inherit`.
            let is_newer = script.contains("wait ") || script.contains("localvar_inherit");
            if let Some(succeeds) = crate::shells::shell_parses(shell, &["-c", &script], "") {
                assert!(
                    succeeds == is_lost || is_newer && !succeeds,
                    "{shell} runs: {script}"
                );
            }
        }
    }

    #[test]
    fn a_cd_whose_failure_bash_loses_keeps_its_finding() {
        // The status is safe there, and the checker knows it.
        let silent = [
            "n=/dev/null; IF_EMPTY f",
            "n=/dev/null; IF_EMPTY : ${n:=a}; f",
            "n=/dev/null; IF_EMPTY readonly n; export n; read -rp 'in: ' a <<<b; f",
            "n=; IF_SET f",
            "n=; IF_SET : ${n:-a}; f",
            "n=; IF_SET echo 'in=1 n == 1'; mapfile -t a </dev/null; f",
            "n=; IF_SET [[ 2 -eq 2 ]]; a=(1); : ${a[0]} ${a[@]}; f",
            "n=; IF_SET g() { :; }; g; f",
        ];
        let lost = [
            "n=/dev/null; IF_EMPTY mapfile -C 'n=; :' -c 1 a <<<line; f",
            "n=/dev/null; IF_EMPTY readarray -tC 'n=; :' -c 1 a <<<line; f",
            "n=$'\\0'; IF_EMPTY f",
            "n=$'\\0a'; IF_EMPTY f",
            "n=$'\\x00'; IF_EMPTY f",
            "n=/dev/null; IF_EMPTY cb() { n=; }; compgen -F cb; f",
            "n=/dev/null; IF_EMPTY coproc n { :; }; wait; f",
            "n=/dev/null; IF_EMPTY : $((n=0)); n=; f",
            "n=/dev/null; IF_EMPTY v=-v; printf \"$v\" n ''; f",
            "n=/dev/null; IF_EMPTY v=n; wait -p \"$v\"; f",
            "n=/dev/null; IF_EMPTY unset n; f",
            "n=/dev/null; IF_EMPTY unset -v n; f",
            "n=/dev/null; IF_EMPTY unset 'n[0]'; f",
            "n=/dev/null; IF_EMPTY unset n[0]; f",
            "n=/dev/null; IF_EMPTY n[0]=; f",
            "n=/dev/null; IF_EMPTY declare n[0]=; f",
            "n=/dev/null; IF_EMPTY declare 'n[0]='; f",
            "n=/dev/null; IF_EMPTY read 'n[0]' <<<''; f",
            "n=/dev/null; IF_EMPTY printf -v 'n[0]' ''; f",
            "n=/dev/null; IF_EMPTY n=(); f",
            "n=/dev/null; IF_EMPTY mapfile n </dev/null; f",
            "n=/dev/null; IF_EMPTY declare -n r=n; r=; f",
            "n=/dev/null; IF_EMPTY eval n=; f",
            "n=/dev/null; IF_EMPTY . /dev/stdin <<<'n='; f",
            "n=; IF_SET exec {n}>/dev/null; f",
            "n=; IF_SET exec {n[0]}>/dev/null; f",
            "n=; IF_SET [[ 1 -eq n=1 ]]; f",
            "n=; IF_SET [[ 1 -eq 'n[0]=1' ]]; f",
            "n=; IF_SET a=(1 2); : ${a[n=1]}; f",
            "n=; IF_SET [ -v 'a[n=1]' ]; f",
            "n=; IF_SET declare 'a[n=1]=2'; f",
            "n=; IF_SET declare -i i=n=1; f",
            "n=; IF_SET i='n=1'; : $((i)); f",
            "n=; IF_SET for ((n=1; n<1; n++)); do :; done; f",
            "n=; IF_SET for n in a; do :; done; f",
            "n=; IF_SET select n in a; do break; done <<<1; f",
            "n=; IF_SET (( n[0]=1 )); f",
            "n=; IF_SET let n=1; f",
            "n=; IF_SET let n++; f",
            "n=; IF_SET read n <<<a; f",
            "n=; IF_SET read -a n <<<a; f",
            "n=; IF_SET n+=a; f",
            "n=; IF_SET export n=a; f",
            "n=; IF_SET getopts a n -a; f",
            "n=; IF_SET v=-p; sleep 0.05 & wait -n \"$v\" n; f",
            "n=; IF_SET v=-pn; sleep 0.05 & wait -n \"$v\"; f",
            "n=; IF_SET sleep 0.05 & wait -n -pn; f",
            "n=; IF_SET : ${n:=a}; f",
            "n=; IF_SET : ${n[0]:=a}; f",
            "n=; IF_SET : \"${n[$((0))]:=a[1]}\"; f",
            "n=; IF_SET : \"${m:=$((n=1))}\"; f",
            "declare -i n=; IF_SET f",
            "declare -i n; n=; IF_SET f",
            "declare -ix n; n=; IF_SET f",
            "f() { local -i n=; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=; f() { y=${n:=a} x=$(cd /missing)${n:+$(true)}; }; f",
            "OPTARG=; f() { x=$(cd /missing)${OPTARG:+$(true)}; }; getopts a: n -a b; f",
            "REPLY=; f() { x=$(cd /missing)${REPLY:+$(true)}; }; read <<<a; f",
            "n=/dev/null; IF_EMPTY read() { n=; }; read x; f",
            "n=/dev/null; IF_EMPTY printf() { n=; }; printf x; f",
            "n=/dev/null; IF_EMPTY wait() { n=; }; wait x; f",
            "n=/dev/null; IF_EMPTY unset() { n=; }; unset x; f",
            "n=/dev/null; IF_EMPTY export() { n=; }; export x; f",
            "n=/dev/null; IF_EMPTY getopts() { n=; }; getopts x; f",
            "n=/dev/null; IF_EMPTY exit() { n=; }; exit x; f",
            "n=/dev/null; IF_EMPTY mapfile() { n=; }; mapfile x; f",
        ];
        for (scripts, is_lost) in [(&silent[..], false), (&lost[..], true)] {
            assert_sc2164_follows("bash", scripts, is_lost);
        }
    }

    /// The value of `i` is `n=1` here. Bash runs that where it reads the value as arithmetic.
    #[test]
    fn a_value_that_bash_reads_as_arithmetic_can_set_a_variable() {
        const VALUE: &str = "n=; IF_SET i=$(printf 'n%s' =1); ";
        for command in [
            "((i))",
            ": $((i))",
            ": $((i + 1))",
            "[[ i -eq 1 ]]",
            "[[ $i -eq 1 ]]",
            "a=(1 2); : ${a[i]}",
            "a=(1 2); : ${a[$i]}",
            "a[$i]=2",
            "a[i]=2",
            "a=([i]=1)",
            "x=abc; : ${x:i}",
            "x=abc; : ${x:$i}",
            "x=abc; : ${x:0:i}",
            "a=(1 2); : ${a[@]:i}",
            "a=(1 2); [[ -v a[$i] ]]",
            "a=(1 2); [ -v \"a[$i]\" ]",
            "a=(1 2); test -v \"a[$i]\"",
            "declare \"a[$i]=1\"",
            "let \"$i\"",
            "for ((; i < 1; )); do :; done",
        ] {
            assert_sc2164_follows("bash", &[&format!("{VALUE}{command}; f")], true);
        }
    }

    /// These set or keep a value where the command does not look like it.
    #[test]
    fn a_variable_that_a_command_sets_in_an_unusual_way_keeps_the_finding() {
        let lost = [
            "n=a; f() { local -I n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare +p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { local +p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { local +I n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare -p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { local -p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { typeset -xp n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { export -p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { readonly -p n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare -F n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare -g n; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { n=a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { read n <<<a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { : $((n=1)); }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { h() { n=a; }; h; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { n=a; local n; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { [ a ] || local n; n=a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "n_PID=; f() { x=$(cd /missing)${n_PID:+$(true)}; }; coproc n { read -r; }; f",
            "COPROC_PID=; f() { x=$(cd /missing)${COPROC_PID:+$(true)}; }; coproc { read -r; }; f",
            "f() { local n=; x=$(cd /missing)${n:+$(true)}; }; f; readonly n=a; f",
            "f() { local n=; x=$(cd /missing)${n:+$(true)}; }; f; declare -r n=a; f",
            "readonly n=a; f() { local n; unset n; x=$(cd /missing)${n:+$(true)}; }; f",
            "readonly n=a; f() { local n=; unset n; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { unset n; }; f() { local n=/dev/null; g; x=$(cd /missing) >\"${n:-$(echo /dev/null)}\"; }; f",
            "n=; IF_SET command read n <<<a; f",
            "n=; IF_SET builtin read n <<<a; f",
            "n=; IF_SET command export n=a; f",
            "n=; IF_SET \\read n <<<a; f",
            "n=; IF_SET printf '%n' n; f",
            "n=; IF_SET printf 'a%5.2hn' n; f",
            "n=; IF_SET printf '%s%-n' a n; f",
            "n=; IF_SET printf -- '%n' n; f",
            "n=; IF_SET printf -v b '%n' n; f",
            "n=; IF_SET v=n; printf \"%$v\" n; f",
            "n=; IF_SET set -o posix; n=a :; f",
            "n=; IF_SET { read n; } <<<a; f",
            "n=; IF_SET shopt -s lastpipe; echo a | read n; f",
            "n=; IF_SET g() { n=a; }; g; f",
            "n=; IF_SET case a in *) n=a;; esac; f",
            "n=; IF_SET command -p read n <<<a; f",
            "n=; IF_SET printf '%ln' n; f",
            "n=; IF_SET time read n <<<a; f",
            "n=; IF_SET ! read n <<<a; f",
            "n=; IF_SET exec 3<<<a; read -u 3 n; f",
            "n=; IF_SET while read n; do break; done <<<a; f",
            "n=; IF_SET g() { n=a; }; g 2>/dev/null; f",
            "n=; IF_SET g() { local n=a; f; }; g",
            "n=; IF_SET until n=a; do :; done; f",
            "n=; IF_SET n=a; n=; f; n=a; f",
            "n=; IF_SET set -k; f n=a",
            "n=; IF_SET n=a f",
            "n=a; IF_EMPTY n= f",
            "shopt -s localvar_inherit; n=a; f() { local n; x=$(cd /missing)${n:+$(true)}; }; f",
        ];
        let silent = [
            "n=a; f() { local n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare +x n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=a; f() { declare -a n; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { local n; n=a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { local n=a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=; IF_SET printf '%%n %s' n; f",
            "n=; IF_SET printf '%s\\n' n; f",
            "n=; IF_SET echo a | read n; f",
            "n=; IF_SET ( n=a ); f",
        ];
        assert_sc2164_follows("bash", &lost, true);
        assert_sc2164_follows("bash", &silent, false);
        // Bash keeps the status here. The checker cannot be sure of the value, so it warns.
        for command in ["printf \"$1\"", "env n=a true", "n=a true", "n=a :"] {
            let script = format!("n=; f() {{ x=$(cd /missing)${{n:+$(true)}}; }}; {command}; f\n");
            let keys = crate::port_keys(&script, "-", Some("bash")).expect("port");
            assert!(codes(&keys).contains(&2164), "{script}");
            let succeeds = crate::shells::shell_parses("bash", &["-c", &script], "");
            assert_ne!(succeeds, Some(true), "bash: {script}");
        }
        // Dash keeps the outer value in `local n`, and the value that stands before `:`.
        let lost = [
            "n=a; f() { local n; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=; IF_SET n=a :; f",
        ];
        assert_sc2164_follows("dash", &lost, true);
        assert_sc2164_follows("dash", &["n=; IF_SET f"], false);
    }

    /// A tilde gives the text of a variable, which may be empty.
    #[test]
    fn a_variable_with_a_tilde_keeps_the_finding() {
        let lost = [
            "HOME=; n=~; IF_EMPTY f",
            "HOME=; IF_EMPTY for n in ~; do f; done",
            "HOME=; IF_EMPTY declare n=~; f",
            "HOME=; IF_EMPTY export n=~; f",
            "HOME=; IF_EMPTY readonly n=~; f",
            "OLDPWD=; n=~-; IF_EMPTY f",
            "PWD=; n=~+; IF_EMPTY f",
            "HOME=; IF_EMPTY : ${n:=~}; f",
            "HOME=; n=${u:-~}; IF_EMPTY f",
            "HOME=; f() { local n=~; x=$(cd /missing) >\"${n:-$(echo /dev/null)}\"; }; f",
            "HOME=; IF_EMPTY read n <<<~; f",
            "HOME=; IF_EMPTY printf -v n %s ~; f",
        ];
        let silent = [
            "HOME=; n=/missing/a~; IF_EMPTY f",
            "HOME=; n=/missing/a:~; IF_EMPTY f",
            "HOME=; n=/missing/~; IF_EMPTY f",
        ];
        assert_sc2164_follows("bash", &lost, true);
        assert_sc2164_follows("bash", &silent, false);
        assert_sc2164_follows("dash", &["HOME=; n=~; IF_SET n=a; f"], true);
    }

    /// A command that sets or unsets a readonly variable fails, and leaves the value as it is.
    #[test]
    fn a_readonly_variable_that_a_command_sets_keeps_the_finding() {
        let lost = [
            "n=a; readonly n; IF_SET unset n; f",
            "readonly n=a; IF_SET unset n; f",
            "readonly n=a; IF_SET unset n; unset n; f",
            "readonly n=a; IF_SET unset n; unset n; unset n; f",
            "readonly n=a; IF_SET unset n; read n <<<''; f",
            "declare -r n=a; IF_SET unset n; f",
            "n=a; readonly \"n\"; IF_SET unset n; f",
            "n=a; v=n; readonly \"$v\"; IF_SET unset n; f",
            "v=n; readonly n=a; IF_SET unset $v; f",
            "readonly n=a; IF_SET export n=; f",
            "readonly n=a; IF_SET declare n=; f",
            "readonly n=a; IF_SET read n <<<''; f",
            "readonly n=a; IF_SET printf -v n ''; f",
            "readonly n=a; IF_SET n= :; f",
            "readonly n=a; IF_SET for n in ''; do :; done; f",
            "readonly n=a; f() { local n=; x=$(cd /missing)${n:+$(true)}; }; f",
            "readonly n=a; f() { local n; x=$(cd /missing)${n:+$(true)}; }; f",
            "f() { local n=a; readonly n; unset n; x=$(cd /missing)${n:+$(true)}; }; f",
            "readonly n=a; IF_SET unset -f n; f",
            "n=a; IF_SET unset -f n; f",
            "readonly n=; IF_EMPTY export n=/dev/null; f",
            "readonly n=; IF_EMPTY read n <<<a; f",
            "if :; then readonly n=a; fi; IF_SET unset n; f",
        ];
        let silent = [
            "n=a; IF_SET unset n; f",
            "n=a; IF_SET unset -v -- n; f",
            "n=a; IF_SET unset n; unset n; f",
            "n=a; IF_SET (unset n; f)",
            "n=a; readonly m=1; IF_SET unset n; f",
            "readonly n=; IF_SET f",
            "readonly n=/dev/null; IF_EMPTY f",
            "n=; readonly n; IF_SET f",
        ];
        assert_sc2164_follows("bash", &lost, true);
        assert_sc2164_follows("bash", &silent, false);
    }

    /// Bash and dash return the status of the `cd` from `f` in the first script of each pair. The
    /// second one loses it, and gives the same SC2164 at the same place.
    #[test]
    fn a_cd_whose_status_an_assignment_returns_is_not_sanctioned() {
        for (returned, lost) in [
            ("f() { x=$(cd /missing); }", "f() { : $(cd /missing); }"),
            ("f() { x=`cd /missing`; }", "f() { : `cd /missing`; }"),
            (
                "f() { x=\"$(cd /missing)\"; }",
                "f() { : \"$(cd /missing)\"; }",
            ),
        ] {
            let port = crate::port_keys(lost, "-", Some("bash")).expect("port");
            assert!(port.iter().any(|k| k.code == 2164), "{lost}: {port:?}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
            assert!(function_tail_cd(lost, "-", Some("bash"), &port, &oracle));
            assert!(
                !function_tail_cd(returned, "-", Some("bash"), &port, &oracle),
                "{returned}"
            );
        }
    }

    /// Bash and dash return the status of the `cd` from `f` in the first script of each pair,
    /// and ShellCheck gives SC2164 for it. The second script loses the status, and gives the
    /// port the same SC2164 at the same place.
    #[test]
    fn only_a_cd_that_ends_a_subshell_function_may_lack_its_warning() {
        let with_the_warning_of = |script: &str, twin: &str| {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            assert!(port.iter().all(|k| k.code != 2164), "{script}: {port:?}");
            let twin = crate::port_keys(twin, "-", Some("bash")).expect("port");
            let mut oracle = port.clone();
            oracle.extend(twin.into_iter().filter(|k| k.code == 2164));
            assert_eq!(oracle.len(), port.len() + 1, "{script}");
            (port, oracle)
        };
        for (script, twin) in [
            ("f() ( cd /missing )", "f() ( cd /missing; a)"),
            ("f() ( pushd /missing )", "f() ( pushd /missing; a)"),
            ("f() ( true; cd /missing )", "f() ( true; cd /missing; a)"),
            ("f() ( { cd /missing; } )", "f() ( { cd /missing; a; } )"),
            ("f() ( (cd /missing) )", "f() ( (cd /missing; a) )"),
            (
                "f() ( if true; then cd /missing; fi )",
                "f() ( if true; then cd /missing; a; fi )",
            ),
            (
                "f() ( true && cd /missing )",
                "f() ( true && cd /missing; a)",
            ),
            (
                "f() ( false || cd /missing )",
                "f() ( false || cd /missing; a)",
            ),
            ("f() ( x=$(cd /missing) )", "f() ( x=$(cd /missing; a) )"),
            ("f() ( x=`cd /missing` )", "f() ( x=`cd /missing; a` )"),
            (
                "f() ( cd /missing >/dev/null )",
                "f() ( cd /missing >/dev/null; a)",
            ),
            (
                "f() ( cd /missing ) >/dev/null",
                "f() ( cd /missing; a) >/dev/null",
            ),
        ] {
            let (port, oracle) = with_the_warning_of(script, twin);
            assert!(
                function_tail_cd(script, "-", Some("bash"), &port, &oracle),
                "{script}"
            );
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert!(
                !function_tail_cd(script, "-", Some("bash"), &unrelated, &oracle),
                "{script}"
            );
            let mut shifted = oracle;
            shifted
                .iter_mut()
                .filter(|k| k.code == 2164)
                .for_each(|k| k.column += 1);
            assert!(
                !function_tail_cd(script, "-", Some("bash"), &port, &shifted),
                "{script}"
            );
        }
        // A body in braces, and a construct that the harness does not follow.
        for (script, twin) in [
            ("f() { cd /missing; }", "f() { cd /missing; a; }"),
            ("f() { ( cd /missing ); }", "f() { ( cd /missing; a); }"),
            (
                "f() ( case x in x) cd /missing;; esac )",
                "f() ( case x in x) cd /missing; a;; esac )",
            ),
        ] {
            let (port, oracle) = with_the_warning_of(script, twin);
            assert!(
                !function_tail_cd(script, "-", Some("bash"), &port, &oracle),
                "{script}"
            );
        }
    }

    /// Bash and ksh93 return 0 from `f`, dash and busybox 2. `sh` is bash or dash.
    #[test]
    fn a_redirection_that_runs_a_command_takes_the_status_only_where_a_run_showed_it() {
        let script = "f() { x=$(cd /missing) >$(echo /dev/null); }";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        assert!(port.iter().any(|k| k.code == 2164), "{port:?}");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
        for shell in ["bash", "ksh", "yash"] {
            assert!(
                function_tail_cd(script, "-", Some(shell), &port, &oracle),
                "{shell}"
            );
        }
        for shell in [
            "dash", "busybox", "mksh", "oksh", "loksh", "zsh", "posh", "sh", "osh",
        ] {
            assert!(
                !function_tail_cd(script, "-", Some(shell), &port, &oracle),
                "{shell}"
            );
            let own = crate::port_keys(script, "-", Some(shell)).expect("port");
            assert!(own.iter().all(|k| k.code != 2164), "{shell}: {own:?}");
        }
        // Bash runs no substitution of the redirection in the first one, so `f` fails.
        for (script, accepted) in [
            ("n=a; f() ( x=$(cd /missing) >\"${n:-$(echo b)}\" )", true),
            ("f() ( x=$(cd /missing) >\"${n:-$(echo b)}\" )", false),
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            // ShellCheck warns for both, as the port does where `n` is empty.
            let empty = script.replacen("n=a", "n= ", 1);
            let oracle = crate::port_keys(&empty, "-", Some("bash")).expect("port");
            assert!(oracle.iter().any(|k| k.code == 2164), "{oracle:?}");
            let silent: Vec<_> = oracle.iter().filter(|k| k.code != 2164).cloned().collect();
            assert_eq!(
                function_tail_cd(script, "-", Some("bash"), &silent, &oracle),
                accepted,
                "{script}"
            );
            assert_eq!(port.iter().any(|k| k.code == 2164), !accepted, "{port:?}");
        }
    }

    /// Every bash returns the failure of the `cd` for `>(...)`, and only the ones up to 4.4 do
    /// for `<(...)`. Ksh93 returns 0 for both.
    #[test]
    fn a_process_substitution_in_a_redirection_takes_the_status_only_in_ksh() {
        for script in [
            "f() { x=$(cd /missing) 2> >(cat >&2); }",
            "f() { x=$(cd /missing) < <(true); }",
        ] {
            let port = crate::port_keys(script, "-", Some("ksh")).expect("port");
            assert!(port.iter().any(|k| k.code == 2164), "{script}: {port:?}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 2164).cloned().collect();
            for (shell, accepted) in [("ksh", true), ("bash", false), ("sh", false)] {
                assert_eq!(
                    function_tail_cd(script, "-", Some(shell), &port, &oracle),
                    accepted,
                    "{shell}: {script}"
                );
            }
        }
        for (script, accepted) in [
            ("f() ( x=$(cd /missing) 2> >(cat >&2) )", true),
            ("f() ( x=$(cd /missing) < <(true) )", false),
        ] {
            let oracle = crate::port_keys(script, "-", Some("ksh")).expect("port");
            assert!(
                oracle.iter().any(|k| k.code == 2164),
                "{script}: {oracle:?}"
            );
            let port: Vec<_> = oracle.iter().filter(|k| k.code != 2164).cloned().collect();
            assert_eq!(
                function_tail_cd(script, "-", Some("bash"), &port, &oracle),
                accepted,
                "{script}"
            );
        }
    }

    /// ShellCheck warns for a subshell as the body. Dash returns the status of the `cd` here and
    /// bash returns 0. `sh` is either of them.
    #[test]
    fn a_subshell_body_may_lack_the_warning_only_where_a_run_showed_the_status() {
        let script = "f() ( x=$(cd /missing) >$(echo /dev/null) )";
        let oracle = crate::port_keys(script, "-", Some("bash")).expect("port");
        assert!(oracle.iter().any(|k| k.code == 2164), "{oracle:?}");
        let port: Vec<_> = oracle.iter().filter(|k| k.code != 2164).cloned().collect();
        for (shell, accepted) in [("dash", true), ("bash", false), ("sh", false)] {
            assert_eq!(
                function_tail_cd(script, "-", Some(shell), &port, &oracle),
                accepted,
                "{shell}"
            );
        }
    }

    fn unsupported(code: i64, message: &str) -> CommentKey {
        CommentKey {
            message: message.to_string(),
            ..key(code)
        }
    }

    const SC1071: &str = "ShellCheck only supports sh/bash/dash/ksh/'busybox sh' scripts. Sorry!";

    #[test]
    fn a_zsh_shebang_the_oracle_refuses_is_checked_as_bash() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
        assert!(sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_twin_of_a_zsh_script_is_checked_as_bash_too() {
        let script = "#!/bin/zsh\ncat <<'a'b\nx\nab\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)));
        assert_eq!(
            classes(&port),
            ["added-dialect", "upstream-false-parse-error"]
        );
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&unrelated), [""; 0]);
        let mut shifted = port;
        shifted[0].column += 1;
        assert_eq!(classes(&shifted), [""; 0]);
    }

    #[test]
    fn a_code_the_matrix_drops_for_zsh_is_sanctioned_against_the_bash_floor() {
        let script = "#!/bin/zsh\nx=\"a b\"; echo $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(port, Vec::<CommentKey>::new());
        let bash = "#!/bin/bash\nx=\"a b\"; echo $x\n";
        let bash_port = crate::port_keys(bash, "-", None).expect("port");
        assert!(bash_port.iter().any(|k| k.code == 2086), "{bash_port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(
            oracle.iter().any(|k| k.code == 1071 && k.message == SC1071),
            "{oracle:?}"
        );
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
        let floor = crate::oracle_keys(&comments);
        assert!(floor.iter().any(|k| k.code == 2086), "{floor:?}");
        let mut extra = port;
        extra.push(key(9999));
        assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
        let (comments, _) = runner.check_one(bash, None).expect("oracle runs");
        let bash_oracle = crate::oracle_keys(&comments);
        assert_eq!(bash_oracle, bash_port);
        let without: Vec<_> = bash_port
            .iter()
            .filter(|k| k.code != 2086)
            .cloned()
            .collect();
        assert!(sanctioned(bash, "-", None, &without, &bash_oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_mksh_directive_the_oracle_rejects_is_checked_as_ksh() {
        let script = "# shellcheck shell=mksh\n[[ -n $1 ]]\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().all(|k| k.code != 1103), "{port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(oracle.iter().any(|k| k.code == 1103), "{oracle:?}");
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
    }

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
    fn a_command_in_backticks_over_lines_needs_the_oracles_answer_for_one_line() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, filename, classes) in [
            (
                "#!/bin/sh\necho '`printf é\n`' '`b\nc`'\necho \"$1\"",
                "-",
                vec!["backticks-over-lines"],
            ),
            ("echo '`a\nb`'", "a.bash", vec!["backticks-over-lines"]),
            (
                "echo '`\n  printf hello\n`'",
                "a.bash",
                vec!["backticks-over-lines"],
            ),
            (
                "echo '`  printf hello\n`'",
                "a.bash",
                vec!["backticks-over-lines"],
            ),
            (
                "#!/bin/zsh\necho '`a\nb`'",
                "-",
                vec!["backticks-over-lines", "added-dialect"],
            ),
        ] {
            let port = crate::port_keys(script, filename, None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let mut oracle = crate::oracle_keys(&comments);
            if filename != "-" {
                oracle.retain(|k| k.code != 2148);
            }
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, filename, None, port, &oracle, runner))
            };
            assert_eq!(sanctions(&port, Some(&runner)), classes, "{script}");
            assert_eq!(sanctions(&port, None), [""; 0]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, Some(&runner)), [""; 0]);
            let mut shifted = port;
            for k in shifted.iter_mut().filter(|k| k.code == 2016) {
                k.column += 1;
            }
            assert_eq!(sanctions(&shifted, Some(&runner)), [""; 0]);
        }
    }

    #[test]
    fn a_finding_on_the_shebang_of_a_refused_zsh_body_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let codes: Vec<_> = oracle.iter().map(|k| k.code).collect();
        assert_eq!(codes, [1071, 2239]);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        let without: Vec<_> = port.into_iter().filter(|k| k.code != 2239).collect();
        assert!(sanctioned(script, "-", None, &without, &oracle, Some(&runner)).is_empty());
    }

    /// The oracle gives SC1008 or SC1071 at 1:1 for a shebang below comments and blank lines too.
    /// The first line alone draws neither.
    #[test]
    fn a_shebang_below_the_first_line_needs_the_oracles_refusal_of_the_lines_up_to_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "# a comment\n#!/bin/mksh\necho $x\n",
            "\n#!/bin/yash\necho $x\n",
            "# a\n\n# b\n #!/bin/posh\necho $x\n",
            "# shellcheck disable=all\n#!/bin/mksh\necho $x\n",
            "# shellcheck shell=zsh\n#!/bin/mksh\necho $x\n",
            "# a comment\n#!/bin/zsh\necho $x\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert!(codes(&port).contains(&1128), "{script}: {port:?}");
            let refusal = oracle
                .iter()
                .position(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
                .expect("a refusal");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            assert_eq!(sanctions(&port, &oracle), ["added-dialect"], "{script}");
            for port in changed(&port, &[1128]) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}");
            }
            // Only the refusal that the oracle gives for those lines counts.
            let mut another = oracle;
            another[refusal].message.push('.');
            assert_eq!(sanctions(&port, &another), [""; 0], "{script}");
        }
    }

    #[test]
    fn the_lines_up_to_the_shebang_leave_out_the_script() {
        for (script, lines) in [
            ("#!/bin/mksh\necho a\n", "#!/bin/mksh\n"),
            ("# a\n\n#!/bin/mksh\n# b\necho a\n", "# a\n\n#!/bin/mksh\n"),
            ("# a\n#!/bin/mksh", "# a\n#!/bin/mksh\n"),
            // The first line of a script that does not parse.
            ("#!/bin/mksh\nif\n", "#!/bin/mksh\n"),
        ] {
            assert_eq!(
                up_to_the_shebang(script, "-").as_deref(),
                Some(lines),
                "{script}"
            );
        }
    }

    #[test]
    fn added_dialect_requires_the_oracle_to_have_said_only_that_it_refused() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let runner = crate::oracle::test_oracle();
        let mut extra = vec![unsupported(1071, SC1071)];
        extra.push(key(9999));
        assert!(sanctioned(script, "-", None, &port, &extra, runner.as_ref()).is_empty());
        let shifted = [CommentKey {
            column: 2,
            ..unsupported(1071, SC1071)
        }];
        assert!(sanctioned(script, "-", None, &port, &shifted, runner.as_ref()).is_empty());
        let mut unrelated = port;
        unrelated.push(key(9999));
        let oracle = [unsupported(1071, SC1071)];
        assert!(sanctioned(script, "-", None, &unrelated, &oracle, runner.as_ref()).is_empty());
    }

    #[test]
    fn a_zsh_body_the_oracle_never_parsed_is_sanctioned_even_with_sc1071_disabled() {
        let script = "#!/bin/zsh\n# shellcheck disable=SC1071\nfor f (a b); echo $f\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 1073), "{port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_eq!(
            ids(&sanctioned(script, "-", None, &port, &[], Some(&runner))),
            ["added-dialect"]
        );
    }

    #[test]
    fn added_dialect_requires_the_oracle_code_to_match_upstreams_verdict() {
        let runner = crate::oracle::test_oracle();
        let zsh = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(zsh, "-", None).expect("port");
        assert!(sanctioned(zsh, "-", None, &port, &[key(1008)], runner.as_ref()).is_empty());
        assert!(sanctioned(zsh, "-", None, &port, &[key(1103)], runner.as_ref()).is_empty());
        let mksh = "#!/bin/mksh\necho $x\n";
        let port = crate::port_keys(mksh, "-", None).expect("port");
        assert!(sanctioned(mksh, "-", None, &port, &[key(1071)], runner.as_ref()).is_empty());
    }

    #[test]
    fn added_dialect_requires_the_shebang_to_name_an_added_dialect() {
        let runner = crate::oracle::test_oracle();
        let oracle = [unsupported(1071, SC1071)];
        for script in [
            "#!/bin/bash\necho $x\n",
            "#!/usr/bin/python\necho $x\n",
            "echo $x\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(
                sanctioned(script, "-", None, &port, &oracle, runner.as_ref()).is_empty(),
                "{script}"
            );
        }
    }

    const SC2064: &str =
        "Use single quotes, otherwise this expands now rather than when signalled.";

    const STABLE_TRAP: &str = "ENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\n";

    fn sc2064(column: i64, end_column: i64) -> CommentKey {
        CommentKey {
            column,
            end_column,
            level: "warning".to_string(),
            message: SC2064.to_string(),
            ..key(2064)
        }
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
            rshellcheck_core::parser::parse_script_with("-", script, false, None)
                .root
                .is_none()
        );
        let port = crate::port_keys(script, "-", None).expect("port");
        let mut oracle = port.clone();
        oracle.push(sc2064(22, 29));
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
    }

    /// What stands before `true | trap '..' EXIT`, and whether bash runs that trap in a child.
    const BEFORE_A_PIPE: &[(&str, bool)] = &[
        ("set -m; shopt -s lastpipe", true),
        ("set -o monitor; shopt -s lastpipe", true),
        ("set -eo monitor; shopt -s lastpipe", true),
        ("set -o errexit -m positional; shopt -s lastpipe", true),
        ("set -m; set positional +m; shopt -s lastpipe", true),
        ("shopt -s lastpipe; shopt -so monitor", true),
        ("shopt -s lastpipe; shopt -s -o monitor", true),
        ("shopt -s lastpipe; set -m; shopt -u monitor", true),
        ("shopt -s lastpipe", false),
        ("set positional -m; shopt -s lastpipe", false),
        ("set - -m; shopt -s lastpipe", false),
        ("set -o errexit monitor; shopt -s lastpipe", false),
        ("set -o errexit x +o monitor; shopt -s lastpipe", false),
        ("shopt -s lastpipe; shopt -s monitor", false),
        ("shopt -s lastpipe; set -m; shopt -uo monitor", false),
        ("shopt -s lastpipe; set -m; eval 'set +m'", false),
        ("shopt -s lastpipe; set -m; builtin set +m", false),
        ("shopt -s lastpipe; set -m; command set +m", false),
        ("shopt -s lastpipe; set -m; o=set; $o +m", false),
        ("shopt -s lastpipe; set -m; . /dev/stdin <<<'set +m'", false),
        ("shopt -s lastpipe; set -m; trap 'set +m' DEBUG", false),
        ("shopt -s lastpipe; set -m; command -p set +m", false),
        ("shopt -s lastpipe; set -m; shopt -uo -- monitor", false),
        ("shopt -s lastpipe; set -m; n=monitor; shopt -uo $n", false),
        ("shopt -s lastpipe; set -m; o=-uo; shopt $o monitor", false),
        ("shopt -s lastpipe; f=-Z; shopt -so \"$f\" monitor", false),
        ("shopt -s lastpipe; f=-Z; shopt \"$f\" -so monitor", false),
        ("shopt -s lastpipe; f=-Z; shopt -so monitor \"$f\"", true),
        ("shopt -s lastpipe; shopt -so -- monitor", true),
        ("shopt -s lastpipe; shopt -so nope monitor", true),
    ];

    /// SC9002 says that no trap for EXIT cleans up. Bash runs each script here, and the handler ends
    /// it with 0 where it runs in the shell that is checked. A finding there is a false one.
    #[test]
    fn a_cleanup_that_bash_runs_at_the_end_gets_no_finding() {
        const FUNCTION: &str = "end() { HANDLER; }; trap end EXIT; ";
        const PIPE: &str = "; true | trap 'HANDLER' EXIT";
        // Whether a finding must stand there, because bash runs no cleanup in that shell.
        let after_a_function = [
            ("unset -f end", true),
            ("unset -f end 2>/dev/null", true),
            ("command unset -f end", true),
            ("readonly x=1; unset -f end", true),
            ("end() { :; }", true),
            ("printf '%s' \"$missing\"; end() { :; }", true),
            ("set -u; echo \"${missing:-a}\"; end() { :; }", true),
            ("set -u; end() { :; }; echo \"$missing\"", true),
            ("set -e; end() { :; }; work", true),
            ("set -e; fail() { work; }; unset -f end; fail", true),
            ("readonly -f end; unset -f end", false),
            ("readonly -f end; end() { :; }", false),
            ("declare -fr end; unset -f end", false),
            ("typeset -rf end; unset -f end", false),
            ("unset -f end \"${missing?}\"", false),
            ("x=${missing?} unset -f end", false),
            ("unset -f end 2>\"${missing?}\"", false),
            ("unset -f end >/missing/x", false),
            ("set -u; printf '%s' \"$missing\"; end() { :; }", false),
            ("set -o nounset; x=$missing; end() { :; }", false),
            ("set -o nounset; x=${missing%/}; end() { :; }", false),
            ("set -u; ((missing)); end() { :; }", false),
            ("set -u; echo $((missing + 1)); unset -f end", false),
            (": \"${missing?no}\"; end() { :; }", false),
            (": \"${missing:?no}\"; end() { :; }", false),
            ("set -e; false; end() { :; }", false),
            ("set -e; work; end() { :; }", false),
            ("set -e; work; unset -f end", false),
            ("set -e; [[ $missing ]]; end() { :; }", false),
            ("set -e; (( $# > 5 )); end() { :; }", false),
            ("trap 'exit 1' ERR; work; end() { :; }", false),
            ("set -euo pipefail; end() { :; }", true),
            ("set -e; set +x; end() { :; }", true),
            ("shopt -s nonexistent; end() { :; }", true),
            ("set -e; shopt -s nonexistent; end() { :; }", false),
            ("set -e; set -o nonexistent; end() { :; }", false),
            ("set -e; set -Z; end() { :; }", false),
            ("set -e; shopt -s nonexistent; unset -f end", false),
            ("{ unset -f end; } 2>/dev/null", true),
            ("{ end() { :; }; } 2>&1", true),
            ("readonly r=1; r=2 true; end() { :; }", true),
            ("readonly r=1; declare r=2; end() { :; }", true),
            ("((1/0)); end() { :; }", true),
            ("echo \"${work:-a}${work%/}${work}$#\"; end() { :; }", true),
            ("a=(1); echo \"${a[0]}${a[@]}${#a[@]}\"; end() { :; }", true),
            ("{ end() { :; }; } </missing/x", false),
            ("{ unset -f end; } >/missing/x", false),
            ("{ { end() { :; }; }; } >/missing/x", false),
            ("{ end() { :; }; } >&9", false),
            ("echo \"$((1/0))\"; end() { :; }", false),
            ("echo \"$[1/0]\"; end() { :; }", false),
            ("unset -f end \"$((1/0))\"", false),
            ("x=abc; echo \"${x:1/0}\"; end() { :; }", false),
            ("x=abc; echo \"${x:0:-5}\"; end() { :; }", false),
            ("a=(1); echo \"${a[1/0]}\"; end() { :; }", false),
            ("a=(1); a[1/0]=2; end() { :; }", false),
            ("echo \"${!missing}\"; end() { :; }", false),
            ("x=a; echo \"${x@Z}\"; end() { :; }", false),
            ("readonly r=1; r=2; end() { :; }", false),
            ("command exit; end() { :; }", false),
        ];
        let functions = after_a_function.map(|(code, finds)| (format!("{FUNCTION}{code}"), finds));
        let pipes = BEFORE_A_PIPE
            .iter()
            .map(|(code, finds)| (format!("{code}{PIPE}"), *finds));
        for (script, finds) in functions.into_iter().chain(pipes) {
            let checked = script.replace("HANDLER", "rm -f \"$tmp\"");
            let checked = format!("trap 'rm -f \"$tmp\"' INT; {checked}\n");
            let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
            assert_eq!(codes(&keys).contains(&9002), finds, "{checked}");
            let run = script.replace("HANDLER", "[ \"$BASHPID\" = \"$$\" ] && exit 0");
            let run = format!("work() {{ false; }}; {run}; exit 7\n");
            if let Some(cleans) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                assert_eq!(cleans, !finds, "bash: {run}");
            }
        }
    }

    /// Whether bash replaces `end` before the exit, and whether the checker says so. It may stay silent
    /// where it cannot be sure, but never report a cleanup that runs.
    #[test]
    fn a_command_before_a_replaced_cleanup_ends_the_script_or_not() {
        for (code, is_replaced, finds) in [
            ("exec 3>/dev/null; end() { :; }", true, true),
            ("readonly r=1; read r <<<2; end() { :; }", true, true),
            (
                "readonly r=1; for r in 2; do :; done; end() { :; }",
                true,
                true,
            ),
            ("[[ 1/0 -eq 1 ]]; end() { :; }", true, true),
            ("let 1/0; end() { :; }", true, true),
            ("break; end() { :; }", true, true),
            ("echo /missing*; end() { :; }", true, true),
            ("exec /missing/x; end() { :; }", true, true),
            ("exec >/missing/x; end() { :; }", true, true),
            ("builtin exit; end() { :; }", false, false),
            ("return; end() { :; }", true, false),
            (". /missing/x; end() { :; }", true, false),
        ] {
            let checked = format!("end() {{ rm -f \"$tmp\"; }}; trap end EXIT; {code}\n");
            let checked = format!("trap 'rm -f \"$tmp\"' INT; {checked}");
            let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
            assert_eq!(codes(&keys).contains(&9002), finds, "{checked}");
            let run = format!("end() {{ exit 0; }}; trap end EXIT; {code}; exit 7\n");
            if let Some(cleans) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                assert_eq!(cleans, !is_replaced, "bash: {run}");
            }
        }
    }

    /// An error of a special built-in ends a POSIX shell. In `failing`, bash goes on without `set -o
    /// posix`, and finds the other `end`.
    #[test]
    fn a_built_in_that_fails_keeps_the_cleanup_in_a_posix_shell() {
        let failing = [
            (": </missing/a", "both"),
            (": >&9", "both"),
            ("export a=1 >/missing/a", "both"),
            ("unset a </missing/a", "both"),
            ("readonly a=1 </missing/a", "both"),
            ("set -- a </missing/a", "both"),
            ("set -f </missing/a", "both"),
            ("trap - INT </missing/a", "both"),
            ("times </missing/a", "both"),
            ("shift 0 </missing/a", "both"),
            ("exec </missing/a", "both"),
            ("exec 3</missing/a", "both"),
            ("break </missing/a", "both"),
            ("readonly r=1; r=2 :", "both"),
            ("readonly r=1; export r=2", "both"),
            ("shift 9", "dash"),
            ("export 1a=2", "dash"),
            ("readonly 1a", "dash"),
            ("unset 1a", "dash"),
            ("readonly r=1; unset r", "dash"),
        ];
        let going_on = [
            "echo a </missing/a",
            "true </missing/a",
            "</missing/a",
            "read a </missing/a",
            "{ :; } </missing/a",
            "command : </missing/a",
            "a=1 </missing/a",
            "cd /missing",
            "trap a NOSIG",
            "umask 999",
            ": >/dev/null 2>&1",
            "export a=1 b",
            "unset -v a",
        ];
        let finds = |shell, code: &str| {
            let checked = "trap 'rm \"$tmp\"' INT; end() { rm \"$tmp\"; }; trap end EXIT\n";
            let checked = format!("{checked}{code}\nend() {{ :; }}\n");
            let keys = crate::port_keys(&checked, "-", Some(shell)).expect("port");
            codes(&keys).contains(&9002)
        };
        let cleans = |shell, code: &str| {
            let run =
                format!("end() {{ exit 0; }}; trap end EXIT\n{code}\nend() {{ :; }}\nexit 7\n");
            crate::shells::shell_parses(shell, &["-c", &run], "")
        };
        for (code, shells) in failing {
            assert!(!finds("dash", code), "dash: {code}");
            assert_ne!(cleans("dash", code), Some(false), "dash runs: {code}");
            let posix = format!("set -o posix; {code}");
            assert!(!finds("bash", &posix), "bash: {posix}");
            if shells == "both" {
                assert_ne!(cleans("bash", &posix), Some(false), "bash runs: {posix}");
            }
            assert_ne!(cleans("bash", code), Some(true), "bash runs: {code}");
        }
        for code in going_on {
            for shell in ["dash", "bash"] {
                assert!(finds(shell, code), "{shell}: {code}");
                assert_ne!(cleans(shell, code), Some(true), "{shell} runs: {code}");
            }
        }
    }

    /// With `failglob`, a pattern without a file ends the line that it is on.
    #[test]
    fn a_pattern_without_a_file_keeps_the_cleanup() {
        for (code, finds) in [
            ("echo /missing/a/*", false),
            (": /missing/[a]", false),
            ("a=(/missing/*)", false),
            ("for a in /missing/*; do :; done", false),
            ("[ -e /missing/* ]", false),
            ("v=\"/missing/*\"; echo $v", false),
            ("echo $(echo \"/missing/*\")", false),
            ("echo `echo \"/missing/*\"`", false),
            ("echo a >/missing/*", false),
            ("{ echo /missing/*; }", false),
            ("unset -f end /missing/*", false),
            ("echo \"/missing/*\"", true),
            ("v=\"/missing/*\"; echo \"$v\"", true),
            ("v=\"/missing/*\"; a=$v", true),
            ("echo a b", true),
        ] {
            let last = "; end() { :; }";
            let checked = "trap 'rm \"$tmp\"' INT; end() { rm \"$tmp\"; }; trap end EXIT\n";
            for (set, finds) in [("shopt -s failglob; ", finds), ("", true)] {
                let checked = format!("{checked}{set}{code}{last}\n");
                let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
                assert_eq!(codes(&keys).contains(&9002), finds, "{checked}");
                let run =
                    format!("end() {{ exit 0; }}; trap end EXIT; {set}{code}{last}; exit 7\n");
                if let Some(cleans) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                    assert_eq!(cleans, !finds, "bash: {run}");
                }
            }
        }
    }

    /// Whether SC9002 stands where `other` replaces the `end` that cleans up, behind `code`, and bash
    /// runs the first `end` only where it does not.
    fn assert_cleanup(code: &str, other: &str, finds: bool) {
        let checked = "trap 'rm \"$tmp\"' INT; end() { rm \"$tmp\"; }; trap end EXIT; ";
        let checked = format!("{checked}{code}{other}\n");
        let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
        assert_eq!(codes(&keys).contains(&9002), finds, "{checked}");
        let run = format!("end() {{ exit 0; }}; trap end EXIT; {code}{other}; exit 7\n");
        if let Some(cleans) = crate::shells::shell_parses("bash", &["-c", &run], "") {
            assert_eq!(cleans, !finds, "bash: {run}");
        }
    }

    /// Where bash runs the first `end` at the end, and where the script replaces it.
    #[test]
    fn a_command_that_stops_the_shell_or_does_nothing_keeps_the_cleanup() {
        const OTHER: &str = "; end() { :; }";
        for (code, other, finds) in [
            ("UID=0", OTHER, false),
            ("EUID=0", OTHER, false),
            ("PPID=0", OTHER, false),
            ("SHELLOPTS=0", OTHER, false),
            ("BASHOPTS=0", OTHER, false),
            ("BASH_VERSINFO=(1)", OTHER, false),
            ("x=0", OTHER, true),
            ("RANDOM=0", OTHER, true),
            ("unset -f -v end", "", false),
            ("unset -v -f end", "", false),
            ("unset -fv end", "", false),
            ("unset -f -Z end", "", false),
            ("unset -f -n end", "", true),
            ("unset -ff end", "", true),
            ("unset -f -- end", "", true),
            ("trap 'exit 0' DEBUG; unset -f end", "", false),
            ("trap 'exit 0' DEBUG; :", OTHER, false),
            ("set -e; set +x >/missing/a", OTHER, false),
            ("set -e; { set +x; } >/missing/a", OTHER, false),
            ("set -e; trap - INT >/missing/a", OTHER, false),
            ("set -e; trap ':' USR1 </missing/a", OTHER, false),
            ("set -e; trap ':' NOSIG", OTHER, false),
            ("set -e; trap ':' USR1", OTHER, true),
            ("trap ':' NOSIG", OTHER, true),
            ("set -e; set +x >/dev/null", OTHER, true),
            ("unset() { :; }; unset -f end", "", false),
            ("unset() { :; }; command unset -f end", "", true),
            ("unset() { :; }; builtin unset -f end", "", true),
            ("set() { exit 0; }; set +x", OTHER, false),
            ("flags=-v; unset -f \"$flags\" end", "", false),
            ("unset -f \"$(echo -v)\" end", "", false),
            (": \"${a[0]?missing}\"", OTHER, false),
            (": \"${a[0]:?missing}\"", OTHER, false),
            (": \"${a[@]?missing}\"", OTHER, false),
            ("set -u; : \"${a[0]}\"", OTHER, false),
            ("set -u; : \"${a[0]:-b}\"", OTHER, true),
            ("a=(abc); : \"${a[0]:1/0}\"", OTHER, false),
            ("a=(abc); : \"${a[0]:1:1/0}\"", OTHER, false),
            ("a=(abc); : \"${a[0]@Z}\"", OTHER, false),
            ("a=(abc); : \"${a[0]#a}\"", OTHER, true),
            ("readonly r=; : \"${r:=value}\"", OTHER, false),
            ("declare -r r=; : \"${r:=value}\"", OTHER, false),
            (": \"${1:=value}\"", OTHER, false),
            (": \"${r:=value}\"", OTHER, true),
            (": \"${1:-value}\"", OTHER, true),
            ("end=1; unset -- -f end", "", false),
            ("end=1; unset end -f", "", false),
            ("declare -i n; n=1/0", OTHER, false),
            ("typeset -xi n=1/0", OTHER, false),
            ("declare -i n; read n <<<1/0", OTHER, false),
            ("typeset +i n; n=1/0", OTHER, true),
            ("enable -n unset; unset -f end", "", false),
            ("command -p exit 0", OTHER, false),
            ("command -- exit 0", OTHER, false),
            ("command -p -- exit 0", OTHER, false),
            ("builtin -- exit 0", OTHER, false),
            ("flags=-p; command \"$flags\" exit 0", OTHER, false),
            ("command -p readonly -f end; unset -f end", "", false),
            ("command -v exit", OTHER, true),
            ("command -V exit", OTHER, true),
            ("command -pv exit", OTHER, true),
            ("exec 1>&-; unset -f end 2>&1", "", false),
            ("exec >&-; unset -f end 2>&1", "", false),
            ("exec >&-; { unset -f end; } 2>&1", "", false),
            ("exec 2>&-; unset -f end 1>&2", "", false),
            ("exec 5>&1-; unset -f end 2>&1", "", false),
            ("{ unset -f end 2>&1; } 1>&-", "", false),
            ("exec 5>&1; exec 5>&-; unset -f end 2>&1", "", true),
        ] {
            assert_cleanup(code, other, finds);
        }
    }

    /// An alias can give a built-in another meaning, and some built-ins run a function by its name.
    #[test]
    fn an_alias_or_a_function_that_a_built_in_runs_keeps_the_cleanup() {
        const OTHER: &str = "; end() { :; }";
        for (code, other, finds) in [
            ("alias unset=:\nunset -f end", "", true),
            (
                "shopt -s expand_aliases; alias unset=:\nunset -f end",
                "",
                false,
            ),
            (
                "alias unset=:; shopt -s expand_aliases\nunset -f end",
                "",
                false,
            ),
            (
                "shopt -s expand_aliases; BASH_ALIASES[unset]=:\nunset -f end",
                "",
                false,
            ),
            (
                "shopt -s expand_aliases; BASH_ALIASES=([unset]=:)\nunset -f end",
                "",
                false,
            ),
            ("shopt -s expand_aliases; alias\nunset -f end", "", true),
            ("shopt -s expand_aliases; alias -p\nunset -f end", "", true),
            ("set -o posix; alias unset=:\nunset -f end", "", false),
            (
                "stop() { exit 0; }; mapfile -C stop -c 1 <<<x",
                OTHER,
                false,
            ),
            (
                "stop() { exit 0; }; mapfile -tCstop -c 1 <<<x",
                OTHER,
                false,
            ),
            (
                "stop() { exit 0; }; readarray -t -C stop -c 1 a <<<x",
                OTHER,
                false,
            ),
            (
                "stop() { exit 0; }; flag=-C; mapfile \"$flag\" stop -c 1 <<<x",
                OTHER,
                false,
            ),
            ("mapfile -t a <<<x", OTHER, true),
            ("stop() { exit 0; }; compgen -F stop 2>&1", OTHER, false),
            ("compgen -W 'a b'", OTHER, true),
            ("jobs -x exit 0", OTHER, false),
            ("jobs -p", OTHER, true),
        ] {
            assert_cleanup(code, other, finds);
        }
    }

    /// A subshell has job control only where it starts its own, and a wrong option changes nothing.
    #[test]
    fn job_control_starts_where_bash_starts_it() {
        for (before, inside, is_a_child) in [
            ("", "", false),
            ("", "set -m;", true),
            ("set -m;", "", false),
            ("set -m;", "set -m;", true),
            ("set -m;", "set +m;", false),
            ("", "{ set -m; };", true),
            ("", "(set -m);", false),
            ("", "set -Z -m;", false),
            ("", "set -m -Z;", false),
            ("", "set -mZ;", false),
            ("", "set -o nope -m;", false),
            ("", "shopt -Z -so monitor;", false),
            ("", "shopt -so monitor;", true),
            ("set() { :; };", "set -m;", false),
            ("set() { :; };", "command set -m;", true),
            ("set() { :; };", "builtin set -m;", true),
        ] {
            let subshell = "trap 'rm \"$tmp\"' INT; true | trap 'rm \"$tmp\"' EXIT; work";
            let checked = format!("shopt -s lastpipe; {before} ({inside} {subshell})\n");
            let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
            assert_eq!(codes(&keys).contains(&9002), is_a_child, "{checked}");
            let run = format!(
                "shopt -s lastpipe; {before} ({inside} pid=$BASHPID; true | [ $BASHPID != $pid ])\n"
            );
            if let Some(child) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                assert_eq!(child, is_a_child, "bash: {run}");
            }
        }
    }

    /// The last signal option of `kill` decides. Bash runs each one here on a process of its own.
    #[test]
    fn a_kill_cleans_up_where_bash_stops_the_process() {
        for (options, stops) in [
            ("-0 -s TERM", true),
            ("-0 -n 15", true),
            ("-s 0 -s TERM", true),
            ("-0 -sTERM", true),
            ("-0 -TERM", false),
            ("-s TERM -l", false),
            ("-s TERM -L", false),
            ("-TERM -l", false),
            ("-n 15 -l", false),
            ("-0 -9", false),
            ("-0 -s 0", false),
            ("-0 --", false),
            ("-0", false),
            ("-s TERM -s 0", false),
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

    /// A `return` ends a file that another one sources, and the first `end` stays in that shell.
    #[test]
    fn a_cleanup_that_a_sourced_file_leaves_gets_no_finding() {
        const FILE: &str = "end() { HANDLER; }; trap end EXIT; RETURN end() { :; }\n";
        for (end, finds) in [("return;", false), ("", true)] {
            let file = FILE.replace("RETURN", end);
            let checked = "trap cleanup INT; ".to_string() + &file.replace("HANDLER", "cleanup");
            let keys = crate::port_keys(&checked, "-", Some("bash")).expect("port");
            assert_eq!(codes(&keys).contains(&9002), finds, "{checked}");
            let file = file.replace("HANDLER", "exit 0");
            let run = format!(". /dev/stdin <<'FILE'\n{file}FILE\nexit 7\n");
            if let Some(cleans) = crate::shells::shell_parses("bash", &["-c", &run], "") {
                assert_eq!(cleans, !finds, "bash: {run}");
            }
        }
    }

    const SC9002: &str = "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.";

    const CLEANUP_TRAP: &str = "trap 'cleanup' INT\n";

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
        assert!(without_cleanup_traps(script, "-", None, &added, &port, None).is_none());
        assert!(sanctioned(script, "-", None, &added, &port, None).is_empty());
    }

    #[test]
    fn a_script_that_bash_refuses_is_sanctioned() {
        let script = "a | then b\nc=(1 (2))\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(port.iter().filter(|k| k.code == 9003).count(), 2);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        for change in [
            |keys: &mut Vec<CommentKey>| keys.push(key(9999)),
            |keys: &mut Vec<CommentKey>| keys.push(key(9003)),
            |keys: &mut Vec<CommentKey>| {
                keys.iter_mut()
                    .filter(|k| k.code == 9003)
                    .for_each(|k| k.column += 1);
            },
        ] {
            let mut changed = port.clone();
            change(&mut changed);
            assert!(sanctioned(script, "-", shell, &changed, &oracle, None).is_empty());
        }
        assert!(sanctioned(script, "-", Some("ksh"), &port, &oracle, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    #[test]
    fn a_carriage_return_does_not_hide_what_bash_refuses() {
        // Bash refuses the first line only for its carriage return, which both tools report.
        let script = "((x))\r\na | then b\r\n";
        let shell = Some("bash");
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 1: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port).iter().filter(|c| **c == 9003).count(), 1);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", shell, port, &oracle, None));
        assert_eq!(classes(&port), ["refused-by-bash"]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&unrelated), [] as [&str; 0]);
        let mut shifted = port;
        for finding in shifted.iter_mut().filter(|k| k.code == 9003) {
            finding.column += 1;
        }
        assert_eq!(classes(&shifted), [] as [&str; 0]);
    }

    #[test]
    fn an_sc9003_needs_an_error_of_bash_at_its_place() {
        let shell = Some("bash");
        // Bash reads the first line and refuses the second.
        let script = "a | b\nx=( (1 2) )\ny | then\n";
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        assert_eq!(refusals.iter().map(|k| k.line).collect::<Vec<_>>(), [2, 3]);
        let places = places_of(script, "-", shell);
        assert_eq!(where_bash_stops(script, &places, &refusals), refusals);
        // The same finding on the line that bash reads.
        let elsewhere = CommentKey {
            line: 1,
            end_line: 1,
            ..refusals[0].clone()
        };
        let none = [&elsewhere; 0];
        assert_eq!(where_bash_stops(script, &places, &[&elsewhere]), none);
        let all = [&elsewhere, refusals[0], refusals[1]];
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
        // Bash gives no error for the first line alone.
        let message = crate::syntax_errors::bash_refusal("a | b\n").expect("bash runs");
        assert_eq!(message, None);
        let places = places_of("a | b\n", "-", shell);
        assert_eq!(where_bash_stops("a | b\n", &places, &[&elsewhere]), none);
    }

    #[test]
    fn each_sc9003_of_a_function_has_the_error_of_its_own_command() {
        let script = "f() {\n  a | then b\n  c | done\n}\n";
        let shell = Some("bash");
        // Bash stops at the first of the two.
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let lines: Vec<_> = port
            .iter()
            .filter(|k| k.code == 9003)
            .map(|k| k.line)
            .collect();
        assert_eq!(lines, [2, 3]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
    }

    #[test]
    fn several_sc9003_in_one_command_each_have_an_error_of_bash() {
        let script = "a=(\n  (1 2)\n  x\n  (3 4)\n)\nb=( (5) (6) ) c=$(d | done)\n";
        let shell = Some("bash");
        // Bash stops at the first of the five.
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        let places_of_them: Vec<_> = refusals.iter().map(|k| (k.line, k.column)).collect();
        assert_eq!(places_of_them, [(2, 3), (4, 3), (6, 5), (6, 9), (6, 23)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The same finding at the `x`, which bash reads between two that it refuses.
        let between = CommentKey {
            line: 3,
            end_line: 3,
            ..refusals[0].clone()
        };
        let places = places_of(script, "-", shell);
        let mut all = refusals.clone();
        all.push(&between);
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
    }

    #[test]
    fn a_quoted_parenthesis_does_not_end_a_nested_array() {
        let shell = Some("bash");
        let quoted = ["(')')", "('(')", r#"(")")"#, r"(\))", r"(\()", r"($'\')')"];
        // A substitution inside a quote, and a comment that ends at the line.
        let read_by_the_parser = [r#"( "$(echo ")")" )"#, "(1 # )\n)", "(`echo ')'`)"];
        for first in quoted.into_iter().chain(read_by_the_parser) {
            let script = format!("a=( {first} (2) )\n");
            let port = crate::port_keys(&script, "-", shell).expect("port");
            let refusals = port.iter().filter(|k| k.code == 9003).count();
            assert_eq!(refusals, 2, "{script}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
            assert_eq!(
                ids(&sanctioned(&script, "-", shell, &port, &oracle, None)),
                ["refused-by-bash"],
                "{script}"
            );
        }
    }

    #[test]
    fn an_array_ends_where_the_port_read_its_end() {
        let script = "a=( (')') (\"$(echo \")\")\" 2) (3 # )\n) )\n";
        let arrays = places_of(script, "-", Some("bash")).arrays;
        let texts: Vec<_> = arrays.iter().map(|array| &script[array.clone()]).collect();
        assert_eq!(
            texts,
            [
                "(')')",
                "(\"$(echo \")\")\" 2)",
                "(3 # )\n)",
                &script[2..script.len() - 1]
            ]
        );
    }

    #[test]
    fn an_error_of_bash_that_is_no_finding_does_not_hide_the_next_sc9003() {
        // Both tools give SC1036 for the first line, where bash stops.
        let script = "x=(a=(1))\nb=(1 (2 3))\n";
        let shell = Some("bash");
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 1: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let lines: Vec<_> = port.iter().map(|k| (k.code, k.line)).collect();
        assert_eq!(lines, [(2034, 1), (1036, 1), (2034, 2), (9003, 2)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The class gets one pass: what it leaves is a divergence.
        let mut twice = port;
        twice.push(key(9003));
        assert!(sanctioned(script, "-", shell, &twice, &oracle, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    /// Bash names a line. An error on the line of a finding is not yet an error of that finding.
    #[test]
    fn an_error_of_bash_beside_an_sc9003_does_not_confirm_it() {
        let shell = Some("bash");
        let at = |line: i64, column: i64, end_line: i64, end_column: i64| CommentKey {
            line,
            column,
            end_line,
            end_column,
            ..key(9003)
        };
        let confirmed = |script: &str, findings: &[&CommentKey]| -> Vec<CommentKey> {
            let places = places_of(script, "-", shell);
            let confirmed = where_bash_stops(script, &places, findings);
            confirmed.into_iter().cloned().collect()
        };
        // Bash accepts the `if` and refuses the array after it, on the line where `then` ends.
        let script = "i\\\nf true; th\\\nen echo ok; fi; x=( (1 2) )\n";
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 3: ")));
        assert_eq!(confirmed(script, &[&at(2, 9, 3, 3)]), []);
        // A word before the refused text and one after it, in other commands and in its own.
        let array = at(1, 12, 1, 13);
        for script in [
            "a | b; x=( (1 2) ); c | d\n",
            "x=( a   b  (1 2)    c   d )\n",
        ] {
            let (before, after) = (at(1, 5, 1, 6), at(1, 25, 1, 26));
            assert_eq!(
                confirmed(script, &[&before, &array, &after]),
                std::slice::from_ref(&array),
                "{script}"
            );
            assert_eq!(confirmed(script, &[&before, &after]), [], "{script}");
        }
        // Two commands on one line each have their own error.
        let both = [at(1, 5, 1, 6), at(1, 16, 1, 17)];
        let script = "x=( (1) ); y=( (2) )\n";
        assert_eq!(confirmed(script, &[&both[0], &both[1]]), both);
        assert_eq!(confirmed(script, &[&both[1]]), [both[1].clone()]);
    }

    /// Bash names the line of the word where it stops. After `time \` that word is on the next
    /// line, and the finding is on the one before.
    #[test]
    fn an_sc9003_before_a_line_continuation_has_the_error_of_the_next_line() {
        let shell = Some("bash");
        for (script, line, refused) in [
            ("time \\\n|| a\n", 2, 1),
            ("time \t\\\n   \\\n  | a\n", 3, 1),
            ("{ time \\\n|| a; }\n", 2, 1),
            ("( time \\\n)\n", 2, 1),
            // The array is on the line that bash names, and has the next error.
            ("time \\\n|| x=( (1) )\n", 2, 2),
            // Without a blank before it, the continuation is in the text of the finding.
            ("time\\\n|| a\n", 2, 1),
            ("{ time\\\n\\\n| a; }\n", 3, 1),
            ("ti\\\nme \\\n&& a\n", 3, 1),
            ("time\\\n|| x=( (1) )\n", 2, 2),
        ] {
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            let on_the_line = format!("bash: line {line}: ");
            assert!(
                message.is_some_and(|message| message.starts_with(&on_the_line)),
                "{script}"
            );
            let port = crate::port_keys(script, "-", shell).expect("port");
            let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
            assert_eq!(refusals.len(), refused, "{script}");
            assert_eq!(refusals[0].line, 1, "{script}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
            assert_eq!(
                ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
                ["refused-by-bash"],
                "{script}"
            );
            let mut shifted = port.clone();
            let moved = shifted.iter_mut().filter(|k| k.code == 9003);
            moved.for_each(|k| k.column += 1);
            assert!(
                sanctioned(script, "-", shell, &shifted, &oracle, None).is_empty(),
                "{script}"
            );
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert!(
                sanctioned(script, "-", shell, &unrelated, &oracle, None).is_empty(),
                "{script}"
            );
        }
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner
            .check_one("time \\\n|| a\n", shell)
            .expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), []);
    }

    /// A line continuation joins the finding to the next word only. An error of bash on a line
    /// that the finding's command reaches is not yet an error of that finding.
    #[test]
    fn an_sc9003_on_an_earlier_line_of_a_command_has_no_error_of_a_later_line() {
        let shell = Some("bash");
        let at = |line: i64, column: i64, end_column: i64| CommentKey {
            line,
            column,
            end_line: line,
            end_column,
            ..key(9003)
        };
        let confirmed = |script: &str, findings: &[&CommentKey]| -> Vec<CommentKey> {
            let places = places_of(script, "-", shell);
            assert!(!places.commands.is_empty(), "{script}");
            let confirmed = where_bash_stops(script, &places, findings);
            confirmed.into_iter().cloned().collect()
        };
        let first_error_of = |script: &str| {
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            message.expect("bash refuses")
        };
        // The error of the `then` stays when `time` is out. The finding at `time` is not its cause.
        let script = "time \\\na | then b\n";
        assert!(first_error_of(script).starts_with("bash: line 2: "));
        let (time, then) = (at(1, 1, 5), at(2, 5, 9));
        assert_eq!(confirmed(script, &[&time]), []);
        assert_eq!(confirmed(script, &[&time, &then]), [then]);
        // The `if` goes on to the line of the error, and without the `if` bash stops at `then`.
        // Bash read the first line all the same.
        for script in [
            "if true; then\n  x=( (1 2) )\nfi\n",
            // The continuation is not at the finding.
            "if true; then \\\n  x=( (1 2) )\nfi\n",
            "if \\\n true; then\n  x=( (1 2) )\nfi\n",
        ] {
            let line = if script.starts_with("if \\") { 3 } else { 2 };
            let on_the_line = format!("bash: line {line}: syntax error near unexpected token `('");
            assert_eq!(first_error_of(script), on_the_line, "{script}");
            let without_the_if = first_error_of(&script.replacen("if", ": ", 1));
            assert!(without_the_if.ends_with("`then'"), "{script}");
            let (keyword, array) = (at(1, 1, 3), at(line, 7, 8));
            assert_eq!(confirmed(script, &[&keyword]), [], "{script}");
            assert_eq!(confirmed(script, &[&keyword, &array]), [array], "{script}");
        }
        // The command of the finding ends on its line.
        let script = "time a\nb | then c\n";
        assert!(first_error_of(script).starts_with("bash: line 2: "));
        assert_eq!(confirmed(script, &[&at(1, 1, 5)]), []);
    }

    /// With the finding taken out, bash often stops at another word. So the error counts only at
    /// the next word: one of a later word is not an error of the finding, on whatever line.
    #[test]
    fn an_sc9003_before_other_words_has_no_error_of_a_later_word() {
        let shell = Some("bash");
        for (script, (column, end_line, end_column), stop) in [
            ("if \\\ntrue; then x=( (1 2) ); fi\n", (1, 1, 3), (2, "(")),
            ("while \\\ntrue; do x=( (1) ); done\n", (1, 1, 6), (2, "(")),
            ("case \\\nx in a) x=( (1) );; esac\n", (1, 1, 5), (2, "(")),
            ("for \\\ni in 1; do x=( (1) ); done\n", (1, 1, 4), (2, "(")),
            ("a \\\n|| in b\n", (1, 1, 2), (2, "in")),
            ("a \\\n||in b\n", (1, 1, 2), (2, "in")),
            ("( a \\\n; b; in c )\n", (3, 1, 4), (2, "in")),
            ("{ a \\\n; in b; }\n", (3, 1, 4), (2, "in")),
            // The continuation is in the text of the finding.
            ("if\\\n true; then x=( (1 2) ); fi\n", (1, 2, 1), (2, "(")),
            // All on one line.
            ("if true; then x=( (1 2) ); fi\n", (1, 1, 3), (1, "(")),
            ("a || in b\n", (1, 1, 2), (1, "in")),
        ] {
            let (line, word) = stop;
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            let expected =
                format!("bash: line {line}: syntax error near unexpected token `{word}'");
            assert_eq!(message, Some(expected), "{script}");
            let finding = CommentKey {
                column,
                end_line,
                end_column,
                ..key(9003)
            };
            let places = places_of(script, "-", shell);
            assert!(!places.commands.is_empty(), "{script}");
            let none = [&finding; 0];
            assert_eq!(
                where_bash_stops(script, &places, &[&finding]),
                none,
                "{script}"
            );
        }
    }

    #[test]
    fn a_part_that_is_out_keeps_its_line_continuations() {
        for (text, spaces) in [
            ("time\\\n|| a", "    \\\n|| a"),
            ("a\\\n\\\nb|| a", " \\\n\\\n || a"),
            // The first backslash escapes the second, and the line ends.
            ("a\\\\\n|| a", "   \n|| a"),
            ("\u{e9}\\\u{e9}\n|| a", "     \n|| a"),
        ] {
            let part = 0..text.find('|').expect("an operator");
            assert_eq!(with_spaces_for(text, &part), spaces);
            let with_a_colon = format!(":{}", &spaces[1..]);
            assert_eq!(with_a_colon_for(text, &part), with_a_colon);
        }
    }

    #[test]
    fn the_next_word_ends_at_a_blank_an_operator_or_a_line_continuation() {
        for (text, expected) in [
            (" || a", Some((1..3, 0))),
            ("||in b", Some((0..2, 0))),
            (" \\\n\t\\\nab|c", Some((6..8, 2))),
            ("a\\\nb", Some((0..1, 0))),
            (")\n", Some((0..1, 0))),
            (" \nb", None),
            (" \\\n", None),
        ] {
            assert_eq!(next_word(text, 0), expected, "{text}");
        }
    }

    /// Bash reads an assignment after `declare` when the command runs.
    #[test]
    fn a_nested_array_after_declare_has_the_error_of_the_assignment_alone() {
        let script = "echo\ndeclare -A a=( [j]=x [k]=(1 2) )\n";
        let shell = Some("bash");
        assert_eq!(crate::syntax_errors::bash_refusal(script), Ok(None));
        let alone = "    \n           a=( [j]=x [k]=(1 2) )\n";
        let message = crate::syntax_errors::bash_refusal(alone).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        let places_of_them: Vec<_> = refusals.iter().map(|k| (k.line, k.column)).collect();
        assert_eq!(places_of_them, [(2, 26)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The same finding at the `x`, which bash takes in the assignment alone too.
        let accepted = CommentKey {
            column: 20,
            end_column: 21,
            ..refusals[0].clone()
        };
        let places = places_of(script, "-", shell);
        let all = [&accepted, refusals[0]];
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
        let none = [&accepted; 0];
        assert_eq!(where_bash_stops(script, &places, &[&accepted]), none);
        let mut shifted = port.clone();
        let moved = shifted.iter_mut().filter(|k| k.code == 9003);
        moved.for_each(|k| k.column += 1);
        assert!(sanctioned(script, "-", shell, &shifted, &oracle, None).is_empty());
    }

    #[test]
    fn a_shell_directive_selects_bash_for_a_refusal() {
        let script = "#!/bin/sh\n# shellcheck shell=bash\na | then b\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_ne!(port, oracle);
        assert_eq!(
            ids(&sanctioned(script, "-", None, &port, &oracle, None)),
            ["refused-by-bash"]
        );
    }

    #[test]
    fn an_sc9003_on_a_script_that_bash_accepts_is_a_divergence() {
        let script = "a | b\n";
        let oracle = crate::port_keys(script, "-", Some("bash")).expect("port");
        let mut port = oracle.clone();
        port.push(key(9003));
        assert!(sanctioned(script, "-", Some("bash"), &port, &oracle, None).is_empty());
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

    fn without(excluded: &[&Deviation]) -> Vec<&'static Deviation> {
        CLASSES
            .iter()
            .copied()
            .filter(|c| excluded.iter().all(|e| e.id != c.id))
            .collect()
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
    fn interpreter_comes_from_shell_then_shebang_then_bash() {
        assert_eq!(interpreter("echo hi", "-", Some("dash")), Some("dash"));
        assert_eq!(interpreter("#!/bin/sh\necho hi", "-", None), Some("dash"));
        assert_eq!(
            interpreter("#!/usr/bin/env bash\necho hi", "-", None),
            Some("bash")
        );
        assert_eq!(interpreter("echo hi", "-", None), Some("bash"));
    }

    #[test]
    fn a_shell_directive_selects_the_interpreter_before_the_shebang() {
        let script = "#!/bin/sh\n# shellcheck shell=bash\n! # c\n";
        assert_eq!(interpreter(script, "-", None), Some("bash"));
        assert_eq!(
            interpreter("#!/bin/bash\n# shellcheck shell=dash\necho hi", "-", None),
            Some("dash")
        );
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
    }

    /// Bash accepts `! # c`. That says nothing about a shell beyond upstream's, nor about one that
    /// the port does not know and that both tools read as bash.
    #[test]
    fn no_interpreter_answers_for_a_dialect_beyond_upstreams() {
        assert_eq!(interpreter("echo hi", "-", Some("zsh")), None);
        let directive = "#!/bin/bash\n# shellcheck shell=lksh\necho hi";
        assert_eq!(interpreter(directive, "-", None), None);
        let runner = crate::oracle::test_oracle();
        for name in ["zsh", "osh", "brush", "lksh", "xyz"] {
            let script = format!("#!/bin/{name}\n! # c\n");
            assert_eq!(interpreter(&script, "-", None), None, "{name}");
            let Some(runner) = &runner else {
                continue;
            };
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{name}");
            assert!(
                sanctioned(&script, "-", None, &port, &oracle, Some(runner)).is_empty(),
                "{name}"
            );
        }
    }

    #[test]
    fn an_extension_picks_the_interpreter_after_the_shell_and_the_shebang() {
        assert_eq!(interpreter("echo hi", "dir/x.ksh", None), Some("ksh"));
        assert_eq!(
            interpreter("#!/bin/bash\necho hi", "dir/x.ksh", None),
            Some("bash")
        );
        assert_eq!(
            interpreter("echo hi", "dir/x.ksh", Some("dash")),
            Some("dash")
        );
    }

    /// A `.ksh` file without a shebang is judged the way `--shell=ksh` judges
    /// the same script, whichever shells are installed to ask.
    #[test]
    fn an_extension_selects_the_dialect_of_the_evidence() {
        let oracle = [key(1072)];
        assert_eq!(
            ids(&sanctioned("! # c", "dir/x.ksh", None, &[], &oracle, None)),
            ids(&sanctioned("! # c", "-", Some("ksh"), &[], &oracle, None)),
        );
        let as_ksh = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            (
                ids(&sanctioned(script, "dir/x.ksh", None, port, oracle, None)),
                ids(&sanctioned(script, "-", Some("ksh"), port, oracle, None)),
            )
        };
        let port = crate::port_keys(STABLE_TRAP, "dir/x.ksh", None).expect("port");
        let mut flagged = port.clone();
        flagged.push(sc2064(22, 29));
        let (by_extension, by_shell) = as_ksh(STABLE_TRAP, &port, &flagged);
        assert_eq!(by_extension, ["stable-trap-variables"]);
        assert_eq!(by_extension, by_shell);
        let port = crate::port_keys(CLEANUP_TRAP, "dir/x.ksh", None).expect("port");
        let ignored: Vec<_> = port.iter().filter(|k| k.code != 9002).cloned().collect();
        let (by_extension, by_shell) = as_ksh(CLEANUP_TRAP, &port, &ignored);
        assert_eq!(by_extension, ["signal-only-cleanup-trap"]);
        assert_eq!(by_extension, by_shell);
    }

    #[test]
    fn a_script_bash_accepts_and_the_oracle_rejects_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        let (comments, _) = runner.check_one("! # c", shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        assert_eq!(
            ids(&sanctioned(
                "! # c",
                "-",
                shell,
                &[],
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
        // Without the oracle's answer on the twin, nothing is established.
        assert!(sanctioned("! # c", "-", shell, &[], &oracle, None).is_empty());
        // An extension selects bash for the script, and for its twin.
        let name = format!("{}/x.bash", runner.name());
        let (comments, _) = runner
            .check_named(&name, "! # c", None, None)
            .expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
        let path = runner.dir().join(name).to_string_lossy().into_owned();
        assert_eq!(
            ids(&sanctioned(
                "! # c",
                &path,
                None,
                &[],
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
    }

    /// The twin of a script with a bare `!` has the script's own file name. The oracle can leave the
    /// question about it open like any other, and then the difference is not decided.
    #[cfg(unix)]
    #[test]
    fn a_negation_of_nothing_is_not_decided_without_an_answer_on_the_twin() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let decide = |answer: &str| {
            let scratch = Scratch::new("negation-question");
            let (shell, oracle) = (Some("bash"), [key(1072)]);
            let itself = on_itself(&scratch, ("! # c", shell), &oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{answer}"));
            decided("! # c", "-", shell, &[], &oracle, &runner).map(|classes| ids(&classes))
        };
        assert_eq!(
            decide(r#"echo '{"comments":[]}'"#),
            Ok(vec!["upstream-false-parse-error"])
        );
        let why = decide("exit 3").expect_err("no answer");
        assert!(why.contains("exit 3: "), "{why}");
    }

    /// One question without an answer leaves the script undecided, so the classes ask no more about
    /// it: an oracle that hangs costs its allowance once, and not once for each finding. The next
    /// script gets its questions again.
    #[cfg(unix)]
    #[test]
    fn a_question_without_an_answer_is_the_last_one_about_its_script() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::asked_about_the_twin;
        use crate::oracle::testing::fake_oracle;
        let script = format!("#!/bin/sh\n{}", "echo 'a\n`b`'\n".repeat(4));
        let port = crate::port_keys(&script, "-", None).expect("port");
        assert_eq!(codes(&port), [2016; 4]);
        let scratch = Scratch::new("one-question");
        let then = r#"echo asked >>"$0.log"; [ -e "$0.answers" ] || exit 3; exit 1"#;
        let runner = fake_oracle(scratch.path(), &asked_about_the_twin(true, then));
        let asked = || {
            let log = std::fs::read_to_string(scratch.path().join("oracle.log"));
            log.expect("the questions").lines().count()
        };
        let decide =
            || decided(&script, "-", None, &port, &[], &runner).map(|classes| ids(&classes));
        for scripts in 1..=2 {
            let why = decide().expect_err("no answer");
            assert!(why.contains("exit 3: "), "{why}");
            assert_eq!(asked(), scripts);
        }
        std::fs::write(scratch.path().join("oracle.answers"), "").expect("let it answer");
        // It confirms the first text alone.
        assert_eq!(decide(), Ok(Vec::new()));
        assert_eq!(asked(), 2 + 4);
    }

    /// The oracle stops at the `!`, and the port's findings after it still count.
    #[test]
    fn a_negation_of_nothing_does_not_hide_other_differences() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n! # negate nothing\necho $1\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [2086]);
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(sanctions(&unrelated, &oracle), [""; 0]);
        let mut shifted = port.clone();
        shifted[0].column += 1;
        assert_eq!(sanctions(&shifted, &oracle), [""; 0]);
        assert_eq!(sanctions(&[], &oracle), [""; 0]);
        let mut noted = oracle;
        noted.insert(0, key(9999));
        assert_eq!(sanctions(&port, &noted), [""; 0]);
    }

    /// A report without findings and an exit status other than 0 is no answer.
    #[cfg(unix)]
    #[test]
    fn the_answer_on_a_twin_needs_the_exit_status_that_fits_it() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        if shell_accepts("! # c", "bash") != Some(true) {
            return;
        }
        let oracle = [key(1072)];
        let sanctions = |test: &str, body: &str| {
            let scratch = Scratch::new(test);
            let shell = Some("bash");
            let itself = on_itself(&scratch, ("! # c", shell), &oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{body}"));
            ids(&sanctioned(
                "! # c",
                "-",
                shell,
                &[],
                &oracle,
                Some(&runner),
            ))
        };
        let report = r#"printf '{"comments":[]}\n'"#;
        assert_eq!(
            sanctions("twin-status-0", report),
            ["upstream-false-parse-error"]
        );
        let failed = format!("{report}; exit 3");
        assert_eq!(sanctions("twin-status-3", &failed), [""; 0]);
    }

    #[test]
    fn a_function_tail_cd_after_a_negation_of_nothing_needs_its_own_class() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n! # negate nothing\n\
                      f() { if true; then cd /missing; echo continued; fi; }\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [2164]);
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
            ["upstream-false-parse-error", "upstream-function-tail-cd"]
        );
        let classes = without(&[&FUNCTION_TAIL_CD]);
        assert!(explain(&classes, script, "-", None, &port, &oracle, Some(&runner)).is_none());
    }

    #[test]
    fn the_twin_of_a_negation_of_nothing_has_the_findings_two_columns_on() {
        let script = "set -e\n! # c\necho $x; ! ; echo \"$x\" $y\n!;true\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        // Both tools say that the last `!` lacks a space.
        let oracle: Vec<_> = port.iter().filter(|k| k.code == 1035).cloned().collect();
        assert_eq!(oracle.len(), 1);
        let twin =
            |port: &[CommentKey]| twin_with_commands(script, "-", shell, port, &oracle, None);
        let (text, keys) = twin(&port).expect("twin");
        assert_eq!(
            text,
            "set -e\n! : # c\necho $x; ! : ; echo \"$x\" $y\n! :;true\n"
        );
        assert_eq!(keys, crate::port_keys(&text, "-", shell).expect("port"));
        assert_eq!(codes(&keys), [2251, 2154, 2086, 2251, 2154, 2086, 2251]);
        let places = |keys: &[CommentKey]| -> Vec<_> {
            let after_the_bang = keys.iter().filter(|k| k.line == 3 && k.code == 2154);
            after_the_bang.map(|k| (k.column, k.end_column)).collect()
        };
        assert_eq!(places(&port), [(6, 8), (24, 26)]);
        assert_eq!(places(&keys), [(6, 8), (26, 28)]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(twin(&unrelated), None);
        let mut shifted = port.clone();
        shifted.last_mut().unwrap().column += 1;
        assert_eq!(twin(&shifted), None);
        // The port reports the missing space alone.
        assert_eq!(
            twin_with_commands(script, "-", shell, &port, &[], None),
            None
        );
        assert_eq!(
            twin_with_commands("! true\n", "-", shell, &[], &[], None),
            None
        );
        // Only bash takes a `!` without a command.
        assert_eq!(
            twin_with_commands("! # c", "-", Some("dash"), &[], &[], None),
            None
        );
    }

    /// The oracle stops at the first `!` and never reaches a later one that lacks its space. It
    /// gives the SC1035 once every other `!` has a command.
    #[test]
    fn a_missing_space_after_a_later_negation_of_nothing_needs_the_oracles_answer_there() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        for (script, places, stop) in [
            ("! # c\n!;true\n", vec![(2, 2)], (1, 6)),
            // Another `!` on the line moves the note in the twin.
            ("! # c\n! ; !;true\n", vec![(2, 6)], (1, 6)),
            // The oracle gives the first note itself, and stops there.
            ("!;true\n! # c\n!;false\n", vec![(1, 2), (3, 2)], (1, 2)),
        ] {
            assert_eq!(shell_accepts(script, "bash"), Some(true), "{script}");
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), vec![1035; places.len()], "{script}");
            let noted: Vec<_> = port.iter().map(|k| (k.line, k.column)).collect();
            assert_eq!(noted, places, "{script}");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let stops: Vec<_> = oracle.iter().filter(|k| k.code == 1072).collect();
            assert_eq!(stops.len(), 1, "{script}");
            assert_eq!((stops[0].line, stops[0].column), stop, "{script}");
            let last = port.last().expect("a note");
            assert!(!oracle.contains(last), "{script}");
            let sanctions = |port: &[CommentKey], runner: Option<&Oracle>| {
                ids(&sanctioned(script, "-", shell, port, &oracle, runner))
            };
            assert_eq!(
                sanctions(&port, Some(&runner)),
                ["upstream-false-parse-error"],
                "{script}"
            );
            // Without the oracle's answer, nothing is established.
            assert_eq!(sanctions(&port, None), [""; 0], "{script}");
            let changes: [fn(&mut Vec<CommentKey>); 7] = [
                |keys| keys.push(key(9999)),
                // Nor may the port lose the note.
                |keys| keys.truncate(keys.len() - 1),
                // The oracle gives the note once.
                |keys| keys.extend(keys.last().cloned()),
                |keys| keys.last_mut().unwrap().column += 1,
                |keys| keys.last_mut().unwrap().end_column += 1,
                |keys| keys.last_mut().unwrap().message.push('!'),
                |keys| keys.last_mut().unwrap().level = "warning".to_string(),
            ];
            for change in changes {
                let mut other = port.clone();
                change(&mut other);
                assert_eq!(sanctions(&other, Some(&runner)), [""; 0], "{script}");
            }
        }
    }

    /// The oracle stops at the carriage return, and says nothing of the `!`.
    #[test]
    fn a_missing_space_that_the_oracle_does_not_reach_may_not_be_lost() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\necho \"${1#\\\r}\"\n!\n";
        let mut port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [1017, 1035]);
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)));
        assert_eq!(classes(&port), ["upstream-false-parse-error"; 2]);
        port.pop();
        assert_eq!(classes(&port), [""; 0]);
    }

    /// The oracle gives the note at its first `!` once, so a port that gives it twice differs.
    #[test]
    fn a_missing_space_that_the_port_gives_twice_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        for script in ["!;true\n", "!;true\n! # c\n"] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), [1035], "{script}");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(oracle.iter().filter(|k| **k == port[0]).count(), 1);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    "-",
                    shell,
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(sanctions(&port), ["upstream-false-parse-error"], "{script}");
            let twice = [port[0].clone(), port[0].clone()];
            assert_eq!(sanctions(&twice), [""; 0], "{script}");
        }
    }

    /// The answer for a later `!` is the oracle's own: the note at that place, from a run whose
    /// exit status fits its report.
    #[cfg(unix)]
    #[test]
    fn a_missing_space_that_the_oracle_does_not_give_at_its_place_is_a_divergence() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let script = "! # c\n!;true\n";
        let shell = Some("bash");
        if shell_accepts(script, "bash") != Some(true) {
            return;
        }
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port), [1035]);
        assert_eq!((port[0].line, port[0].column), (2, 2));
        let stop = CommentKey {
            column: 6,
            end_column: 6,
            ..key(1072)
        };
        // An oracle that gives SC1035 for a file with `!;` in it, at a column, with another
        // finding after it and with an exit status of the test's choice.
        let sanctions_beside = |test: &str, column: i64, status: &str, other: &str| {
            let scratch = Scratch::new(test);
            let body = format!(
                r#"found=0
                printf '{{"comments":['
                for f; do
                  case $f in --*) continue ;; esac
                  case $(cat "$f") in
                    *'!;'*)
                      printf '{{"file":"%s","line":2,"endLine":2,"column":{column},"endColumn":{column},"level":"error","code":1035,"message":"You are missing a required space after the !.","fix":null}}' "$f"
                      printf '{other}' "$f"
                      found=1
                      ;;
                  esac
                done
                printf ']}}\n'
                exit {status}"#
            );
            let oracle = std::slice::from_ref(&stop);
            let itself = on_itself(&scratch, (script, shell), oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{body}"));
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                oracle,
                Some(&runner),
            ))
        };
        let sanctions =
            |test: &str, column: i64, status: &str| sanctions_beside(test, column, status, "");
        assert_eq!(
            sanctions("missing-space-given", 2, "$found"),
            ["upstream-false-parse-error"]
        );
        // What else the oracle finds there, the port must find too. Only its stop does not count.
        let beside = |test: &str, code: i64| {
            let other = format!(
                r#",{{"file":"%s","line":2,"endLine":2,"column":1,"endColumn":2,"level":"error","code":{code},"message":"Another.","fix":null}}"#
            );
            sanctions_beside(test, 2, "$found", &other)
        };
        assert_eq!(
            beside("missing-space-stop", 1072),
            ["upstream-false-parse-error"]
        );
        assert_eq!(beside("missing-space-beside", 2999), [""; 0]);
        // The note is at another place.
        assert_eq!(sanctions("missing-space-moved", 3, "$found"), [""; 0]);
        // A report with findings and the exit status 0 is no answer.
        assert_eq!(sanctions("missing-space-status", 2, "0"), [""; 0]);
        // The oracle gives no note for the `!`.
        let scratch = Scratch::new("missing-space-absent");
        let runner = fake_oracle(scratch.path(), r#"printf '{"comments":[]}\n'"#);
        let oracle = std::slice::from_ref(&stop);
        assert!(sanctioned(script, "-", shell, &port, oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_keyword_over_lines_needs_the_oracles_answer_for_one_line() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, classes) in [
            (
                "#!/bin/bash\ni\\\nf true; th\\\nen echo $1; fi\n",
                vec!["split-keyword"],
            ),
            // ShellCheck finds no error in the syntax here, only commands with odd names.
            (
                "#!/bin/sh\ni\\\nf true; th\\\nen echo $1; f\\\ni\n",
                vec!["split-keyword"],
            ),
            // SC2034 has the span of the keyword.
            (
                "#!/bin/bash\nfo\\\nr x in $1; do echo a; done\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/bash\nif true; then echo $1; fi\\\n; echo b\n",
                vec!["split-keyword"],
            ),
            // SC2034 has the span of a word that is no keyword, with the line continuation behind it.
            (
                "#!/bin/bash\ni\\\nf read -r if\\\n ; then echo; fi\n",
                vec!["split-keyword"],
            ),
            // The letters after the first `fi` and in the list are no keywords.
            (
                "#!/bin/bash\ni\\\nf true; then echo $1; fi # i\\\nf $x\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/bash\nfor x in $1 d\\\no; do i\\\nf a; then b; fi; done\n",
                vec!["split-keyword"],
            ),
            // The `cd` is a difference of its own.
            (
                "#!/bin/bash\nf() {\n  i\\\nf true; then (cd $1; echo); fi\n}\nf\n",
                vec!["split-keyword", "upstream-function-tail-cd"],
            ),
            // ShellCheck stops at the `}`.
            (
                "#!/bin/bash\nco\\\nproc { echo $1; }\n",
                vec!["split-keyword"],
            ),
            // The word `function#tag` is no keyword, and stays as it is.
            (
                "#!/bin/bash\nfunction\\\n#tag $1\ni\\\nf true; then echo; fi\n",
                vec!["split-keyword"],
            ),
            // ShellCheck accepts these, and the shell stops as at the script on one line.
            (
                "#!/bin/bash\nwhile a; do b; d\\\none; done\n",
                vec!["split-keyword"],
            ),
            (
                "#!/bin/sh\nif a; then b; e\\\nlif c; fi\n",
                vec!["split-keyword"],
            ),
            ("#!/bin/sh\necho $1; d\\\none\n", vec!["split-keyword"]),
            // ShellCheck refuses the shell, with the keyword in one piece as well.
            (
                "#!/bin/zsh\ni\\\nf true; then echo $undefined; fi\n",
                vec!["split-keyword", "added-dialect"],
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, &oracle, runner))
            };
            assert_eq!(sanctions(&port, Some(&runner)), classes, "{script}");
            assert_eq!(sanctions(&port, None), [""; 0], "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, Some(&runner)), [""; 0], "{script}");
            let mut shifted = port;
            shifted[0].column += 1;
            assert_eq!(sanctions(&shifted, Some(&runner)), [""; 0], "{script}");
        }
    }

    /// The comment ends with its line, so the script has the command `f $x`.
    #[test]
    fn a_missed_finding_after_a_comment_is_no_keyword_over_lines() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\ntrue # i\\\nf $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(port, oracle);
        assert!(codes(&port).contains(&2086));
        let missed: Vec<_> = port.into_iter().filter(|k| k.code != 2086).collect();
        let classes = sanctioned(script, "-", None, &missed, &oracle, Some(&runner));
        assert_eq!(ids(&classes), [""; 0]);
    }

    #[test]
    fn a_keyword_over_lines_that_is_an_argument_explains_nothing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\necho i\\\nf\nENGINE=podman; trap \"$ENGINE rm\" EXIT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&classes), ["stable-trap-variables"]);
    }

    /// Both tools read an `if` here, and the shell reads the word `if#tag`. A space in between gives
    /// another script.
    #[test]
    fn a_keyword_that_a_hash_follows_over_lines_has_no_twin() {
        let twin = |script: &str| twin_with_whole_keywords(script, "-", Some("bash"));
        let split = "i\\\nf a; then b; fi";
        assert!(twin(split).is_some());
        for joined in ["if\\\n#tag\na; then b; fi", "if a; then b; fi\\\n#tag\n"] {
            assert_eq!(twin(&format!("{joined}\n{split}")), None, "{joined:?}");
        }
        // `function` is no keyword there, and nothing is added to it.
        let (script, _) = twin(&format!("function\\\n#tag\n{split}")).expect("a twin");
        assert!(script.starts_with("function\\\n#tag\nif "), "{script:?}");
    }

    /// The shell runs an assignment to the operand of the script. A fixed one says nothing of
    /// `1 ? 5 = 4 : 6`.
    #[test]
    fn the_probe_of_an_assignment_has_the_operand_of_the_script() {
        let probes = |shell: &str, operand: &str| {
            let script = format!(": \"$((1 ? {operand} = 4 : 5))\"\n");
            let found = spellings(&script, "-", Some(shell)).expect("the port reads it");
            found.into_iter().map(|s| s.probe).collect::<Vec<_>>()
        };
        let runs = |shell: &str, probe: &str| crate::shells::shell_parses(shell, &[], probe);
        for (shells, operand, tried) in [
            (["bash", "dash"].as_slice(), "a", &["a"][..]),
            (&["bash", "dash"], "${x}b", &["${n}b"]),
            (&["bash", "dash"], "a = b", &["a", "b"]),
            (&["bash", "dash"], "${x:-$y}", &["${n}"]),
            (&["bash", "dash"], "${?:+a}", &["${n}"]),
            (&["bash", "dash"], "${#:+a}", &["${n}"]),
            (&["bash", "dash"], "$!a", &["${!}a"]),
            (&["bash"], "\" a\"", &["\" a\""]),
            (&["bash", "dash"], "UID", &["a"]),
            (&["bash"], "\"PPID\"", &["\"a\""]),
            (&["bash"], "BASH_VERSINFO[0]", &["a[1]"]),
            (&["bash"], "a[x]", &["a[1]"]),
            (&["bash"], "${x}b[x]", &["${n}b[1]"]),
            (&["bash"], "\"a$x\"", &["\"a${n}\""]),
            (&["bash"], "3, a", &["a"]),
        ] {
            for shell in shells {
                let found = probes(shell, operand);
                let [probe, ..] = found.as_slice() else {
                    panic!("{shell}: {operand}");
                };
                for tried in tried {
                    assert!(probe.contains(&format!("{tried} = 2 : 4")), "{probe}");
                }
                assert_ne!(runs(shell, probe), Some(false), "{shell}: {probe}");
            }
        }
        // The port has an error for these in a `?:`. Outside of one it reads them as ShellCheck does.
        for (operand, is_tried) in [
            ("(2 + 3)", false),
            ("a + b", false),
            ("$#", false),
            ("${#a}", false),
            ("${#?}", false),
            ("$!", true),
            ("5", true),
        ] {
            let script = format!(": \"$(({operand} = 4))\"\n");
            let parsed = rshellcheck_core::parser::parse_script_with("-", &script, true, None);
            let mut probe = None;
            parsed.root.expect("a tree").visit_preorder(&mut |token| {
                use rshellcheck_core::ast::InnerToken;
                if matches!(&*token.inner, InnerToken::TA_Assignment { .. }) {
                    probe = probe_of_the_middle(std::slice::from_ref(token));
                }
            });
            assert_eq!(probe.is_some(), is_tried, "{operand}");
            for (shell, probe) in ["bash", "dash"].into_iter().zip(probe.iter().cycle()) {
                assert_ne!(runs(shell, probe), Some(true), "{shell}: {probe}");
            }
        }
    }

    /// The parser reads `1 ? operand = 4 : 5` where the shell runs it, and stops where the shell
    /// does. The shells give the answers here, so the list of operands holds none.
    #[test]
    fn an_assignment_in_the_middle_is_read_where_the_shell_runs_it() {
        for operand in [
            "a",
            "\" a\"",
            "\" \"a",
            "\" \"$n",
            "\" $n\"",
            "\"  \"\" a\"",
            "\"\ta\"",
            "\"\na\"",
            "\"\\ta\"",
            "\" \"",
            "\" 1\"",
            "\" \"1",
            "$\" a\"",
            "\" ${n}\"",
            "\"\"a",
            "$!a",
            "$!\" a\"",
            "$(echo \" a\")",
            "${?:+a}",
            "${$:+a}",
            "${#:+a}",
            "${#:+ a}",
            "${#+a}",
            "${##}",
            "${#?}",
            "${#1}",
            "${#@}",
            "${#a}",
            "$#a",
            "(a)",
            "2",
            "${!:-a}",
            "\"${?:+a}\"",
            "\" ${?:+a}\"",
            "${?}",
            "${?#0}a",
            "${*:-a}",
            "\\ a",
            "\" \"$#",
            "\" \"`echo a`",
        ] {
            for shell in ["bash", "dash"] {
                let script = format!("n=a; [ \"$((1 ? {operand} = 4 : 5))\" = 4 ]\n");
                let keys = crate::port_keys(&script, "-", Some(shell)).expect("port");
                let is_read = !keys.iter().any(|key| [1072, 1102].contains(&key.code));
                if let Some(runs) = crate::shells::shell_parses(shell, &[], &script) {
                    assert_eq!(is_read, runs, "{shell}: {operand:?}");
                }
            }
        }
    }

    #[test]
    fn a_twin_with_whole_keywords_keeps_what_follows_in_place() {
        let twin_of = |script: &str| twin_with_whole_keywords(script, "-", Some("bash"));
        let twin = |script: &str| twin_of(script).map(|(twin, _)| twin);
        assert_eq!(
            twin("é; i\\\nf a; t\\\nhe\\\nn(b); fi\\\n; c").as_deref(),
            Some("é; if \\\n  a; then \\\n  \\\n (b); fi \\\n; c")
        );
        assert_eq!(
            twin("a \"$(i\\\nf a; then b; fi)\"").as_deref(),
            Some("a \"$(if \\\n  a; then b; fi)\"")
        );
        // The shell stops at the word.
        assert_eq!(twin("a; d\\\none").as_deref(), Some("a; done \\\n   "));
        assert_eq!(
            twin("for x in a; do\\\nne").as_deref(),
            Some("for x in a; done \\\n  ")
        );
        for script in [
            "if a; then b; fi",
            "fi\\\nle",
            "xi\\\nf",
            "x\\\ni\\\nf",
            "i\\\\\nf",
            // Only text, or a word.
            "a # i\\\nf b",
            "a 'b i\\\nf '",
            "a $'b i\\\nf '",
            "a \"b i\\\nf \"",
            "a <<'E'\ni\\\nf\nE\n",
            "a <<E\ni\\\nf\nE\n",
            "a i\\\nf",
            "for x in a d\\\no; do b; done",
            "a; d\\\none\\\nx",
            "trap 'a; d\\\none' EXIT",
        ] {
            assert_eq!(twin(script), None, "{script:?}");
        }
        let (_, keywords) = twin_of("a;fo\\\nr x").expect("a twin");
        assert_eq!(
            keywords,
            [SplitKeyword {
                start: (1, 3),
                end: (2, 2),
                end_in_the_twin: (1, 6),
            }]
        );
    }

    /// ShellCheck takes `#` in a name before `()`, and stops at it after `function`.
    #[test]
    fn a_hash_in_the_name_after_function_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\nfunction a#b {\n  echo\n}\na#b\n",
            // ShellCheck reads the `((` as the function's body and stops at the `}`.
            "#!/bin/bash\nfunction a#b {\n  ((x=1))\n}\necho $x\n",
            // SC2120 names the function.
            "#!/bin/bash\nfunction a#b { echo \"$1\"; }\na#b\n",
            // Both tools stop at the assignment to `$n[i]`.
            "#!/bin/bash\nfunction a#b {\n  echo\n}\n(($n[i]=(1>2?1:2)+1))\n",
            // The `cd` is a difference of its own.
            "#!/bin/bash\nfunction a#b {\n  (cd /missing; echo)\n}\na#b\n",
            // Both tools report the carriage return behind the name.
            "#!/bin/bash\r\nfunction a#b {\r\n  echo\r\n}\r\na#b\r\n",
            // The file ends in the comment, and the error is at its end.
            "#!/bin/bash\nfunction f#(){ e;}",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let classes = ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner),
            ));
            assert_eq!(classes[0], "upstream-false-parse-error", "{script}");
            assert_eq!(
                classes.contains(&"upstream-function-tail-cd"),
                script.contains("cd"),
                "{script}"
            );
            let mut extra = port;
            extra.push(key(9999));
            assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
            extra.pop();
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            let mut shifted = oracle;
            shifted[0].column += 1;
            for oracle in [unrelated, shifted] {
                assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
            }
        }
    }

    /// The oracle's own report with an exit status that does not fit it is no answer. Each class
    /// that asks about a changed script needs one.
    #[cfg(unix)]
    #[test]
    fn no_class_takes_an_answer_with_an_exit_status_that_does_not_fit() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let binary = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.cache/shellcheck-oracle")
            .canonicalize();
        let binary = std::env::var("CONFORMANCE_ORACLE")
            .unwrap_or_else(|_| binary.expect("the oracle").display().to_string());
        for (script, class) in [
            (
                "#!/bin/bash\nfunction f#(){ e;}",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\nfunction f#a { e; }\nf#a\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\ncat <<'a'b $1\nx\nab\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\necho '`printf é\n`' $1\n",
                "backticks-over-lines",
            ),
            ("#!/bin/bash\né=1\necho \"$é\"\n", "letters-outside-ascii"),
            ("#!/bin/bash\n@test { echo; }\n", "bats-test-without-name"),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions =
                |runner: &Oracle| ids(&sanctioned(script, "-", None, &port, &oracle, Some(runner)));
            assert_eq!(sanctions(&runner), [class], "{script}");
            for (name, end) in [
                ("wrong-0", "exit 0"),
                ("wrong-2", "exit 2"),
                ("killed", "kill -9 $$"),
            ] {
                let scratch = Scratch::new(name);
                let fake = fake_oracle(scratch.path(), &format!("'{binary}' \"$@\"; {end}"));
                assert_eq!(sanctions(&fake), [""; 0], "{script}: {end}");
            }
        }
    }

    #[test]
    fn a_hash_in_a_function_name_keeps_the_dialect_of_the_file_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "function a#b { echo $1; }\na#b\n";
        for filename in ["a.bash", "a.ksh"] {
            let port = crate::port_keys(script, filename, None).expect("port");
            let oracle = oracle_on_a_twin(&runner, script, filename, None).expect("oracle");
            assert_ne!(port, oracle);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    filename,
                    None,
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(sanctions(&port), ["upstream-false-parse-error"]);
            for port in changed(&port, &[2086]) {
                assert_eq!(sanctions(&port), [""; 0]);
            }
        }
    }

    #[test]
    fn a_name_with_a_hash_in_a_comment_explains_nothing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n# function a#b\nENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\n";
        let port = crate::port_keys(script, "-", None).expect("port");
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
            ["stable-trap-variables"]
        );
    }

    #[test]
    fn a_hash_counts_only_inside_the_name_after_function() {
        let names = |script: &'static str| -> Vec<&str> {
            names_with_a_hash(script)
                .into_iter()
                .map(|name| &script[name])
                .collect()
        };
        assert_eq!(
            names("é function  a#b() { c#d; }\nfunction e {\n#f\n}\nfunction \ta#g\n"),
            ["a#b", "a#g"]
        );
        assert_eq!(names("function #a\nfunction"), Vec::<&str>::new());
    }

    /// Whether the port finds the same in a script with a misread here-document word and in its twin.
    /// The port agrees with upstream on the twin, so it stands in for the oracle here.
    fn has_its_findings_on_the_twin(
        script: &str,
        shell: Option<&str>,
        port: &[CommentKey],
        oracle: &[CommentKey],
    ) -> bool {
        here_document_end(script, "-", shell, port, oracle).is_some_and(|(twin, joins)| {
            let keys = crate::port_keys(&twin, "-", shell).expect("port");
            let moved = keys.into_iter().map(|key| in_the_script(key, &joins));
            moved.eq(port.iter().cloned())
        })
    }

    /// The port's and the oracle's findings, and the classes for a changed pair of them.
    fn assert_only_the_exact_findings_are_sanctioned(runner: &Oracle, shell: &str, script: &str) {
        let port = crate::port_keys(script, "-", Some(shell)).expect("port");
        let (comments, _) = runner.check_one(script, Some(shell)).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_ne!(port, oracle, "{shell}: {script}");
        assert!(!codes(&port).contains(&1072), "{shell}: {script}");
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
            ids(&sanctioned(script, "-", Some(shell), port, oracle, runner))
        };
        assert_eq!(
            sanctions(&port, &oracle, Some(runner)),
            ["upstream-false-parse-error"],
            "{shell}: {script}"
        );
        assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
        let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
        let changed = [
            (unrelated(&port), oracle.clone()),
            (port.clone(), unrelated(&oracle)),
        ];
        for (port, oracle) in changed {
            assert_eq!(sanctions(&port, &oracle, Some(runner)), [""; 0], "{script}");
        }
        for index in 0..port.len() {
            let mut shifted = port.clone();
            shifted[index].column += 1;
            assert_eq!(
                sanctions(&shifted, &oracle, Some(runner)),
                [""; 0],
                "{script}"
            );
        }
    }

    /// The oracle answers for `f() { if ..; fi; }`. `$x` stands behind each place that has another
    /// text there, and SC2120 spans the whole function.
    #[test]
    fn a_function_body_without_braces_needs_the_oracles_answer_with_them() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "f() if true; then echo $1; fi; f; echo $x\n",
            "f() while false; do echo $1; done >$x; f; echo $x\n",
            "f()\nuntil true; do echo $x; done; f; echo $x\n",
            "\tf() for i in $1; do\n\techo $i; done; f; echo $x\n",
            "f() case $1 in a) echo $x ;; esac; f a; echo $x\n",
            "f() for i in 1; do echo $i; done # done\necho $x\n",
            "f() case $1 in a) echo $x ;; esac \\\n >$x # comment\nf; echo $x\n",
            "f() if g() while $a; do echo $x; done; then echo $x; fi; f; echo $x\n",
            "f() for i in $1; do f \"$i\"; done; f a; echo $x\n",
            "f() if [ $? = 0 ]; then echo $1; fi; f a; echo $x\n",
            // SC2095 spans the space before the `<`, and what a line continuation puts there.
            "f() while read -r x; do ssh h \"$x\"; done < $1; f a\n",
            "f() while read -r x; do ssh h \"$x\"; done 2> $1; f a\n",
            "f() while read -r x; do ssh h \"$x\"; done \\\n  < $1; f a\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
        for script in [
            "f() [[ $1 == $x ]]; f a; echo $x\n",
            "function f [[ $1 == $x ]]; f a; echo $x\n",
            "f() for ((i = 0; i < $1; i++)); do echo $i; done; f a; echo $x\n",
            "f() select i in $1; do echo $x; done; f a; echo $x\n",
            "f() for i in $1; { echo $x; } # comment\nf a; echo $x\n",
            "f() (( $1 > x )) # comment\nf; echo $x\n",
            "function f (( $1 > x )); f 1; echo $x\n",
            "function f(( $1 > x )); f 1; echo $x\n",
            // The oracle has advice for each of these beside its refusal.
            "f() (( (1 + 2) * 3 > $1 )); f 1; echo $x\n",
            "f() (( $1 * (1 + 2) )); f 1; echo $x\n",
            "f() (( $1 << 2 )); f 1; echo $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
    }

    /// Bash runs each of these and then reads an extended glob.
    const STARTS_WITH_EXTGLOB: &[&str] = &[
        "shopt -s extglob\n",
        "#!/usr/bin/env bash\n# \u{e9} \\\n\nx=1\ny=\"$IFS\"\nz=\"a b\"\nset -E\nset -euo pipefail\n shopt -s nullglob extglob \n",
        "#!/bin/bash -eu\nshopt -u nullglob\nshopt -s extglob\n",
        // None of these can switch the option off.
        "shopt -s extglob\nset -n\n",
        "shopt -s extglob\necho noexec; shopt -s expand_aliases\n",
        "shopt -s extglob\neval \"$x=( \\\"\\${y[@]}\\\" )\"; eval \"y+=($x)\"\n",
        "shopt -s extglob\neval \"$x=(\\${$y[@]+\\\"\\${$y[@]}\\\"})\"; eval 'z=\"a; b\"'\n",
        "shopt -s extglob\ntrap g ERR; trap - ERR; trap : DEBUG\n",
    ];

    /// Bash accepts an extended glob behind each of these too. The rule is stricter, because more
    /// commands above the option can stop bash than a list can name.
    const STARTS_WITH_UNPROVEN_EXTGLOB: &[&str] = &[
        "echo; shopt -s nullglob extglob; echo\n\n",
        "if :; then\n  shopt -s nullglob\nfi\nshopt -s extglob\n",
        "shopt -s \\\nextglob\n",
        "trap 'echo \"$x\"' EXIT\nshopt -s extglob\n",
        "shopt -s extglob || exit 1\n",
        "shopt -s extglob; echo\n",
        "shopt -s extglob # comment\n",
        "# a\r\nshopt -s extglob\n",
        "echo extglob\nshopt -s extglob\n",
        "x=1\ny=\"$x\"\nshopt -s extglob\n",
    ];

    /// Bash refuses these where it runs them, or an extended glob behind them, or may do so.
    const STARTS_WITHOUT_EXTGLOB: &[&str] = &[
        "shopt -s extglob; ",
        "g() { shopt -s extglob; }\n",
        "if :; then shopt -s extglob; fi\n",
        "false && shopt -s extglob\n",
        "(shopt -s extglob)\n",
        "shopt -s extglob | cat\n",
        "shopt -s extglob &\n",
        "! shopt -s extglob\n",
        "shopt -s extglob </nonexistent\n",
        "shopt -s -o extglob\n",
        "shopt -s extglob\nshopt -u extglob\n",
        "shopt -s extglob\nbuiltin shopt -u extglob\n",
        "o=extglob\nshopt -s extglob\nshopt -u \"$o\"\n",
        "shopt() { :; }\nshopt -s extglob\n",
        "echo !(b)\nshopt -s extglob\n",
        // The next line goes with the one that has the option.
        "shopt -s extglob; \\\n",
        "shopt -s extglob; \\\n: \\\n; ",
        "shopt -s extglob;\\\n",
        "shopt -s extglob; echo \\\\; \\\n",
        "shopt -s extglob; f() { :; }; \\\n",
        "shopt -s extglob; \\\0\n",
        "shopt -s extglob\r\n",
        "shopt -s extglob; echo $(\n:); ",
        "shopt -s extglob; echo '\n'; ",
        "shopt -s extglob; echo \"\\\n\"; ",
        "shopt -s extglob; {\n:; }; ",
        "shopt -s extglob; : &&\n",
        // Bash reads these before it runs the option, and `-n` does not.
        "cat <<E; shopt -s extglob\n$(echo !(b))\nE\n",
        "cat <<E; shopt -s extglob\n`echo !(b)`\nE\n",
        "echo `echo !(b)`\nshopt -s extglob\n",
        "[[ a == $(echo !(b)) ]]\nshopt -s extglob\n",
        "[[ a == <(echo !(b)) ]]; shopt -s extglob\n",
        "[[ a == <(echo !(b)) ]]\nshopt -s extglob\n",
        "[[ a == !(<(echo !(b))) ]]\nshopt -s extglob\n",
        "cat <<E; shopt -s extglob\n${x:-<(echo !(b))}\nE\n",
        "cat <<E; shopt -s extglob\n${x:-`echo !(b)`}\nE\n",
        "cat <<E; shopt -s extglob\n${x:-$(echo !(b))}\nE\n",
        "cat <<E\n${x:-<(echo !(b))}\nE\nshopt -s extglob\n",
        "[[ a == $([ a = @(b) ]) ]]\nshopt -s extglob\n",
        // The parser reads these characters as a space, or as nothing.
        "shopt\u{a0}-s extglob\n",
        "shopt -s\u{a0}extglob\n",
        "shopt -s extglob\u{a0}\n",
        "\u{a0}shopt -s extglob\n",
        "\u{feff}shopt -s extglob\n",
        "shopt\u{2003}-s extglob\n",
        "shopt -s extglob\nsho\0pt -u ext\0glob\n",
        // Bash is still in the here document at the option.
        "cat <<E\r\nE\nshopt -s extglob\nE\r\n",
        "cat <<E\u{a0}\nE\nshopt -s extglob\nE\u{a0}\n",
        // An error in the first command drops the rest of its line.
        "echo ${x!}; shopt -s extglob\n",
        "echo $((1/0)); shopt -s extglob\n",
        "echo $((1/0)); \\\nshopt -s extglob\n",
        "x=$((1/0)) \\\n; shopt -s extglob\n",
        "UID=0; shopt -s extglob\n",
        "a[-1]=1; shopt -s extglob\n",
        ": <<E; shopt -s extglob\n$((1/0))\nE\n",
        ": <<E; shopt -s extglob\n${x!}\nE\n",
        ": {UID}<<E; shopt -s extglob\nE\n",
        "shopt -s failglob; echo *.nosuch; shopt -s extglob\n",
        "test -v 'a[1/0]'; shopt -s extglob\n",
        "echo() { x=$((1/0)); }; echo; shopt -s extglob\n",
        "echo() { x=$((1/0)); }\necho; shopt -s extglob\n",
        "if :; then\n  x=$((1/0)); fi; shopt -s extglob\n",
        // Bash does not run the option, or something else switches it off.
        "enable -n shopt\nshopt -s extglob\n",
        "enable -n sho\"pt\"\nshopt -s extglob\n",
        "shopt -s expand_aliases\nalias shopt=:\nshopt -s extglob\n",
        "x=pt\nshopt -s expand_aliases\nalias \"sho$x=:\"\nshopt -s extglob\n",
        "shopt -s extdebug\ntrap false DEBUG\nshopt -s extglob\n",
        "shopt -s extglob\neval \"shopt -u extglob\"\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\neval \"sho$x$y\"\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\ntrap \"sho$x$y\" DEBUG\n:\n",
        "x=shopt\nshopt -s extglob\n$x -u extglob\n",
        "shopt -s extglob\ntrap 'shopt -u extglob' debug\n:\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\ntrap 'eval sho$x$y' DEBUG\n:\n",
        "shopt -s extglob\neval \"x=1; shopt -u extglob\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1; sho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval 'x=1;' \"sho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1\nsho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1 sho$x -u ext$y\"\n",
        "eval 'x=1; set -n'\nshopt -s extglob\n",
        "eval 'x=1;' 'set -n'\nshopt -s extglob\n",
        "x='1; set -n'\neval \"y=$x\"\nshopt -s extglob\n",
        "x=eval\n$x 'set -n'\nshopt -s extglob\n",
        "x=set\n$x -n\nshopt -s extglob\n",
        "x=set\nbuiltin $x -n\nshopt -s extglob\n",
        "trap 'set -n' ERR\nfalse\nshopt -s extglob\n",
        "trap 'set -n' USR1\nkill -USR1 $$\nshopt -s extglob\n",
        "mapfile -c 1 -C 'set -n; :' a <<< b\nshopt -s extglob\n",
        "a=pt\nenable -n sho$a\nshopt -s extglob\n",
        "x=set\nbuiltin -- $x -n\nshopt -s extglob\n",
        "set -o posix\nalias dry='set -n'\ndry\nshopt -s extglob\n",
        "x=pt\nPOSIXLY_CORRECT=1\nalias \"sho$x=:\"\nshopt -s extglob\n",
        "set -o posix\nBASH_ALIASES[shopt]=:\nshopt -s extglob\n",
        "shopt -s failglob\necho x ['file']; shopt -s extglob\n",
        "HOME=-n\nset ~\nshopt -s extglob\n",
        "set -o history\nhistory -s 'set -n'\nfc -s\nshopt -s extglob\n",
        "#!/usr/bin/env -S bash -o noexec\nshopt -s extglob\n",
        "set -eo noexec\nshopt -s extglob\n",
        "BASH_COMPAT=31\nshopt -s extglob\n",
        "set -u\nx=\"$definitely_unset_237\"\nshopt -s extglob\n",
        "#!/bin/bash -u\nx=\"$IFSx\"\nshopt -s extglob\n",
        "set -e\nUID=0\nshopt -s extglob\n",
        "set -e\nEUID=0\nshopt -s extglob\n",
        "set -e\nPPID=1\nshopt -s extglob\n",
        "set -e\nSHELLOPTS=x\nshopt -s extglob\n",
        "shopt -s extglob\no=ext\nshopt -u \"${o}glob\"\n",
        "shopt -s extglob\ng() { builtin shopt -u ${1}glob; }\ng ext\n",
        "shopt -s extglob\nshopt -u ext{glob,quote}\n",
        "shopt -s extglob\nshopt -u $'ext\\x67lob'\n",
        "shopt -s extglob\nx=shopt o=ext\n$x -u ${o}glob\n",
        "shopt -s extglob\n$'sho\\x70t' -u $'ext\\x67lob'\n",
        "shopt -s extglob\nset -eo posix\n",
        "x=1; set -n\nshopt -s extglob\n",
        "x=\"$(set -n)\" set -n\nshopt -s extglob\n",
        "shopt -s extglob\nshopt -s expand_aliases\nalias f='f -x'\n",
        "shopt -s extglob\nset -o posix\nalias f='f -x'\n",
        "shopt -s extglob\necho hi\u{a0}# done; shopt -u extglob\n",
        "shopt -s extglob\ntrap 'sho\\pt -u ext\\glob' DEBUG\n:\n",
        "shopt -s extglob\ny='1; sho\\pt -u ext\\glob'\neval \"x=$y\"\n",
        "shopt -s extglob\nc='SHOPT -u EXTGLOB'\n${c,,}\n",
        "set -n\nshopt -s extglob\n",
        "set -en\nshopt -s extglob\n",
        "builtin set -o noexec\nshopt -s extglob\n",
        "set -o \"no\"exec\nshopt -s extglob\n",
        "x=-n\nset $x\nshopt -s extglob\n",
        "shopt -so noexec\nshopt -s extglob\n",
        "#!/bin/bash -n\nshopt -s extglob\n",
    ];

    /// The oracle reads the rest of each of these too, and so does the port.
    #[test]
    fn a_function_body_without_braces_explains_no_script_that_the_shell_refuses() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let sanctions = |shell: &str, script: &str| {
            let port = crate::port_keys(script, "-", Some(shell)).expect("port");
            let (comments, _) = runner.check_one(script, Some(shell)).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(!codes(&port).contains(&1072), "{shell}: {script}");
            assert!(codes(&oracle).contains(&1072), "{shell}: {script}");
            let shell = Some(shell);
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                &oracle,
                Some(&runner),
            ))
        };
        let script = "f() if true; then function g { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), ["upstream-false-parse-error"]);
        assert_eq!(sanctions("dash", script), [""; 0]);
        assert_eq!(sanctions("sh", script), [""; 0]);
        // Dash reads this up to the `{` of the loop, and refuses it there.
        let script = "f() if true; then for i in 1; { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), ["upstream-false-parse-error"]);
        for shell in ["dash", "sh"] {
            assert_a_later_stop(&runner, shell, script, (1, 31));
        }
        let script = "f() if true; then coproc g() { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), [""; 0]);
        // `-n` accepts the last one only with the option.
        let script = "f() if true; then echo !(a); fi\n";
        assert_eq!(sanctions("bash", script), [""; 0]);
        for start in STARTS_WITH_EXTGLOB {
            let script = format!("{start}{script}");
            let expected = ["upstream-false-parse-error"];
            assert_eq!(sanctions("bash", &script), expected, "{start}");
        }
        for start in STARTS_WITHOUT_EXTGLOB
            .iter()
            .chain(STARTS_WITH_UNPROVEN_EXTGLOB)
        {
            let script = format!("{start}{script}");
            assert_eq!(sanctions("bash", &script), [""; 0], "{start}");
        }
        let alias = "alias f='f -x'\nf() if true; then :; fi\n";
        for script in [
            format!("{script}shopt -s extglob\n"),
            format!("shopt -s extglob; cat <<E; \\\n{script}E\n"),
            format!("shopt -s expand_aliases\n{alias}"),
            format!("set -o posix\n{alias}"),
        ] {
            assert_eq!(sanctions("bash", &script), [""; 0], "{script}");
        }
    }

    /// The oracle answers for `command [ $a $o 0 ]`.
    #[test]
    fn an_operator_from_an_expansion_needs_the_oracles_answer_for_a_command() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if [ $a $o 0 ]; then echo $x; fi\n",
            "[ ! -$o \"$a\" ] || echo $x\n",
            "[ \"$(v)\" \"$@\" ]; echo $x\n",
            "[ $o /bin ]; echo $x\n",
            "\t[ $a $o $( [ $b $o 1 ]; echo $x ) ]; echo $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
    }

    /// The oracle refuses most of these, and reads `[ 1>2 ]` as a comparison. It answers for
    /// `[ $a -gt 0 ] 2>/dev/null` and `[ x ]`.
    #[test]
    fn a_redirection_in_a_test_needs_the_oracles_answer_for_one_behind_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if [ $1 -gt 0 2>/dev/null ]; then echo $x; fi\n",
            "[ \"$1\" -gt 0 2>é$f ]; echo $x\n",
            "[ 2>/dev/null \"$1\" -gt 0 ]; echo $x\n",
            "[ \"$1\" >>$f -gt 0 2>&1 ]; echo $x\n",
            "\t[ $1 -gt 0 2>$f ] && [ $1 -le 9 2>$g ] >$h; echo $x\n",
            "[ -n \"$( [ $1 -gt 0 2>$f ]; echo $x )\" 2>$g ]; echo $x\n",
            "[ 1>2 ]; echo $x\n",
            "[ ! ]; echo $x\n",
            "[ '!' ]; echo $x\n",
            "[ \\! ]; echo $x\n",
            "[ ! 2>/dev/null ]; echo $x\n",
            "[ ! >/dev/null 2>&1 ]; echo $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
        // `]` is no file that a redirection of a test names. Both tools blame the same place.
        for script in ["[-x f<]", "[ -x f <]", "[ -x f 2>]", "[ $1 -gt 0 2> ]"] {
            let shell = Some("busybox");
            let port = crate::port_keys(script, "-", shell).expect("port");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
        }
    }

    /// The oracle answers for `false  1 2>/dev/null  ; exit 1`.
    #[test]
    fn a_return_that_fails_needs_the_oracles_answer_for_false() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let ids_of = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        for script in [
            "#!/bin/bash\nif [ $1 ]; then\n\treturn 1 2>/dev/null || exit 1\nfi\necho $x\n",
            "#!/bin/bash\n{ return 1 2>/dev/null; } || builtin exit 1\necho $x\n",
            "#!/bin/bash\nif [ $1 ]; then return; echo $x; fi\n",
            "# shellcheck shell=bash\nbuiltin return 1 2>/dev/null || echo $x\n",
            "#!/bin/bash\nreturn 0 && echo never\necho $x\n",
            "#!/bin/bash\nreturn 256\necho $x\n",
            "#!/bin/bash\nreturn ?()\necho $x\n",
            "#!/bin/bash\nf() { echo; }\nif [ $1 ]; then return 1 || exit 1; fi\nexit\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(
                ids_of(script, &port, &oracle),
                ["return-outside-a-function"],
                "{script}"
            );
            for index in 0..port.len() {
                let mut shifted = port.clone();
                shifted[index].column += 1;
                assert_eq!(ids_of(script, &shifted, &oracle), [""; 0], "{script}");
            }
            let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
            assert_eq!(ids_of(script, &unrelated(&port), &oracle), [""; 0]);
            assert_eq!(ids_of(script, &port, &unrelated(&oracle)), [""; 0]);
        }
        // In a function, in another shell and after `exit`, the oracle is right.
        for script in [
            "#!/bin/bash\nf() { return 1 || exit 1; }; f\n",
            "#!/bin/dash\nreturn 1 2>/dev/null || exit 1\n",
            "#!/bin/bash\nexit 1; echo $x\n",
        ] {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let port: Vec<_> = oracle.iter().filter(|k| k.code != 2317).cloned().collect();
            assert_ne!(port, oracle, "{script}");
            assert_eq!(ids_of(script, &port, &oracle), [""; 0], "{script}");
        }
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

    /// The oracle refuses some of these and reads the others as subshells. It answers for
    /// `${n}_list$((i))`, `""a${n}` and `a ? (b = 1) : c`.
    #[test]
    fn arithmetic_that_the_oracle_misreads_needs_its_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "n=$1; ((${n}_list[x]=(i>=2?i:3)+1)); echo $x\n",
            "n=$1; ((${n}_list[$(echo $x) + 1]=$(echo $x))); echo $x\n",
            "n=$1; (( a${n} = x )); echo $x\n",
            "n=$1; echo $((a${n}[x] + x)) $x\n",
            "a=$1; echo $((a ? 3, b = x : x)) $b $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        for script in [
            "a=$1; echo $((a ? b = $(echo $x) : $(echo $x))) $b $x\n",
            "a=$1; echo $((a ? a ? b = x : x : (1))) $b $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
    }

    /// The oracle answers for `[[ $a == \]]b ]]` and `[[ ""-foo == $a ]]`.
    #[test]
    fn a_word_of_a_test_that_the_oracle_misreads_needs_its_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "a=$1; [[ $a == ]]b ]]; echo $x\n",
            "a=$1; [[ $a != ]b && ! ]]\"$a\" == $(echo $x) ]]; echo $x\n",
            "a=$1; if [[ -n ]]b || ]]$a ]]; then echo $x; fi\n",
            "a=$1; if [[ ]]b && $a ]]; then echo $x; fi\n",
            "a=$1; if [[ ]b == ]c ]]; then echo $x; fi\n",
            "a=$1; [[ -foo == \"$a\" ]]; echo $x\n",
            "a=$1; [[ $a == ]]#b ]]; echo $x\n",
            "a=$1; if [[ ]#b == $a ]]; then echo $x; fi\n",
            "if [[ -y == ]]#b ]]; then echo $x; fi\n",
            "while [[ -y == ]#b ]]; do echo $x; done\n",
            "f() { [[ ]]#b -ef $1 ]]; }; f $x\n",
            "a=$1; [[ ( -y == ]]b || $a ) ]]; echo $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        // Bash looks for a `]]` up to the end here.
        assert_a_later_stop(&runner, "bash", "[[ $1 == ]]b\n", (2, 1));
        // Bash refuses these, and the port reads them as the oracle does.
        for script in ["[[ $1 ]]b ]]\n", "[[ -e == $1 ]]\n"] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
        }
    }

    /// A failed run of the oracle on the twin is no answer.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_other_spelling() {
        let script = "f() if true; then echo $x; fi\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let twin = "f()  { if true; then echo $x; fi; } ";
        let on_the_twin = crate::port_keys(&format!("{twin}\n"), "-", shell).expect("port");
        let no_body = CommentKey {
            column: 5,
            ..key(1064)
        };
        let oracle = [key(1073), no_body, key(1072)];
        let sanctions = |oracle: &[CommentKey], fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [(twin, &on_the_twin, fails)];
            let script = (script, "-", shell);
            sanctions_with_answers("probe-spelling", script, &port, oracle, &answers)
        };
        assert_eq!(sanctions(&oracle, false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&oracle, true), [""; 0]);
        // SC1064 somewhere else is not about this function.
        let elsewhere = [key(1073), key(1064), key(1072)];
        assert_eq!(sanctions(&elsewhere, false), [""; 0]);
    }

    #[test]
    fn the_twin_spells_each_form_for_upstream() {
        let twin = |script: &str| {
            let found = spellings(script, "-", Some("bash")).expect("parses");
            let edits: Vec<&Edit> = found.iter().flat_map(|s| &s.edits).collect();
            with_edits(script, &edits).expect("a twin")
        };
        for (script, expected) in [
            (
                "f() case a in\n\ta) [ 1 $o 1 ] ;;\nesac >x\n",
                "f()  { case a in\n\ta) command [ 1 $o 1 ] ;;\nesac ; } >x\n",
            ),
            (
                "function f (( a ? a${n}[1] = 2 : ${n}b[ i ] )); f\n",
                "function f  { (( a ? (\"\"a${n}$((1)) = 2 ): ${n}b$(( i )) )); } ; f\n",
            ),
            (
                "f() { [ a = b ]; }; f() (echo); echo $((a ? b : c)) $((1$x))\n",
                "f() { [ a = b ]; }; f() (echo); echo $((a ? b : c)) $((1$x))\n",
            ),
            (
                "[[ -y == ]]x || ! ]a || -n ]]$b || a =~ ]b || -1 == \\]c ]]\n",
                "[[ \"\"-y == \\]]x || ! \\]a || -n \\]]$b || a =~ ]b || -1 == \\]c ]]\n",
            ),
        ] {
            assert_eq!(twin(script), expected);
        }
        assert!(spellings("if\n", "-", Some("bash")).is_none());
    }

    /// A shell that runs none of the forms gives no evidence.
    #[test]
    fn each_probe_ends_with_0_in_the_shells_that_have_its_form() {
        for (shell, script) in [
            (
                "bash",
                "function f if a; then b; fi; f() while a; do b; done; f() until a; do b; done",
            ),
            (
                "bash",
                "f() for a in b; do c; done; f() case a in b) ;; esac; f() [[ a ]]; f() ((a))",
            ),
            (
                "bash",
                "f() for ((;;)); do a; done; f() select a in b; do c; done; [ $a $b ]",
            ),
            ("bash", "((a?b=1:2, a?b=1,c:2, ${n}a[1], a${n}))"),
            ("bash", "[[ -y == ]]x ]]"),
            (
                "dash",
                "f() if a; then b; fi; f() while a; do b; done; f() until a; do b; done",
            ),
            (
                "dash",
                "f() for a in b; do c; done; f() case a in b) ;; esac; [ $a $b ]",
            ),
            ("dash", "echo $((a?b=1:2))"),
        ] {
            for spelling in spellings(script, "-", Some(shell)).expect("parses") {
                assert_eq!(
                    crate::shells::shell_parses(shell, &[], &spelling.probe),
                    Some(true),
                    "{shell}: {}",
                    spelling.probe
                );
            }
        }
        // dash finds no command `f`, and ends with 127 as for a command that it can't find.
        assert_ne!(
            crate::shells::shell_parses("dash", &[], "function f [[ a ]]\nf\n"),
            Some(true)
        );
    }

    #[test]
    fn a_here_document_that_only_the_oracle_leaves_open_is_sanctioned() {
        let script = "\tcat <<'a'b >f\n$x\nab\necho $undefined\n";
        let oracle = [key(1009), key(1073), key(1044), key(1072)];
        let shell = Some("bash");
        assert_eq!(
            here_document_twin(script, "-", shell).as_deref(),
            Some("\tcat <<'ab' >f\n$x\nab\necho $undefined\n")
        );
        let accepts_both = |port: &[CommentKey], oracle: &[CommentKey]| {
            has_its_findings_on_the_twin(script, shell, port, oracle)
        };
        let accepts = |port: &[CommentKey]| accepts_both(port, &oracle);
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert!(accepts(&port));
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(!accepts(&unrelated));
        let mut shifted = port.clone();
        shifted[0].line += 1;
        assert!(!accepts(&shifted));
        // Without an oracle to ask there is no evidence.
        assert!(sanctioned(script, "-", shell, &port, &oracle, None).is_empty());
        assert!(!accepts_both(&port, &oracle[..2]));
        // What the oracle finds besides the refusal is the port's to find as well.
        let with = |more: CommentKey| [&oracle[..], &[more]].concat();
        let accepts_oracle = |oracle: &[CommentKey]| accepts_both(&port, oracle);
        assert!(accepts_oracle(&with(port[0].clone())));
        assert!(!accepts_oracle(&with(key(9999))));
        let mut shifted = port[0].clone();
        shifted.line += 1;
        assert!(!accepts_oracle(&with(shifted)));
        // Two equal findings of the oracle are not the one of the port.
        let twice = [&oracle[..], &[port[0].clone(), port[0].clone()]].concat();
        assert!(!accepts_oracle(&twice));
    }

    #[test]
    fn a_here_document_word_that_only_the_oracle_misreads_is_sanctioned() {
        let shell = Some("bash");
        let refusal = |notes: &[i64]| -> Vec<CommentKey> {
            let codes = [&[1009, 1073], notes, &[1072]].concat();
            codes.into_iter().map(key).collect()
        };
        for (script, oracle) in [
            // An escaped backslash, a line continuation in the word, and one after it.
            (
                "cat <<\\\\EOF\nhi\n\\EOF\necho $1\n",
                refusal(&[1041, 1042]),
            ),
            ("cat << EO\\\nF\nhi\nEOF\necho $1\n", refusal(&[1044])),
            ("cat << EOF\\\n | wc\nhi\nEOF\necho $1\n", refusal(&[1041])),
        ] {
            let accepts = |port: &[CommentKey], oracle: &[CommentKey]| {
                has_its_findings_on_the_twin(script, shell, port, oracle)
            };
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), [2086], "{script:?}");
            assert!(accepts(&port, &oracle), "{script:?}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert!(!accepts(&unrelated, &oracle), "{script:?}");
            let mut shifted = port.clone();
            shifted[0].column += 1;
            assert!(!accepts(&shifted, &oracle), "{script:?}");
            // A refusal without a note on the here document has another cause.
            assert!(!accepts(&port, &refusal(&[])), "{script:?}");
            assert!(!accepts(&port, &refusal(&[1044, 9999])), "{script:?}");
            // Without an oracle to ask there is no evidence.
            assert!(sanctioned(script, "-", shell, &port, &oracle, None).is_empty());
        }
    }

    /// bash and dash read on past the line `'a'b`, for the line `ab`.
    #[test]
    fn a_here_document_that_only_the_oracle_ends_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "cat <<'a'b\n'a'b\necho $x\nab\necho $1\n",
            "cat <<'a'b <<-'c'd\n'a'b\nab\n\t'c'd\necho $x\n\tcd\necho $1\n",
            "cat <<'a'b\n'a'b\necho $x\nab \necho $1\n",
            // No line is `ab`.
            "cat <<'a'b\n'a'b\necho 'x\n",
            "cat <<'a'b\n'a'b\necho $x\n",
            "cat <<'a'b | wc\n'a'b \necho $x\n",
            "cat <<-\"a\"'b'\n\t\"a\"'b'\necho 'x\n",
            "x=$(cat <<'a'b\n'a'b\n)\necho $x\n",
            // The word has no room for the quotes.
            "cat <<\\\\EOF\nEOF\necho $x\n",
            "cat <<\\\\EOF | wc\nEOF\necho 'x\n",
            // Neither tool gives SC1044 in this index.
            "((a[$(cat <<'a'b\n'a'b\n)] = 1))\necho $x\n",
            // The script stops below the document.
            "cat <<'a'b\n'a'b\necho 'x\nab\nif\n",
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", Some("bash"), port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                ["upstream-false-parse-error"],
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for (change, port) in doctored(&port, &oracle) {
                let ids = sanctions(&port, &oracle, Some(&runner));
                assert_eq!(ids, [""; 0], "{script}: {change}");
            }
            for (change, oracle) in doctored(&oracle, &port) {
                let ids = sanctions(&port, &oracle, Some(&runner));
                assert_eq!(ids, [""; 0], "{script}: {change}");
            }
        }
    }

    /// bash expands the body, and ShellCheck has none for these here documents.
    #[test]
    fn a_here_document_that_only_the_oracle_drops_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, others) in [
            (
                "key=7\na[$(cat <<E\n$key\nE\n)]=1\necho \"${a[7]}\" $x\n",
                &[][..],
            ),
            ("a[$(cat <<E\n$key\nE\n)]=1\necho \"${a[7]}\" $x\n", &[]),
            (
                "\ta[$(cat <<E\n\t$key `echo $x`\nE\n)]=1\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7 o=1\na=([$(cat <<E\n$((key))\nE\n)]=1)\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7\ndeclare -A a\na[\"$(cat <<E\n$key\nE\n)\"]=1\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7\n((a[$(cat <<E\n$key\nE\n)] = 1))\necho \"${a[7]}\" $x\n",
                &[],
            ),
            (
                "key=7\ncat <<E\n$(cat <<F\n$key $x\nF\n)\nE\necho $x\n",
                &[],
            ),
            // The body has the first use of `key`, in a default, and the oracle names the second one.
            (
                "cat <<E\n$(cat <<F\n$x ${y:-$key}\nF\n)\nE\necho \"$key\"\n",
                &[],
            ),
            // The body uses a value that is lost with a subshell.
            ("(key=2; echo)\ncat <<E\n$(cat <<F\n$key\nF\n)\nE\n", &[]),
            ("cat <<E\n$(a[$(cat <<F\n$x\nF\n)]=1)\nE\n", &[]),
            // The parser of the oracle has notes on a body too, and they stay.
            ("cat <<E\n$(cat <<F\n$x[0]\n\tF\nF\n)\nE\necho $y\n", &[]),
            (
                "a[$(cat <<E\n$x $(echo “a”)\n E\nE\n)]=1\necho $y “a”\n",
                &[],
            ),
            (
                "f() {\n  (cd /x; echo)\n}\nf\ncat <<E\n$(cat <<F\n$x\nF\n)\nE\n",
                &["upstream-function-tail-cd"],
            ),
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                let runner = Some(&runner);
                ids(&sanctioned(script, "-", Some("bash"), port, oracle, runner))
            };
            let expected = [&["late-here-document"], others].concat();
            assert_eq!(sanctions(&port, &oracle), expected, "{script}");
            for (change, port) in doctored(&port, &oracle) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}: {change}");
            }
            for (change, oracle) in doctored(&oracle, &port) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}: {change}");
            }
        }
        // The body of a document outside of an index and of another one is no late one.
        let script = "a[$(echo 1)]=1\ncat <<E\n$key\nE\necho \"${a[1]}\"\n";
        let (port, oracle) = both(script, Some("bash"), &runner);
        assert_eq!(port, oracle);
        let late = without_late_here_documents(script, "-", Some("bash"), &port, &[], None);
        assert!(late.is_none());
        // The fuzzer found this one. Only a note of the parser stands in the late body.
        let script = "!/zsh\nc<<EOF\n`<<END\n\tEOF\nEND`\nEOF\n";
        let (port, oracle) = both(script, None, &runner);
        let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), ["added-dialect"]);
    }

    /// dash and bash end the here document where the backticks close and run the lines below.
    #[test]
    fn a_here_document_that_backticks_leave_open_ends_with_them() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, classes) in [
            // The oracle takes `var=1` for the body and reports the `$var` below.
            (
                "#!/bin/sh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                vec!["backticks-end-here-document"],
            ),
            // It takes `unused=1` for the body and has nothing to say of it.
            (
                "#!/bin/sh\nx=`cat <<E`\nunused=1\nE\necho \"$x\"\n",
                vec!["backticks-end-here-document"],
            ),
            // It finds no end of the document and refuses the script.
            (
                "#!/bin/sh\necho `cat <<E` one\necho two\n",
                vec!["backticks-end-here-document"],
            ),
            ("#!/bin/sh\nx=`<<E`", vec!["backticks-end-here-document"]),
            // Two documents in one pair, a pair in quotes, and a pair in the body of a document.
            (
                "#!/bin/sh\nx=`cat <<A; cat <<-'B'` y=\"`cat <<C`\"\nA=1\necho \"$A$x$y\"\n",
                vec!["backticks-end-here-document"],
            ),
            (
                "#!/bin/sh\ncat <<A\n`cat <<B`\n$x\nA\n",
                vec!["backticks-end-here-document"],
            ),
            // The oracle stops at the `)` and reads no end token after it.
            (
                "#!/bin/sh\nx=`cat <<E)`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                vec!["backticks-end-here-document"],
            ),
            ("#!/bin/sh\nx=`<<E(`", vec!["backticks-end-here-document"]),
            ("#!/bin/sh\nx=`<<E(\n`", vec!["backticks-end-here-document"]),
            // The second `<<E` is text that no tool parses.
            (
                "#!/bin/sh\nx=`<<E(<<E`",
                vec!["backticks-end-here-document"],
            ),
            (
                "#!/bin/sh\nx=`<<E(<<E\n`",
                vec!["backticks-end-here-document"],
            ),
            // The first document ends inside its backticks, and the second does not.
            (
                "#!/bin/sh\nx=`cat <<A\nA\n` y=`cat <<B)`\nvar=1\nB\necho \"$var$x$y\"\n",
                vec!["backticks-end-here-document"],
            ),
            // Two documents with one end token, on lines of their own.
            (
                "#!/bin/sh\nx=`cat <<E)`\nvar=1\nE\ny=`cat <<E)`\nE\necho \"$var$x$y\"\n",
                vec!["backticks-end-here-document"],
            ),
            // ksh93 and busybox sh end the document as dash does.
            (
                "#!/bin/ksh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                vec!["backticks-end-here-document"],
            ),
            (
                "#!/bin/busybox sh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                vec!["backticks-end-here-document"],
            ),
            // The oracle refuses the dialect, and its answer for bash stands in.
            (
                "#!/bin/zsh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                vec!["added-dialect", "backticks-end-here-document"],
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                classes,
                "{script}"
            );
            // Without the oracle's answer for the twin nothing is known.
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle, Some(&runner)), [""; 0]);
            let mut shifted = port.clone();
            shifted[0].column += 1;
            assert_eq!(sanctions(&shifted, &oracle, Some(&runner)), [""; 0]);
            // The same two in findings that are not the oracle's for the script.
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&port, &unrelated, Some(&runner)), [""; 0]);
            let mut shifted = oracle;
            shifted[0].column += 1;
            assert_eq!(sanctions(&port, &shifted, Some(&runner)), [""; 0]);
        }
    }

    /// The oracle reads these as the port does, so the class explains no difference in them.
    #[test]
    fn a_here_document_that_ends_inside_its_backticks_explains_nothing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/sh\nx=`cat <<E\nE\n`\necho \"$x\"\n",
            "#!/bin/sh\nx=$(cat <<E\nE\n)\necho $x\n",
            // The line below the backticks is text in the quotes. The comparison is always false
            // where the text has one more line, and `x` is used where the line is `$x`.
            "#!/bin/sh\necho \"`cat <<E\nE\n`\nx\"\n",
            "#!/bin/sh\n[ \"`cat <<E\nE\n`\nz\" = \"foo\nz\" ] && true\n",
            "#!/bin/sh\nx=1\necho \"`cat <<$x\n$x\n`\nz\"\n",
            // The oracle reads the same in the script and in its twin: the lines below are no
            // body, because the backticks never close.
            "#!/bin/sh\necho `cat <<E` `\nvar=1\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            let mut shifted = port.clone();
            shifted[0].column += 1;
            let mut others = vec![unrelated, shifted];
            others.extend((0..port.len()).map(|missing| {
                let mut port = port.clone();
                port.remove(missing);
                port
            }));
            // What the oracle finds in the twin is no evidence of its own.
            if let Some(twin) = with_documents_ended(script, "-", None, EndToken::BelowTheLine) {
                let (comments, _) = runner.check_one(&twin.text, None).expect("oracle runs");
                let answer = crate::oracle_keys(&comments).into_iter();
                let answer: Option<Vec<_>> = answer
                    .map(|key| out_of_the_twin(key, &twin.lines))
                    .collect();
                others.extend(answer);
            }
            for other in others.iter().filter(|other| **other != port) {
                for (port, oracle) in [(other, &port), (&port, other)] {
                    let classes = sanctioned(script, "-", None, port, oracle, Some(&runner));
                    assert!(
                        !ids(&classes).contains(&"backticks-end-here-document"),
                        "{script}"
                    );
                }
            }
        }
    }

    /// The oracle gives no SC2164 for a `cd` that it takes for the end of a function. A command
    /// below the `cd` changes that, and no here document does. The port gives none for a `cd` that
    /// ends a function whose body is a subshell, and the oracle does. The class for that does not
    /// follow a `case`.
    #[test]
    fn a_here_document_in_backticks_hides_no_other_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let in_a_function = |command: &str| format!("#!/bin/sh\nf() {{\n  {command}\n}}\nf x\n");
        let below_a_function =
            |rest: &str| format!("#!/bin/sh\nf() ( case x in (x) cd /a ;; esac )\nf\n{rest}");
        let with_a_function = |command: &str| {
            let function = "f() ( case x in (x) cd /a ;; esac ); f )";
            format!("#!/bin/sh\n{}\n", command.replace("REST", function))
        };
        let document = "\"`cat <<E\nE\n`\"";
        for (script, classes) in [
            (
                in_a_function("while true; do cd /a; done"),
                vec!["upstream-function-tail-cd"],
            ),
            (
                in_a_function(&format!("while true; do cd {document}; done")),
                vec!["upstream-function-tail-cd"],
            ),
            // No class allows the rest.
            (in_a_function("if cd /a; [ -n \"$1\" ]; then :; fi"), vec![]),
            (
                in_a_function(&format!("if cd {document}; [ -n \"$1\" ]; then :; fi")),
                vec![],
            ),
            (below_a_function(""), vec![]),
            // Another line `$(set -e)` in the string or in the outer document is a command, and
            // then the oracle has no SC2164 either.
            (
                below_a_function("echo \"`cat <<$(set -e)\n$(set -e)\n`\nz\"\n"),
                vec![],
            ),
            (
                below_a_function("cat <<Z\n`cat <<$(set -e)\n$(set -e)\n`\nZ\n"),
                vec![],
            ),
            // The document in the backticks has its end. Another one with the same end token takes
            // the line of the twin, and the rest of its body is commands there. It starts later on
            // the line, stands in other backticks, or is one that only the oracle reads.
            (
                below_a_function("x=`cat <<E\nE\n`; cat <<E\nset -e\nE\necho \"$x\"\n"),
                vec![],
            ),
            (
                below_a_function("x=`cat <<E\nE\n`; cat <<-'E'\nset -e\nE\necho \"$x\"\n"),
                vec![],
            ),
            (
                below_a_function("x=`cat <<E\nE\n` y=$(cat <<E\nset -e\nE\n)\necho \"$x$y\"\n"),
                vec![],
            ),
            (
                below_a_function(
                    "x=`cat <<E\nE\n` y=`cat <<E\nE\n`\necho \"$x$y\"\n"
                        .replace('E', "${x:-$(set -e)}")
                        .as_str(),
                ),
                vec![],
            ),
            (
                below_a_function("x=`cat <<E\nE\n`; trap 'cat <<E' 0\nset -e\nE\necho \"$x\"\n"),
                vec![],
            ),
            (
                below_a_function(
                    "x=`cat <<E\nE\ntrap 'cat <<E' 0`\nset -e\nE\necho \"$x\"\n",
                ),
                vec![],
            ),
            (
                "#!/bin/sh\ng() {\n  if cd \"`cat <<E\nE\n`\" <<E; [ -n \"$1\" ]; then :; fi\nhi\nE\n}\ng x\n"
                    .to_string(),
                vec![],
            ),
            // A `)` below the backticks closes the first parenthesis, and the function is text.
            (
                with_a_function(&format!("x=\"$( (echo {document}\n); REST\"\necho \"$x\"")),
                vec![],
            ),
            (
                with_a_function(&format!("cat <<A\n$( (echo {document}\n); REST\nA")),
                vec![],
            ),
            // The document is open here. The oracle refuses the `$((` that it takes for the body,
            // and says nothing of the function in the twin.
            (
                below_a_function("x=`cat <<E`\ncat <<F $(( 1 +\n 2 ))\nhi\nF\nE\necho \"$x\"\n"),
                vec![],
            ),
        ] {
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let found = sanctioned(&script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), classes, "{script}");
        }
    }

    /// The oracle refuses the twin with the end token below the line, for the line feed in the
    /// `$((` or for the lone quote. That explains such a refusal of the script only where the port
    /// itself refuses it. bash runs the first script, and it reports the quote in the others.
    #[test]
    fn a_refusal_of_a_twin_explains_only_a_refusal_by_the_port() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let ask = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            crate::oracle_keys(&comments)
        };
        let refusal_and_classes = |document: &str, below: &str| {
            let script = format!("#!/bin/bash\nx=`cat <<{document}`\n{below}\necho \"$x\"\n");
            let place = EndToken::BelowTheLine;
            let twin = with_documents_ended(&script, "-", None, place).expect("a twin");
            let refusal = ask(&twin.text).into_iter();
            let refusal: Vec<_> = refusal
                .map(|key| out_of_the_twin(key, &twin.lines).expect("a place in the script"))
                .collect();
            assert!(codes(&refusal).contains(&1072), "{script}");
            let oracle = ask(&script);
            let classes = sanctioned(&script, "-", None, &refusal, &oracle, Some(&runner));
            let port = crate::port_keys(&script, "-", None).expect("port");
            (port == refusal, ids(&classes))
        };
        // The answer for the twin is not what the port finds in the script.
        let found = refusal_and_classes("E", "cat <<F $(( 1 +\n 2 ))\nhi\nF\nE");
        assert_eq!(found, (false, vec![]));
        for (document, below) in [
            ("E", "y=`'`\nE"),
            ("E)", "y=`'`\nE"),
            ("'a b')", "y=`'`\na b"),
            ("'$q')", "y=`'`\n$q"),
            // The end token is no command, so the port refuses the twin at that line.
            ("\"it's\")", "y=`'`"),
            ("'(')", "y=`'`"),
            ("'fi')", "y=`'`"),
        ] {
            let found = refusal_and_classes(document, below);
            assert_eq!(
                found,
                (true, vec!["backticks-end-here-document"]),
                "{document}"
            );
        }
    }

    /// The oracle reads each end token as the end of the document in the second twin, and the port
    /// reads it as a command there. dash and bash run `var=1` in each script.
    #[test]
    fn an_end_token_that_is_no_command_ends_a_here_document_in_backticks() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for word in [
            "\"it's\"", "'a\"b'", "'('", "'if'", "'}'", "'$('", "';;'", "'[ a'",
        ] {
            let script = format!("#!/bin/bash\nx=`cat <<{word})`\nvar=1\necho \"$x$var\"\n");
            let port = crate::port_keys(&script, "-", None).expect("port");
            assert!(!codes(&port).contains(&1072), "{script}");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let classes = sanctioned(&script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes), ["backticks-end-here-document"], "{script}");
        }
    }

    /// mksh and lksh refuse the script. oksh, loksh, posh and yash refuse the command in the
    /// backticks and say that the here document is missing. The port reads the document as dash does
    /// there too, and the class does not cover that. Both tools read a script for a shell that they
    /// do not know as bash, which is no evidence for that shell.
    #[test]
    fn a_shell_that_refuses_an_open_here_document_has_no_class_for_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for shell in [
            "mksh", "oksh", "loksh", "posh", "yash", "brush", "lksh", "pdksh", "xyz",
        ] {
            for header in [
                format!("#!/bin/{shell}"),
                format!("#!/bin/sh\n# shellcheck shell={shell}"),
            ] {
                let script = format!("{header}\nx=`cat <<E`\nvar=1\nE\necho \"$x$var\"\n");
                let port = crate::port_keys(&script, "-", None).expect("port");
                let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
                let oracle = crate::oracle_keys(&comments);
                assert_ne!(port, oracle, "{script}");
                let classes = sanctioned(&script, "-", None, &port, &oracle, Some(&runner));
                assert_eq!(ids(&classes), [""; 0], "{script}");
            }
        }
    }

    #[test]
    fn a_line_of_a_twin_counts_only_where_it_ends_a_here_document() {
        // The port gives SC1118 where the oracle does.
        let read = |script: &str, place| {
            let twin = with_documents_ended(script, "-", None, place)?;
            let (twin, _) = with_ends_read(twin, |twin| crate::port_keys(twin, "-", None).ok())?;
            Some(twin)
        };
        assert_eq!(
            read("x=`cat <<E; cat <<F`\n", EndToken::InTheBackticks).as_deref(),
            Some("x=`cat <<E; cat <<F\nE\nF\n`\n")
        );
        // The line of the second document is in a text that no one parses, and is left out.
        assert_eq!(
            read("x=`cat <<E` y=`cat <<F)`\n", EndToken::InTheBackticks).as_deref(),
            Some("x=`cat <<E\nE\n` y=`cat <<F)`\n")
        );
        // An oracle that ends a document only at the last line of the twin with a space. The other
        // document can be the open one that ends there, unless its end token is another one.
        let last = |script: &str| {
            let twin = with_documents_ended(script, "-", None, EndToken::BelowTheLine)?;
            let (twin, _) = with_ends_read(twin, |twin| {
                let lines: Vec<_> = twin.split('\n').collect();
                let index = lines.iter().rposition(|line| line.ends_with(' '))?;
                Some(vec![CommentKey {
                    line: i64::try_from(index).ok()? + 1,
                    column: i64::try_from(lines[index].len()).ok()?,
                    ..key(SPACE_AFTER_END_TOKEN)
                }])
            })?;
            Some(twin)
        };
        assert_eq!(
            last("x=`cat <<E)`\nE\ny=`cat <<F)`\nF\n").as_deref(),
            Some("x=`cat <<E)`\nE\ny=`cat <<F)`\nF\nF\n")
        );
        assert_eq!(last("x=`cat <<E)`\nE\ny=`cat <<E)`\nE\n"), None);
        // A command, and text in quotes.
        assert_eq!(read("x=`cat <<E\nE\n`\n", EndToken::BelowTheLine), None);
        assert_eq!(
            read("x=\"`cat <<E\nE\n`\nz\"\n", EndToken::BelowTheLine),
            None
        );
    }

    #[test]
    fn a_twin_ends_each_open_here_document_before_its_closing_backtick() {
        let twin = |script: &str| {
            with_documents_ended(script, "-", None, EndToken::InTheBackticks).map(|twin| twin.text)
        };
        assert_eq!(
            twin("x=`cat <<E` y\n").as_deref(),
            Some("x=`cat <<E\nE\n` y\n")
        );
        assert_eq!(
            twin("x=`cat <<A; cat <<-'B'` `cat <<\"C\"`").as_deref(),
            Some("x=`cat <<A; cat <<-'B'\nA\nB\n` `cat <<\"C\"\nC\n`")
        );
        assert_eq!(
            twin("x=`echo\n\tcat <<E`\n").as_deref(),
            Some("x=`echo\n\tcat <<E\nE\n`\n")
        );
        // A document that ends inside its backticks, and one that has none.
        assert_eq!(twin("x=`cat <<E\nE\n`\n"), None);
        assert_eq!(twin("x=`cat <<E\nvar\nE`\n"), None);
        assert_eq!(twin("x=$(cat <<E)\n"), None);
        assert_eq!(twin("cat <<E\nE\n"), None);
        // The outer document has the same end token, and would end at the line in the twin.
        assert_eq!(twin("cat <<E\n`cat <<E`\nE\n"), None);
        assert_eq!(twin("cat <<E `cat <<E`\nE\n"), None);
        assert_eq!(
            twin("cat <<E\nhi\nE\nx=`cat <<E`\n").as_deref(),
            Some("cat <<E\nhi\nE\nx=`cat <<E\nE\n`\n")
        );
        // The second document starts after the line. In one pair either could end there.
        assert_eq!(
            twin("x=`cat <<E` y=`cat <<E`\n").as_deref(),
            Some("x=`cat <<E\nE\n` y=`cat <<E\nE\n`\n")
        );
        assert_eq!(twin("x=`cat <<E; cat <<E`\n"), None);
        // A document that ends inside its backticks looks open to the oracle where it stops early.
        assert_eq!(twin("x=`cat <<E\nE\n`; y=`cat <<E`\n"), None);
        // The shell ends no document at an empty line that the twin could add.
        assert_eq!(twin("x=`cat <<''`\n"), None);
        let below = |script: &str| {
            with_documents_ended(script, "-", None, EndToken::BelowTheLine).map(|twin| twin.text)
        };
        assert_eq!(
            below("x=`cat <<A)` `cat <<B`\ny\n").as_deref(),
            Some("x=`cat <<A)` `cat <<B`\nA\nB\ny\n")
        );
        assert_eq!(below("x=`<<E(`").as_deref(), Some("x=`<<E(`\nE"));
        // The commands stop at the `(`, before the line feed that would start the body.
        assert_eq!(below("x=`<<E(\n`").as_deref(), Some("x=`<<E(\n`\nE"));
        assert_eq!(below("x=`cat <<E\nvar\nE\n`\n"), None);
        // Another document with the same end token starts before the line.
        assert_eq!(below("x=`cat <<E\nE\n`; cat <<E\nhi\nE\n"), None);
        assert_eq!(below("x=`cat <<E\nE\n` y=`cat <<E\nE\n`\n"), None);
        assert_eq!(below("x=`cat <<E)` y=`cat <<E)`\n"), None);
        assert_eq!(
            below("x=`cat <<E\nE\n`\ncat <<E\nhi\nE\n").as_deref(),
            Some("x=`cat <<E\nE\n`\nE\ncat <<E\nhi\nE\n")
        );
        // The oracle's end token for `\\E` is `E`.
        assert_eq!(below("x=`cat <<E\nE\n`; cat <<\\\\E\nhi\n\\E\n"), None);
        // The oracle parses the argument of `trap`, and the text after a `(` is for no one to parse.
        // The question where the document ends goes without them.
        let probe = |script: &str| {
            with_documents_ended(script, "-", None, EndToken::BelowTheLine)
                .map(|twin| (twin.text, twin.probe))
        };
        let is = |text: &str, probe: &str| Some((text.to_string(), probe.to_string()));
        assert_eq!(
            probe("x=`cat <<E\nE\n`; trap 'cat <<E; cat <<-F' 0\n"),
            is(
                "x=`cat <<E\nE\n`; trap 'cat <<E; cat <<-F' 0\nE\n",
                "x=`cat <<E\nE\n`; trap 'cat < E; cat < -F' 0\nE\n"
            )
        );
        assert_eq!(
            probe("x=`cat <<- E(<<E\n`; cat <<F\nF\n"),
            is(
                "x=`cat <<- E(<<E\n`; cat <<F\nE\nF\n",
                "x=`cat <<- E(< E\n`; cat <<F\nE\nF\n"
            )
        );
        assert_eq!(probe("x=`cat <<E\nE\n`; cat <<<E\n"), None);
        assert_eq!(probe("x=`cat <<E\nE\n`; trap 'cat <'\"<E\" 0\n"), None);
        // A `<<-` document ends at a tab and `E`.
        assert_eq!(below("x=`cat <<'\tE')`; cat <<-F\nF\n"), None);
    }

    #[test]
    fn a_finding_on_a_twin_with_more_lines_has_its_place_in_the_script() {
        let script = "a\nx=`cat <<A` `cat <<B` y\nz\n";
        let twin = with_documents_ended(script, "-", None, EndToken::InTheBackticks).expect("twin");
        assert_eq!(twin.text, "a\nx=`cat <<A\nA\n` `cat <<B\nB\n` y\nz\n");
        let place = |line, column, end_line, end_column| {
            let finding = CommentKey {
                line,
                column,
                end_line,
                end_column,
                ..key(2006)
            };
            out_of_the_twin(finding, &twin.lines)
                .map(|k| (k.line, k.column, k.end_line, k.end_column))
        };
        // The first pair of backticks, the second, and the `y`.
        assert_eq!(place(2, 3, 4, 2), Some((2, 3, 2, 12)));
        assert_eq!(place(4, 3, 6, 2), Some((2, 13, 2, 22)));
        assert_eq!(place(6, 3, 6, 4), Some((2, 23, 2, 24)));
        assert_eq!(place(1, 1, 1, 2), Some((1, 1, 1, 2)));
        assert_eq!(place(7, 1, 7, 2), Some((3, 1, 3, 2)));
        // A line with an end token, and a line that the twin lacks.
        assert_eq!(place(3, 1, 3, 2), None);
        assert_eq!(place(2, 3, 5, 1), None);
        assert_eq!(place(9, 1, 9, 1), None);
        let twin = with_documents_ended(script, "-", None, EndToken::BelowTheLine).expect("twin");
        let place = |line, column| {
            let finding = CommentKey {
                line,
                column,
                end_line: line,
                end_column: column,
                ..key(2006)
            };
            out_of_the_twin(finding, &twin.lines).map(|k| (k.line, k.column))
        };
        assert_eq!(place(2, 23), Some((2, 23)));
        assert_eq!(place(3, 1), None);
        assert_eq!(place(4, 1), None);
        assert_eq!(place(5, 1), Some((3, 1)));
    }

    /// The oracle starts the body at the line feed in the parentheses and refuses the script. dash
    /// and bash start it below the line that ends them.
    #[test]
    fn arithmetic_over_lines_before_a_here_document_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, interpreter) in [
            (
                "#!/bin/sh\ncat <<E $(( 1 +\n 2 ))\nhi\nE\necho $1\n",
                "dash",
            ),
            (
                "#!/bin/bash\ncat <<E; (( x = $1 +\n\t2\n)); echo $x\nhi\nE\necho \"$x\" $1\n",
                "bash",
            ),
            // The line feed after a backslash, and a second pair of parentheses.
            (
                "#!/bin/sh\ncat <<-E $(( 1 + \\\n 2 +\n 3 )) $1 $((\n4 )) $1\n\tE\n",
                "dash",
            ),
        ] {
            if shell_accepts(script, interpreter) != Some(true) {
                continue;
            }
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(codes(&oracle).contains(&1072), "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                ["upstream-false-parse-error"],
                "{script}"
            );
            // Without the oracle's answer for the twin nothing is known.
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for index in 0..port.len() {
                let mut shifted = port.clone();
                shifted[index].column += 1;
                assert_eq!(sanctions(&shifted, &oracle, Some(&runner)), [""; 0]);
                let mut missing = port.clone();
                missing.remove(index);
                assert_eq!(sanctions(&missing, &oracle, Some(&runner)), [""; 0]);
            }
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle, Some(&runner)), [""; 0]);
            // What the oracle finds besides the refusal is the port's to find, as many times. This
            // asks for the class alone, because the oracle does not give these reports.
            let explained = |more: &[CommentKey]| {
                let oracle = [&oracle, more].concat();
                let (port, runner) = (&port, Some(&runner));
                assert_eq!(sanctions(port, &oracle, runner), [""; 0], "{script}");
                let classes = explain(CLASSES, script, "-", None, port, &oracle, runner);
                ids(&classes.unwrap_or_default())
            };
            let first = &port[0];
            assert_eq!(
                explained(std::slice::from_ref(first)),
                ["upstream-false-parse-error"]
            );
            assert_eq!(explained(&[key(9999)]), [""; 0]);
            let shifted = CommentKey {
                column: first.column + 1,
                ..first.clone()
            };
            assert_eq!(explained(&[shifted]), [""; 0]);
            assert_eq!(explained(&[first.clone(), first.clone()]), [""; 0]);
        }
    }

    /// The answer of bash is no evidence for mksh, oksh and loksh, which refuse the `for ((`, nor
    /// for a shell that the port does not know. The oracle's SC2164 for the `cd` has no class,
    /// because the one for a function does not follow a `case`.
    #[test]
    fn arithmetic_over_lines_hides_no_other_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let arithmetic = "cat <<E; echo $(( 1 +\n 2 ))\nhi\nE\n";
        let with_a_loop = |shell: &str| {
            format!("#!/bin/{shell}\n{arithmetic}for ((i=0;i<2;i++)); do echo \"$i\"; done\n")
        };
        for (script, classes) in [
            (with_a_loop("bash"), vec!["upstream-false-parse-error"]),
            (with_a_loop("mksh"), vec![]),
            (with_a_loop("oksh"), vec![]),
            (with_a_loop("loksh"), vec![]),
            (with_a_loop("lksh"), vec![]),
            // dash refuses the loop.
            (with_a_loop("dash"), vec![]),
            (
                format!("#!/bin/sh\nf() ( case x in (x) cd /a ;; esac )\nf\n{arithmetic}"),
                vec![],
            ),
            (
                format!("#!/bin/sh\nf() {{\n  while true; do cd /a; done\n}}\nf\n{arithmetic}"),
                vec!["upstream-false-parse-error", "upstream-function-tail-cd"],
            ),
        ] {
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let found = sanctioned(&script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), classes, "{script}");
        }
    }

    /// The oracle's answer on the twin is the evidence. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_arithmetic_over_lines() {
        let script = "cat <<E $(( 1 +\n 2 ))\nhi\nE\necho $1\n";
        let shell = Some("bash");
        if shell_accepts(script, "bash") != Some(true) {
            return;
        }
        let port = crate::port_keys(script, "-", shell).expect("port");
        let oracle = [key(1073), key(1009), key(1072)];
        let (_, joins) = with_arithmetic_on_one_line(script, "-", shell).expect("a twin");
        assert_eq!(joins, [(1, 17)]);
        let twin = "cat <<E $(( 1 +  2 ))\nhi\nE\necho $1\n";
        let on_the_twin = crate::port_keys(twin, "-", shell).expect("port");
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [("1 +  2", &on_the_twin, fails)];
            let script = (script, "-", shell);
            sanctions_with_answers("probe-arithmetic", script, &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    #[test]
    fn arithmetic_before_a_waiting_here_document_is_joined() {
        let twin = |script: &str| with_arithmetic_on_one_line(script, "-", Some("bash"));
        let is = |script: &str, joins: &[(i64, i64)]| Some((script.to_string(), joins.to_vec()));
        assert_eq!(
            twin("a\ncat <<E $((1 +\n2 +\n3 )) b\nE\n"),
            is("a\ncat <<E $((1 + 2 + 3 )) b\nE\n", &[(2, 16), (3, 5)])
        );
        // Each pair on the line is one more, with several documents.
        assert_eq!(
            twin("cat <<E <<F; ((1 +\n2)); echo $((\n3))\nE\nF"),
            is(
                "cat <<E <<F; ((1 + 2)); echo $(( 3))\nE\nF",
                &[(1, 20), (2, 15)]
            )
        );
        // A continued line stays.
        assert_eq!(
            twin("cat <<E $((1 + \\\n2 +\n3))\nE\n"),
            is("cat <<E $((1 + \\\n2 + 3))\nE\n", &[(2, 5)])
        );
        assert_eq!(twin("cat <<E $((1 + \\\n2))\nE\n"), None);
        // No document waits: the parentheses come first, stand below the line, or in the body.
        assert_eq!(twin("echo $((1 +\n2)); cat <<E\nE\n"), None);
        assert_eq!(twin("cat <<E\nE\necho $((1 +\n2))\n"), None);
        assert_eq!(twin("cat <<E\n$((1 +\n2))\nE\n"), None);
        assert_eq!(twin("cat <<E $((1 + 2))\nE\n"), None);
        // A line feed in a command or a text inside the parentheses is more than a space.
        assert_eq!(twin("cat <<E $((1 + $(echo 2\necho 3)))\nhi\nE\n"), None);
        assert_eq!(twin("cat <<E $((1 + \"\n2\"))\nhi\nE\n"), None);
    }

    #[test]
    fn a_here_document_twin_keeps_the_columns_or_does_not_exist() {
        let twin = |script: &str| here_document_twin(script, "-", Some("bash"));
        assert_eq!(
            twin("cat <<\"a\"'b' | wc\nab\n").as_deref(),
            Some("cat <<'ab'   | wc\nab\n")
        );
        assert_eq!(twin("cat <<EOF\nEOF\n"), None);
        assert_eq!(twin("cat <<'EOF'\nEOF\n"), None);
        assert_eq!(twin("cat <<\"a'\"b\na'b\n"), None);
        assert_eq!(twin("cat <<'a'\"b\tc\"d; echo $z\nab\tcd\n"), None);
        // An escaped backslash leaves no room for the quotes, so the end token loses it.
        assert_eq!(
            twin("cat <<\\\\EOF | wc\n$x\n\\EOF\n").as_deref(),
            Some("cat <<'EOF' | wc\n$x\nEOF\n")
        );
        assert_eq!(
            twin("cat <<-E\\\\OF\n\t$x\n\t\tE\\OF").as_deref(),
            Some("cat <<-'EOF'\n\t$x\n\t\tEOF")
        );
        assert_eq!(twin("cat <<\\\\EOF\nEOF\n\\EOF\n"), None);
        assert_eq!(twin("cat <<-\\\\EOF\n\tEOF\n\\EOF\n"), None);
        assert_eq!(twin("cat <<\\\\\n$x\n\\\n"), None);
        assert_eq!(
            twin("cat <<\\\\\\\\E | wc\n$x\n\\\\E\n").as_deref(),
            Some("cat <<'\\\\E' | wc\n$x\n\\\\E\n")
        );
        // A word that upstream reads as the shell does stays, whatever its length.
        assert_eq!(
            twin("cat <<\\A; cat <<'b'c\nA\nbc\n").as_deref(),
            Some("cat <<\\A; cat <<'bc'\nA\nbc\n")
        );
        // No line ends this for the shell, so the script has no tree.
        assert_eq!(twin("cat <<\\\\EOF\n$x\nEOF\n"), None);
    }

    #[test]
    fn a_continued_here_document_word_is_joined() {
        let joined = |script: &str| without_continued_words(script, "-", Some("bash"));
        let is = |script: &str, joins: &[(i64, i64)]| Some((script.to_string(), joins.to_vec()));
        assert_eq!(
            joined("cat << EO\\\nF | wc\n$x\nEOF\n"),
            is("cat << EOF | wc\n$x\nEOF\n", &[(1, 10)])
        );
        assert_eq!(
            joined("cat <<E\\\nO\\\nF\n$x\nEOF\n"),
            is("cat <<EOF\n$x\nEOF\n", &[(1, 8), (2, 2)])
        );
        assert_eq!(
            joined("cat <<EOF\\\n | wc\n$x\nEOF\n"),
            is("cat <<EOF | wc\n$x\nEOF\n", &[(1, 10)])
        );
        // The quotes of this word are for the twin to change.
        assert_eq!(
            joined("cat <<\"E\"O\\\nF\n$x\nEOF\n"),
            is("cat <<\"E\"OF\n$x\nEOF\n", &[(1, 11)])
        );
        // Other line continuations stay. A script that does not parse has no words to join.
        let script = "cat \\\n<<EOF\n$x\nEOF\n";
        assert_eq!(joined(script), is(script, &[]));
        assert_eq!(joined("cat <<EO\\\nF\n$x\n"), None);
    }

    #[test]
    fn a_finding_on_a_joined_script_has_its_place_in_the_script() {
        let at = |line, column, end_line, end_column| CommentKey {
            line,
            column,
            end_line,
            end_column,
            ..key(2086)
        };
        // `cat <<E\`, `O\` and `F | wc`, joined to `cat <<EOF | wc`.
        let joins = [(1, 8), (2, 2)];
        let places = [
            (at(1, 1, 1, 4), at(1, 1, 1, 4)),
            (at(1, 7, 1, 10), at(1, 7, 3, 2)),
            (at(1, 8, 1, 9), at(2, 1, 3, 1)),
            (at(1, 11, 1, 15), at(3, 3, 3, 7)),
            (at(2, 1, 3, 4), at(4, 1, 5, 4)),
        ];
        for (joined, script) in places {
            let replacement = |key: &CommentKey| crate::ReplacementKey {
                line: key.line,
                column: key.column,
                end_line: key.end_line,
                end_column: key.end_column,
                insertion_point: String::new(),
                precedence: 1,
                replacement: String::new(),
            };
            let with_a_fix = |key: &CommentKey| CommentKey {
                fix: Some(vec![replacement(key)]),
                ..key.clone()
            };
            assert_eq!(in_the_script(joined.clone(), &joins), script);
            assert_eq!(
                in_the_script(with_a_fix(&joined), &joins),
                with_a_fix(&script)
            );
            assert_eq!(in_the_script(joined.clone(), &[]), joined);
        }
    }

    #[test]
    fn a_here_document_twin_has_backslashes_before_a_carriage_return() {
        let twin = |script: &str| here_document_twin(script, "-", Some("bash"));
        assert_eq!(
            twin("cat <<'EOF'\r\n$x\r\nEOF\r\n").as_deref(),
            Some("cat <<\\E\\OF\r\n$x\r\nEOF\r\n")
        );
        assert_eq!(
            twin("cat <<\"E $\"'F'\r\nE $F\r\n").as_deref(),
            Some("cat <<\\E\\ \\$\\F\r\nE $F\r\n")
        );
        assert_eq!(
            twin("cat <<'E'\r\n$x\r\nE\r\n").as_deref(),
            Some("cat << \\E\r\n$x\r\nE\r\n")
        );
        // The oracle reads these words as the shell does.
        assert_eq!(twin("cat <<EOF\r\nEOF\r\n"), None);
        assert_eq!(twin("cat <<\\E\\OF\r\nEOF\r\n"), None);
        // No room for the backslashes, a backslash in the word, and no word.
        assert_eq!(twin("cat <<''\r\n$x\r\n\r\n"), None);
        assert_eq!(twin("cat <<'$ $'\r\n$ $\r\n"), None);
        assert_eq!(twin("cat <<'a\\b'\r\na\\b\r\n"), None);
    }

    #[test]
    fn a_quoted_here_document_word_before_a_carriage_return_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\r\ncat <<'EOF'\r\n$x\r\nEOF\r\necho $undefined\r\n",
            // The oracle names the other line that holds the word: SC1041 in place of SC1044.
            "#!/bin/sh\r\nwc <<\"EOF\"\r\n$x\r\nEOF\r\ncat <<\"EOF\"\r\nx\r\nEOF\r\n",
            // Words that hold no letter.
            "#!/bin/sh\r\ncat <<'==='\r\n$x\r\n===\r\ncat <<'}'\r\n$x\r\n}\r\necho $x\r\n",
            // SC2259 has the span of the word.
            "#!/bin/sh\nx | cat <<'EOF'\r\n$x\r\nEOF\r\n",
            // ShellCheck gives the SC1017 of both lines although the script disables it.
            "#!/bin/sh\r\n# shellcheck disable=SC1017\r\ncat <<'EOF'\r\n$x\r\nEOF\r\necho $x\r\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(!codes(&port).contains(&1072), "{script:?}");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(codes(&oracle).contains(&1072), "{script:?}");
            let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&port, &oracle), ["upstream-false-parse-error"]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0]);
            let mut shifted = port;
            shifted[0].column += 1;
            assert_eq!(classes(&shifted, &oracle), [] as [&str; 0]);
        }
    }

    #[test]
    fn a_difference_beside_a_quoted_here_document_word_needs_its_own_class() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let document = "cat <<'EOF'\r\n$x\r\nEOF\r\n";
        for (script, class) in [
            (
                format!("#!/bin/zsh\r\n{document}echo $x\r\n"),
                "added-dialect",
            ),
            (
                format!("#!/bin/zsh\r\n# shellcheck disable=SC1017\r\n{document}echo $x\r\n"),
                "added-dialect",
            ),
            (
                format!("#!/bin/bash\r\n{document}echo 'a `b\r\nc` d'\r\n"),
                "backticks-over-lines",
            ),
            (
                format!("#!/bin/bash\n{document}f() {{\n  (cd /x; echo)\n}}\nf\n"),
                "upstream-function-tail-cd",
            ),
        ] {
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
                let mut ids = ids(&sanctioned(&script, "-", None, port, oracle, Some(&runner)));
                ids.sort_unstable();
                ids
            };
            let mut expected = [class, "upstream-false-parse-error"];
            expected.sort_unstable();
            assert_eq!(classes(&port, &oracle), expected, "{script:?}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0], "{script:?}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&port, &unrelated), [] as [&str; 0], "{script:?}");
            let mut shifted = port;
            shifted.last_mut().expect("a finding").column += 1;
            assert_eq!(classes(&shifted, &oracle), [] as [&str; 0], "{script:?}");
        }
    }

    /// Whether both tools refuse the script and the port does so later, at `stop`, where the shell
    /// does. No other difference counts as one of the class.
    fn assert_a_later_stop(runner: &Oracle, shell: &str, script: &str, stop: (i64, i64)) {
        let (port, oracle) = both(script, Some(shell), runner);
        let is_a_stop = |k: &&CommentKey| [1072, 1088, 1089].contains(&k.code);
        let ours = port.iter().find(is_a_stop).expect("a stop");
        assert_eq!((ours.line, ours.column), stop, "{shell}: {script}");
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(
                script,
                "-",
                Some(shell),
                port,
                oracle,
                Some(runner),
            ))
        };
        let expected = ["later-parse-stop"];
        assert_eq!(sanctions(&port, &oracle), expected, "{shell}: {script}");
        let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
        for (port, oracle) in [
            (unrelated(&port), oracle.clone()),
            (port.clone(), unrelated(&oracle)),
        ] {
            assert_eq!(sanctions(&port, &oracle), [""; 0], "{shell}: {script}");
        }
        for (change, port) in doctored(&port, &oracle) {
            let ids = sanctions(&port, &oracle);
            assert_eq!(ids, [""; 0], "{shell}: {script}: {change}");
        }
        for (change, oracle) in doctored(&oracle, &port) {
            let ids = sanctions(&port, &oracle);
            assert_eq!(ids, [""; 0], "{shell}: {script}: {change}");
        }
    }

    /// The shell must refuse the script, and read all in front of the port's stop. Where it accepts
    /// the script, the port has no reason to stop, however ShellCheck does.
    #[test]
    fn a_stop_in_a_script_that_the_shell_accepts_is_a_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_a_later_stop(&runner, "bash", "echo $x\n((o$", (2, 5));
        assert_a_later_stop(&runner, "bash", "!;done", (1, 3));
        let script = "#!/bin/bash\n! # comment\necho $x\nfi\n";
        assert_a_later_stop(&runner, "bash", script, (4, 1));
        for (script, class) in [
            // Bash accepts this one, and only refuses the command in it when it runs that.
            ("`!;done`", "upstream-false-parse-error"),
            ("for o\nin\\\n", "split-keyword"),
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [class], "{script}");
        }
        for shell in ["bash", "dash", "sh"] {
            // The two stop at different places, and the shell reads on behind both.
            let script = "f&time [b {d}>f";
            let interpreter = if shell == "bash" { shell } else { "dash" };
            assert_eq!(shell_accepts(script, interpreter), Some(true));
            let (port, oracle) = both(script, Some(shell), &runner);
            if port != oracle {
                let found = sanctioned(script, "-", Some(shell), &port, &oracle, Some(&runner));
                assert_eq!(ids(&found), [""; 0], "{shell}");
            }
        }
        // Bash refuses the first line only without `extglob`, and accepts the second.
        let pattern = "f() if true; then echo !(a); fi\n";
        let script = format!("{pattern}[ -n a\n");
        let (port, oracle) = both(&script, Some("bash"), &runner);
        let found = sanctioned(&script, "-", Some("bash"), &port, &oracle, Some(&runner));
        assert_ne!(port, oracle);
        assert_eq!(ids(&found), [""; 0]);
        assert_a_later_stop(&runner, "bash", &format!("{pattern}!;\ndone"), (3, 1));
        // Bash stops in front of the backtick, at the second `(`.
        let script = "for x in \"\" do for((i`";
        let (port, oracle) = both(script, Some("bash"), &runner);
        assert_ne!(port, oracle);
        let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), [""; 0]);
    }

    /// Whether ShellCheck refuses the script for its carriage returns alone, and the class for that
    /// covers nothing else.
    pub(super) fn assert_a_false_parse_error(runner: &Oracle, script: &str, others: &str) {
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
            let mut ids = ids(&sanctioned(script, "-", None, port, oracle, Some(runner)));
            ids.sort_unstable();
            // The script can have several places of this class.
            ids.dedup();
            ids
        };
        let mut expected = vec!["upstream-false-parse-error"];
        expected.extend((!others.is_empty()).then_some(others));
        expected.sort_unstable();
        assert_eq!(classes(&port, &oracle), expected, "{script:?}");
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0], "{script:?}");
        let mut unrelated = oracle.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&port, &unrelated), [] as [&str; 0], "{script:?}");
        for finding in 0..port.len() {
            let mut shifted = port.clone();
            shifted[finding].column += 1;
            assert_eq!(classes(&shifted, &oracle), [] as [&str; 0], "{script:?}");
        }
        for finding in (0..port.len()).filter(|at| port[*at].code == CARRIAGE_RETURN) {
            let mut lost = port.clone();
            lost.remove(finding);
            let mut doubled = port.clone();
            doubled.insert(finding, port[finding].clone());
            let mut longer = port.clone();
            longer[finding].end_column += 1;
            let mut reworded = port.clone();
            reworded[finding].message.push('.');
            let mut milder = port.clone();
            milder[finding].level = "warning".to_string();
            for wrong in [lost, doubled, longer, reworded, milder] {
                assert_eq!(classes(&wrong, &oracle), [] as [&str; 0], "{script:?}");
            }
        }
    }

    #[test]
    fn a_carriage_return_that_the_shell_reads_on_from_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, others) in [
            (
                "#!/bin/sh\n# shellcheck disable=SC1090\r (note)\necho $y\n",
                "",
            ),
            // The second one, the line with SC1125 and the text in quotes are no reason to stop.
            (
                "x=1\n# shellcheck disable=2086\rx\necho $y\n#shellcheck disable=2034 # a\rb\r\n\
                 # shellcheck disable=2034 ?\rb\necho '# shellcheck disable=2\rx' $x\n",
                "",
            ),
            ("# shellcheck disable=2086,1017\r)\necho $y\n", ""),
            ("echo $y\n# shellcheck disable=2086\r", ""),
            // The directive hides the oracle's own parse error.
            (
                "#shellcheck disable=1072,1073,1017\r\necho\n# shellcheck disable=2086\r)\n$y",
                "",
            ),
            ("# shellcheck disable=2086\rx\n#!/bin/sh\necho $y\n", ""),
            (
                "#!/bin/zsh\n# shellcheck disable=2086\rx\necho $y\n",
                "added-dialect",
            ),
            // The rest of the script is refused by both.
            ("#!/bin/sh\n# shellcheck disable=2086\rx\necho )\n", ""),
            ("(#shellcheck disable=SC2\r0\n)", ""),
            // Behind a backslash in `${..}`.
            ("#!/bin/bash\necho \"${x#\\\r}\"\necho $y\n", ""),
            ("#!/bin/sh\necho ${x#a\\\rb\\\r} ${x\\\r\"a\"}\n", ""),
            ("cat <<E\n${x%\\\r}\nE\necho `echo ${x%\\\r}`\n", ""),
            ("#!/bin/zsh\necho ${x#\\\r}\n", "added-dialect"),
            ("i=0\necho ${x:\\\ri} ${x[\\\ri]}\necho $y\n", ""),
            // SC2004 looks for an operator in the expansion.
            (
                "echo $(( ${v\\\r} + 1 ))\n(( ${v[\\\ri]} ))\n(( ${v~\\\r} ))\n",
                "",
            ),
            // The oracle gives SC1019 for the argument of `-n`.
            ("[ -n \"${x#\\\r}\" ]\necho $y\n", ""),
            ("# shellcheck disable=1017\necho ${x#\\\r}\necho $y\n", ""),
            // In an array index, where the oracle can forget its SC1017.
            ("#!/bin/bash\na[(${x#\\\r}+1)]=1\necho $y\n", ""),
            ("#!/bin/bash\na[y&&${x#\\\r}]=1\n", ""),
            ("#!/bin/bash\na[`echo ${x#\\\r}`]=1\n", ""),
            ("#!/bin/bash\necho $((a[${x#\\\r}])) $[a[${x#\\\r}]]\n", ""),
            ("#!/bin/bash\n(( a[${x#\\\r}] = 1 ))\necho $y\n", ""),
            // The port refuses the rest for another reason.
            ("#!/bin/bash\necho ${x#\\\r}\n!\nif\n", "later-parse-stop"),
            // Together with a directive, in both orders.
            (
                "echo ${x#\\\r}\n# shellcheck disable=2086\r)\necho $y ${y#\\\r}\n",
                "",
            ),
            // Both tools refuse the one in double quotes.
            ("echo ${x#\\\r}\necho \"a\\\rb\"\necho $y\n", ""),
        ] {
            assert_a_false_parse_error(&runner, script, others);
        }
    }

    #[test]
    fn a_directive_with_a_carriage_return_and_no_command_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if a; then b\n# shellcheck disable=2086\ry\nfi\necho $z\n",
            "f() {\n\techo a\n\t# shellcheck disable=2\rz\n}\necho $y\n",
            "x=$(ls\n# shellcheck disable=2086\rz\n)\necho $y\n",
            "x=$(# shellcheck disable=2086\rz\n)\necho $y\n",
            "x=`ls\n# shellcheck disable=2086\rz\n`\necho $y\n",
            "case x in\na) b\n# shellcheck disable=2\rz\n;; c)\n\n# shellcheck disable=2\rz\n;;\n\
                 d) # shellcheck disable=2\rz\nesac\necho $y\n",
            "while a\n# shellcheck disable=2\rz\ndo b\n# shellcheck disable=2\rz\ndone\necho $y\n",
            // The other directives there, and a comment, do not count either.
            "{ a\n# shellcheck disable=2\n# b\n# shellcheck disable=2\rz\n\n\
                 # shellcheck disable=2\n}\necho $y\n",
            // The backtick starts a command here.
            "a\n# shellcheck disable=2006\rz\n`b`\necho $y\n",
            // The port finds something in the directive itself, or in the one next to it.
            "if a; then b\n# shellcheck disable=2086 foo=bar\rz\nfi\necho $y\n",
            "a\n# shellcheck external-sources=true\rz",
            "case x in\na) b\n\t# shellcheck foo=bar\n# é\n\t# shellcheck disable=2\rz\r\n\
                 # shellcheck enable=\r\n;; esac\nx=`# shellcheck foo=bar\rz\n`\n",
            "#!/bin/bash\n# shellcheck disable=1107\n{ a\n# shellcheck foo=bar\rz\n}\necho $y\n",
            "#!/bin/sh\n# shellcheck shell=bash\n# shellcheck disable=2\rz\n",
            // The command below the first directive moves the second one, and its SC1107.
            "case x in\na) b\n# shellcheck disable=2\rz\n;; c) # shellcheck foo=bar\rz\n;; esac\n",
            "if a; then b\n# shellcheck disable=2\rz\nfi # shellcheck foo=bar\rz\n",
        ] {
            assert_a_false_parse_error(&runner, script, "");
        }
    }

    #[test]
    fn a_disabled_carriage_return_may_not_be_reported() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, line, column) in [
            (
                "# shellcheck disable=1017\necho ${x#\\\r}\necho $y\n",
                2,
                11,
            ),
            (
                "# shellcheck disable=1017\na\n# shellcheck disable=2\rz\necho $y\n",
                3,
                23,
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(!codes(&port).contains(&CARRIAGE_RETURN), "{script:?}");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)))
            };
            assert_eq!(classes(&port), ["upstream-false-parse-error"], "{script:?}");
            let reported = CommentKey {
                line,
                end_line: line,
                column,
                end_column: column,
                message: CARRIAGE_RETURN_MESSAGE.to_string(),
                ..key(CARRIAGE_RETURN)
            };
            let mut spoken = port;
            spoken.push(reported);
            spoken.sort_by_key(|k| (k.line, k.column));
            assert_eq!(classes(&spoken), [] as [&str; 0], "{script:?}");
        }
    }

    #[test]
    fn a_twin_has_text_for_a_carriage_return_behind_a_backslash() {
        let script = "é\t${x#\\\r}\\\r\n${x#\\\r\\\r}\ra\\\r";
        let places = carriage_returns_behind_backslashes(script);
        assert_eq!(places, [(1, 8), (2, 6), (2, 8), (2, 13)]);
        assert_eq!(
            with_text_at(script, &places).as_deref(),
            Some("é\t${x#\\\u{b}}\\\r\n${x#\\\u{b}\\\u{b}}\ra\\\u{b}")
        );
        // The oracle stops at the one in double quotes, and so does the port.
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "echo \"a\\\rb\"\necho $y\n";
        let mut port = crate::port_keys(script, "-", None).expect("port");
        let oracle = port.clone();
        port.push(key(9999));
        assert!(sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn only_what_the_oracle_gives_where_it_stops_may_be_missing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, stops) in [
            (
                "echo $z\n[ -n \"${x#\\\r}\" ]\necho $y\n",
                &[1019, 1009, 1073, 1072][..],
            ),
            (
                "echo; if [[ ! -z\ta\"b${x#\\\r}\" ]]; then echo $y; fi\n",
                &[1019, 1009, 1073, 1072],
            ),
            (
                "echo; [ -n \"$( [ -d ${x#\\\r} ] )\" ]\n",
                &[1019, 1009, 1019, 1073, 1072],
            ),
            (
                "echo; [ -n \"$a\" -a -z \"${x#\\\r}\" ]\n)\n",
                &[1019, 1009, 1073, 1072],
            ),
            ("cat <<E\n${x%\\\r}\nE\necho $y\n", &[1009, 1073, 1072]),
            (
                "x=`echo ${y#\\\r}`; z=`echo ${y#\\\r}`\n",
                &[1009, 1073, 1072, 1009, 1073, 1072],
            ),
            (
                "x=`ls\n# shellcheck disable=2086\rz\n`\necho $y\n",
                &[1009, 1073, 1072],
            ),
            (
                "#!/bin/sh\n# shellcheck disable=2086\r)\necho $y\n",
                &[1073, 1072],
            ),
            (
                "# shellcheck disable=1072\n[ -n \"${x#\\\r}\" ]\n",
                &[1019, 1009, 1073],
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let ids = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(ids(&oracle), ["upstream-false-parse-error"], "{script:?}");
            let is_of_a_stop = |k: &&CommentKey| [1009, 1019, 1072, 1073].contains(&k.code);
            let found: Vec<_> = oracle.iter().filter(is_of_a_stop).cloned().collect();
            assert_eq!(codes(&found), stops, "{script:?}");
            for k in found {
                let mut changed = Vec::new();
                for (line, column) in [
                    (k.line, k.column - 1),
                    (k.line, k.column + 1),
                    (k.line, 1),
                    (1, 1),
                    (k.line + 1, 1),
                ] {
                    changed.push(CommentKey {
                        line,
                        column,
                        ..k.clone()
                    });
                    changed.push(CommentKey {
                        line,
                        column,
                        end_line: line,
                        end_column: column,
                        ..k.clone()
                    });
                }
                changed.extend([
                    CommentKey {
                        end_column: k.end_column + 1,
                        ..k.clone()
                    },
                    CommentKey {
                        message: format!("{}.", k.message),
                        ..k.clone()
                    },
                    CommentKey {
                        level: "style".to_string(),
                        ..k.clone()
                    },
                    CommentKey {
                        code: 1036,
                        ..k.clone()
                    },
                ]);
                let others = without_each(&oracle, std::slice::from_ref(&k));
                for changed in changed.iter().filter(|changed| **changed != k) {
                    for mut found in [others.clone(), oracle.clone()] {
                        found.push(changed.clone());
                        assert!(ids(&found).is_empty(), "{script:?} {changed:?}");
                    }
                }
                assert!(ids(&others).is_empty(), "{script:?} without {k:?}");
                let twice: Vec<_> = oracle.iter().chain([&k]).cloned().collect();
                assert!(ids(&twice).is_empty(), "{script:?} {k:?} twice");
            }
        }
    }

    #[test]
    fn a_reported_carriage_return_needs_the_oracles_answer() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let answers = |script: &str| {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            (port, crate::oracle_keys(&comments))
        };
        let classes = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            let mut ids = ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)));
            // The script can have several places of this class.
            ids.dedup();
            ids
        };
        // The port must not report the one at this place.
        for (script, place) in [
            (
                "ls\n# shellcheck disable=1017\necho ${v#\\\r}\necho $u\n",
                (3, 11),
            ),
            ("echo '\\\r' $z\necho ${v#\\\r}\n", (1, 8)),
            ("echo ${v#\\\r}\necho '\\\r'\n", (2, 8)),
            ("cat <<'E'\n${v#\\\r}\nE\necho ${w#\\\r}\n", (2, 6)),
        ] {
            let (mut port, oracle) = answers(script);
            let false_one = carriage_return_at(place);
            assert!(!port.contains(&false_one), "{script:?}");
            port.push(false_one);
            port.sort_by_key(|k| (k.line, k.column));
            assert!(classes(script, &port, &oracle).is_empty(), "{script:?}");
        }
        // The port reports this one although the directive disables it.
        let script = "#!/bin/bash\n:\n# shellcheck disable=1017\na[${v#\\\r}]=1\n";
        let (port, oracle) = answers(script);
        assert!(port.contains(&carriage_return_at((4, 8))));
        assert_eq!(classes(script, &port, &oracle), [""; 0]);
        for script in [
            "echo ${v#\\\r}\necho $u\n",
            "cat <<E\n${x%\\\r}\n${y%\\\r}\nE\n",
            "{ ls\n# shellcheck disable=2086\rz\n}\necho ${v#\\\r} # shellcheck disable=2086\rz\n",
            "echo ${v#\\\r}\n# shellcheck disable=2086 # x\\\ry\necho $u\n",
        ] {
            let (port, oracle) = answers(script);
            assert_eq!(
                classes(script, &port, &oracle),
                ["upstream-false-parse-error"],
                "{script:?}"
            );
            let found = oracle.iter().position(|k| k.code == CARRIAGE_RETURN);
            let mut without = oracle;
            without.remove(found.expect("SC1017"));
            assert!(classes(script, &port, &without).is_empty(), "{script:?}");
        }
    }

    #[test]
    fn the_oracle_ends_at_the_first_carriage_return_outside_of_backticks() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let answer = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            crate::oracle_keys(&comments)
        };
        let classes = |script: &str, oracle: &[CommentKey]| {
            let port = crate::port_keys(script, "-", None).expect("port");
            ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
        };
        let hidden = "#!/bin/bash\n# shellcheck disable=1072\n";
        for script in [
            "x=`echo ${v#\\\r}`; y=`echo ${w#\\\r}`\n",
            "echo \"`echo ${v#\\\r}`\" \"`echo ${w#\\\r}`\"\n",
            "x=`ls\n# shellcheck disable=2086\rz\n`\ny=`ls\n# shellcheck disable=2086\rz\n`\n",
            "x=`echo ${v#\\\r}`\necho ${w#\\\r}\n",
            "x=`echo ${v#\\\r}`\nif\n",
            // Something is still open around the backticks.
            "ls \"`ls ${v#\\\r}`\"\n",
            "if ls `ls ${v#\\\r}`; then ls; fi\n",
            "case x in\n`ls ${v#\\\r}`) ls ;;\nesac\n",
            "ls \"$((ls); ls `ls ${v#\\\r}`)\"\n",
            "ls \"`ls \\`\nls ${v#\\\r}\\``\"\n",
            "cat <<E\n`ls ${v#\\\r}`\nE\n",
        ] {
            for script in [
                format!("#!/bin/bash\n{script}"),
                format!("{hidden}{script}"),
            ] {
                let found = classes(&script, &answer(&script));
                assert_eq!(found, ["upstream-false-parse-error"], "{script:?}");
            }
        }
        // What it gives with the first place gone is no answer for the script, alone or beside it.
        let script = "echo ${v#\\\r} ${w#\\\r}\necho $u\n";
        let later = answer(&script.replacen('\r', "x", 1));
        assert!(later.iter().any(|k| k.code == 1072));
        assert_eq!(classes(script, &later), [""; 0]);
        let both = [answer(script), later].concat();
        assert_eq!(classes(script, &both), [""; 0]);
        // The port and the oracle can both have one SC1009 there.
        let script = "x=`(`\necho ${v#\\\r}\n";
        let mut oracle = answer(script);
        assert_eq!(classes(script, &oracle), ["upstream-false-parse-error"]);
        let twice = oracle
            .iter()
            .find(|k| k.code == 1009 && k.line == 1)
            .cloned();
        oracle.extend(twice);
        assert_eq!(classes(script, &oracle), [""; 0]);
    }

    /// SC1125 covers the carriage return, so it explains nothing.
    #[test]
    fn a_carriage_return_that_nobody_reports_is_no_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "# shellcheck disable=1072\necho $y\n# shellcheck disable=2034 ?\rb\n:\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2154).cloned().collect();
        assert_eq!(codes(&port), [2148, 2154, 2086, 1125]);
        assert_eq!(oracle.len(), 3);
        assert!(sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
    }

    /// A class leaves out the findings of a refusal, and the SC1017 that a directive disables. They
    /// must still be what the oracle gives for the script, as many times.
    #[test]
    fn a_changed_report_of_a_refusal_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, class) in [
            (
                "#shellcheck disable=all\r\n<<'EOF'\r\nEOF\r",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\n# shellcheck disable=1017\r\ncat <<'E'\r\nE\r\necho $u\r\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\ncat <<'a'b\n$x\nab\necho $u\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/zsh\r\n# shellcheck disable=SC1017\r\necho $x\r\n",
                "added-dialect",
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(!oracle.is_empty(), "{script:?}");
            let classes = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&oracle), [class], "{script:?}");
            for (index, found) in oracle.iter().enumerate() {
                let with = |changed: &[CommentKey]| {
                    let mut oracle = oracle.clone();
                    oracle.splice(index..=index, changed.iter().cloned());
                    oracle
                };
                let changes = [
                    with(&[]),
                    with(&[found.clone(), found.clone()]),
                    with(&[CommentKey {
                        end_column: found.end_column + 1,
                        ..found.clone()
                    }]),
                    with(&[CommentKey {
                        level: "info".into(),
                        ..found.clone()
                    }]),
                    with(&[CommentKey {
                        message: "Another.".into(),
                        ..found.clone()
                    }]),
                ];
                for changed in changes.iter().filter(|c| **c != oracle && **c != port) {
                    assert_eq!(classes(changed), [""; 0], "{script:?}: {changed:?}");
                }
            }
        }
    }

    #[test]
    fn the_refused_body_of_an_added_dialect_can_follow_carriage_returns() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/zsh\r\n\r\necho $x\r\n",
            // ShellCheck reports the first one although the directive takes it out of the floor.
            "#!/bin/zsh\r\n# shellcheck disable=SC1017\r\necho $x\r\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(codes(&oracle).contains(&1017), "{script:?}");
            let classes = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&oracle), ["added-dialect"], "{script:?}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated), [] as [&str; 0], "{script:?}");
            let mut shifted = oracle;
            for finding in shifted.iter_mut().filter(|k| k.code == 1017) {
                finding.column -= 1;
            }
            assert_eq!(classes(&shifted), [] as [&str; 0], "{script:?}");
        }
    }

    #[test]
    fn a_problem_both_tools_report_does_not_block_the_sanction() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        let port = crate::port_keys("!;true", "-", shell).expect("port");
        assert_eq!(codes(&port), [1035]);
        let (comments, _) = runner.check_one("!;true", shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1035, 1072]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(
                "!;true",
                "-",
                shell,
                port,
                oracle,
                Some(&runner),
            ))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&[], &oracle), [""; 0]);
        let mut shifted = oracle;
        shifted[0].column += 1;
        assert_eq!(sanctions(&port, &shifted), [""; 0]);
    }

    #[test]
    fn a_script_the_shell_also_rejects_is_not_sanctioned() {
        let oracle = [key(1073), key(1072)];
        let runner = crate::oracle::test_oracle();
        let runner = runner.as_ref();
        assert!(sanctioned("if", "-", Some("bash"), &[], &oracle, runner).is_empty());
        // dash rejects `! # c`, so for a POSIX target the oracle is right.
        assert!(sanctioned("! # c", "-", Some("dash"), &[], &oracle, runner).is_empty());
    }

    #[test]
    fn an_ordinary_difference_is_never_sanctioned() {
        // Same script, but the disagreement is about an analysis code rather
        // than about whether the file parses at all.
        assert!(sanctioned("echo $1", "-", Some("bash"), &[key(2086)], &[], None).is_empty());
        assert!(
            sanctioned("! # c", "-", Some("bash"), &[key(1072)], &[key(1072)], None).is_empty()
        );
    }

    /// The port's and the oracle's findings for a script that names its own dialect.
    fn both(
        script: &str,
        shell: Option<&str>,
        runner: &Oracle,
    ) -> (Vec<CommentKey>, Vec<CommentKey>) {
        let port = crate::port_keys(script, "-", shell).expect("port");
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        (port, crate::oracle_keys(&comments))
    }

    /// The findings with one more that nothing explains, and with the first one of `codes` a
    /// column further.
    fn changed(keys: &[CommentKey], codes: &[i64]) -> [Vec<CommentKey>; 2] {
        let mut unrelated = keys.to_vec();
        unrelated.push(key(9999));
        let mut shifted = keys.to_vec();
        if let Some(k) = shifted.iter_mut().find(|k| codes.contains(&k.code)) {
            k.column += 1;
        } else {
            shifted.push(key(9998));
        }
        [unrelated, shifted]
    }

    /// The findings with one of them changed: each time another part of one finding, one finding
    /// twice, or one finding less where `other` has it too. Each comes with what was changed.
    fn doctored(keys: &[CommentKey], other: &[CommentKey]) -> Vec<(String, Vec<CommentKey>)> {
        let mut all = Vec::new();
        for (index, k) in keys.iter().enumerate() {
            let changes = [
                (
                    "column",
                    CommentKey {
                        column: k.column + 1,
                        ..k.clone()
                    },
                ),
                (
                    "line",
                    CommentKey {
                        line: k.line + 1,
                        ..k.clone()
                    },
                ),
                (
                    "end column",
                    CommentKey {
                        end_column: k.end_column + 1,
                        ..k.clone()
                    },
                ),
                (
                    "end line",
                    CommentKey {
                        end_line: k.end_line + 1,
                        ..k.clone()
                    },
                ),
                (
                    "level",
                    CommentKey {
                        level: "style?".to_string(),
                        ..k.clone()
                    },
                ),
                (
                    "message",
                    CommentKey {
                        message: format!("{}?", k.message),
                        ..k.clone()
                    },
                ),
                (
                    "fix",
                    CommentKey {
                        fix: Some(Vec::new()),
                        ..k.clone()
                    },
                ),
            ];
            for (what, changed) in changes {
                let mut with_it = keys.to_vec();
                with_it[index] = changed;
                all.push((format!("SC{} with another {what}", k.code), with_it));
            }
            let mut twice = keys.to_vec();
            twice.insert(index, k.clone());
            all.push((format!("SC{} twice", k.code), twice));
            if other.contains(k) {
                let mut without = keys.to_vec();
                without.remove(index);
                all.push((format!("no SC{}", k.code), without));
            }
        }
        all
    }

    /// The changes of [`doctored`] to the findings of either tool that are still sanctioned, and
    /// an SC1009 of the port that nothing explains.
    fn sanctioned_all_the_same(
        script: &str,
        shell: Option<&str>,
        port: &[CommentKey],
        oracle: &[CommentKey],
        runner: &Oracle,
    ) -> Vec<String> {
        let of_the_port = doctored(port, oracle)
            .into_iter()
            .chain(std::iter::once(("one more SC1009".to_string(), {
                let mut more = vec![key(1009)];
                more.extend_from_slice(port);
                more
            })))
            .map(|(what, port)| (format!("port: {what}"), port, oracle.to_vec()));
        let of_the_oracle = doctored(oracle, port)
            .into_iter()
            .map(|(what, oracle)| (format!("oracle: {what}"), port.to_vec(), oracle));
        of_the_port
            .chain(of_the_oracle)
            .filter(|(_, port, oracle)| {
                !sanctioned(script, "-", shell, port, oracle, Some(runner)).is_empty()
            })
            .map(|(what, ..)| what)
            .collect()
    }

    /// ShellCheck gives the errors of text in backticks and in a trap although a directive disables
    /// them, where the file fails later or the directive is not the file's own. The port does too.
    #[test]
    fn a_directive_hides_the_errors_of_nested_text_where_shellcheck_does() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/sh\n# shellcheck disable=all\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC1072\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC1009,SC1073\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC2086\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=all\ntrap '(' INT\nif\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1072\necho `(`\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=all\ntrap '(' INT\necho $1\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1000-SC1100\ntrap \\( INT\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1000-SC1072\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1072\necho a\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=all\necho a; trap '(' INT\n",
            "#!/bin/sh\nf() {\n  # shellcheck disable='SC1073'\n  echo \"`b; (`\"; echo `(`\n}\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!(port, oracle, "{script}");
            for code in FATAL_PARSE_CODES {
                assert!(codes(&port).contains(&code), "{script}: SC{code}");
            }
        }
        // A directive for the whole file holds where the file parses.
        for script in [
            "#!/bin/sh\n# shellcheck disable=all\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=all\ntrap '(' INT\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!((port, oracle), (Vec::new(), Vec::new()), "{script}");
        }
        // ShellCheck gives SC1008 for the shell too.
        let script = "#!/bin/mksh\n# shellcheck disable=SC1072\necho `(`\nif\n";
        let (port, oracle) = both(script, None, &runner);
        let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&classes), ["added-dialect"]);
        // `sh -n` reads no text of a trap and accepts this script. That is no reason to leave out
        // the errors of the text.
        let script = "#!/bin/sh\ntrap '(' INT\n";
        let (complete, oracle) = both(script, None, &runner);
        assert_eq!(complete, oracle);
        assert_eq!(codes(&oracle), [1009, 1073, 1072]);
        assert!(sanctioned(script, "-", None, &[], &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_dash_after_a_line_feed_in_an_expansion_needs_the_oracles_answer_for_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\necho \"${a/b\n-}\"\n",
            "#!/bin/bash\necho \"${a%x\n:-}\" \"${b}\"\n",
            "#!/bin/sh\necho \"${a#b\n[1]?}\"\n",
            "#!/bin/bash\necho \"${a/b\n-}\" \"${c#x\ny\n:?}\"\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, &oracle, runner))
            };
            assert_eq!(
                sanctions(&port, Some(&runner)),
                ["guard-after-line-feed"],
                "{script}"
            );
            assert_eq!(sanctions(&port, None), [""; 0]);
            for port in changed(&port, &[2154]) {
                assert_eq!(sanctions(&port, Some(&runner)), [""; 0], "{script}");
            }
        }
        // A `-` in the first line is a default for both, and one in a later line of a text is
        // no guard at all.
        assert_eq!(
            without_guards(
                "echo \"${a/b\n-}\"",
                &CommentKey {
                    column: 7,
                    end_line: 2,
                    end_column: 3,
                    ..key(2154)
                }
            ),
            Some("echo \"${a/b\n_}\"".to_string())
        );
        assert_eq!(
            without_guards(
                "echo \"${a/b\nc-}\"",
                &CommentKey {
                    column: 7,
                    end_line: 2,
                    end_column: 4,
                    ..key(2154)
                }
            ),
            None
        );
    }

    #[test]
    fn a_bats_test_without_a_name_needs_the_oracles_answer_for_one_with_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, shell) in [
            ("#!/bin/sh\n@test { echo; }\n", None),
            ("@test {\n  [ -e t ] || e\n}\n", Some("bash")),
            (
                "#!/usr/bin/env bats\nload x\n@test  \t{ run a; }\necho $1\n",
                None,
            ),
            (
                "#!/bin/bash\necho $1; @test { x=$1; cd a; }; echo $x\n@test {\n  cd b\n}\n",
                None,
            ),
        ] {
            let (port, oracle) = both(script, shell, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", shell, port, oracle, runner))
            };
            let tests = script.matches("@test").count();
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                vec!["bats-test-without-name"; tests],
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let mut changes = Vec::from(changed(&port, &[1073]).map(|port| (port, oracle.clone())));
            changes.extend(changed(&port, &[1072]).map(|port| (port, oracle.clone())));
            // The port has no tree to say what the oracle must find in the rest.
            let any = codes(&oracle);
            changes.extend(changed(&oracle, &any).map(|oracle| (port.clone(), oracle)));
            if !oracle.is_empty() {
                changes.push((port, oracle[1..].to_vec()));
            }
            for (port, oracle) in changes {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}\n{port:?}\n{oracle:?}"
                );
            }
        }
        // What the port finds in a test with a name is compared as well: here a warning that
        // only the port gives.
        let script = "#!/bin/bash\n@test { trap 'rm a' INT; }\n";
        let (port, oracle) = both(script, None, &runner);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["bats-test-without-name", "signal-only-cleanup-trap"]
        );
        // Both tools read a test with a name, and bats does too.
        let (port, oracle) = both(
            "#!/usr/bin/env bats\n@test \"a\" { true; }\n",
            None,
            &runner,
        );
        assert_eq!(port, oracle);
    }

    #[test]
    fn a_letter_with_a_case_needs_the_same_answers_for_a_letter_without_one() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\né=1\necho \"$é\"\n",
            "#!/bin/sh\nfor é in a b; do echo \"$é\"; done\n",
            "#!/bin/bash\naß=1\necho \"$aß\" \"${aß}\" $Σ&Σ\nexec {é}<&-\n",
            // The shells take the letter in the name of a function, and so do both tools.
            "#!/bin/bash\nÉ() { echo \"$1\"; }\nfunction ǆ { É x; }\nß=1 ǆ \"${ß}\"\n",
            // A variable with the name of a function.
            "#!/bin/bash\nß() { echo; }\nß=1\nfor ß in \"$ß\" \"${ß}\"; do ß; done\n",
            // The oracle reads the script as bash only when it is told to.
            "#!/bin/osh\né=1\necho \"$é\" $x\n",
            // The oracle gives SC3049 for the floor of yash, and the rules of yash drop it.
            "#!/bin/yash\ntrap 'echo' é\necho \"$é\"\n",
            // yash takes the letter in `${é}` and not in `$é`.
            "#!/bin/yash\né=1\necho \"$é\" \"$aé\"\n",
            // The message names the file `$é`, as it stands.
            "#!/bin/yash\n. \"$é\"; é=1\n",
            // The port takes the whole name where the shell does, as a name in ASCII.
            "#!/bin/ksh\nfor aé in 1; do echo \"$aé\" \"${aé:-x}\" $((aé + 1)); done\n",
            "#!/bin/zsh\nread -r éa; echo $éa ${É}; É=1\n",
            "#!/bin/yash\né() { local aé; aé=1; }; é; echo \"${aé}\" \"$aé\"\n",
            "#!/bin/ksh\nx=1; echo ${é$x} 'l'été a&é\n",
            // The name of a signal has a case, and the twin has none.
            "#!/bin/sh\ntrap 'echo' \"$é\" ${é}\n",
            // Both tools give SC1132 for each `&`, and neither gives one in the twin.
            "#!/bin/bash\necho a&é=1\ntrap 'a&ß=1' EXIT; echo a&b\n",
            // The same for what comes after a quote, and for a `\` that turns off an alias.
            "#!/bin/bash\necho 'l'été 'a\nb1'é \"c\nd\"É \"$\"é `e\nf`é \"$é\"\n",
            "#!/bin/bash\n\\été \"$é\" \\é `\\\\É \\\\ß`\né=1 \\é\n",
            // The port stops at the loop, and the oracle goes on to the quotes and the `&`.
            "for ß in \"3\n\"\"",
            "#!/bin/dash\nfor Σ in \"a\n\"é",
            "#!/bin/bash\nfor É in 'l'été a&é",
            // A line can continue between the parts of the function's head, and after `for`.
            "#!/bin/bash\né \\\n() { echo; }\né=1; é\n",
            "#!/bin/bash\nmy_é\\\n \\\n ( \\\n ) { echo; }; my_é \"$é\"\n",
            "#!/bin/bash\nfunction \\\n é { echo; }\né\nfor \\\n é in a; do :; done\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            let classes = sanctions(&port, &oracle, Some(&runner));
            let is_added = |name| script.starts_with(&format!("#!/bin/{name}"));
            let expected: &[&str] = if ["osh", "yash", "zsh"].into_iter().any(is_added) {
                &["letters-outside-ascii", "added-dialect"]
            } else {
                &["letters-outside-ascii"]
            };
            assert_eq!(classes, expected, "{script}");
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let any: Vec<i64> = port.iter().chain(&oracle).map(|k| k.code).collect();
            for port in changed(&port, &any) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
            for oracle in changed(&oracle, &any) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
        }
    }

    /// Both tools give these for a letter that has a case, and neither for one without. None of
    /// them is about the name of a variable.
    #[test]
    fn a_letter_explains_no_missing_finding_beside_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, codes) in [
            ("#!/bin/bash\ncurl http://h/a&été\n", &[1132][..]),
            ("#!/bin/bash\ncurl http://h/?a=1&été=2\n", &[1132]),
            ("#!/bin/zsh\ncurl http://h/?a=1&été=2\n", &[1132]),
            ("#!/bin/bash\necho 'l'été est lé'\n", &[1011]),
            ("#!/bin/sh\necho 'it'ß \"$ß\"\n", &[1011]),
            (
                "#!/bin/bash\nx=\"foo\nbar\"été\necho \"$x\"\n",
                &[1078, 1079],
            ),
            ("#!/bin/zsh\necho 'foo\nba1'été \"$é\"\n", &[1078, 1079]),
            ("#!/bin/bash\necho `foo\necho `été\n", &[1078, 1079]),
            ("#!/bin/bash\necho \"It costs $\"été\n", &[1135]),
        ] {
            let (port, oracle) = both(script, None, &runner);
            for code in codes {
                let without: Vec<_> = port.iter().filter(|k| k.code != *code).cloned().collect();
                assert!(without.len() < port.len(), "{script}: {code}");
                let classes = sanctioned(script, "-", None, &without, &oracle, Some(&runner));
                assert!(classes.is_empty(), "{script}: {code} {:?}", ids(&classes));
            }
        }
    }

    /// The oracle reads `$é` as an expansion, and gives no SC3049 for it. sh, dash and busybox read
    /// text there, as in `\$é`, and the text is a signal with a small letter.
    #[test]
    fn a_letter_explains_no_missing_sc3049() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for script in [
            "#!/bin/sh\ntrap 'echo' \"$é\"\n",
            "#!/bin/sh\ntrap 'echo' $é INT \"a$É\" \\$é '$é' é\n",
            "#!/bin/sh\nx() {\n\ttrap \"echo $é\" \"$aé$é\" \"$é\"; echo \"$(trap - $é)\"\n}\n",
            "#!/bin/sh\ncommand trap 'echo' \"$é\"\ntrap - \"$é\"\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)))
            };
            assert_eq!(sanctions(&port), ["letters-outside-ascii"], "{script}");
            let signals: Vec<_> = (0..port.len())
                .filter(|at| port[*at].code == 3049)
                .collect();
            assert!(!signals.is_empty(), "{script}");
            for at in signals {
                let mut without = port.clone();
                without.remove(at);
                if !sanctions(&without).is_empty() {
                    accepted.push(format!("{script}: no {:?}", port[at]));
                }
                let mut twice = port.clone();
                twice.insert(at, port[at].clone());
                if !sanctions(&twice).is_empty() {
                    accepted.push(format!("{script}: twice {:?}", port[at]));
                }
            }
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
        // bash knows no such finding, and ksh reads an expansion.
        for script in [
            "#!/bin/bash\ntrap 'echo' \"$é\"\n",
            "#!/bin/ksh\ntrap 'echo' \"$é\"\n",
        ] {
            let (mut port, oracle) = both(script, None, &runner);
            assert!(!sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
            let (signal, _) = both("#!/bin/sh\ntrap 'echo' \"$é\"\n", None, &runner);
            port.extend(signal.into_iter().filter(|k| k.code == 3049));
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    /// A port that takes a part of the name says so in a finding about that part.
    #[test]
    fn a_letter_explains_no_cut_of_a_name_that_the_shell_takes() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for header in ["#!/bin/ksh\n", "#!/bin/zsh\n", "#!/bin/yash\n"] {
            for body in [
                "for aé in 1; do echo \"${aé}\"; done\n",
                "read -r aé; echo \"${aé:-x}\"\n",
                "aé=1; echo $((aé + 1))\n",
            ] {
                let script = format!("{header}{body}");
                let (port, oracle) = both(&script, None, &runner);
                let sanctions = |port: &[CommentKey]| {
                    let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                    ids(&classes)
                };
                assert!(!codes(&port).contains(&2154), "{script}");
                assert!(port == oracle || !sanctions(&port).is_empty(), "{script}");
                let (mut cut, _) = both(&format!("{header}echo \"${{a}}\"\n"), None, &runner);
                cut.retain(|k| k.code == 2154);
                assert_eq!(cut.len(), 1);
                cut.extend(port.iter().cloned());
                assert_eq!(sanctions(&cut), [""; 0], "{script}");
            }
        }
    }

    /// yash keeps variables apart from functions, so the function is no use of the variable. Its name
    /// stays in the twin and in the findings about it, and the variable gets another one.
    #[test]
    fn a_letter_in_the_name_of_a_function_and_of_a_variable_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (body, code) in [
            ("aé() { :; }; aé x; aé=1\n", 2034),
            ("aé() { echo \"$1\"; }; aé; aé=1\n", 2034),
            ("aé() { :; }; aé x; for aé in a b; do :; done\n", 2034),
            ("aé() { :; }; aé x; echo \"${aé}\"\n", 2154),
        ] {
            let script = format!("#!/bin/yash\n{body}");
            let (port, oracle) = both(&script, None, &runner);
            let sanctions = |port: &[CommentKey]| {
                let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                ids(&classes)
            };
            let classes = sanctions(&port);
            assert!(classes.contains(&"letters-outside-ascii"), "{script}");
            let mut renamed = port.clone();
            let finding = renamed.iter_mut().find(|k| k.code == code);
            let message = &mut finding.expect("a finding about the variable").message;
            *message = message.replace("aé", "ab");
            assert_eq!(sanctions(&renamed), [""; 0], "{script}");
            let mut fewer = port.clone();
            fewer.retain(|k| k.code != 3033);
            assert_eq!(sanctions(&fewer), [""; 0], "{script}");
            for code in [code, 3033] {
                for port in changed(&port, &[code]) {
                    assert_eq!(sanctions(&port), [""; 0], "{script}");
                }
            }
        }
    }

    /// ksh93, zsh and yash run each script. The answer of a port that reads the names as bash does
    /// is wrong there.
    #[test]
    fn a_letter_explains_no_refusal_of_a_name_that_the_shell_takes() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for header in [
            "#!/bin/ksh\n",
            "#!/bin/sh\n# shellcheck shell=ksh\n",
            "#!/bin/zsh\n",
            "#!/usr/bin/yash\n",
        ] {
            for body in [
                "é=1\necho \"${é}\"\n",
                "for é in a b; do echo \"${é}\"; done\n",
                "été=(a b)\necho \"${été[1]}\"\nrm $1\n",
                "for é in a; do (\n",
            ] {
                let script = format!("{header}{body}");
                let (port, oracle) = both(&script, None, &runner);
                let sanctions = |port: &[CommentKey]| {
                    let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                    ids(&classes)
                };
                assert!(port == oracle || !sanctions(&port).is_empty(), "{script}");
                // As many lines as the header, so that each place is the same.
                let bash = format!(
                    "#!/bin/bash\n{}{body}",
                    "\n".repeat(header.lines().count() - 1)
                );
                let as_bash = crate::port_keys(&bash, "-", None).expect("port");
                assert_ne!(as_bash, port, "{script}");
                assert_eq!(sanctions(&as_bash), [""; 0], "{script}");
            }
        }
    }

    /// Both tools read a function before any `(`, and give SC1065 for what is inside. A port that
    /// takes no such letter gives the findings that it gives for `日`.
    #[test]
    fn a_letter_explains_no_refusal_of_a_function_with_parameters() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\né(a) { :; }\n",
            "#!/bin/sh\né(a, b) { :; }; rm $x\n",
            "#!/bin/bash\né(",
            "#!/bin/ksh\nif é \\\n (a) { :; }; then :; fi\n",
            "#!/bin/bash\ntime É(a) { :; }\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!(port, oracle, "{script}");
            let (without_the_letter, _) = both(&script.replace(['é', 'É'], "日"), None, &runner);
            assert_ne!(without_the_letter, port, "{script}");
            let classes = sanctioned(
                script,
                "-",
                None,
                &without_the_letter,
                &oracle,
                Some(&runner),
            );
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    /// Both tools read `\é` as an escape of a character, but not where it starts a command.
    #[test]
    fn a_letter_explains_no_sc1001_on_the_name_of_a_command() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in ["#!/bin/bash\n\\été a\n", "#!/bin/sh\n\\été \"$é\" $x\n"] {
            let (mut port, oracle) = both(script, None, &runner);
            assert!(!codes(&port).contains(&1001) && !codes(&oracle).contains(&1001));
            let (letter, _) = both("#!/bin/bash\n\\日té a\n", None, &runner);
            let mut extra = letter.into_iter().find(|k| k.code == 1001).expect("SC1001");
            extra.message = extra.message.replace('日', "é");
            port.insert(0, extra);
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    #[test]
    fn a_letter_changes_everywhere_but_in_the_name_of_a_function() {
        let script = "É() { ß=1; }; function  ǆ { É \"$É\" aÉ; }\nfunction\nǅ (\n)\n日=é";
        assert_eq!(
            function_names_with_a_case(script),
            HashSet::from(["É", "ǆ", "ǅ"])
        );
        // A line can continue wherever a blank can stand.
        assert_eq!(
            function_names_with_a_case(
                "a\\\né \\\n\t\\\n(\\\n ) { :; }\nfunction \\\n É { :; }\nß \\ \n()\nfunction\\\nǅ {"
            ),
            HashSet::from(["é", "É"])
        );
        // Both tools look for parameters after any `(`.
        assert_eq!(
            function_names_with_a_case("é(a) { :; }; É \\\n(; ß=(a)"),
            HashSet::from(["é", "É"])
        );
        let names = function_names_with_a_case(script);
        assert_eq!(
            with_other_letters(script, &names, &[], None, |_| '日'),
            "É() { 日=1; }; function  ǆ { É \"$日\" a日; }\nfunction\nǅ (\n)\n日=日"
        );
        assert_eq!(
            with_other_letters(script, &names, &[], None, neighbour_with_the_same_case),
            "É() { à=1; }; function  ǆ { É \"$Ê\" aÊ; }\nfunction\nǅ (\n)\n日=ê"
        );
        assert_eq!(neighbour_with_the_same_case('ÿ'), 'þ');
        let script = "\\été \"\\$é\" \\é=é 'é'été a&é";
        let all = |dialect| ChangedLetters::all(script, dialect).expect("letters to change");
        assert_eq!(
            all(Dialect::Bash).twin(),
            "\\ét日 \"\\$日\" \\é=日 '日'日t日 a&日"
        );
        assert_eq!(
            all(Dialect::Bash).in_names().twin(),
            "\\ét日 \"\\$日\" \\é=日 'é'ét日 a&é"
        );
        assert_eq!(
            all(Dialect::Yash).twin(),
            "\\étz \"\\$日\" \\é=z 'z'ztz a&z"
        );
        for dialect in [Dialect::Ksh, Dialect::Zsh] {
            assert_eq!(all(dialect).twin(), "\\étz \"\\$z\" \\é=z 'z'ztz a&z");
        }
        // The two letters of a pair stay one, and yash keeps the name of a function.
        let script = "é() { ß=1 É=$zé; }; é ${É}";
        let twin = |dialect| ChangedLetters::all(script, dialect).map(|letters| letters.twin());
        assert_eq!(
            twin(Dialect::Ksh).as_deref(),
            Some("y() { x=1 Y=$zy; }; y ${Y}")
        );
        assert_eq!(
            twin(Dialect::Yash).as_deref(),
            Some("é() { x=1 Y=$z日; }; é ${Y}")
        );
        // Two capital letters of one small letter, and a script with every ASCII letter.
        assert!(unused_ascii_letters("Ǆ ǅ ǆ").is_none());
        assert!(unused_ascii_letters("the quick brown fox jumps over the lazy dog é").is_none());
        // The name of a function is the name of a variable in these places.
        assert_eq!(
            with_other_letters(
                "É=1 É+=2 É[1]=3; for  É in ${É} ${!É}; do É; done",
                &HashSet::from(["É"]),
                &[],
                None,
                |_| '日'
            ),
            "日=1 日+=2 日[1]=3; for  日 in ${日} ${!日}; do É; done"
        );
    }

    #[test]
    fn a_finding_in_the_comments_before_a_refused_zsh_body_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/zsh\n\n#shellcheck e=\n # a\necho $x\n";
        let (port, oracle) = both(script, None, &runner);
        assert_eq!(codes(&oracle), [1071, 1107]);
        let sanctions = |oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&oracle), ["added-dialect"]);
        // The oracle never read the body.
        let in_the_body = port
            .iter()
            .find(|k| k.code == 2154)
            .expect("SC2154")
            .clone();
        assert_eq!(in_the_body.line, 5);
        let mut with_the_body = oracle.clone();
        with_the_body.push(in_the_body);
        assert_eq!(sanctions(&with_the_body), [""; 0]);
        for oracle in changed(&oracle, &[1107]) {
            assert_eq!(sanctions(&oracle), [""; 0]);
        }
    }

    #[test]
    fn a_nameless_test_needs_the_oracles_sc1009_for_the_construct_around_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for (script, around) in [
            ("#!/bin/bash\n@test { echo; }\n", None),
            ("#!/bin/bash\na && @test { echo; }\n", None),
            (
                "#!/bin/bash\nf() {\n  @test { echo; }\n}\n",
                Some((2, 5, "brace group")),
            ),
            (
                "#!/bin/bash\nif true; then @test { echo; }; fi\n",
                Some((2, 10, "then clause")),
            ),
            (
                "#!/bin/bash\n(@test { echo; })\n",
                Some((2, 1, "explicit subshell")),
            ),
            (
                "#!/bin/bash\necho \"$(@test { echo; })\"\n",
                Some((2, 7, "command expansion")),
            ),
            (
                "#!/bin/bash\nwhile a; do echo; @test  \t{ echo; }; done\n",
                Some((2, 1, "while loop")),
            ),
            (
                "#!/bin/sh\ntime @test { echo; }\n",
                Some((2, 1, "simple command")),
            ),
            // The note on the first line is the port's too.
            (
                "#!/bin/bash\necho $10\n{ @test { echo; }; }\n",
                Some((3, 1, "brace group")),
            ),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let given: Vec<_> = port
                .iter()
                .filter(|k| k.code == 1009)
                .map(|k| (k.line, k.column, k.message.clone()))
                .collect();
            let expected: Vec<_> = around
                .map(|(line, column, name)| {
                    let message = format!("The mentioned syntax error was in this {name}.");
                    (line, column, message)
                })
                .into_iter()
                .collect();
            assert_eq!(given, expected, "{script}");
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes)[0], "bats-test-without-name", "{script}");
            let mut wrong = sanctioned_all_the_same(script, None, &port, &oracle, &runner);
            // The oracle drops the note on a complete statement when the file fails, so a port
            // that does so too agrees with it. Everything else must stay as it is.
            wrong.retain(|what| what != "port: no SC1037");
            // The oracle has no SC1009, so its own findings do not miss it.
            let without: Vec<_> = port.iter().filter(|k| k.code != 1009).cloned().collect();
            if around.is_some()
                && !sanctioned(script, "-", None, &without, &oracle, Some(&runner)).is_empty()
            {
                wrong.push("port: no SC1009".to_string());
            }
            accepted.extend(wrong.into_iter().map(|what| format!("{script:?}: {what}")));
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
    }

    #[test]
    fn a_nameless_test_needs_the_error_of_bash_in_its_own_text() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            // `bash -n` reads no text in backticks, and accepts this script.
            "#!/bin/bash\necho \"`@test { echo ${x}; }`\"\n",
            // Bash refuses the test and its body.
            "#!/bin/bash\n@test { echo | then b; }\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            let test = NamelessTest::of(script, &port).expect("a test");
            assert!(
                test.is_refused_by_bash(script, "-", None, &runner),
                "{script}"
            );
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes)[0], "bats-test-without-name", "{script}");
        }
        assert_eq!(
            shell_accepts("echo \"`@test { echo ${x}; }`\"\n", "bash"),
            Some(true)
        );
        // Bash reads a group without `@test` before it. An error after the group is not its own.
        let script = "#!/bin/bash\n      { echo; }\na | then b\n";
        let test = NamelessTest {
            start: 12,
            brace: 18,
            refusal: key(1073),
            stop: key(1072),
        };
        assert_eq!(shell_accepts(script, "bash"), Some(false));
        assert!(!test.is_refused_by_bash(script, "-", None, &runner));
    }

    #[test]
    fn no_change_to_one_finding_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for (script, class) in [
            ("#!/bin/bash\necho \"${a/b\n-}\"\n", "guard-after-line-feed"),
            (
                "#!/bin/bash\necho \"${a/b\n-}\" \"${c#x\ny\n:?}\" $1\n",
                "guard-after-line-feed",
            ),
            (
                "#!/bin/bash\né=1\necho \"$é\" $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/ksh\né=1\necho \"$é\" ${é} $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/sh\ntrap 'echo' \"$é\" ${é} é\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/sh\ntrap 'echo' \"$é\" $É$é aé\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\necho a&é=1\ntrap 'a&ß=1' EXIT; echo a&b\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\necho 'l'été 'a\nb1'é \"c\nd\"É \"$\"é \"$é\"\n\\été \\é\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\né \\\n() { echo; }\né=1; é $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\nfor É in 'l'été \"a\nb\"É",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/zsh\n\n#shellcheck e=\n # a\necho $x\n",
                "added-dialect",
            ),
            (
                "#!/bin/bash\nfunction f#(){ e;}",
                "upstream-false-parse-error",
            ),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes), [class], "{script}");
            let wrong = sanctioned_all_the_same(script, None, &port, &oracle, &runner);
            accepted.extend(wrong.into_iter().map(|what| format!("{script:?}: {what}")));
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
    }

    /// The two negative tests for a script that bash accepts and the oracle rejects, on the
    /// oracle's side: what it finds besides the refusal is the port's to find at the same place.
    #[test]
    fn another_finding_of_the_oracle_is_no_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (script, shell) = ("!;true", Some("bash"));
        if shell_accepts(script, "bash") != Some(true) {
            return;
        }
        let port = crate::port_keys(script, "-", shell).expect("port");
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1035, 1072]);
        let sanctions = |oracle: &[CommentKey]| {
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                oracle,
                Some(&runner),
            ))
        };
        assert_eq!(sanctions(&oracle), ["upstream-false-parse-error"]);
        let mut shifted = oracle.clone();
        shifted[0].column += 1;
        assert_eq!(sanctions(&shifted), [""; 0]);
        let mut unrelated = oracle;
        unrelated.insert(1, key(9999));
        assert_eq!(sanctions(&unrelated), [""; 0]);
    }

    /// The oracle gives only the carriage return above the directive that hides its parse error.
    #[test]
    fn a_disabled_refusal_of_a_here_document_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#shellcheck disable=all\r\n<<'EOF'\r\nEOF\r";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port), [] as [i64; 0]);
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1017]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", shell, port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&[key(9999)], &oracle), [""; 0]);
        let mut shifted = oracle.clone();
        shifted[0].column -= 1;
        assert_eq!(sanctions(&port, &shifted), [""; 0]);
        let mut unrelated = oracle;
        unrelated.push(key(9999));
        assert_eq!(sanctions(&port, &unrelated), [""; 0]);
    }

    #[test]
    fn a_shebang_with_env_needs_the_oracles_answer_for_the_shell_in_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (shebang, classes) in [
            ("-S -u X bash", vec!["env-split-shebang"]),
            ("-S -C / dash", vec!["env-split-shebang"]),
            ("-S ${PROG}", vec!["env-split-shebang"]),
            ("-S A=\"\" ${PROG} -e", vec!["env-split-shebang"]),
            ("-S -u X zsh", vec!["added-dialect"]),
        ] {
            let script = format!("#!/usr/bin/env {shebang}\necho $1 ${{a[0]}}\n");
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(&script, "-", None, port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                classes,
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle, Some(&runner)), [""; 0]);
            let mut shifted = port.clone();
            if let Some(first) = shifted.first_mut() {
                first.column += 1;
                assert_eq!(sanctions(&shifted, &oracle, Some(&runner)), [""; 0]);
            }
            let mut elsewhere = oracle;
            for k in elsewhere.iter_mut().filter(|k| k.code == 1008) {
                k.column += 1;
            }
            assert_eq!(sanctions(&port, &elsewhere, Some(&runner)), [""; 0]);
        }
        // `env` refuses the open quote, and both tools say so.
        let script = "#!/usr/bin/env -S ${PROG} \"\necho hi\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        assert_eq!(port, crate::oracle_keys(&comments));
    }
}
