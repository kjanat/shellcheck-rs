//! Checks on how commands are invoked, from `ShellCheck.Analytics`.
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::err;
use crate::analyzer_lib::err_with_fix;
use crate::analyzer_lib::fix_with;
use crate::analyzer_lib::get_all_flags;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::in_condition;
use crate::analyzer_lib::info;
use crate::analyzer_lib::is_command;
use crate::analyzer_lib::is_unqualified_command;
use crate::analyzer_lib::replace_end;
use crate::analyzer_lib::replace_start;
use crate::analyzer_lib::replace_token;
use crate::analyzer_lib::style;
use crate::analyzer_lib::style_with_fix;
use crate::analyzer_lib::token_is_just_command_output;
use crate::analyzer_lib::warn;
use crate::analyzer_lib::warn_with_fix;
use crate::ast::CaseType;
use crate::ast::ConditionType;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_command_sequences;
use crate::ast_lib::get_literal_string_def;
use crate::ast_lib::is_assignment;
use crate::ast_lib::is_glob;
use crate::ast_lib::is_quotes;
use crate::ast_lib::is_unquoted_flag;
use crate::ast_lib::only_literal_string;
use crate::ast_lib::oversimplify;

use crate::ast_lib;
use crate::cfg;
use crate::cfg::get_unquoted_literal;
use crate::cfg::will_become_multiple_args;
use crate::data::COMMON_COMMANDS;
use crate::dialect::Dialect;
use crate::interface::Fix;
use crate::interface::Shell;

pub(super) fn check_unchecked_cd_pushd_popd(params: &Parameters, t: &Token, out: &mut Out) {
    if params.has_set_e() {
        return;
    }
    if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) {
        return;
    }
    let Some(name) = get_command_name(t) else {
        return;
    };
    if !matches!(name.as_str(), "cd" | "pushd" | "popd") {
        return;
    }
    if is_safe_dir(t) {
        return;
    }
    if matches!(name.as_str(), "pushd" | "popd") && get_all_flags(t).iter().any(|(_, f)| f == "n") {
        return;
    }
    if is_last_command_in_function(params, t) {
        return;
    }
    if in_condition(params, t) {
        return;
    }
    warn_with_fix(
        out,
        t.id(),
        2164,
        &format!("Use '{name} ... || exit' or '{name} ... || return' in case {name} fails."),
        fix_with(vec![replace_end(params, t.id(), 0, " || exit")]),
    );
}

pub(super) fn check_assign_ate_command(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if assignments.len() != 1 {
        return;
    }
    let InnerToken::T_Assignment {
        value: assignment_term,
        ..
    } = &*assignments[0].inner
    else {
        return;
    };
    if first_word_is_arg(words) {
        err(
            out,
            t.id(),
            2037,
            "To assign the output of a command, use var=$(cmd) .",
        );
    } else if is_common_command(get_unquoted_literal(assignment_term).as_deref()) {
        warn(
            out,
            t.id(),
            2209,
            "Use var=$(command) to assign output (or quote to assign string).",
        );
    }
}

pub(super) fn check_uuoe_var(_params: &Parameters, t: &Token, out: &mut Out) {
    let (id, cmds) = match &*t.inner {
        InnerToken::T_Backticked(cmds) | InnerToken::T_DollarExpansion(cmds) => (t.id(), cmds),
        _ => return,
    };
    // check id (T_Pipeline _ _ [T_Redirecting _ _ c]) = warnForEcho id c
    if cmds.len() != 1 {
        return;
    }
    let pipeline = &cmds[0];
    let commands = match &*pipeline.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => commands,
        _ => return,
    };
    let InnerToken::T_Redirecting { cmd: c, .. } = &*commands[0].inner else {
        return;
    };
    // checkUnqualifiedCommand "echo": first word literal (unqualified) == "echo".
    let words = match &*c.inner {
        InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => words,
        _ => return,
    };
    let Some(cmd_name) = ast_lib::get_literal_string(&words[0]) else {
        return;
    };
    if cmd_name != "echo" {
        return;
    }
    let vars = &words[1..];
    let Some((first, rest)) = vars.split_first() else {
        return;
    };
    let is_covered = rest.is_empty() && token_is_just_command_output(first);
    if is_covered || only_literal_string(first).starts_with('-') {
        return;
    }
    if vars.iter().all(could_be_optimized) {
        style(
            out,
            id,
            2116,
            "Useless echo? Instead of 'cmd $(echo foo)', just use 'cmd foo'.",
        );
    }
}

pub(super) fn check_find_exec(_params: &Parameters, t: &Token, out: &mut Out) {
    fn should_warn(x: &Token) -> bool {
        matches!(
            &*x.inner,
            InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_)
                | InnerToken::T_Glob(_)
                | InnerToken::T_Extglob { .. }
        )
    }
    fn from_word(x: &Token) -> &[Token] {
        match &*x.inner {
            InnerToken::T_NormalWord(l) => l,
            _ => &[],
        }
    }

    let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
        return;
    };
    if words.is_empty() || !is_command(t, "find") {
        return;
    }

    // broken over words[1..]
    let r = &words[1..];
    let mut v = false;
    for w in r {
        if v {
            for part in from_word(w) {
                if should_warn(part) {
                    info(
                        out,
                        part.id(),
                        2014,
                        "This will expand once before find runs, not per file found.",
                    );
                }
            }
        }
        v = match ast_lib::get_literal_string(w).as_deref() {
            Some("-exec" | "-execdir" | "-ok" | "-okdir") => true,
            Some("+" | ";") => false,
            _ => v,
        };
    }
    // last of t (== words, since assignments precede words but Haskell `t`
    // here is the words list `(h:r)`).
    if v && let Some(last) = words.last() {
        err(
            out,
            last.id(),
            2067,
            "Missing ';' or + terminating -exec. You can't use |/||/&&, and ';' has to be a separate, quoted argument.",
        );
    }
}

pub(super) fn check_lonely_dot_dash(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Redirecting { .. } = &*t.inner
        && is_unqualified_command(t, "./")
    {
        err(
            out,
            t.id(),
            2083,
            "Don't add spaces after the slash in './file'.",
        );
    }
}

pub(super) fn check_spurious_exec(params: &Parameters, t: &Token, out: &mut Out) {
    if params.has_execfail() {
        return;
    }
    match &*t.inner {
        InnerToken::T_Script { commands: cmds, .. } | InnerToken::T_BraceGroup(cmds) => {
            do_list(cmds, false, out);
        }
        InnerToken::T_WhileExpression { body, .. }
        | InnerToken::T_UntilExpression { body, .. }
        | InnerToken::T_ForIn { body, .. }
        | InnerToken::T_ForArithmetic { body, .. } => do_list(body, true, out),
        InnerToken::T_IfExpression { clauses, elses } => {
            for (_, l) in clauses {
                do_list(l, false, out);
            }
            do_list(elses, false, out);
        }
        _ => {}
    }
}

/// `checkGlobsAsOptions` (SC2035): a leading `*`/`?` glob argument can be
/// mistaken for options; suggest `./*` or `-- *`.
pub(super) fn check_globs_as_options(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner {
        let base = command_basename(words);
        if matches!(base.as_deref(), Some("echo" | "printf")) || params.has_noglob() {
            return;
        }
        for w in words.iter().skip(1) {
            // stop at end-of-args markers
            if let Some(lit) = ast_lib::get_literal_string(w)
                && (lit == "--" || lit == ":::" || lit == "::::")
            {
                break;
            }
            if let InnerToken::T_NormalWord(parts) = &*w.inner
                && let Some(first) = parts.first()
                && let InnerToken::T_Glob(s) = &*first.inner
                && (s == "*" || s == "?")
            {
                info(
                    out,
                    first.id(),
                    2035,
                    "Use ./*glob* or -- *glob* so names with dashes won't become options.",
                );
            }
        }
    }
}

pub(super) fn check_cd_and_back(params: &Parameters, t: &Token, out: &mut Out) {
    if params.has_set_e() {
        return;
    }
    for seq in get_command_sequences(t) {
        let candidates: Vec<&Token> = seq.iter().filter_map(|x| cd_candidate(x)).collect();
        if let Some(id) = find_cd_pair(&candidates) {
            info(
                out,
                id,
                2103,
                "Use a ( subshell ) to avoid having to cd back.",
            );
        }
    }
}

pub(super) fn check_unsupported(params: &Parameters, t: &Token, out: &mut Out) {
    let (name, support) = shell_support(t);
    if support.is_empty() || support.contains(&params.shell) {
        return;
    }
    let shells: Vec<&str> = support.iter().map(|s| shell_lower(*s)).collect();
    err(
        out,
        t.id(),
        2127,
        &format!(
            "To use {}, specify #!/usr/bin/env {}",
            name,
            shells.join(" or ")
        ),
    );
}

