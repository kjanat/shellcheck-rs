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

use std::io::Write;
use std::process::Command;
use std::process::Stdio;

use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::data::shell_from_filename;
use rshellcheck_core::interface::Position;

use crate::CommentKey;
use crate::oracle::Oracle;

/// The codes ShellCheck emits when a script does not parse: SC1073 names the
/// construct, SC1009 the enclosing one, SC1072 ends the run. Nothing else is
/// reported, and no analysis happens.
const FATAL_PARSE_CODES: [i64; 3] = [1073, 1009, 1072];

/// What ShellCheck says of a here document that no line ends: SC1044 where no line holds the end
/// token, SC1041 and SC1042 where one holds it with something else.
const UNTERMINATED_HERE_DOCUMENT: [i64; 3] = [1044, 1041, 1042];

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

const BACKTICKS_END_HERE_DOCUMENT: Deviation = Deviation {
    id: "backticks-end-here-document",
    what: "the port ends a here document where the backticks around its word close, as dash and \
           bash do, and upstream takes the lines below for its body",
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
    // Upstream still checks the shebang of a body it refuses.
    if refused
        && !oracle
            .iter()
            .all(|k| flagged.contains(&k) || (k.line == 1 && floor.contains(k)))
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
    let at = |line: i64, column: i64| {
        let line = usize::try_from(line).ok()?.checked_sub(1)?;
        let column = usize::try_from(column).ok()?.checked_sub(1)?;
        let start: usize = script.split_inclusive('\n').take(line).map(str::len).sum();
        let (offset, _) = script[start..].char_indices().nth(column)?;
        Some(start + offset)
    };
    let start = at(finding.line, finding.column)?;
    // The closing quote can be the last character of the script.
    let end = at(finding.end_line, finding.end_column - 1)? + 1;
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

/// Whether the oracle misses the end of a here document only for the spelling of its word: quotes
/// around a part of it, an escaped backslash, or a line continuation in it or right after it. The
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
        UNTERMINATED_HERE_DOCUMENT.contains(&key.code) || FATAL_PARSE_CODES.contains(&key.code)
    };
    let found = codes(oracle);
    let answer = || {
        let (joined, joins) = without_continued_words(script, filename, shell)?;
        let twin = here_document_twin(&joined, filename, shell)
            .or_else(|| (!joins.is_empty()).then_some(joined))?;
        let keys = ask_the_oracle(&twin)?;
        Some(
            keys.into_iter()
                .map(|key| in_the_script(key, &joins))
                .collect::<Vec<_>>(),
        )
    };
    found.contains(&1072)
        && (found.contains(&1044) || found.contains(&1041))
        && oracle
            .iter()
            .all(|key| is_the_refusal(key) || port.contains(key))
        && answer().is_some_and(|keys| keys == port)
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
/// has upstream's end token where no line ends the document for the shell, and such a word is none
/// of them.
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
/// with them. What followed a backslash stands on the next line.
fn in_the_script(mut key: CommentKey, joins: &[(i64, i64)]) -> CommentKey {
    let place = |line: &mut i64, column: &mut i64| {
        for (joined, backslash) in joins {
            if *line == *joined && *column >= *backslash {
                *column -= backslash - 1;
                *line += 1;
            } else if *line > *joined {
                *line += 1;
            }
        }
    };
    place(&mut key.line, &mut key.column);
    place(&mut key.end_line, &mut key.end_column);
    for replacement in key.fix.iter_mut().flatten() {
        place(&mut replacement.line, &mut replacement.column);
        place(&mut replacement.end_line, &mut replacement.end_column);
    }
    key
}

