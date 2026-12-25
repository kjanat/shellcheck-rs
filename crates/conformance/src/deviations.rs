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
//! Adding a deviation means adding a class here, an entry in `PARITY-NOTES.md`
//! explaining what upstream does and why the port refuses to, and a test in the
//! port pinning the better behaviour.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::io::Write;
use std::process::Command;
use std::process::Stdio;

use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::data::shell_from_filename;
use rshellcheck_core::interface::Position;

use crate::CommentKey;
use crate::ReplacementKey;
use crate::oracle::Oracle;

/// The codes ShellCheck emits when a script does not parse: SC1073 names the
/// construct, SC1009 the enclosing one, SC1072 ends the run. Nothing else is
/// reported, and no analysis happens.
const FATAL_PARSE_CODES: [i64; 3] = [1073, 1009, 1072];

/// SC1044 says that no line ends a here document.
const UNTERMINATED_HERE_DOCUMENT: i64 = 1044;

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
    what: "upstream suppresses unchecked directory changes inside a final compound statement",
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

const BACKTICKS_OVER_LINES: Deviation = Deviation {
    id: "backticks-over-lines",
    what: "the port gives SC2016 for a command in backticks over several lines, as upstream does \
           for the same text on one line",
};

const DISABLED_PARSE_ERRORS: Deviation = Deviation {
    id: "disabled-parse-errors",
    what: "the port leaves out the parse errors of text in backticks or in a trap that a \
           directive disables",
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
    let refused = upstream_refuses_body(&root);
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
    // The oracle gives SC1103 for the floor too, and the others for the shebang alone.
    if let Some(flag) = flagged.first() {
        let is_given = if flag.code == 1103 {
            floor.contains(flag)
        } else {
            let shebang = format!("{}\n", script.lines().next()?);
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
    let given = oracle.iter().filter(|k| !flagged.contains(k));
    if refused && !given.eq(floor.iter().filter(|k| is_in_header(k))) {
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

fn completed_statement_notes(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> bool {
    if !oracle.iter().any(|k| k.code == 1072) {
        return false;
    }
    let extra: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
    if extra.is_empty()
        || extra
            .iter()
            .any(|k| !(1000..2000).contains(&k.code) || FATAL_PARSE_CODES.contains(&k.code))
    {
        return false;
    }
    if !port.iter().filter(|k| !extra.contains(k)).eq(oracle.iter()) {
        return false;
    }
    // Demand a complete, independently parsable prefix that reproduces every
    // extra finding exactly. Never waive an arbitrary added SC1xxx diagnostic.
    script
        .char_indices()
        .filter(|(_, c)| matches!(c, ';' | '\n' | '&'))
        .any(|(i, c)| {
            let prefix = &script[..i + c.len_utf8()];
            let parsed = rshellcheck_core::parser::parse_script_with(
                filename,
                prefix,
                shell.is_some(),
                shell_hint(filename, shell),
            );
            if parsed.root.is_none()
                || parsed
                    .notes
                    .iter()
                    .any(|n| FATAL_PARSE_CODES.contains(&n.code))
            {
                return false;
            }
            crate::port_keys(prefix, filename, shell)
                .is_ok_and(|keys| extra.iter().all(|k| keys.contains(k)))
        })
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

// Recognize the upstream predicate AND an ancestor that can overwrite the
// command's status. Match the precise diagnostic span; never waive SC2164 by code.
fn function_tail_cd(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> bool {
    use rshellcheck_core::ast::InnerToken;
    let extra: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
    if extra.is_empty() || extra.iter().any(|k| k.code != 2164) {
        return false;
    }
    let remaining: Vec<_> = port.iter().filter(|k| !extra.contains(k)).collect();
    if !remaining.iter().copied().eq(oracle.iter()) {
        return false;
    }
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
    extra.iter().all(|finding| {
        tokens.values().any(|command| {
            if !matches!(&*command.inner, InnerToken::T_SimpleCommand { .. })
                || !(match &*command.inner {
                    InnerToken::T_SimpleCommand { words, .. } => words
                        .first()
                        .and_then(rshellcheck_core::ast_lib::get_literal_string),
                    _ => None,
                })
                .is_some_and(|name| matches!(name.as_str(), "cd" | "pushd" | "popd"))
            {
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
                    InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_Backticked(_)
                    | InnerToken::T_Banged(_)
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
const WITHHELD: [(&Deviation, &[i64], WithheldWarnings); 2] = [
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

/// The oracle's findings without the parse errors that a directive disables and the port leaves
/// out. Upstream gives them for text in backticks or in a trap, where the file fails later or
/// the directive is not the file's own. The port must give each of them at the same place, as
/// often as the oracle does, once the directives that name such a code are misspelt, and
/// [`covers_the_place`] asks the oracle whether they hold there. `None` where none qualifies.
fn without_disabled_parse_errors(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_missing = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code) && !port.contains(k);
    if !oracle.iter().any(is_missing) {
        return None;
    }
    let undisabled = with_directives(script, |value| {
        let names_one = FATAL_PARSE_CODES.iter().any(|code| disables(value, *code));
        names_one.then_some("disablE=all")
    });
    if undisabled == script {
        return None;
    }
    let reported = crate::port_keys(&undisabled, filename, shell).ok()?;
    let nested: Vec<_> = reported
        .iter()
        .filter(|k| k.code == 1072)
        .filter_map(|k| byte_at(script, k.line, k.column))
        .flat_map(|error| nested_text_around(script, error))
        .collect();
    // SC1072 stands in the text. SC1009 and SC1073 name what is around it, which starts earlier,
    // so they belong to the first text that ends after them.
    let text_of = |k: &CommentKey| {
        let at = byte_at(script, k.line, k.column)?;
        let text = nested.iter().filter(|text| at <= text.end);
        text.min_by_key(|text| text.end)
            .filter(|text| k.code != 1072 || at + 1 >= text.start)
    };
    let is_disabled = |k: &CommentKey| {
        is_missing(k)
            && times(&reported, k) == times(oracle, k)
            && text_of(k)
                .is_some_and(|text| covers_the_place(script, filename, shell, k.code, text, runner))
    };
    let rest: Vec<_> = oracle.iter().filter(|k| !is_disabled(k)).cloned().collect();
    (rest.len() < oracle.len()).then_some(rest)
}

/// Whether a directive that names a code holds for a text in backticks or in a trap. The oracle
/// tells: for the text `a&b` it gives SC1132, and none once these directives name SC1132. What
/// else it finds must be the same in both answers.
fn covers_the_place(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    code: i64,
    text: &std::ops::Range<usize>,
    runner: Option<&Oracle>,
) -> bool {
    // Upstream reads no body for a dialect it lacks.
    let floor = parsed_root(script, filename)
        .and_then(|root| rshellcheck_core::analyzer_lib::named_dialect(&root))
        .filter(|dialect| shell.is_none() && dialect.is_added())
        .map(|dialect| Dialect::from(dialect.floor()).name());
    let is_quoted = script[..text.start].ends_with(['`', '\'', '"']);
    let probe = format!(
        "{}{}{}",
        &script[..text.start],
        if is_quoted { "a&b" } else { "a\\&b" },
        &script[text.end..]
    );
    let before = script[..text.start].rsplit('\n').next().unwrap_or_default();
    let (Ok(line), Ok(column)) = (
        i64::try_from(script[..text.start].matches('\n').count() + 1),
        i64::try_from(before.chars().count() + 1),
    ) else {
        return false;
    };
    // No tool has this code. The directive stays one, since the precedence of a fix counts it.
    let another = "disable=SC9999";
    let ask = |names_the_code: &'static str| {
        let twin = with_directives(&probe, |value| {
            if disables(value, code) {
                Some(names_the_code)
            } else {
                disables(value, 1132).then_some(another)
            }
        });
        let answer = oracle_on_a_twin(runner?, &twin, filename, floor.or(shell))?;
        // Upstream counts the columns of a quoted trap from the quote.
        let is_the_warning = |k: &CommentKey| {
            k.code == 1132 && k.line == line && (column..=column + 2).contains(&k.column)
        };
        let warnings = answer.iter().filter(|k| is_the_warning(k)).count();
        let rest: Vec<_> = answer.into_iter().filter(|k| k.code != 1132).collect();
        Some((warnings, rest))
    };
    ask(another)
        .zip(ask("disable=SC1132"))
        .is_some_and(|((warnings, rest), (disabled, same))| {
            warnings == 1 && disabled == 0 && rest == same
        })
}

/// The texts that upstream parses apart and that hold a place: between two backticks, and the
/// first argument of a `trap`.
fn nested_text_around(script: &str, at: usize) -> Vec<std::ops::Range<usize>> {
    let is_escaped = |index: usize| {
        let backslashes = script[..index].bytes().rev().take_while(|b| *b == b'\\');
        backslashes.count() % 2 == 1
    };
    let backticks: Vec<usize> = script
        .match_indices('`')
        .map(|(index, _)| index)
        .filter(|index| !is_escaped(*index))
        .collect();
    let closing = backticks.partition_point(|index| *index < at);
    let in_backticks = closing
        .checked_sub(1)
        .zip(backticks.get(closing))
        .map(|(opening, end)| backticks[opening] + 1..*end);
    let in_traps = script.match_indices("trap").filter_map(|(command, name)| {
        let after = &script[command + name.len()..];
        let argument = after.trim_start_matches([' ', '\t']);
        if argument.len() == after.len() {
            return None;
        }
        let argument = argument.strip_prefix('$').unwrap_or(argument);
        let start = script.len() - argument.len();
        let quote = argument.chars().next().filter(|c| ['\'', '"'].contains(c));
        let start = start + quote.map_or(0, char::len_utf8);
        let (end, _) = script[start..].char_indices().find(|(index, c)| {
            quote.map_or_else(
                || c.is_whitespace() || ";&|()<>".contains(*c),
                |quote| *c == quote,
            ) && (quote == Some('\'') || !is_escaped(start + index))
        })?;
        Some(start..start + end)
    });
    in_backticks
        .into_iter()
        .chain(in_traps)
        .filter(|text| (text.start..=text.end).contains(&(at + usize::from(at < text.start))))
        .collect()
}

/// Whether the value of a `disable=` names a code. The end of a range is not in it.
fn disables(value: &str, code: i64) -> bool {
    let number = |text: &str| text.strip_prefix("SC").unwrap_or(text).parse::<i64>().ok();
    value
        .split(',')
        .any(|element| match element.split_once('-') {
            Some((from, to)) => number(from)
                .zip(number(to))
                .is_some_and(|(from, to)| (from..to).contains(&code)),
            None => element == "all" || number(element) == Some(code),
        })
}

/// The script with another key and value for each `disable=` in a directive that `other` gives
/// one for its value.
fn with_directives(script: &str, other: impl Fn(&str) -> Option<&'static str>) -> String {
    let is_blank = [' ', '\t'];
    let mut changed = String::with_capacity(script.len());
    for line in script.split_inclusive('\n') {
        let directive = line.match_indices('#').find_map(|(hash, _)| {
            let keys = line[hash + 1..]
                .trim_start_matches(is_blank)
                .strip_prefix("shellcheck")?;
            keys.starts_with(is_blank).then(|| line.len() - keys.len())
        });
        let (before, mut keys) = line.split_at(directive.unwrap_or(line.len()));
        changed.push_str(before);
        while let Some((key, tail)) = keys.split_once("disable=") {
            changed.push_str(key);
            let quote = tail.chars().next().filter(|c| ['\'', '"'].contains(c));
            let text = &tail[quote.map_or(0, char::len_utf8)..];
            let end = text
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ','))
                .unwrap_or(text.len());
            let (value, rest) = text.split_at(end);
            let rest = quote
                .and_then(|quote| rest.strip_prefix(quote))
                .unwrap_or(rest);
            if key.ends_with(is_blank)
                && let Some(new) = other(value)
            {
                changed.push_str(new);
            } else {
                changed.push_str("disable=");
                changed.push_str(&tail[..tail.len() - rest.len()]);
            }
            keys = rest;
        }
        changed.push_str(keys);
    }
    changed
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
/// `None` for a dialect beyond upstream's, whose shell this harness does not ask, and for a script
/// that the port can't parse.
pub fn interpreter(script: &str, filename: &str, shell: Option<&str>) -> Option<&'static str> {
    let parameters = port_parameters(script, filename, shell)?;
    if parameters.dialect.is_added() {
        return None;
    }
    Some(match parameters.shell {
        Shell::Bash => "bash",
        Shell::Sh | Shell::Dash => "dash",
        Shell::Ksh => "ksh",
        Shell::BusyboxSh => "busybox",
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

/// Whether the oracle misses the end of a here document only for the quotes in its word. The
/// evidence is the oracle's own answer on the twin of the script, which must equal the port's.
/// What else the oracle finds in the script itself, the port must find too, and as many times.
fn here_document_end(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    ask_the_oracle: impl Fn(&str) -> Option<Vec<CommentKey>>,
) -> bool {
    let is_the_refusal = |key: &CommentKey| {
        key.code == UNTERMINATED_HERE_DOCUMENT || FATAL_PARSE_CODES.contains(&key.code)
    };
    [1072, UNTERMINATED_HERE_DOCUMENT]
        .iter()
        .all(|code| codes(oracle).contains(code))
        && oracle
            .iter()
            .all(|key| is_the_refusal(key) || times(oracle, key) <= times(port, key))
        && here_document_twin(script, filename, shell)
            .and_then(|twin| ask_the_oracle(&twin))
            .is_some_and(|keys| keys == port)
}

/// The script with the word of each here document in one pair of quotes, padded with spaces to
/// the length of the word. `None` where no word changes, or where one can't keep its length.
/// A tab in a word moves the columns after it.
fn here_document_twin(script: &str, filename: &str, shell: Option<&str>) -> Option<String> {
    use rshellcheck_core::ast::InnerToken;
    let parsed = rshellcheck_core::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let mut words = Vec::new();
    parsed.root?.visit_preorder(&mut |token| {
        if let InnerToken::T_HereDoc { delim, .. } = &*token.inner {
            words.push((token.id(), delim.clone()));
        }
    });
    let mut is_changed = false;
    for (id, end) in words {
        let (from, to) = parsed.positions.get(&id)?;
        let line = lines.get_mut(usize::try_from(from.line).ok()?.checked_sub(1)?)?;
        let range = index_at_column(line, from.column)..index_at_column(line, to.column);
        if from.line != to.line || line.get(range.clone())?.iter().copied().eq(end.chars()) {
            continue;
        }
        let quoted = format!("'{end}'");
        let moves_a_tab = line[range.clone()].contains(&'\t');
        if moves_a_tab || end.contains('\'') || quoted.chars().count() > range.len() {
            return None;
        }
        let twin: Vec<char> = format!("{quoted:<width$}", width = range.len())
            .chars()
            .collect();
        is_changed |= line[range.clone()] != twin[..];
        line.splice(range, twin);
    }
    let lines: Vec<String> = lines.iter().map(|line| line.iter().collect()).collect();
    is_changed.then(|| lines.join("\n"))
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

fn codes(keys: &[CommentKey]) -> Vec<i64> {
    keys.iter().map(|k| k.code).collect()
}

const CLASSES: [&Deviation; 15] = [
    &LETTERS_OUTSIDE_ASCII,
    &INTERPRETER_PATH_TYPO,
    &SIGNAL_ONLY_CLEANUP_TRAP,
    &REFUSED_BY_BASH,
    &BACKTICKS_OVER_LINES,
    &GUARD_AFTER_LINE_FEED,
    &STABLE_TRAP_VARIABLES,
    &EQUAL_CONSTANTS,
    &DISABLED_PARSE_ERRORS,
    &ADDED_DIALECT,
    &COMPLETED_PARSE_NOTES,
    &UNCLOSED_TEST_QUOTE,
    &FUNCTION_TAIL_CD,
    &BATS_TEST_WITHOUT_NAME,
    &FALSE_PARSE_ERROR,
];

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
    explain(&CLASSES, script, filename, shell, port, oracle, runner).unwrap_or_default()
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
    if enabled(&FALSE_PARSE_ERROR)
        && let Some(rest) = hash_in_a_function_name(
            classes, script, filename, shell, port, oracle, runner,
        )
        .or_else(|| nothing_to_negate(classes, script, filename, shell, port, oracle, runner))
    {
        return with(&FALSE_PARSE_ERROR, Some(rest));
    }
    if enabled(&LETTERS_OUTSIDE_ASCII)
        && let Some(rest) =
            letters_with_a_case(classes, script, filename, shell, port, oracle, runner)
    {
        return with(&LETTERS_OUTSIDE_ASCII, Some(rest));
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
    if enabled(&DISABLED_PARSE_ERRORS)
        && let Some(rest) =
            without_disabled_parse_errors(script, filename, shell, port, oracle, runner)
    {
        return with(
            &DISABLED_PARSE_ERRORS,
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
    if enabled(&COMPLETED_PARSE_NOTES)
        && completed_statement_notes(script, filename, shell, port, oracle)
    {
        return Some(vec![&COMPLETED_PARSE_NOTES]);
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
    if !enabled(&FALSE_PARSE_ERROR) {
        return None;
    }
    let explained = false_parse_error(script, filename, shell, port, oracle, runner);
    explained.then(|| vec![&FALSE_PARSE_ERROR])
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
    let (comments, status) = runner.check_named(&name, twin, shell, None).ok()?;
    // ShellCheck ends with 1 after a report with findings, and with 0 after one without.
    (status == i32::from(!comments.is_empty())).then(|| crate::oracle_keys(&comments))
}

/// The script with ` :` after each `!` that negates nothing, and the port's findings on it. The
/// status of `! :` is that of `!` alone. `None` where the script has no such `!`, or where the
/// port's findings on the twin are not those on the script, two columns further on behind a `!`.
/// The twin has a space after each `!`, so it lacks the SC1035 that both tools give for a missing
/// one. The oracle stops at the first `!` of the script, so its SC1035 for a later one is in its
/// answer on the script with a command after every other `!`. What else it finds there, the port
/// must find too. Without that answer the port gives the note alone, and there is no twin.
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
    let oracle_gives = |k: &CommentKey| {
        let is_another = |bang: &(i64, i64)| *bang != (k.line, k.column - 1);
        let others: Vec<_> = bangs.iter().copied().filter(is_another).collect();
        // With no other `!`, the oracle has answered for this text.
        let answer = (!others.is_empty())
            .then(|| with_commands_after(script, &others))
            .flatten()
            .and_then(|twin| oracle_on_a_twin(runner?, &twin, filename, shell));
        answer.is_some_and(|keys| {
            let ours: Vec<_> = port.iter().map(|k| in_the_twin(&others, k)).collect();
            let is_ours = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code) || ours.contains(k);
            keys.iter().all(is_ours) && times(&keys, &in_the_twin(&others, k)) == times(port, k)
        })
    };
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
    let (column, end_column) =
        columns_in_the_twin(bangs, (k.line, k.column), (k.end_line, k.end_column));
    let fix = k.fix.as_ref().map(|replacements| {
        let moved = |r: &crate::ReplacementKey| {
            let (column, end_column) =
                columns_in_the_twin(bangs, (r.line, r.column), (r.end_line, r.end_column));
            crate::ReplacementKey {
                column,
                end_column,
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

/// The parse-error class of [`sanctioned`], where the oracle misses the end of a here document.
fn false_parse_error(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    let ask_the_oracle = |twin: &str| oracle_on_a_twin(runner?, twin, filename, shell);
    here_document_end(script, filename, shell, port, oracle, ask_the_oracle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(deviations: &[&Deviation]) -> Vec<&'static str> {
        deviations.iter().map(|d| d.id).collect()
    }

    fn key(code: i64) -> CommentKey {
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

    /// A stand-in for the oracle. It answers a script that holds `text` with `keys`, and ends
    /// with 2 where `fails`, else as ShellCheck ends. It finds nothing in any other script.
    #[cfg(unix)]
    fn answering(
        scratch: &crate::oracle::testing::Scratch,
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
            "for file; do :; done\n{}echo '{{\"comments\":[]}}'",
            answers.concat()
        );
        crate::oracle::testing::fake_oracle(scratch.path(), &body)
    }

    /// The classes for a difference, where the oracle's answer to each probe is one of `answers`.
    #[cfg(unix)]
    fn sanctions_with_answers(
        test: &str,
        (script, filename, shell): (&str, &str, Option<&str>),
        port: &[CommentKey],
        oracle: &[CommentKey],
        answers: &[(&str, &[CommentKey], bool)],
    ) -> Vec<&'static str> {
        let scratch = crate::oracle::testing::Scratch::new(test);
        let runner = answering(&scratch, answers);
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

    #[test]
    fn completed_notes_require_exact_independent_prefix_evidence() {
        let script = "echo $10\nif\n";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 1037).cloned().collect();
        assert!(completed_statement_notes(
            script,
            "-",
            Some("bash"),
            &port,
            &oracle
        ));
        let mut shifted = port.clone();
        shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
        assert!(!completed_statement_notes(
            script,
            "-",
            Some("bash"),
            &shifted,
            &oracle
        ));
        let mut unrelated = port;
        unrelated.push(key(1100));
        assert!(!completed_statement_notes(
            script,
            "-",
            Some("bash"),
            &unrelated,
            &oracle
        ));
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
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["unclosed-test-quote", "completed-statement-notes"]
        );
        for excluded in [&UNCLOSED_TEST_QUOTE, &COMPLETED_PARSE_NOTES] {
            let classes = without(&[excluded]);
            assert!(
                explain(&classes, script, "-", shell, &port, &oracle, None).is_none(),
                "{}",
                excluded.id
            );
        }
        let mut unrelated = port;
        unrelated.push(key(9999));
        assert!(sanctioned(script, "-", shell, &unrelated, &oracle, None).is_empty());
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

    /// Bash accepts `! # c`. That says nothing about a shell beyond upstream's.
    #[test]
    fn no_interpreter_answers_for_a_dialect_beyond_upstreams() {
        assert_eq!(interpreter("echo hi", "-", Some("zsh")), None);
        let runner = crate::oracle::test_oracle();
        for name in ["zsh", "osh", "brush"] {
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
            let runner = fake_oracle(scratch.path(), body);
            let shell = Some("bash");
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
            let changes: [fn(&mut Vec<CommentKey>); 6] = [
                |keys| keys.push(key(9999)),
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
            let runner = fake_oracle(scratch.path(), &body);
            let oracle = std::slice::from_ref(&stop);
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

    #[test]
    fn a_here_document_that_only_the_oracle_leaves_open_is_sanctioned() {
        let script = "\tcat <<'a'b >f\n$x\nab\necho $undefined\n";
        let oracle = [key(1009), key(1073), key(1044), key(1072)];
        let shell = Some("bash");
        assert_eq!(
            here_document_twin(script, "-", shell).as_deref(),
            Some("\tcat <<'ab' >f\n$x\nab\necho $undefined\n")
        );
        // The port agrees with upstream on the twin, so it stands in for the oracle here.
        let ask = |twin: &str| crate::port_keys(twin, "-", shell).ok();
        let accepts =
            |port: &[CommentKey]| here_document_end(script, "-", shell, port, &oracle, ask);
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert!(accepts(&port));
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(!accepts(&unrelated));
        let mut shifted = port.clone();
        shifted[0].line += 1;
        assert!(!accepts(&shifted));
        assert!(!here_document_end(
            script,
            "-",
            shell,
            &port,
            &oracle,
            |_| None
        ));
        assert!(!here_document_end(
            script,
            "-",
            shell,
            &port,
            &oracle[..2],
            ask
        ));
        // What the oracle finds besides the refusal is the port's to find as well.
        let with = |more: CommentKey| [&oracle[..], &[more]].concat();
        let accepts_oracle =
            |oracle: &[CommentKey]| here_document_end(script, "-", shell, &port, oracle, ask);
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

    #[test]
    fn a_parse_error_that_a_directive_disables_needs_the_ports_answer_without_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/sh\n# shellcheck disable=all\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC1072\necho `(`\nif\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1072\necho `(`\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=all\ntrap '(' INT\necho $1\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1000-SC1100\ntrap \\( INT\n",
            "#!/bin/sh\nf() {\n  # shellcheck disable='SC1073'\n  echo \"`b; (`\"; echo `(`\n}\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            assert_eq!(
                sanctions(&port, &oracle),
                ["disabled-parse-errors"],
                "{script}"
            );
            assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
            for oracle in changed(&oracle, &FATAL_PARSE_CODES) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}");
            }
            let [unrelated, _] = changed(&port, &[]);
            assert_eq!(sanctions(&unrelated, &oracle), [""; 0], "{script}");
        }
        // The oracle gives the errors with SC1008, and again when it is told to read ksh.
        let script = "#!/bin/mksh\n# shellcheck disable=SC1072\necho `(`\nif\n";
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
            [
                "disabled-parse-errors",
                "added-dialect",
                "disabled-parse-errors"
            ]
        );
        // Without a directive that names the code and holds for the command, the port has no
        // reason to leave an error out.
        for script in [
            "#!/bin/sh\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=SC2086\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=SC1009,SC1073\necho `(`\nif\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1000-SC1072\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1072\necho a\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=all\necho a; trap '(' INT\n",
        ] {
            let (complete, oracle) = both(script, None, &runner);
            let port: Vec<_> = complete
                .iter()
                .filter(|k| k.code != 1072)
                .cloned()
                .collect();
            assert!(port.len() < complete.len(), "{script}");
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}");
        }
        // `sh -n` reads no text of a trap and accepts this script. That is no reason to leave out
        // the errors of the text.
        let script = "#!/bin/sh\ntrap '(' INT\n";
        let (complete, oracle) = both(script, None, &runner);
        assert_eq!(complete, oracle);
        assert_eq!(codes(&oracle), [1009, 1073, 1072]);
        assert!(sanctioned(script, "-", None, &[], &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_directive_changes_only_where_it_names_the_code() {
        for value in [
            "all",
            "SC1072",
            "1072",
            "SC2086,SC1072",
            "SC1000-SC1073",
            "1000-1073",
        ] {
            assert!(disables(value, 1072), "{value}");
        }
        for value in ["", "SC1073", "SC1000-SC1072", "SC10720", "SC2086,SC1009"] {
            assert!(!disables(value, 1072), "{value}");
        }
        let script = "a disable=all\n#shellcheck x=y disable=SC1072 disable='all' # b\n\
                      { # shellcheck  disable=SC2086,SC1009\n# shellcheckdisable=all\n";
        let changed = with_directives(script, |value| disables(value, 1072).then_some("new=1"));
        assert_eq!(
            changed,
            "a disable=all\n#shellcheck x=y new=1 new=1 # b\n\
             { # shellcheck  disable=SC2086,SC1009\n# shellcheckdisable=all\n"
        );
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
            (
                "#!/bin/sh\n# shellcheck disable=all\necho `(`\nif\n",
                "disabled-parse-errors",
            ),
            (
                "#!/bin/sh\necho hi\n# shellcheck disable=SC1072\necho `(`\n",
                "disabled-parse-errors",
            ),
            (
                "#!/bin/sh\necho hi\n# shellcheck disable=all\ntrap '(' INT\necho $1\n",
                "disabled-parse-errors",
            ),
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
}