pub(super) fn check_cp_legacy_r(params: &Parameters, t: &Token, out: &mut Out) {
    if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) || !is_unqualified_command(t, "cp")
    {
        return;
    }
    let flags = get_all_flags(t);
    if let Some((flag_token, _)) = flags.iter().find(|(_, s)| s == "r") {
        warn_with_fix(
            out,
            flag_token.id(),
            2336,
            "cp -r behavior is implementation-defined",
            fix_with(vec![replace_token(params, flag_token.id(), "-R")]),
        );
    }
}

pub(super) fn check_glob_as_command(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && let Some(first) = words.first()
        && is_glob(first)
        && !is_condition_fallback_glob(first)
    {
        warn(
            out,
            first.id(),
            2211,
            "This is a glob used as a command name. Was it supposed to be in ${..}, array, or is it missing quoting?",
        );
    }
}

pub(super) fn check_flag_as_command(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner
        && assignments.is_empty()
        && let Some(first) = words.first()
        && is_unquoted_flag(first)
    {
        warn(
            out,
            first.id(),
            2215,
            "This flag is used as a command name. Bad line break or missing [ .. ]?",
        );
    }
}

pub(super) fn check_equals_in_command(params: &Parameters, original: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*original.inner else {
        return;
    };
    let Some(word) = words.first() else {
        return;
    };
    let InnerToken::T_NormalWord(list) = &*word.inner else {
        return;
    };
    // break hasEquals: leading before the first '='-literal, eq = that literal.
    let Some(eq_idx) = list.iter().position(eic_has_equals) else {
        return;
    };
    let mut leading: Vec<&Token> = list[..eq_idx].iter().collect();
    let eq = &list[eq_idx];
    // stripSinglePlus: drop a trailing literal "+" from leading.
    if let Some(last) = leading.last()
        && matches!(&*last.inner, InnerToken::T_Literal(s) if s == "+")
    {
        leading.pop();
    }
    let is_lone_word = assignments.is_empty() && words.len() == 1;
    equals_in_command_msg(params, original, is_lone_word, word, &leading, eq, out);
}

/// `msg` from `checkEqualsInCommand`.
fn equals_in_command_msg(
    params: &Parameters,
    original: &Token,
    is_lone_word: bool,
    word: &Token,
    leading: &[&Token],
    eq: &Token,
    out: &mut Out,
) {
    let (lit_id, s) = match &*eq.inner {
        InnerToken::T_Literal(s) => (eq.id(), s.clone()),
        _ => return,
    };
    let cmd_id = word.id();

    // The order of these branches matters.
    if leading.is_empty() && s.starts_with('-') {
        // --foo=42  (SC2215 territory)
        return;
    }
    if leading.is_empty() && s.starts_with('=') {
        if is_lone_word && is_conflict_marker(word) {
            conflict_marker_msg(out, original.id());
        } else if s.starts_with("===") {
            border_msg(out, original.id());
        } else {
            prefix_msg(out, cmd_id);
        }
        return;
    }
    if s.contains("==") {
        bad_comparison_msg(out, cmd_id);
        return;
    }
    // [T_DollarBraced id braced l] | "=" prefix s
    if leading.len() == 1
        && let InnerToken::T_DollarBraced { braced, op } = &*leading[0].inner
        && s.starts_with('=')
    {
        let db_id = leading[0].id();
        let variable_str = crate::ast_lib::oversimplify(op).concat();
        let variable_reference = crate::cfg::get_braced_reference(params.dialect, &variable_str);
        let variable_modifier = crate::cfg::get_braced_modifier(params.dialect, &variable_str);
        let is_plain = crate::cfg::is_variable_name(params.dialect, &variable_str);
        let is_positional =
            !variable_str.is_empty() && variable_str.chars().all(|c| c.is_ascii_digit());
        let is_array = !variable_reference.is_empty()
            && variable_modifier.starts_with('[')
            && variable_modifier.ends_with(']');

        // Mirrors Analytics.hs checkEqualsInCommand `case () of`: the
        // empty-name (`${}=`) and `#`-prefixed (`$#=`/`${#var}=`) arms
        // are distinct cases in the oracle that happen to share the
        // generic message; kept separate to preserve that mapping.
        #[allow(clippy::if_same_then_else)]
        if variable_str.is_empty() {
            generic_msg(out, cmd_id);
        } else if variable_str.starts_with('#') {
            generic_msg(out, cmd_id);
        } else if variable_str == "0" {
            let fix = fix_with(vec![replace_token(params, db_id, "BASH_ARGV0")]);
            assign0_msg(params, out, db_id, fix);
        } else if is_positional {
            positional_msg(out, db_id);
        } else if is_array || is_plain {
            let sigil = if *braced { "${}" } else { "$" };
            let msg = format!("Don't use {sigil} on the left side of assignments.");
            let fix = if *braced {
                fix_with(vec![
                    replace_start(params, db_id, 2, ""),
                    replace_end(params, db_id, 1, ""),
                ])
            } else {
                fix_with(vec![replace_start(params, db_id, 1, "")])
            };
            err_with_fix(out, db_id, 2281, &msg, fix);
        } else {
            indirection_msg(out, db_id);
        }
        return;
    }
    if leading.is_empty() && matches_positional_assignment(&s) {
        if s.starts_with("0=") {
            let fix = fix_with(vec![replace_start(params, lit_id, 1, "BASH_ARGV0")]);
            assign0_msg(params, out, lit_id, fix);
        } else {
            positional_msg(out, lit_id);
        }
        return;
    }
    if leading.is_empty() && is_leading_number_var(params.dialect, &s) {
        leading_number_msg(out, cmd_id);
        return;
    }
    if !leading.is_empty() {
        let before_eq: String = s.chars().take_while(|&c| c != '=').collect();
        if may_be_variable_name(params.dialect, leading)
            && before_eq
                .chars()
                .all(|c| crate::cfg::is_variable_char(params.dialect, c))
        {
            indirection_msg(out, cmd_id);
            return;
        }
    }
    generic_msg(out, cmd_id);
}

/// `positionalMsg` from `checkEqualsInCommand`.
fn positional_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2270,
        "To assign positional parameters, use 'set -- first second ..' (or use [ ] to compare).",
    );
}

/// `indirectionMsg` from `checkEqualsInCommand`.
fn indirection_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2271,
        "For indirection, use arrays, declare \"var$n=value\", or (for sh) read/eval.",
    );
}

/// `badComparisonMsg` from `checkEqualsInCommand`.
fn bad_comparison_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2272,
        "Command name contains ==. For comparison, use [ \"$var\" = value ].",
    );
}

/// `conflictMarkerMsg` from `checkEqualsInCommand`.
fn conflict_marker_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2273,
        "Sequence of ===s found. Merge conflict or intended as a commented border?",
    );
}

/// `borderMsg` from `checkEqualsInCommand`.
fn border_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2274,
        "Command name starts with ===. Intended as a commented border?",
    );
}

/// `prefixMsg` from `checkEqualsInCommand`.
fn prefix_msg(out: &mut Out, id: Id) {
    err(out, id, 2275, "Command name starts with =. Bad line break?");
}

/// `genericMsg` from `checkEqualsInCommand`.
fn generic_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2276,
        "This is interpreted as a command name containing '='. Bad assignment or comparison?",
    );
}

/// `assign0Msg` from `checkEqualsInCommand`.
fn assign0_msg(params: &Parameters, out: &mut Out, id: Id, bashfix: Fix) {
    match params.shell {
        Shell::Bash => err_with_fix(
            out,
            id,
            2277,
            "Use BASH_ARGV0 to assign to $0 in bash (or use [ ] to compare).",
            bashfix,
        ),
        Shell::Ksh => err(
            out,
            id,
            2278,
            "$0 can't be assigned in Ksh (but it does reflect the current function).",
        ),
        Shell::Dash => err(
            out,
            id,
            2279,
            "$0 can't be assigned in Dash. This becomes a command name.",
        ),
        Shell::BusyboxSh => err(
            out,
            id,
            2279,
            "$0 can't be assigned in Busybox Ash. This becomes a command name.",
        ),
        Shell::Sh => err(
            out,
            id,
            2280,
            "$0 can't be assigned this way, and there is no portable alternative.",
        ),
    }
}

/// `leadingNumberMsg` from `checkEqualsInCommand`.
fn leading_number_msg(out: &mut Out, id: Id) {
    err(
        out,
        id,
        2282,
        "Variable names can't start with numbers, so this is interpreted as a command.",
    );
}

/// Whether the command starts with a bare `[`. The parser reads those as a test,
/// or as a command where the operator comes from an expansion.
fn is_test_command(params: &Parameters, t: &Token, cmd: &Token) -> bool {
    let span = |token: &Token| params.token_positions.get(&token.id());
    let (Some((command, _)), Some((start, end))) = (span(t), span(cmd)) else {
        return false;
    };
    let is_bare = (start.line, start.column + 1) == (end.line, end.column);
    command == start && is_bare && get_literal_string_def("", cmd) == "["
}