/// The script with each here-document word that upstream misreads spelled as upstream reads it
/// right: in one pair of quotes, padded with spaces to the length of the word. Where an escaped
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
        let mut end = word.end.clone();
        if end.chars().count() + 2 > range.len() {
            end = end.replace('\\', "");
            end_with(&mut lines, &word.body?, word.is_dashed, &word.end, &end)?;
        }
        let mut twin: Vec<char> = format!("'{end}'").chars().collect();
        if end.contains('\'') || twin.len() > range.len() {
            return None;
        }
        twin.resize(range.len(), ' ');
        is_changed |= lines[line][range.clone()] != twin[..];
        lines[line].splice(range, twin);
    }
    let lines: Vec<String> = lines.iter().map(|line| line.iter().collect()).collect();
    is_changed.then(|| lines.join("\n"))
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
        if !is_there || is_shared || !is_writable || !names_only(script, end, &documents) {
            return None;
        }
        ends.entry((index, backtick)).or_default().push(end.clone());
    }
    if ends.is_empty() {
        return None;
    }
    let mut twin = Vec::new();
    let mut origins = Vec::new();
    for (index, line) in lines.iter().enumerate() {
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
    let mut tokens = std::collections::BTreeSet::new();
    Some(Twin {
        text: twin.join("\n"),
        lines: origins,
        shares_an_end_token: !documents
            .iter()
            .all(|document| tokens.insert(&document.end)),
    })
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

/// Whether every `<<` of a script with a word that starts with `end` is one of `documents`. The
/// oracle can read another one as a here document: it parses the argument of `trap`, and it takes
/// other backslashes out of a word. Quotes and backslashes do not count.
fn names_only(script: &str, end: &str, documents: &[HereDocument]) -> bool {
    let plain = |text: &str| text.replace(['\'', '"', '\\'], "");
    let (text, end) = (plain(script), plain(end));
    let is_word = |start: usize| {
        let rest = &text[start..];
        rest.strip_prefix("<<").is_some_and(|word| {
            let word = word.strip_prefix('-').unwrap_or(word);
            word.trim_start().starts_with(&end)
        })
    };
    let words = text.match_indices('<').filter(|(start, _)| is_word(*start));
    let is_named = |document: &&HereDocument| plain(&document.end).starts_with(&end);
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
    let is_read = is_read_as_an_end(&twin.text, &twin.lines, &ask_the_oracle)?;
    if !is_read.contains(&false) {
        return Some((twin.text, twin.lines));
    }
    if !is_read.contains(&true) || twin.shares_an_end_token {
        return None;
    }
    let mut is_read = is_read.into_iter();
    let mut kept: Vec<(String, TwinLine)> = Vec::new();
    for (text, origin) in twin.text.split('\n').zip(twin.lines) {
        match (origin, kept.last_mut()) {
            (TwinLine::Added, _) if is_read.next() != Some(true) => {}
            // The rest of a line of the script, with nothing between the two any more.
            (TwinLine::Script { before, .. }, Some((start, TwinLine::Script { .. })))
                if before > 0 =>
            {
                start.push_str(text);
            }
            _ => kept.push((text.to_string(), origin)),
        }
    }
    let (texts, lines): (Vec<String>, Vec<TwinLine>) = kept.into_iter().unzip();
    let twin = texts.join("\n");
    let is_read = is_read_as_an_end(&twin, &lines, ask_the_oracle)?;
    (!is_read.contains(&false)).then_some((twin, lines))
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
            with_comments.insert(name.start + hash, ' ');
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

const CLASSES: [&Deviation; 12] = [
    &BACKTICKS_END_HERE_DOCUMENT,
    &INTERPRETER_PATH_TYPO,
    &SIGNAL_ONLY_CLEANUP_TRAP,
    &REFUSED_BY_BASH,
    &BACKTICKS_OVER_LINES,
    &STABLE_TRAP_VARIABLES,
    &EQUAL_CONSTANTS,
    &ADDED_DIALECT,
    &COMPLETED_PARSE_NOTES,
    &UNCLOSED_TEST_QUOTE,
    &FUNCTION_TAIL_CD,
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
    if enabled(&BACKTICKS_END_HERE_DOCUMENT)
        && let Some(rest) =
            here_document_ended_by_backticks(classes, script, filename, shell, port, oracle, runner)
    {
        return with(&BACKTICKS_END_HERE_DOCUMENT, Some(rest));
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

/// Whether the script's own shell ends a here document where the backticks around its word close and
/// runs the command in them. dash, bash, ksh93, busybox sh and zsh do. mksh and lksh refuse the
/// script. oksh, loksh, posh and yash refuse the command in the backticks. No other shell was run,
/// and the port's reading has no evidence there. That holds for a shell that the port does not know
/// too, although both tools read its scripts as bash.
fn ends_here_documents_with_backticks(script: &str, filename: &str, shell: Option<&str>) -> bool {
    let named = || {
        let name = rshellcheck_core::analyzer_lib::get_candidate(&parsed_root(script, filename)?);
        if name.is_empty() {
            // Both tools read a script that names no shell as bash.
            Some(shell_from_filename(filename).map_or(Dialect::Bash, Dialect::from))
        } else {
            Dialect::from_name(&name)
        }
    };
    matches!(
        shell.map_or_else(named, crate::parse_dialect),
        Some(
            Dialect::Sh
                | Dialect::Dash
                | Dialect::Bash
                | Dialect::Ksh
                | Dialect::BusyboxSh
                | Dialect::Zsh
        )
    )
}

/// The classes of what else differs, where the oracle takes the lines after a pair of backticks for
/// the body of a here document that the backticks leave open. The evidence is a twin that ends
/// each such document, and holds only against what the oracle itself finds in the script. The
/// oracle must read each line that the twin adds as the end of a here document, so a line that it
/// reads otherwise is left out.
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
            let (answer, _) = runner?.check_one(twin, shell).ok()?;
            Some(crate::oracle_keys(&answer))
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
    // oracle's for this script would pass.
    if answer_for(script)? != oracle {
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
            let others: Vec<_> = classes
                .iter()
                .copied()
                .filter(|class| class.id != BACKTICKS_END_HERE_DOCUMENT.id)
                .collect();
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
            .all(|key| is_the_refusal(key) || port.contains(key));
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
    let answer = |shell: Option<&str>| {
        let (comments, _) = runner.check_one(twin, shell).ok()?;
        Some(crate::oracle_keys(&comments))
    };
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

/// The parse-error class of [`sanctioned`].
fn false_parse_error(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    let ask_the_oracle = |twin: &str| answer_for_a_twin(twin, filename, shell, runner?);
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
            // The port agrees with upstream on the twin, so it stands in for the oracle here.
            let ask = |twin: &str| crate::port_keys(twin, "-", shell).ok();
            let accepts = |port: &[CommentKey], oracle: &[CommentKey]| {
                here_document_end(script, "-", shell, port, oracle, ask)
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
            assert!(!here_document_end(
                script,
                "-",
                shell,
                &port,
                &oracle,
                |_| None
            ));
        }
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
    /// ends a function whose body is a subshell, and the oracle does.
    #[test]
    fn a_here_document_in_backticks_hides_no_other_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let in_a_function = |command: &str| format!("#!/bin/sh\nf() {{\n  {command}\n}}\nf x\n");
        let below_a_function =
            |rest: &str| format!("#!/bin/sh\nf() ( if true; then cd /a; fi )\nf\n{rest}");
        let with_a_function = |command: &str| {
            let function = "f() ( if true; then cd /a; fi ); f )";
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
        // The oracle parses the argument of `trap`, and its end token for `\\\\E` is `E`.
        assert_eq!(below("x=`cat <<E)`; trap 'cat <<E' 0\n"), None);
        assert_eq!(below("x=`cat <<E)`; trap 'cat <<\"E\"' 0\n"), None);
        assert_eq!(below("x=`cat <<E)`; cat <<\\\\E\nhi\n\\E\n"), None);
        assert_eq!(
            below("x=`cat <<E)`; trap 'cat <<F' 0\n").as_deref(),
            Some("x=`cat <<E)`; trap 'cat <<F' 0\nE\n")
        );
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
        // No line ends this for the shell, and the port has upstream's end token.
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
}
