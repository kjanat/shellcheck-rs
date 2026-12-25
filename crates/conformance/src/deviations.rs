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

use std::io::Write;
use std::process::Command;
use std::process::Stdio;

use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::data::shell_from_filename;
use rshellcheck_core::interface::Position;
use rshellcheck_core::parser::ParseSpec;
use rshellcheck_core::parser::parse_script_detailed;
use rshellcheck_core::syntax_error::ErrorKind;

use crate::CommentKey;
use crate::oracle::Oracle;

/// The codes ShellCheck emits when a script does not parse: SC1073 names the
/// construct, SC1009 the enclosing one, SC1072 ends the run. Nothing else is
/// reported, and no analysis happens.
const FATAL_PARSE_CODES: [i64; 3] = [1073, 1009, 1072];

/// What ShellCheck says of a here document that no line ends: SC1044 where no line holds the end
/// token, SC1041 and SC1042 where one holds it with something else.
const UNTERMINATED_HERE_DOCUMENT: [i64; 3] = [1044, 1041, 1042];

/// SC1017 reports a carriage return.
const CARRIAGE_RETURN: i64 = 1017;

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

const BACKTICKS_OVER_LINES: Deviation = Deviation {
    id: "backticks-over-lines",
    what: "the port gives SC2016 for a command in backticks over several lines, as upstream does \
           for the same text on one line",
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
    let comments = runner?.probe(script, Some(floor_name))?;
    let floor = crate::oracle_keys(&comments);
    // Upstream still checks the shebang of a body it refuses, and reports the carriage returns in
    // the lines before that body, also where the script disables SC1017.
    let is_in_the_floor =
        |k: &CommentKey| (k.line == 1 || k.code == CARRIAGE_RETURN) && floor.contains(k);
    let is_silenced = |k: &CommentKey| is_a_silenced_carriage_return(script, &root, k);
    if refused
        && !oracle
            .iter()
            .all(|k| flagged.contains(&k) || is_in_the_floor(k) || is_silenced(k))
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
    k.code == CARRIAGE_RETURN
        && is_disabled(CARRIAGE_RETURN, root)
        && byte_at(script, k.line, k.column).is_some_and(|at| script[at..].starts_with('\r'))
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
    let dialect =
        std::cell::LazyCell::new(|| port_parameters(script, filename, shell).map(|p| p.dialect));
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
                return ends_a_subshell_function(command, &parents, &tokens, *dialect);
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
                                |redirection| takes_the_status(redirection, *dialect) == Some(true),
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
/// when it runs a command and no run of that shell settles what the status is.
fn takes_the_status(
    redirection: &rshellcheck_core::ast::Token,
    dialect: Option<rshellcheck_core::Dialect>,
) -> Option<bool> {
    use rshellcheck_core::Dialect;
    use rshellcheck_core::ast::InnerToken;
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
    dialect: Option<rshellcheck_core::Dialect>,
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
                        takes_the_status(redirection, dialect) != Some(false)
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
                    .and_then(|runner| runner.probe(&twin, Some(floor)))
                    .is_some_and(|comments| crate::oracle_keys(&comments).contains(&finding))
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

/// The twin of a script where the oracle misses the end of a here document only for the quotes in
/// its word. `None` where the oracle finds something else that the port lacks, or finds more often.
fn here_document_end(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<String> {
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
    let count_in = |keys: &[CommentKey], key| keys.iter().filter(|k| *k == key).count();
    oracle
        .iter()
        .all(|key| is_the_refusal(key) || count_in(oracle, key) <= count_in(port, key))
        .then(|| here_document_twin(script, filename, shell))
        .flatten()
}

/// The script with the word of each here document in one pair of quotes, padded with spaces to
/// the length of the word. A word before a carriage return gets backslashes in place of the
/// quotes. `None` where no word changes, or where one can't keep its length.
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
        let twin = if line[range.clone()].ends_with(&['\r']) {
            word_before_a_carriage_return(&end, range.len())?
        } else {
            let quoted = format!("'{end}'");
            if end.contains('\'') || quoted.chars().count() > range.len() {
                return None;
            }
            format!("{quoted:<width$}", width = range.len())
        };
        if line[range.clone()].contains(&'\t') {
            return None;
        }
        let twin: Vec<char> = twin.chars().collect();
        is_changed |= line[range.clone()] != twin[..];
        line.splice(range, twin);
    }
    let lines: Vec<String> = lines.iter().map(|line| line.iter().collect()).collect();
    is_changed.then(|| lines.join("\n"))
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

/// The place of each carriage return behind a `# shellcheck` directive that no line feed follows,
/// the first one of its line.
fn carriage_returns_in_directives(script: &str) -> Vec<(i64, i64)> {
    let is_a_directive = |text: &str| {
        let key = text[1..].trim_start_matches([' ', '\t']);
        key.strip_prefix("shellcheck")
            .is_some_and(|rest| rest.starts_with([' ', '\t']))
    };
    let place = |text: &str| {
        let mut hashes = text.match_indices('#').map(|(hash, _)| hash);
        let hash = hashes.find(|hash| is_a_directive(&text[*hash..]))?;
        let at = hash + text[hash..].find('\r')?;
        let is_at_the_line_feed = text[at..] == *"\r\n";
        (!is_at_the_line_feed).then(|| text[..at].chars().count())
    };
    (1..)
        .zip(script.split_inclusive('\n'))
        .filter_map(|(line, text)| Some((line, i64::try_from(place(text)?).ok()? + 1)))
        .collect()
}

/// The script with blanks from each of those places to the end of its line. A tab stays one, so the
/// columns stay the same.
fn with_blanks_from(script: &str, places: &[(i64, i64)]) -> Option<String> {
    let mut twin = script.to_string();
    for (line, column) in places.iter().rev() {
        let start = byte_at(script, *line, *column)?;
        let end = script[start..]
            .find('\n')
            .map_or(script.len(), |at| start + at);
        let blank = |character| if character == '\t' { '\t' } else { ' ' };
        let blanks: String = script[start..end].chars().map(blank).collect();
        twin.replace_range(start..end, &blanks);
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
    shell: Option<&str>,
    oracle: &[CommentKey],
    runner: &Oracle,
) -> bool {
    let mut with_comments = script.to_string();
    for name in names_with_a_hash(script).into_iter().rev() {
        if let Some(hash) = script[name.clone()].find('#') {
            let hash = name.start + hash;
            with_comments.insert(hash, ' ');
            // Both tools report a carriage return at the end of the comment. One character less
            // keeps its column.
            let comment = with_comments[hash + 2..].split('\n').next();
            if comment.is_some_and(|text| text.len() > 1 && text.ends_with('\r')) {
                with_comments.remove(hash + 2);
            }
        }
    }
    runner
        .probe(&with_comments, shell)
        .is_some_and(|comments| crate::oracle_keys(&comments) == oracle)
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
    &SPLIT_KEYWORD,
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
    explain(&CLASSES, script, filename, shell, port, oracle, runner).unwrap_or_default()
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

const ON_A_TWIN: [(&Deviation, OnATwin); 5] = [
    (&SPLIT_KEYWORD, keywords_over_lines),
    (&FALSE_PARSE_ERROR, hash_in_a_function_name),
    (&FALSE_PARSE_ERROR, nothing_to_negate),
    (&FALSE_PARSE_ERROR, quoted_here_document),
    (&FALSE_PARSE_ERROR, text_after_a_directive),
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
    (enabled(&FUNCTION_TAIL_CD) && function_tail_cd(script, filename, shell, port, oracle))
        .then(|| vec![&FUNCTION_TAIL_CD])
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
    if !reads_hashes_as_comments(script, shell, oracle, runner?) {
        return None;
    }
    let answer = runner?.probe(&twin, shell)?;
    let answer = crate::oracle_keys(&answer);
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
    let (comments, status) = runner.probe_as(&name, twin, shell)?;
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
    let times = |keys: &[CommentKey], k: &CommentKey| keys.iter().filter(|o| *o == k).count();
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
    let twin = here_document_end(script, filename, shell, port, oracle)?;
    let findings = |script| crate::port_keys(script, filename, shell).ok();
    if findings(&twin)? != findings(script)? {
        return None;
    }
    let answer = answer_on_a_twin(classes, &twin, filename, shell, port, runner?)?;
    agree_or_explain(classes, &twin, filename, shell, port, &answer, runner)
}

/// The classes of what else differs, where the oracle stops at a carriage return in a
/// `# shellcheck` directive and the shell reads the whole line as a comment. The evidence is the
/// oracle's own answer on the twin of the script, which has blanks from there to the end of the
/// line. The port must find the same in it as in the script, but for the SC1017 of each.
fn text_after_a_directive(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let mut places = carriage_returns_in_directives(script);
    if places.is_empty() {
        return None;
    }
    // Both tools can refuse the rest of the script. No directive for all of it counts then.
    let root = parsed_root(script, filename);
    let is_off = |code| root.as_ref().is_some_and(|root| is_disabled(code, root));
    let is_silenced = |k: &CommentKey| {
        let root = root.as_ref();
        root.is_some_and(|root| is_a_silenced_carriage_return(script, root, k))
    };
    let reported = crate::port_keys(script, filename, shell).ok()?;
    let is_at = |place: (i64, i64), k: &CommentKey| {
        k.code == CARRIAGE_RETURN && (k.line, k.column) == place
    };
    // SC1125 covers the rest of its line, and a text in quotes is no directive.
    places.retain(|place| is_off(CARRIAGE_RETURN) || reported.iter().any(|k| is_at(*place, k)));
    // Without a place the twin is the script itself.
    if places.is_empty() {
        return None;
    }
    let is_one = |k: &CommentKey| places.iter().any(|place| is_at(*place, k));
    let is_the_stop = |k: &CommentKey| k.code == 1072 && places.contains(&(k.line, k.column - 1));
    if !(oracle.iter().any(is_the_stop) || is_off(1072))
        || !oracle
            .iter()
            .all(|k| FATAL_PARSE_CODES.contains(&k.code) || port.contains(k) || is_silenced(k))
    {
        return None;
    }
    let without = |keys: &[CommentKey]| -> Vec<CommentKey> {
        keys.iter().filter(|k| !is_one(k)).cloned().collect()
    };
    let twin = with_blanks_from(script, &places)?;
    if without(&reported) != crate::port_keys(&twin, filename, shell).ok()? {
        return None;
    }
    // Neither shell takes the parenthesis outside of a comment.
    let is_a_comment = |shell| shell_accepts("# shellcheck disable=2086\r)\n", shell) == Some(true);
    if !["bash", "dash"].into_iter().all(is_a_comment) {
        return None;
    }
    let rest = without(port);
    let answer = answer_on_a_twin(classes, &twin, filename, shell, &rest, runner?)?;
    agree_or_explain(classes, &twin, filename, shell, &rest, &answer, runner)
}

/// The oracle's findings on a twin, to compare with the port's under these classes. Without the
/// class for the added dialects, the comparison is with the floor of one, so this is the floor's
/// answer.
fn answer_on_a_twin(
    classes: &[&'static Deviation],
    twin: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    let answer = oracle_on_a_twin(runner, twin, filename, shell)?;
    if classes.iter().any(|class| class.id == ADDED_DIALECT.id) {
        return Some(answer);
    }
    added_dialect(twin, filename, shell, port, &answer, Some(runner))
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

    /// The floor of an added dialect is the oracle's answer. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_gives_no_floor_for_an_added_dialect() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [("", &port, fails)];
            sanctions_with_answers("probe-floor", (script, "-", None), &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["added-dialect"]);
        assert_eq!(sanctions(true), [""; 0]);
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
                ("a #b", &oracle, comment_fails),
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

    /// The twin of a script with a bare `!` has the script's own file name. The oracle can leave the
    /// question about it open like any other, and then the difference is not decided.
    #[cfg(unix)]
    #[test]
    fn a_negation_of_nothing_is_not_decided_without_an_answer_on_the_twin() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let decide = |answer: &str| {
            let scratch = Scratch::new("negation-question");
            let runner = fake_oracle(scratch.path(), answer);
            decided("! # c", "-", Some("bash"), &[], &[key(1072)], &runner)
                .map(|classes| ids(&classes))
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
        let accepts_both = |port: &[CommentKey], oracle: &[CommentKey]| {
            here_document_end(script, "-", shell, port, oracle)
                .is_some_and(|twin| crate::port_keys(&twin, "-", shell).is_ok_and(|k| k == port))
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

    #[test]
    fn text_behind_a_carriage_return_in_a_directive_is_a_false_parse_error() {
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
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            let mut expected = vec!["upstream-false-parse-error"];
            expected.extend((!others.is_empty()).then_some(others));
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
        }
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
}