pub(super) fn check_command_with_trailing_symbol(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
        return;
    };
    let Some(cmd) = words.first() else {
        return;
    };
    let str = get_literal_string_def("x", cmd);
    let last = str.chars().last().unwrap_or('x');
    match str.as_str() {
        "." | ":" | " " | "//" => {}
        "[" if is_test_command(params, t, cmd) => {}
        "" => err(
            out,
            cmd.id(),
            2286,
            "This empty string is interpreted as a command name. Double check syntax (or use 'true' as a no-op).",
        ),
        _ if last == '/' => err(
            out,
            cmd.id(),
            2287,
            "This is interpreted as a command name ending with '/'. Double check syntax.",
        ),
        _ if "\\.,([{<>}])#\"'% ".contains(last) => warn(
            out,
            cmd.id(),
            2288,
            &format!(
                "This is interpreted as a command name ending with {}. Double check syntax.",
                trailing_symbol_format(last)
            ),
        ),
        _ if str.contains('\t') => err(
            out,
            cmd.id(),
            2289,
            "This is interpreted as a command name containing a tab. Double check syntax.",
        ),
        _ if str.contains('\n') => err(
            out,
            cmd.id(),
            2289,
            "This is interpreted as a command name containing a linefeed. Double check syntax.",
        ),
        _ => {}
    }
}

pub(super) fn check_bats_test_does_not_use_negation(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_BatsTest { body, .. } = &*t.inner else {
        return;
    };
    let InnerToken::T_BraceGroup(commands) = &*body.inner else {
        return;
    };
    let is_last = |x: &Token| commands.last().is_some_and(|c| c == x);
    for cmd in commands {
        if let InnerToken::T_Banged(inner) = &*cmd.inner {
            // T_Banged (T_Pipeline _ _ [T_Redirecting _ _ (T_Condition ..)])
            let is_condition = matches!(&*inner.inner, InnerToken::T_Pipeline { commands, .. }
                if commands.len() == 1
                    && matches!(&*commands[0].inner, InnerToken::T_Redirecting { cmd, .. }
                        if matches!(&*cmd.inner, InnerToken::T_Condition { .. })));
            if is_condition {
                if is_last(cmd) {
                    style(
                        out,
                        cmd.id(),
                        2315,
                        "In Bats, ! will not fail the test if it is not the last command anymore. Fold the `!` into the conditional!",
                    );
                } else {
                    err(
                        out,
                        cmd.id(),
                        2315,
                        "In Bats, ! does not cause a test failure. Fold the `!` into the conditional!",
                    );
                }
            } else {
                if is_last(cmd) {
                    style_with_fix(
                        out,
                        cmd.id(),
                        2314,
                        "In Bats, ! will not fail the test if it is not the last command anymore. Use `run ! ` (on Bats >= 1.5.0) instead.",
                        fix_with(vec![replace_start(params, cmd.id(), 0, "run ")]),
                    );
                } else {
                    err_with_fix(
                        out,
                        cmd.id(),
                        2314,
                        "In Bats, ! does not cause a test failure. Use 'run ! ' (on Bats >= 1.5.0) instead.",
                        fix_with(vec![replace_start(params, cmd.id(), 0, "run ")]),
                    );
                }
            }
        }
    }
}

// Tests

/// `couldBeOptimized`: the argument won't be re-split/globbed if inlined.
fn could_be_optimized(t: &Token) -> bool {
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Glob(_)
            | InnerToken::T_Extglob { .. }
            | InnerToken::T_BraceExpansion(_) => return false,
            InnerToken::T_NormalWord(l) | InnerToken::T_DoubleQuoted(l) => pending.extend(l),
            _ => {}
        }
    }
    true
}

fn is_cd_revert(t: &Token) -> bool {
    let o = oversimplify(t);
    o.len() == 2 && (o[1] == ".." || o[1] == "-")
}

fn cd_candidate(mut t: &Token) -> Option<&Token> {
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => {
            if is_command(&commands[0], "cd") {
                Some(&commands[0])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn find_cd_pair(list: &[&Token]) -> Option<Id> {
    let mut i = 0;
    while i + 1 < list.len() {
        let a = list[i];
        let b = list[i + 1];
        if is_cd_revert(b) && !is_cd_revert(a) {
            return Some(b.id());
        }
        i += 1;
    }
    None
}

/// `^/*((\.|\.\.)/+)*(\.|\.\.)?$`
const fn matches_safe_dir(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b'/' {
        i += 1;
    }
    loop {
        let start = i;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
            }
        } else {
            break;
        }
        if i < b.len() && b[i] == b'/' {
            while i < b.len() && b[i] == b'/' {
                i += 1;
            }
        } else {
            i = start;
            break;
        }
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if i < b.len() && b[i] == b'.' {
            i += 1;
        }
    }
    i == b.len()
}

fn is_safe_dir(t: &Token) -> bool {
    let o = oversimplify(t);
    o.len() == 2 && matches_safe_dir(&o[1])
}

fn is_last_command_in_function(params: &Parameters, t: &Token) -> bool {
    let mut cur = t;
    // Whether the status goes through a command where no run of the shell showed that it stays.
    let mut unsettled = false;
    let ends_with = |commands: &[Token], child: &Token| {
        commands.last().is_some_and(|last| last.id() == child.id())
    };
    while let Some(parent) = params.parent(cur) {
        if let InnerToken::T_DollarExpansion(commands) | InnerToken::T_Backticked(commands) =
            &*parent.inner
        {
            // `x=$(cd dir)` returns the status of the `cd`.
            match assignment_with_the_status_of(params, parent) {
                Some(assignment) if ends_with(commands, cur) => {
                    unsettled |= a_redirection_takes_the_status(params, assignment).is_none();
                    cur = assignment;
                }
                _ => return false,
            }
            continue;
        }
        // Each ancestor must preserve this command's return status. Being
        // somewhere inside the final compound statement is insufficient.
        let propagates = match &*parent.inner {
            InnerToken::T_Function { body, .. } => {
                // ShellCheck warns for a body that is a subshell. An unsettled status is no
                // reason to differ.
                let group = match &*body.inner {
                    InnerToken::T_Redirecting { cmd, .. } => cmd,
                    _ => body,
                };
                return body.id() == cur.id()
                    && !(unsettled && matches!(&*group.inner, InnerToken::T_Subshell(_)));
            }
            InnerToken::T_Redirecting { cmd, .. } => cmd.id() == cur.id(),
            InnerToken::T_Annotation { token, .. } => token.id() == cur.id(),
            InnerToken::T_SimpleCommand { words, .. } => {
                get_command_name(parent).as_deref() == Some("time") && ends_with(words, cur)
            }
            InnerToken::T_Pipeline { commands, .. } => {
                // A failed last command makes the pipeline fail, with or without pipefail.
                ends_with(commands, cur)
            }
            InnerToken::T_BraceGroup(commands) => {
                ends_with(commands, cur)
                    || (params
                        .parent(parent)
                        .is_some_and(|f| matches!(&*f.inner, InnerToken::T_Function { .. }))
                        && is_followed_by_status_passthrough(commands, cur))
            }
            InnerToken::T_Subshell(commands) => ends_with(commands, cur),
            InnerToken::T_IfExpression { clauses, elses } => {
                clauses.iter().any(|(_, body)| ends_with(body, cur)) || ends_with(elses, cur)
            }
            InnerToken::T_CaseExpression { cases, .. } => cases.iter().any(|(kind, _, body)| {
                *kind == crate::ast::CaseType::CaseBreak && ends_with(body, cur)
            }),
            InnerToken::T_AndIf { rhs, .. } | InnerToken::T_OrIf { rhs, .. } => {
                rhs.id() == cur.id()
            }
            // Another iteration can overwrite even the last body command's
            // failure. Conditions, substitutions, !, and background jobs
            // likewise do not return this command's status unchanged.
            _ => false,
        };
        if !propagates {
            return false;
        }
        cur = parent;
    }
    false
}

/// The command that returns the status of `substitution`. It has assignments and no command
/// name, and `substitution` is the last command substitution it runs, in the value of a plain
/// `name=word`. Bash and dash agree on this. `None` for any other place, and where
/// [`last_substitution_of_the_assignments`] gives none.
fn assignment_with_the_status_of<'a>(
    params: &'a Parameters,
    substitution: &Token,
) -> Option<&'a Token> {
    let mut word = params.parent(substitution)?;
    if matches!(&*word.inner, InnerToken::T_DoubleQuoted(_)) {
        word = params.parent(word)?;
    }
    let assignment = params.parent(word)?;
    let command = params.parent(assignment)?;
    let (InnerToken::T_NormalWord(_), InnerToken::T_Assignment { value, .. }) =
        (&*word.inner, &*assignment.inner)
    else {
        return None;
    };
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return None;
    };
    if value.id() != word.id() || !words.is_empty() {
        return None;
    }
    // Each substitution of the command asks, so the answer is kept.
    let last = *params
        .status_substitutions
        .borrow_mut()
        .entry(command.id())
        .or_insert_with(|| last_substitution_of_the_assignments(params, command, assignments));
    (last == Some(substitution.id())).then_some(command)
}

