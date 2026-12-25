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

use std::collections::HashSet;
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
    what: "the port takes no letter outside ASCII in the name of a variable, as the shells do; \
           upstream takes one that has a case",
};

/// The codes upstream emits for an unknown interpreter: SC1071 for a shell on
/// its refusal list, SC1008 for any other shebang, SC1103 for a `shell=`
/// directive.
const UNKNOWN_INTERPRETER_CODES: [i64; 3] = [1071, 1008, 1103];

/// The shell the parser assumes before it reads the script: the one `--shell`
/// names, else the one the file name's extension implies, as
/// `checker::check_script_as` decides it for the port's own run.
fn shell_hint(filename: &str, shell: Option<&str>) -> Option<Shell> {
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
    let (comments, _) = runner?.check_one(script, Some(floor_name)).ok()?;
    let floor = crate::oracle_keys(&comments);
    // Upstream still checks the shebang of a body it refuses, and the comments before the
    // first command.
    let header = 1 + script
        .lines()
        .skip(1)
        .take_while(|line| line.trim_start().is_empty() || line.trim_start().starts_with('#'))
        .count();
    let is_in_header = |k: &CommentKey| usize::try_from(k.line).is_ok_and(|line| line <= header);
    if refused
        && !oracle
            .iter()
            .all(|k| flagged.contains(&k) || (is_in_header(k) && floor.contains(k)))
    {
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
    let removed: Vec<_> = oracle.iter().filter(|k| !port.contains(k)).collect();
    let added: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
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
        || !port
            .iter()
            .filter(|k| *k != new)
            .eq(oracle.iter().filter(|k| *k != old))
    {
        return false;
    }
    let eof = script.chars().fold((1, 1), |(line, col), c| match c {
        '\n' => (line + 1, 1),
        '\t' => (line, col + 8 - ((col - 1) % 8)),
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

/// The oracle's findings without those of `codes` that the port lacks and withholds itself.
/// `None` where none qualifies.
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
        .filter(|k| !is_missing(k) || !withheld.contains(k))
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

/// The port's findings without SC9003, where the oracle lacks it, the port's own check finds it at
/// that place, and bash refuses the script.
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
    let is_ours = |k: &CommentKey| k.code == 9003 && !oracle.contains(k) && reported.contains(k);
    let bash_refuses =
        || crate::syntax_errors::bash_refusal(script).is_ok_and(|refusal| refusal.is_some());
    if !port.iter().any(is_ours) || !bash_refuses() {
        return None;
    }
    Some(port.iter().filter(|k| !is_ours(k)).cloned().collect())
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
                    .and_then(|runner| runner.check_one(&twin, Some(floor)).ok())
                    .is_some_and(|(comments, _)| crate::oracle_keys(&comments).contains(&finding))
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

/// The index of the byte at a line and a column of a report, where each character is one column.
fn byte_at(script: &str, line: i64, column: i64) -> Option<usize> {
    let line = usize::try_from(line).ok()?.checked_sub(1)?;
    let column = usize::try_from(column).ok()?.checked_sub(1)?;
    let start: usize = script.split_inclusive('\n').take(line).map(str::len).sum();
    let (offset, _) = script[start..].char_indices().nth(column)?;
    Some(start + offset)
}

/// The port's findings without each SC2154 that the oracle lacks for an expansion where a `-` or
/// a `?` starts a line. Upstream's pattern for a default matches at the start of each line of
/// what follows the name. The evidence is the oracle's answer with `_` for that character, which
/// must hold the finding.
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
    let is_ours = |k: &CommentKey| {
        is_added(k)
            && without_guards(script, k).is_some_and(|twin| {
                runner
                    .and_then(|runner| runner.check_one(&twin, Some(floor)).ok())
                    .is_some_and(|(comments, _)| crate::oracle_keys(&comments).contains(k))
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
/// the directive is not the file's own. The port must give each of them at the same place once
/// the directives that name such a code are misspelt, and [`covers_the_place`] asks the oracle
/// whether they hold there. `None` where none qualifies.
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
            && reported.contains(k)
            && text_of(k)
                .is_some_and(|text| covers_the_place(script, filename, shell, k.code, text, runner))
    };
    let rest: Vec<_> = oracle.iter().filter(|k| !is_disabled(k)).cloned().collect();
    (rest.len() < oracle.len()).then_some(rest)
}

/// Whether a directive that names a code holds for a text in backticks or in a trap. The oracle
/// tells: for the text `a&b` it gives SC1132, and none once these directives name SC1132.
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
    // Upstream counts the columns of a quoted trap from the quote.
    let warns =
        |names_the_code: &'static str| {
            let twin = with_directives(&probe, |value| {
                if disables(value, code) {
                    Some(names_the_code)
                } else {
                    disables(value, 1132).then_some("disablE=all")
                }
            });
            let (comments, _) = runner?.check_one(&twin, floor.or(shell)).ok()?;
            Some(crate::oracle_keys(&comments).iter().any(|k| {
                k.code == 1132 && k.line == line && (column..=column + 2).contains(&k.column)
            }))
        };
    warns("disablE=all") == Some(true) && warns("disable=SC1132") == Some(false)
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

/// The classes of what else differs, where the port alone rejects the file at a bats `@test`
/// without a name. Bats reads a test only where a name stands before the `{`, and bash refuses
/// what is left. The twin has the name `a` there, and both tools can read it. The oracle must
/// find the same in both, and what it finds in the twin is compared with the port.
fn bats_test_without_name(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let rejection = "Couldn't parse this bats @test. Fix to allow more checks.";
    let test = port
        .iter()
        .find(|k| k.code == 1073 && k.message == rejection)?;
    let start = byte_at(script, test.line, test.column)?;
    let line = script[start..].lines().next()?;
    let is_blank = [' ', '\t'];
    // `@test[[:blank:]]+(.*[^[:blank:]])[[:blank:]]+\{(.*)$` is what bats reads as a test.
    let after = line.strip_prefix("@test")?;
    let body = after.trim_start_matches(is_blank);
    if body.len() == after.len()
        || !body.starts_with('{')
        || body.contains(" {")
        || body.contains("\t{")
    {
        return None;
    }
    let brace = start + line.len() - body.len();
    let column = test.column + i64::try_from(line.len() - body.len()).ok()?;
    let is_the_rejection =
        |k: &CommentKey| k == test || (k.code == 1072 && (k.line, k.column) == (test.line, column));
    let only_the_port_rejects = codes(port).contains(&1072)
        && !codes(oracle).contains(&1072)
        && port
            .iter()
            .all(|k| is_the_rejection(k) || k.code == 1009 || oracle.contains(k));
    if !only_the_port_rejects || shell_accepts(script, "bash") != Some(false) {
        return None;
    }
    let twin = format!("{}a {}", &script[..brace], &script[brace..]);
    let (answer, _) = runner?.check_one(&twin, shell).ok()?;
    let answer = crate::oracle_keys(&answer);
    // The name and its space take two columns.
    let place = |at_line: i64, at: i64| {
        if at_line == test.line && at >= column {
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
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// Whether a character can stand in the name of a function, for the port and for upstream.
fn is_in_a_function_name(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || "_#:+?-./^@,".contains(character)
        || rshellcheck_core::parser::is_cased_letter_outside_ascii(character)
}

/// The words that name a function and hold a letter outside ASCII that has a case: each one
/// before `()` or after `function`. The shells and both tools take the letter there.
fn function_names_with_a_case(script: &str) -> HashSet<&str> {
    let is_blank = |c: char| c == ' ' || c == '\t';
    let mut names = HashSet::new();
    let mut follows_function = false;
    let mut rest = script;
    loop {
        let end = rest
            .find(|c| !is_in_a_function_name(c))
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        // Only after such a word, so that no run of blanks is read more than once.
        if word
            .chars()
            .any(rshellcheck_core::parser::is_cased_letter_outside_ascii)
            && (follows_function
                || tail
                    .trim_start_matches(is_blank)
                    .strip_prefix('(')
                    .is_some_and(|inside| inside.trim_start_matches(is_blank).starts_with(')')))
        {
            names.insert(word);
        }
        let Some(separator) = tail.chars().next() else {
            return names;
        };
        follows_function =
            is_blank(separator) && (word == "function" || (word.is_empty() && follows_function));
        rest = &tail[separator.len_utf8()..];
    }
}

/// `text` with another letter for each letter outside ASCII that has a case, except in a word
/// that is one of `names`. Such a word still names a variable after `$`, `${`, `for` or
/// `select`, and before `=` or `[`.
fn with_other_letters(text: &str, names: &HashSet<&str>, other: impl Fn(char) -> char) -> String {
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
        if !word.is_empty() || !tail.starts_with([' ', '\t']) {
            follows_loop = ["for", "select"].contains(&word) && tail.starts_with([' ', '\t']);
        }
        if names.contains(word) && !names_a_variable {
            changed.push_str(word);
        } else {
            changed.extend(word.chars().map(|c| {
                if rshellcheck_core::parser::is_cased_letter_outside_ascii(c) {
                    other(c)
                } else {
                    c
                }
            }));
        }
        let Some(separator) = tail.chars().next() else {
            return changed;
        };
        changed.push(separator);
        rest = &tail[separator.len_utf8()..];
    }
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

/// The classes of what else differs, where the oracle takes a letter outside ASCII in the name
/// of a variable because it has a case. The twin of the script has a letter without a case for
/// each one. The port must answer the same for both. The oracle must answer the same for another
/// letter with a case, so its answer depends on the case alone, and what it answers for the twin
/// is compared with the port. An SC1132 is no part of the difference: the `&` before such a letter
/// ends the command, and both tools must say so at the same places.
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
    let names = function_names_with_a_case(script);
    let without_case = |text: &str| with_other_letters(text, &names, |_| '日');
    let with_neighbours =
        |text: &str| with_other_letters(text, &names, neighbour_with_the_same_case);
    let twin = without_case(script);
    let neighbour = with_neighbours(script);
    if twin == script || neighbour == script {
        return None;
    }
    let renamed = |keys: &[CommentKey], letters: &dyn Fn(&str) -> String| -> Vec<CommentKey> {
        keys.iter()
            .map(|k| CommentKey {
                message: letters(&k.message),
                ..k.clone()
            })
            .collect()
    };
    // SC3049 is about the case of a letter in the name of a signal, and the twin has none. The
    // port gives it for the text `$é`, where the oracle reads an expansion or has it as well.
    let reported = port
        .iter()
        .any(|k| k.code == 3049)
        .then(|| crate::port_keys(script, filename, shell));
    let is_about_the_case = |k: &CommentKey| {
        let text = byte_at(script, k.line, k.column)
            .zip(byte_at(script, k.end_line, k.end_column - 1))
            .and_then(|(start, last)| script.get(start..=last));
        k.code == 3049
            && matches!(&reported, Some(Ok(reported)) if reported.contains(k))
            && text.is_some_and(|text| {
                text != with_other_letters(text, &HashSet::new(), |_| '日')
                    && (oracle.contains(k) || text.contains('$'))
            })
    };
    let rest: Vec<_> = port
        .iter()
        .filter(|k| !is_about_the_case(k))
        .cloned()
        .collect();
    let without_ampersands = |keys: &[CommentKey]| -> Vec<CommentKey> {
        keys.iter().filter(|k| k.code != 1132).cloned().collect()
    };
    let ampersands = |keys: &[CommentKey]| -> Vec<CommentKey> {
        keys.iter().filter(|k| k.code == 1132).cloned().collect()
    };
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    if without_ampersands(&keys) != renamed(&without_ampersands(&rest), &without_case) {
        return None;
    }
    let ask = |text: &str, shell: Option<&str>| {
        let (comments, _) = runner?.check_one(text, shell).ok()?;
        Some(crate::oracle_keys(&comments))
    };
    if ask(&neighbour, shell)? != renamed(oracle, &with_neighbours) {
        return None;
    }
    let answer = ask(&twin, shell)?;
    // The oracle reads both letters the same way, and the difference has another cause. Where
    // it refuses the dialect, its answers for bash tell.
    let refuses = shell.is_none()
        && oracle
            .iter()
            .any(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code));
    let (for_the_script, for_the_twin) = if refuses {
        (ask(script, Some("bash"))?, ask(&twin, Some("bash"))?)
    } else {
        (oracle.to_vec(), answer.clone())
    };
    let reads_them_the_same = renamed(&without_ampersands(&for_the_script), &without_case)
        == without_ampersands(&for_the_twin);
    if reads_them_the_same || ampersands(port) != ampersands(&for_the_script) {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The interpreter to check a script against: what `--shell` said, else what the
/// shebang says, else what the file name's extension implies, else bash — the
/// dialect ShellCheck itself assumes.
fn interpreter(script: &str, filename: &str, shell: Option<&str>) -> &'static str {
    let named = shell
        .map(str::to_string)
        .or_else(|| {
            let first = script.lines().next()?.strip_prefix("#!")?.trim();
            let last = first.rsplit('/').next()?;
            // `#!/usr/bin/env bash`
            let word = last.split_whitespace().next()?;
            Some(if word == "env" {
                last.split_whitespace().nth(1)?.to_string()
            } else {
                word.to_string()
            })
        })
        .or_else(|| shell_from_filename(filename).map(|sh| Dialect::from(sh).name().to_string()));
    match named.as_deref() {
        Some("sh" | "dash") => "dash",
        Some("ksh") => "ksh",
        Some("busybox") => "busybox",
        _ => "bash",
    }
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
/// What else the oracle finds in the script itself, the port must find too.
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
            .all(|key| is_the_refusal(key) || port.contains(key))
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
    runner
        .check_one(&with_comments, shell)
        .is_ok_and(|(comments, _)| crate::oracle_keys(&comments) == oracle)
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
/// that leaves the oracle's fatal codes in the port's own output.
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
        && let Some(rest) =
            hash_in_a_function_name(classes, script, filename, shell, port, oracle, runner)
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
            return with(
                class,
                agree_or_explain(classes, script, filename, shell, &rest, oracle, runner),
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
        return Some(vec![&UNCLOSED_TEST_QUOTE]);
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
    if !reads_hashes_as_comments(script, shell, oracle, runner?) {
        return None;
    }
    let (answer, _) = runner?.check_one(&twin, shell).ok()?;
    let answer = crate::oracle_keys(&answer);
    // The names stand in a comment or a text, and the difference has another cause.
    if answer == oracle {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The parse-error class of [`sanctioned`].
fn false_parse_error(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    let ask_the_oracle = |twin: &str| {
        let (comments, _) = runner?.check_one(twin, shell).ok()?;
        Some(crate::oracle_keys(&comments))
    };
    if here_document_end(script, filename, shell, port, oracle, ask_the_oracle) {
        return true;
    }
    let port_codes = codes(port);
    let oracle_rejected = codes(oracle).contains(&1072)
        && oracle
            .iter()
            .all(|k| FATAL_PARSE_CODES.contains(&k.code) || port.contains(k));
    let port_parsed = !port_codes.iter().any(|c| FATAL_PARSE_CODES.contains(c));
    // Otherwise the shell rejects it too (so the oracle was right), or there is
    // no shell to ask (so nothing is established).
    oracle_rejected
        && port_parsed
        && shell_accepts(script, interpreter(script, filename, shell)) == Some(true)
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
        let mut shifted = port;
        shifted.iter_mut().find(|k| k.code == 1072).unwrap().column += 1;
        assert!(!unclosed_test_quote(script, &shifted, &oracle));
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
        assert_eq!(interpreter("echo hi", "-", Some("dash")), "dash");
        assert_eq!(interpreter("#!/bin/sh\necho hi", "-", None), "dash");
        assert_eq!(
            interpreter("#!/usr/bin/env bash\necho hi", "-", None),
            "bash"
        );
        assert_eq!(interpreter("echo hi", "-", None), "bash");
    }

    #[test]
    fn an_extension_picks_the_interpreter_after_the_shell_and_the_shebang() {
        assert_eq!(interpreter("echo hi", "dir/x.ksh", None), "ksh");
        assert_eq!(
            interpreter("#!/bin/bash\necho hi", "dir/x.ksh", None),
            "bash"
        );
        assert_eq!(interpreter("echo hi", "dir/x.ksh", Some("dash")), "dash");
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
        let oracle = [key(1072)];
        assert_eq!(
            ids(&sanctioned("! # c", "-", Some("bash"), &[], &oracle, None)),
            ["upstream-false-parse-error"]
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
        let oracle = [key(1035), key(1072)];
        assert_eq!(
            ids(&sanctioned(
                "!;true",
                "-",
                Some("bash"),
                &[key(1035)],
                &oracle,
                None
            )),
            ["upstream-false-parse-error"]
        );
        assert!(sanctioned("!;true", "-", Some("bash"), &[], &oracle, None).is_empty());
    }

    #[test]
    fn a_script_the_shell_also_rejects_is_not_sanctioned() {
        let oracle = [key(1073), key(1072)];
        assert!(sanctioned("if", "-", Some("bash"), &[], &oracle, None).is_empty());
        // dash rejects `! # c`, so for a POSIX target the oracle is right.
        assert!(sanctioned("! # c", "-", Some("dash"), &[], &oracle, None).is_empty());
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
            // `sh -n` reads no text of a trap, so without the oracle another class would answer.
            if !script.contains("trap") {
                assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
            }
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
            "#!/bin/zsh\né=1\necho \"$é\" $x\n",
            // The name of a signal has a case, and the twin has none.
            "#!/bin/sh\ntrap 'echo' \"$é\" ${é}\n",
            // Both tools give SC1132 for each `&`, and neither gives one in the twin.
            "#!/bin/bash\necho a&é=1\ntrap 'a&ß=1' EXIT; echo a&b\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            let classes = sanctions(&port, &oracle, Some(&runner));
            let expected: &[&str] = if script.contains("zsh") {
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

    #[test]
    fn a_letter_explains_no_missing_sc1132() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\ncurl http://h/a&été\n",
            "#!/bin/bash\ncurl http://h/?a=1&été=2\n",
            "#!/bin/zsh\ncurl http://h/?a=1&été=2\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            let without: Vec<_> = port.iter().filter(|k| k.code != 1132).cloned().collect();
            assert!(without.len() < port.len(), "{script}");
            let classes = sanctioned(script, "-", None, &without, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    #[test]
    fn a_letter_changes_everywhere_but_in_the_name_of_a_function() {
        let script = "É() { ß=1; }; function  ǆ { É \"$É\" aÉ; }\nfunction\nǅ (\n)\n日=é";
        assert_eq!(
            function_names_with_a_case(script),
            HashSet::from(["É", "ǆ"])
        );
        let names = function_names_with_a_case(script);
        assert_eq!(
            with_other_letters(script, &names, |_| '日'),
            "É() { 日=1; }; function  ǆ { É \"$日\" a日; }\nfunction\n日 (\n)\n日=日"
        );
        assert_eq!(
            with_other_letters(script, &names, neighbour_with_the_same_case),
            "É() { à=1; }; function  ǆ { É \"$Ê\" aÊ; }\nfunction\nǄ (\n)\n日=ê"
        );
        assert_eq!(neighbour_with_the_same_case('ÿ'), 'þ');
        // The name of a function is the name of a variable in these places.
        assert_eq!(
            with_other_letters(
                "É=1 É+=2 É[1]=3; for  É in ${É} ${!É}; do É; done",
                &HashSet::from(["É"]),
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
}