/// The last command substitution in the `assignments` of `command`. `None` where the command does
/// not return its status, or where an index or a process substitution makes the order uncertain.
///
/// Bash runs the substitutions of the command's redirections after the ones of the values, so
/// `x=$(cd dir) >$(cmd)` returns the status of `cmd` there. Dash returns the one of the `cd`.
/// Where [`a_redirection_takes_the_status`] has no answer, this gives the command too, as
/// ShellCheck reads it.
fn last_substitution_of_the_assignments(
    params: &Parameters,
    command: &Token,
    assignments: &[Token],
) -> Option<Id> {
    if a_redirection_takes_the_status(params, command) == Some(true) {
        return None;
    }
    // The substitutions the command itself runs, in the order of the script.
    let mut last = None;
    let mut pending: Vec<&Token> = assignments.iter().rev().collect();
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Assignment { indices, .. } if !indices.is_empty() => return None,
            InnerToken::T_ProcSub { .. } | InnerToken::T_DollarBraceCommandExpansion { .. } => {
                return None;
            }
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => last = Some(t.id()),
            InnerToken::T_DollarBraced { op, .. } if leaves_its_word_out(params, command, op) => {}
            _ => {
                let first = pending.len();
                t.inner.for_each_child(|c| pending.push(c));
                pending[first..].reverse();
            }
        }
    }
    last
}

/// Whether `command`, which has no command name, returns the status that one of its redirections
/// leaves and not the one of its assignments. `None` when no run of the shell settles it.
fn a_redirection_takes_the_status(params: &Parameters, command: &Token) -> Option<bool> {
    let Some(InnerToken::T_Redirecting { redirs, .. }) = params
        .parent(command)
        .map(|redirecting| &*redirecting.inner)
    else {
        return Some(false);
    };
    let mut taken = Some(false);
    let mut pending: Vec<&Token> = redirs.iter().collect();
    while let Some(t) = pending.pop() {
        let answer = match &*t.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. } => {
                params.dialect.redirection_takes_the_status()
            }
            InnerToken::T_ProcSub { op, .. } => {
                params.dialect.process_substitution_takes_the_status(op)
            }
            InnerToken::T_DollarBraced { op, .. } if leaves_its_word_out(params, command, op) => {
                continue;
            }
            _ => {
                t.inner.for_each_child(|c| pending.push(c));
                continue;
            }
        };
        match answer {
            Some(true) => return answer,
            Some(false) => {}
            None => taken = None,
        }
    }
    taken
}

/// Whether the shell does not expand the word in `${name:-word}`, with `op` as what stands between
/// the braces, or stops there: at `${name?word}` the status of a substitution in the word is lost.
/// For the other operators the value of the variable before `command` decides, where it is known.
pub(super) fn leaves_its_word_out(params: &Parameters, command: &Token, op: &Token) -> bool {
    let text = ast_lib::oversimplify_concat(op);
    let name = cfg::get_braced_reference(params.dialect, &text);
    // `${!name:-word}` and `${#name}` read something else than the name.
    if name.is_empty() || !text.starts_with(&name) {
        return false;
    }
    let InnerToken::T_SimpleCommand { assignments, .. } = &*command.inner else {
        return false;
    };
    let is_assigned_here = assignments
        .iter()
        .any(|t| matches!(&*t.inner, InnerToken::T_Assignment { var, .. } if *var == name));
    let is_empty = || {
        if may_be_set_unseen(params, &name) {
            return None;
        }
        let state = params
            .cfg_analysis
            .as_ref()?
            .get_incoming_state(command.id())?;
        state
            .is_known_to_be_empty(&name)
            .filter(|_| !is_assigned_here && !may_assign_in_an_expansion(params, command, op))
    };
    let modifier = &text[name.len()..];
    match modifier
        .strip_prefix(':')
        .unwrap_or(modifier)
        .chars()
        .next()
    {
        Some('?') => true,
        Some('-' | '=') => is_empty() == Some(false),
        Some('+') => {
            modifier.starts_with(':')
                && is_empty() == Some(true)
                && !may_get_a_default(params, &name)
        }
        _ => false,
    }
}

/// Whether an expansion of `command` or of its redirections, other than the one with `op`, may set a
/// variable, as `${n:=a}`, `$((n = 1))` and `${a[n++]}` do. The state before the command does not say
/// what the variable is after that.
fn may_assign_in_an_expansion(params: &Parameters, command: &Token, op: &Token) -> bool {
    let mut found = false;
    params
        .parent(command)
        .unwrap_or(command)
        .visit_preorder(&mut |t| {
            found |= match &*t.inner {
                InnerToken::T_DollarBraced { op: other, .. } if other.id() != op.id() => {
                    let text = ast_lib::oversimplify_concat(other);
                    ["=", "++", "--"].iter().any(|sign| text.contains(sign))
                }
                InnerToken::TA_Assignment { .. } => true,
                InnerToken::TA_Unary { op, .. } => op.contains("++") || op.contains("--"),
                _ => false,
            };
        });
    found
}

/// Whether the script can set the variable `name` where the control flow graph does not see it: with
/// a command that runs other code or takes the name of a variable from a value, or with arithmetic in
/// a text.
fn may_be_set_unseen(params: &Parameters, name: &str) -> bool {
    // The shell sets these by itself, as `getopts` does `OPTARG`.
    let mut found = crate::data::INTERNAL_VARIABLES.contains(&name)
        || is_a_local_that_another_function_sets(params, name);
    params.root.visit_preorder(&mut |t| {
        let words = match &*t.inner {
            InnerToken::T_SimpleCommand { assignments, words } => {
                // Before `:` and other special built-ins, `n=a` stays in a POSIX shell.
                found |= !words.is_empty()
                    && assignments.iter().any(|t| {
                        matches!(&*t.inner, InnerToken::T_Assignment { var, .. } if var == name)
                    });
                words
            }
            InnerToken::T_Literal(text) if text == "localvar_inherit" => {
                found = true;
                return;
            }
            InnerToken::T_Literal(text)
            | InnerToken::T_SingleQuoted(text)
            | InnerToken::T_DollarSingleQuoted(text) => {
                found |= has_an_assignment_to(params.dialect, text, name);
                return;
            }
            InnerToken::T_DollarBraced { op, .. } => {
                let text = ast_lib::oversimplify_concat(op);
                found |= has_an_assignment_to(params.dialect, &text, name);
                found |= reads_a_value_as_arithmetic(params, t);
                return;
            }
            // The graph reads a call of it as the command that the shell has.
            InnerToken::T_Function { name, .. } => {
                found |= COMMANDS_IN_THE_GRAPH.contains(&name.as_str());
                return;
            }
            InnerToken::T_CoProc { name: coproc, .. } => {
                found |= sets_the_pid_variable(coproc.as_ref(), name);
                return;
            }
            _ => {
                found |= reads_a_value_as_arithmetic(params, t);
                return;
            }
        };
        // The graph does not look behind these.
        let wrapper = words.first().and_then(ast_lib::get_literal_string);
        found |= matches!(wrapper.as_deref(), Some("command" | "builtin"));
        let command = crate::analyzer_lib::get_command_name(t);
        let command = command.as_deref();
        found |= match command {
            Some(
                "eval" | "." | "source" | "trap" | "alias" | "builtin" | "command" | "compgen",
            ) => true,
            Some(
                "declare" | "typeset" | "local" | "export" | "readonly" | "unset" | "read"
                | "mapfile" | "readarray" | "getopts" | "let" | "wait",
            ) => {
                words.iter().skip(1).any(|word| {
                    // Only these are sure to leave the variable as the graph has it: `declare n="$1"`, a
                    // text without the name, and the name alone.
                    !matches!(&*word.inner, InnerToken::T_Assignment { .. })
                        && ast_lib::get_literal_string(word)
                            .is_none_or(|text| changes_a_variable_unseen(params, &text, name))
                }) || words
                    .iter()
                    .filter_map(ast_lib::get_literal_string)
                    .any(|text| {
                        match command {
                            Some("getopts") => text == name,
                            // In dash, `local n` keeps the value that `n` has outside, and
                            // `declare -p n`, `declare +p n` and `declare -F n` make no variable. `-g`
                            // is not local.
                            Some("local" | "declare" | "typeset") => {
                                params.dialect != Dialect::Bash && text == name
                                    || text.starts_with('-') && text.contains(['p', 'f', 'F', 'g'])
                                    || text.starts_with('+') && text.contains(['p', 'I'])
                            }
                            // The name can stand in the same word, as in `wait -pn`.
                            Some("wait") => {
                                text.starts_with('-') && text.contains('p') && text != "-p"
                            }
                            _ => false,
                        }
                    })
            }
            Some("test") => words
                .iter()
                .any(|word| ast_lib::get_literal_string(word).as_deref() == Some("-v")),
            Some("printf") if may_print_to_a_variable(words) => true,
            Some("printf") => words.get(1).is_some_and(|flag| {
                // What an expansion gives can be `-v`, and the name can stand in the same word.
                let unknown = |_: &InnerToken| Some("\0".to_string());
                let flag = ast_lib::get_literal_string_ext(flag, &unknown).unwrap_or_default();
                match flag.strip_prefix('-').unwrap_or(&flag) {
                    "v" => words
                        .get(2)
                        .and_then(ast_lib::get_literal_string)
                        .is_none_or(|text| changes_a_variable_unseen(params, &text, name)),
                    text => text.starts_with(if flag.starts_with('-') {
                        &['v', '\0'][..]
                    } else {
                        &['\0']
                    }),
                }
            }),
            Some(_) => false,
            None => !words.is_empty(),
        };
    });
    found
}

/// Whether bash sets the variable `name` for a coprocess: `n_PID` for `coproc n { ..; }`, and
/// `COPROC_PID` for one without a name.
fn sets_the_pid_variable(coproc: Option<&Token>, name: &str) -> bool {
    let coproc = coproc.map_or_else(|| Some("COPROC".to_string()), ast_lib::get_literal_string);
    name.strip_suffix("_PID")
        .is_some_and(|start| coproc.is_none_or(|coproc| coproc == start))
}

/// Whether a function has `name` as a local variable, and another function sets the one that it
/// finds. The graph forgets that at the end of the second one, also where the first one calls it. Or
/// the script makes the variable readonly: then `local n` fails, and the graph has a new one.
fn is_a_local_that_another_function_sets(params: &Parameters, name: &str) -> bool {
    let function_of = |token: &Token| {
        let mut path = crate::analyzer_lib::path_iter(params, token);
        path.find(|t| matches!(&*t.inner, InnerToken::T_Function { .. }))
            .map(Token::id)
    };
    // Where each token stands in the script, and where each function first has the variable.
    let mut places = std::collections::HashMap::new();
    let mut owners = std::collections::HashMap::new();
    let mut setters = Vec::new();
    let mut is_readonly = false;
    params.root.visit_preorder(&mut |t| {
        let place = places.len();
        places.insert(t.id(), place);
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let has_the_name = || {
            words.iter().skip(1).any(|word| match &*word.inner {
                InnerToken::T_Assignment { var, .. } => var == name,
                _ => ast_lib::get_literal_string(word).is_none_or(|text| text == name),
            })
        };
        let has_flag = |flag: char| {
            let mut words = words.iter().skip(1).map(ast_lib::get_literal_string);
            words.any(|word| word.is_some_and(|w| w.starts_with('-') && w.contains(flag)))
        };
        let command = crate::analyzer_lib::get_command_name(t);
        match command.as_deref() {
            Some("readonly") => is_readonly |= has_the_name(),
            Some("local" | "declare" | "typeset") if has_the_name() => {
                is_readonly |= has_flag('r');
                if let Some(function) = function_of(t) {
                    // The function may not come to one in an `if`.
                    let is_sure = always_runs_in_its_function(params, t);
                    let owned = owners.entry(function).or_insert(None);
                    *owned = owned.or(is_sure.then_some(place));
                }
            }
            Some("unset") if has_the_name() => setters.push((function_of(t), place)),
            _ => {}
        }
    });
    if owners.is_empty() {
        return false;
    }
    for data in &params.variable_flow {
        if let StackData::Assignment(_, token, variable, _) = data
            && variable == name
        {
            let place = places.get(&token.id()).copied().unwrap_or_default();
            setters.push((function_of(token), place));
        }
    }
    let sets_its_own = |(function, place): &(Option<Id>, usize)| {
        function.is_some_and(
            |function| matches!(owners.get(&function), Some(Some(owned)) if owned <= place),
        )
    };
    // Outside of a function, nothing is called.
    let is_called = |setter: &&(Option<Id>, usize)| setter.0.is_some();
    is_readonly || !setters.iter().filter(is_called).all(sets_its_own)
}

/// Whether a function that ends normally has run this command: it stands in nothing but `{ }`.
fn always_runs_in_its_function(params: &Parameters, command: &Token) -> bool {
    let path = crate::analyzer_lib::path_iter(params, command).skip(1);
    let mut inside = path.take_while(|t| !matches!(&*t.inner, InnerToken::T_Function { .. }));
    inside.all(|t| match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } => commands.len() == 1,
        InnerToken::T_BraceGroup(_)
        | InnerToken::T_Redirecting { .. }
        | InnerToken::T_Annotation { .. } => true,
        _ => false,
    })
}

/// Whether a `printf` can have `%n` in its format, which sets the variable that an argument names.
fn may_print_to_a_variable(words: &[Token]) -> bool {
    let mut words = words.iter().skip(1).map(ast_lib::get_literal_string);
    let mut format = words.next();
    while let Some(Some(flag)) = &format {
        match flag.as_str() {
            "-v" => drop(words.next()),
            "--" => {}
            _ => break,
        }
        format = words.next();
    }
    let Some(Some(format)) = format else {
        // Without another word there is no name for it.
        return format.is_some() && words.next().is_some();
    };
    let mut conversions = format.replace("%%", "");
    conversions.retain(|c| !matches!(c, '0'..='9' | '.' | '*' | '-' | '+' | ' ' | '#' | '\''));
    let mut conversions = conversions.split('%').skip(1);
    conversions.any(|rest| {
        rest.trim_start_matches(['h', 'l', 'j', 'z', 't', 'L', 'q'])
            .starts_with('n')
    })
}

/// The commands whose effect on variables the control flow graph has, or `may_be_set_unseen` judges.
const COMMANDS_IN_THE_GRAPH: &[&str] = &[
    "declare",
    "exit",
    "export",
    "getopts",
    "let",
    "local",
    "mapfile",
    "printf",
    "read",
    "readarray",
    "readonly",
    "return",
    "typeset",
    "unset",
    "wait",
];

/// Whether the shell reads a value as arithmetic at `t`, which can be `n=1` for `$i` in `((i))`,
/// `${a[i]}`, `${x:i}` and `[[ $i -eq 1 ]]`.
fn reads_a_value_as_arithmetic(params: &Parameters, t: &Token) -> bool {
    let is_number = |token: &Token| {
        ast_lib::get_literal_string(token)
            .is_some_and(|text| text.bytes().all(|digit| digit.is_ascii_digit()))
    };
    match &*t.inner {
        InnerToken::TA_Variable { .. } => true,
        InnerToken::TA_Expansion(pieces) => !pieces.iter().all(is_number),
        InnerToken::T_Assignment { indices, .. } | InnerToken::T_IndexedElement { indices, .. } => {
            !indices.is_empty()
        }
        InnerToken::TC_Binary {
            typ: ConditionType::DoubleBracket,
            op,
            lhs,
            rhs,
        } => {
            matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge")
                && !(is_number(lhs) && is_number(rhs))
        }
        // The operand can be `a[i]`.
        InnerToken::TC_Unary { op, token, .. } => {
            op == "-v" && ast_lib::get_literal_string(token).is_none_or(|text| text.contains('['))
        }
        InnerToken::T_DollarBraced { op, .. } => {
            let text = ast_lib::oversimplify_concat(op);
            let modifier = cfg::get_braced_modifier(params.dialect, &text);
            let index = modifier
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'));
            let is_plain = |index: &str| {
                matches!(index, "@" | "*") || index.bytes().all(|digit| digit.is_ascii_digit())
            };
            let rest = index.map_or(&*modifier, |(_, rest)| rest);
            index.is_some_and(|(index, _)| !is_plain(index))
                || rest
                    .strip_prefix(':')
                    .is_some_and(|part| !part.starts_with(['?', '-', '=', '+']))
        }
        _ => false,
    }
}

/// Whether the script has `${name:=word}`, which sets the variable where it is empty.
fn may_get_a_default(params: &Parameters, name: &str) -> bool {
    let mut found = false;
    params.root.visit_preorder(&mut |t| {
        if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
            let text = ast_lib::oversimplify_concat(op);
            found |= cfg::get_braced_reference(params.dialect, &text) == name
                && text.strip_prefix(name).is_some_and(|rest| {
                    // The index and the word can have any text in them.
                    let has_default = |sign| rest.starts_with('[') && rest.contains(sign);
                    rest.trim_start_matches(':').starts_with('=')
                        || ["]=", "]:="].into_iter().any(has_default)
                });
        }
    });
    found
}

/// Whether `text`, an argument of a command that sets variables, can give `name` a value that the
/// control flow graph does not know: `n[0]`, or a flag with `n` in it. For a flag, `-n` makes a name
/// another one's, `-i` makes an empty value 0, `-I` keeps the value outside and `-C` runs code.
fn changes_a_variable_unseen(params: &Parameters, text: &str, name: &str) -> bool {
    if let Some(flags) = text.strip_prefix('-') {
        return flags.contains(['n', 'i', 'I', 'C']);
    }
    text != name
        && text
            .split(|c| !cfg::is_variable_char(params.dialect, c))
            .any(|word| word == name)
}

/// Whether `text` sets the variable `name` where a shell reads it as arithmetic or as code: `n=1`,
/// `a[n += 1]`, `n++` and `--n`.
fn has_an_assignment_to(dialect: Dialect, text: &str, name: &str) -> bool {
    let is_part = |c: char| cfg::is_variable_char(dialect, c);
    text.match_indices(name).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + name.len()..]);
        if before.ends_with(is_part) || after.starts_with(is_part) {
            return false;
        }
        // Also an element of an array, as in `n[0]=1`.
        let index = after.starts_with('[').then(|| after.find(']')).flatten();
        let after = after[index.map_or(0, |at| at + 1)..].trim_start();
        let is_step = |text: &str| {
            ["++", "--"]
                .map(|step| text.starts_with(step))
                .contains(&true)
        };
        let after_operator =
            after.trim_start_matches(['+', '-', '*', '/', '%', '&', '|', '^', '<', '>']);
        is_step(after)
            || ["++", "--"]
                .iter()
                .any(|step| before.trim_end().ends_with(step))
            || after_operator.starts_with('=') && !after_operator.starts_with("==")
    })
}

/// Upstream's second `checkUncheckedCdPushdPopd` function-body case: `child`
/// is followed by exactly one more command, a bare `return` or `exit`, or one
/// passing `$?`. Either hands the status of `child` to the caller.
fn is_followed_by_status_passthrough(commands: &[Token], child: &Token) -> bool {
    let Some(at) = commands.iter().position(|c| c.id() == child.id()) else {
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
    if !matches!(
        ast_lib::get_literal_string(name).as_deref(),
        Some("return" | "exit")
    ) {
        return false;
    }
    match args {
        [] => true,
        [arg] => {
            if let InnerToken::T_NormalWord(parts) = &*arg.inner
                && let [part] = parts.as_slice()
                && let InnerToken::T_DollarBraced { braced: false, op } = &*part.inner
            {
                ast_lib::get_literal_string(op).as_deref() == Some("?")
            } else {
                false
            }
        }
        _ => false,
    }
}

fn is_common_command(s: Option<&str>) -> bool {
    s.is_some_and(|x| COMMON_COMMANDS.contains(&x))
}

fn first_word_is_arg(list: &[Token]) -> bool {
    list.first()
        .is_some_and(|head| is_glob(head) || is_unquoted_flag(head))
}

/// Parser-gap guard. The Rust parser does not yet parse every `[ .. ]` /
/// `[[ .. ]]` test (e.g. operators like `-a`, `-o`, `<`, `\>`, `=~ (..)`);
/// when it gives up it collapses the bracket expression into a `T_Glob`
/// spanning the whole (or nearly whole) test, e.g. `T_Glob("[ -a foo ]")` or
/// `T_Glob("[[ 3 \\< 4 ]")`. This check would otherwise report those as
/// SC2211. The Haskell parser produces a `T_Condition` there instead, so the
/// oracle never fires. A well-formed `T_Glob` token never contains an unquoted
/// space or tab (that would split the word), so a glob part carrying one is
/// always this fallback artifact — suppressing it drops the parser noise
/// without hiding any real glob-as-command.
fn is_condition_fallback_glob(first: &Token) -> bool {
    let mut pending = vec![first];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Glob(s) if s.chars().any(|c| c == ' ' || c == '\t') => return true,
            InnerToken::T_NormalWord(l) | InnerToken::T_DoubleQuoted(l) => pending.extend(l),
            _ => {}
        }
    }
    false
}

fn spurious_cleanup(t: &Token) -> bool {
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner
        && commands.len() == 1
    {
        let cmd = &commands[0];
        let is_match = get_command_name(cmd).is_some_and(|name| {
            matches!(name.as_str(), ":" | "echo" | "exit" | "printf" | "return")
        });
        return is_match || is_assignment(cmd);
    }
    false
}

fn strip_cleanup(cmds: &[Token]) -> &[Token] {
    let mut end = cmds.len();
    while end > 0 && spurious_cleanup(&cmds[end - 1]) {
        end -= 1;
    }
    &cmds[..end]
}

/// `doList`. Upstream strips the trailing cleanup and recurses on the tail
/// after each command. Every tail ends in the stripped list's last command,
/// and stripping a tail again removes nothing. This loop strips once and
/// then walks the commands.
fn do_list(cmds: &[Token], in_loop: bool, out: &mut Out) {
    let cmds = strip_cleanup(cmds);
    // In a loop, every command gets a comment, the last one included. Outside
    // a loop, every command except the last one gets a comment.
    let commented = if in_loop {
        cmds
    } else {
        &cmds[..cmds.len().saturating_sub(1)]
    };
    for current in commented {
        comment_if_exec(current, out);
    }
}

fn comment_if_exec(mut t: &Token, out: &mut Out) {
    while let InnerToken::T_Pipeline { commands, .. } = &*t.inner
        && commands.len() == 1
    {
        t = &commands[0];
    }
    if let InnerToken::T_Redirecting { cmd, .. } = &*t.inner
        && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
        && words.len() >= 2
        && ast_lib::get_literal_string(&words[0]).as_deref() == Some("exec")
    {
        warn(
            out,
            cmd.id(),
            2093,
            "Remove \"exec \" if script should continue after this command.",
        );
    }
}

fn eic_has_equals(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Literal(s) if s.contains('='))
}

const fn matches_positional_assignment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() {
        return false;
    }
    if b.len() >= 2 && b[1] == b'=' {
        return true;
    }
    b.len() >= 3 && b[1].is_ascii_digit() && b[2] == b'='
}

fn is_leading_number_var(dialect: Dialect, s: &str) -> bool {
    let lead: &str = s.find('=').map_or(s, |i| &s[..i]);
    lead.chars().next().is_some_and(|x| {
        x.is_ascii_digit()
            && lead
                .chars()
                .all(|c| crate::cfg::is_variable_char(dialect, c))
            && !lead.chars().all(|c| c.is_ascii_digit())
    })
}

fn is_conflict_marker(cmd: &Token) -> bool {
    get_unquoted_literal(cmd).is_some_and(|str| {
        let n = str.chars().count();
        str.chars().all(|c| c == '=') && (4..=12).contains(&n)
    })
}

fn may_be_variable_name(dialect: Dialect, leading: &[&Token]) -> bool {
    if leading.iter().any(|t| is_quotes(t)) {
        return false;
    }
    if leading.iter().any(|t| will_become_multiple_args(t)) {
        return false;
    }
    let fb = |_: &InnerToken| Some("x".to_string());
    let mut s = String::new();
    for p in leading {
        s.push_str(&ast_lib::get_literal_string_ext(p, &fb).unwrap_or_default());
    }
    crate::cfg::is_variable_name(dialect, &s)
}

const fn shell_lower(s: Shell) -> &'static str {
    match s {
        Shell::Ksh => "ksh",
        Shell::Sh => "sh",
        Shell::Bash => "bash",
        Shell::Dash => "dash",
        Shell::BusyboxSh => "busyboxsh",
    }
}

/// `shellSupport t` -> (name, supported shells).
fn shell_support(t: &Token) -> (&'static str, Vec<Shell>) {
    match &*t.inner {
        InnerToken::T_CaseExpression { cases, .. } => {
            let seps: Vec<CaseType> = cases.iter().map(|(a, _, _)| *a).collect();
            if seps.contains(&CaseType::CaseContinue) {
                ("cases with ;;&", vec![Shell::Bash])
            } else if seps.contains(&CaseType::CaseFallThrough) {
                ("cases with ;&", vec![Shell::Bash, Shell::Ksh])
            } else {
                ("", vec![])
            }
        }
        InnerToken::T_DollarBraceCommandExpansion { .. } => {
            ("${ ..; } command expansion", vec![Shell::Bash, Shell::Ksh])
        }
        _ => ("", vec![]),
    }
}

fn trailing_symbol_format(x: char) -> String {
    match x {
        ' ' => "space".to_string(),
        '\'' => "apostrophe".to_string(),
        '"' => "doublequote".to_string(),
        _ => format!("'{x}'"),
    }
}

/// Basename of a simple command's command word (first word), if literal.
fn command_basename(words: &[Token]) -> Option<String> {
    let first = words.first()?;
    let s = ast_lib::get_literal_string(first)?;
    Some(s.rsplit('/').next().unwrap_or(&s).to_string())
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn prop_checkAssignAteCommand1() {
        assert!(emits(check_assign_ate_command, "A=ls -l"));
    }

    #[test]
    fn prop_checkUuoeVar1() {
        assert!(emits(
            check_uuoe_var,
            "for f in $(echo $tmp); do echo lol; done"
        ));
    }

    #[test]
    fn prop_checkUuoeVar2() {
        assert!(emits(check_uuoe_var, "date +`echo \"$format\"`"));
    }

    #[test]
    fn prop_checkUuoeVar3() {
        assert!(!emits(check_uuoe_var, "foo \"$(echo -e '\r')\""));
    }

    #[test]
    fn prop_checkUuoeVar4() {
        assert!(!emits(check_uuoe_var, "echo $tmp"));
    }

    #[test]
    fn prop_checkUuoeVar5() {
        assert!(emits(
            check_uuoe_var,
            "foo \"$(echo \"$(date) value:\" $value)\""
        ));
    }

    #[test]
    fn prop_checkUuoeVar6() {
        assert!(!emits(check_uuoe_var, "foo \"$(echo files: *.png)\""));
    }

    #[test]
    fn prop_checkUuoeVar7() {
        assert!(!emits(check_uuoe_var, "foo $(echo $(bar))"));
    }

    #[test]
    fn prop_checkUuoeVar8() {
        assert!(!emits(check_uuoe_var, "#!/bin/sh\nz=$(echo)"));
    }

    #[test]
    fn prop_checkUuoeVar9() {
        assert!(emits(check_uuoe_var, "foo $(echo $(<file))"));
    }

    #[test]
    fn uuoe_var_reports_backtick_arguments() {
        assert!(emits(check_uuoe_var, "foo \"$(echo '`')\""));
        assert!(emits(check_uuoe_var, "foo \"$(echo \\`bar\\`)\""));
    }

    #[test]
    fn prop_checkGlobsAsOptions1() {
        assert!(emits(check_globs_as_options, "rm *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions2() {
        assert!(emits(check_globs_as_options, "ls ??.*"));
    }

    #[test]
    fn prop_checkGlobsAsOptions3() {
        assert!(!emits(check_globs_as_options, "rm -- *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions4() {
        assert!(!emits(check_globs_as_options, "*.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions5() {
        assert!(!emits(check_globs_as_options, "echo 'Files:' *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions6() {
        assert!(!emits(check_globs_as_options, "printf '%s\\n' *"));
    }

    #[test]
    fn prop_checkGlobsAsOptions7() {
        assert!(!emits(check_globs_as_options, "set -f; ls *"));
    }

    #[test]
    fn prop_checkGlobsAsOptions8() {
        assert!(!emits(check_globs_as_options, "set -o noglob\nrm *"));
    }

    #[test]
    fn prop_checkCdAndBack1() {
        assert!(emits(
            check_cd_and_back,
            "for f in *; do cd $f; git pull; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack2() {
        assert!(!emits(
            check_cd_and_back,
            "for f in *; do cd $f || continue; git pull; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack3() {
        assert!(!emits(
            check_cd_and_back,
            "while [[ $PWD != / ]]; do cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack4() {
        assert!(emits(check_cd_and_back, "cd $tmp; foo; cd -"));
    }

    #[test]
    fn prop_checkCdAndBack5() {
        assert!(!emits(check_cd_and_back, "cd ..; foo; cd .."));
    }

    #[test]
    fn prop_checkCdAndBack6() {
        assert!(emits(
            check_cd_and_back,
            "for dir in */; do cd \"$dir\"; some_cmd; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack7() {
        assert!(!emits(
            check_cd_and_back,
            "set -e; for dir in */; do cd \"$dir\"; some_cmd; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack8() {
        assert!(!emits(
            check_cd_and_back,
            "cd tmp\nfoo\n# shellcheck disable=SC2103\ncd ..\n"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd1() {
        assert!(emits(check_unchecked_cd_pushd_popd, "cd ~/src; rm -r foo"));
    }

    #[test]
    fn prop_checkUncheckedCd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "cd ~/src || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; cd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if cd foo; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then cd foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd6() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd .."));
    }

    #[test]
    fn prop_checkUncheckedCd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\ncd foo\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; cd foo; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd9() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "builtin cd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd1() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "pushd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "pushd ~/src || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; pushd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if pushd foo; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then pushd foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd6() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "pushd .."));
    }

    #[test]
    fn prop_checkUncheckedPushd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\npushd foo\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; pushd foo; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd9() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "pushd -n foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd1() {
        assert!(emits(check_unchecked_cd_pushd_popd, "popd; rm -r foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "popd || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; popd; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if popd; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then popd; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd6() {
        assert!(emits(check_unchecked_cd_pushd_popd, "popd"));
    }

    #[test]
    fn prop_checkUncheckedPopd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\npopd\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; popd; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd9() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "popd -n foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd10() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd ../.."));
    }

    #[test]
    fn prop_checkUncheckedPopd11() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd ../.././.."));
    }

    #[test]
    fn prop_checkUncheckedPopd12() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd /"));
    }

    #[test]
    fn prop_checkUncheckedPopd13() {
        assert!(emits(check_unchecked_cd_pushd_popd, "cd ../../.../.."));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction1() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash\nfoo() {\n  cd /abc\n}"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; exit; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction4() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return 0; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return > output; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction6() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return | cat; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return $?; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; exit $?; }"
        ));
    }

    #[test]
    fn prop_checkAssignAteCommand2() {
        assert!(emits(check_assign_ate_command, "A=ls --sort=$foo"));
    }

    #[test]
    fn prop_checkAssignAteCommand3() {
        assert!(emits(check_assign_ate_command, "A=cat foo | grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand4() {
        assert!(!emits(check_assign_ate_command, "A=foo ls -l"));
    }

    #[test]
    fn prop_checkAssignAteCommand5() {
        assert!(emits(check_assign_ate_command, "PAGER=cat grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand6() {
        assert!(!emits(check_assign_ate_command, "PAGER=\"cat\" grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand7() {
        assert!(emits(check_assign_ate_command, "here=pwd"));
    }

    // SC2211 checkGlobAsCommand

    #[test]
    fn prop_checkGlobAsCommand1() {
        assert!(emits(check_glob_as_command, "foo*"));
    }

    #[test]
    fn prop_checkGlobAsCommand2() {
        assert!(emits(check_glob_as_command, "$(var[i])"));
    }

    #[test]
    fn prop_checkGlobAsCommand3() {
        assert!(!emits(check_glob_as_command, "echo foo*"));
    }

    // SC2065 checkTestRedirects

    #[test]
    fn prop_checkFlagAsCommand1() {
        assert!(emits(check_flag_as_command, "-e file"));
    }

    #[test]
    fn prop_checkFlagAsCommand2() {
        assert!(emits(check_flag_as_command, "foo\n  --bar=baz"));
    }

    #[test]
    fn prop_checkFlagAsCommand3() {
        assert!(!emits(check_flag_as_command, "'--myexec--' args"));
    }

    #[test]
    fn prop_checkFlagAsCommand4() {
        assert!(!emits(check_flag_as_command, "var=cmd --arg"));
    }

    // SC2283 — spaces around =

    // SC2288 — trailing symbol
    // Fully-literal guard: parser-gap fallbacks with expansions/globs must not fire.

    #[test]
    fn prop_checkSpuriousExec1() {
        assert!(emits(check_spurious_exec, "exec foo; true"));
    }

    #[test]
    fn prop_checkSpuriousExec2() {
        assert!(emits(check_spurious_exec, "if a; then exec b; exec c; fi"));
    }

    #[test]
    fn prop_checkSpuriousExec3() {
        assert!(!emits(check_spurious_exec, "echo cow; exec foo"));
    }

    #[test]
    fn prop_checkSpuriousExec4() {
        assert!(!emits(check_spurious_exec, "if a; then exec b; fi"));
    }

    #[test]
    fn prop_checkSpuriousExec5() {
        assert!(!emits(check_spurious_exec, "exec > file; cmd"));
    }

    #[test]
    fn prop_checkSpuriousExec6() {
        assert!(emits(check_spurious_exec, "exec foo > file; cmd"));
    }

    #[test]
    fn prop_checkSpuriousExec7() {
        assert!(!emits(
            check_spurious_exec,
            "exec file; echo failed; exit 3"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec8() {
        assert!(!emits(
            check_spurious_exec,
            "exec {origout}>&1- >tmp.log 2>&1; bar"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec9() {
        assert!(emits(
            check_spurious_exec,
            "for file in rc.d/*; do exec \"$file\"; done"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec10() {
        assert!(!emits(
            check_spurious_exec,
            "exec file; r=$?; printf >&2 'failed\n'; return $r"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec11() {
        assert!(!emits(check_spurious_exec, "exec file; :"));
    }

    #[test]
    fn prop_checkSpuriousExec12() {
        assert!(!emits(
            check_spurious_exec,
            "#!/bin/bash\nshopt -s execfail; exec foo; exec bar; echo 'Error'; exit 1;"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec13() {
        assert!(emits(
            check_spurious_exec,
            "#!/bin/dash\nshopt -s execfail; exec foo; exec bar; echo 'Error'; exit 1;"
        ));
    }

    // SC2270-2282 checkEqualsInCommand

    fn eic_codes(s: &str) -> Vec<i64> {
        codes(check_equals_in_command, s)
    }

    #[test]
    fn prop_checkEqualsInCommand1a() {
        assert_eq!(eic_codes("#!/bin/bash\n0='foo'"), vec![2277]);
    }

    #[test]
    fn prop_checkEqualsInCommand2a() {
        assert_eq!(eic_codes("#!/bin/ksh \n$0='foo'"), vec![2278]);
    }

    #[test]
    fn prop_checkEqualsInCommand3a() {
        assert_eq!(eic_codes("#!/bin/dash\n${0}='foo'"), vec![2279]);
    }

    #[test]
    fn prop_checkEqualsInCommand4a() {
        assert_eq!(eic_codes("#!/bin/sh  \n0='foo'"), vec![2280]);
    }

    #[test]
    fn prop_checkEqualsInCommand1b() {
        assert_eq!(eic_codes("1='foo'"), vec![2270]);
    }

    #[test]
    fn prop_checkEqualsInCommand2b() {
        assert_eq!(eic_codes("${2}='foo'"), vec![2270]);
    }

    #[test]
    fn prop_checkEqualsInCommand1c() {
        assert_eq!(eic_codes("var$((n+1))=value"), vec![2271]);
    }

    #[test]
    fn prop_checkEqualsInCommand2c() {
        assert_eq!(eic_codes("var${x}=value"), vec![2271]);
    }

    #[test]
    fn prop_checkEqualsInCommand3c() {
        assert_eq!(eic_codes("var$((cmd))x='foo'"), vec![2271]);
    }

    #[test]
    fn prop_checkEqualsInCommand4c() {
        assert_eq!(eic_codes("$(cmd)='foo'"), vec![2271]);
    }

    #[test]
    fn prop_checkEqualsInCommand1d() {
        assert_eq!(eic_codes("======="), vec![2273]);
    }

    #[test]
    fn prop_checkEqualsInCommand2d() {
        assert_eq!(eic_codes("======= Here ======="), vec![2274]);
    }

    #[test]
    fn prop_checkEqualsInCommand3d() {
        assert_eq!(eic_codes("foo\n=42"), vec![2275]);
    }

    #[test]
    fn prop_checkEqualsInCommand1e() {
        assert_eq!(eic_codes("--foo=bar"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkEqualsInCommand2e() {
        assert_eq!(eic_codes("$(cmd)'=foo'"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkEqualsInCommand3e() {
        assert_eq!(eic_codes("var${x}/=value"), vec![2276]);
    }

    #[test]
    fn prop_checkEqualsInCommand4e() {
        assert_eq!(eic_codes("${}=value"), vec![2276]);
    }

    #[test]
    fn prop_checkEqualsInCommand5e() {
        assert_eq!(eic_codes("${#x}=value"), vec![2276]);
    }

    #[test]
    fn prop_checkEqualsInCommand1f() {
        assert_eq!(eic_codes("$var=foo"), vec![2281]);
    }

    #[test]
    fn prop_checkEqualsInCommand2f() {
        assert_eq!(eic_codes("$a=$b"), vec![2281]);
    }

    #[test]
    fn prop_checkEqualsInCommand3f() {
        assert_eq!(eic_codes("${var}=foo"), vec![2281]);
    }

    #[test]
    fn prop_checkEqualsInCommand4f() {
        assert_eq!(eic_codes("${var[42]}=foo"), vec![2281]);
    }

    #[test]
    fn prop_checkEqualsInCommand5f() {
        assert_eq!(eic_codes("$var+=foo"), vec![2281]);
    }

    #[test]
    fn prop_checkEqualsInCommand1g() {
        assert_eq!(eic_codes("411toppm=true"), vec![2282]);
    }

    // SC2144/2198/2199/2200/2201/2202/2203/2208/2245/2255 checkTestArgumentSplitting

    #[test]
    fn prop_checkLonelyDotDash1() {
        assert!(emits(check_lonely_dot_dash, "./ file"));
    }

    #[test]
    fn prop_checkLonelyDotDash2() {
        assert!(!emits(check_lonely_dot_dash, "./file"));
    }

    // SC2084/2091/2092 checkSpuriousExpansion

    #[test]
    fn prop_checkFindExec1() {
        assert!(emits(check_find_exec, "find / -name '*.php' -exec rm {};"));
    }

    #[test]
    fn prop_checkFindExec2() {
        assert!(emits(check_find_exec, "find / -exec touch {} && ls {} \\;"));
    }

    #[test]
    fn prop_checkFindExec3() {
        assert!(emits(
            check_find_exec,
            "find / -execdir cat {} | grep lol +"
        ));
    }

    #[test]
    fn prop_checkFindExec4() {
        assert!(!emits(
            check_find_exec,
            "find / -name '*.php' -exec foo {} +"
        ));
    }

    #[test]
    fn prop_checkFindExec5() {
        assert!(!emits(
            check_find_exec,
            "find / -execdir bash -c 'a && b' \\;"
        ));
    }

    #[test]
    fn prop_checkFindExec6() {
        assert!(emits(
            check_find_exec,
            "find / -type d -execdir rm *.jpg \\;"
        ));
    }

    // checkLoopKeywordScope

    #[test]
    fn prop_checkUnsupported3() {
        assert!(emits(
            check_unsupported,
            "#!/bin/sh\ncase foo in bar) baz ;& esac"
        ));
    }

    #[test]
    fn prop_checkUnsupported4() {
        assert!(emits(
            check_unsupported,
            "#!/bin/ksh\ncase foo in bar) baz ;;& esac"
        ));
    }

    #[test]
    fn prop_checkUnsupported5() {
        assert!(!emits(check_unsupported, "#!/bin/bash\necho \"${ ls; }\""));
    }

    #[test]
    fn prop_checkUnsupported6() {
        assert!(emits(check_unsupported, "#!/bin/ash\necho \"${ ls; }\""));
    }

    // checkSuspiciousIFS

    #[test]
    fn prop_checkCpLegacyR1() {
        assert!(emits(check_cp_legacy_r, "cp -r foo bar"));
    }

    #[test]
    fn prop_checkCpLegacyR2() {
        assert!(!emits(check_cp_legacy_r, "cp -R foo bar"));
    }

    // checkLoopVariableReassignment

    #[test]
    fn prop_checkCommandWithTrailingSymbol1() {
        assert!(emits(check_command_with_trailing_symbol, "/"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol2() {
        assert!(emits(check_command_with_trailing_symbol, "/foo/ bar/baz"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol3() {
        assert!(emits(check_command_with_trailing_symbol, "/"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol4() {
        assert!(!emits(check_command_with_trailing_symbol, "/*"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol5() {
        assert!(!emits(check_command_with_trailing_symbol, "$foo/$bar"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol6() {
        assert!(emits(check_command_with_trailing_symbol, "foo, bar"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol7() {
        assert!(!emits(check_command_with_trailing_symbol, ". foo.sh"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol8() {
        assert!(!emits(check_command_with_trailing_symbol, ": foo"));
    }

    #[test]
    fn prop_checkCommandWithTrailingSymbol9() {
        assert!(!emits(
            check_command_with_trailing_symbol,
            "/usr/bin/python[23] file.py"
        ));
    }

    #[test]
    fn prop_sc2287_registered() {
        assert!(emits_code(check_command_with_trailing_symbol, "/", 2287));
    }

    // checkBatsTestDoesNotUseNegation

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation1() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! true;  false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation2() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]]; false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation3() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ]; false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation4() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { run ! true; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation5() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]] || false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation6() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ] || false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation7() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! true; }"
            ),
            vec![2314]
        );
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation8() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]]; }"
            ),
            vec![2315]
        );
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation9() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ]; }"
            ),
            vec![2315]
        );
    }
}
