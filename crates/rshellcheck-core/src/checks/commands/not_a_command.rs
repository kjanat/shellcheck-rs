//! Something in the place of a command that is none: an assignment, an option or a symbol.
//!
//! SC2083, SC2215, SC2270, SC2271, SC2272, SC2273, SC2274, SC2275, SC2276, SC2277, SC2278, SC2279, SC2280, SC2281, SC2282, SC2286, SC2287, SC2288, SC2289

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::replace_token;
use crate::checks::finding::warn;
use crate::facts::commands::is_unqualified_command;
use crate::facts::commands::is_unquoted_flag;
use crate::facts::context::Parameters;
use crate::facts::words::is_quotes;
use crate::facts::words::will_become_multiple_args;
use crate::interface::Fix;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::get_unquoted_literal;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_lonely_dot_dash(_params: &Parameters, t: &Token, out: &mut Out) {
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

pub fn check_flag_as_command(_params: &Parameters, t: &Token, out: &mut Out) {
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

pub fn check_equals_in_command(params: &Parameters, original: &Token, out: &mut Out) {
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
        let variable_str = crate::facts::words::oversimplify(op).concat();
        let variable_reference =
            crate::facts::expansions::get_braced_reference(params.dialect, &variable_str);
        let variable_modifier =
            crate::facts::expansions::get_braced_modifier(params.dialect, &variable_str);
        let is_plain = crate::script::names::is_variable_name(params.dialect, &variable_str);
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
            positional_msg(params, out, db_id);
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
            positional_msg(params, out, lit_id);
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
                .all(|c| crate::script::names::is_variable_char(params.dialect, c))
        {
            indirection_msg(out, cmd_id);
            return;
        }
    }
    generic_msg(out, cmd_id);
}

/// `positionalMsg` from `checkEqualsInCommand`.
fn positional_msg(params: &Parameters, out: &mut Out, id: Id) {
    // `1=foo` works there.
    if params.dialect == Dialect::Zsh {
        return;
    }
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
    match params.dialect {
        // It works there.
        Dialect::Zsh => {}
        Dialect::Bash => err_with_fix(
            out,
            id,
            2277,
            "Use BASH_ARGV0 to assign to $0 in bash (or use [ ] to compare).",
            bashfix,
        ),
        shell @ (Dialect::Ksh | Dialect::Mksh | Dialect::Oksh | Dialect::Loksh) => err(
            out,
            id,
            2278,
            &format!(
                "$0 can't be assigned in {} (but it does reflect the current function).",
                shell.title()
            ),
        ),
        Dialect::BusyboxSh => err(
            out,
            id,
            2279,
            "$0 can't be assigned in Busybox Ash. This becomes a command name.",
        ),
        shell if !shell.is_any_sh() => err(
            out,
            id,
            2279,
            &format!(
                "$0 can't be assigned in {}. This becomes a command name.",
                shell.title()
            ),
        ),
        _ => err(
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

/// Whether the command is a bare `[`. The parser reads it as a command where the operator comes from
/// an expansion, and behind a redirection or an assignment.
fn is_test_command(params: &Parameters, cmd: &Token) -> bool {
    let is_bare = params
        .token_positions
        .get(&cmd.id())
        .is_some_and(|(start, end)| (start.line, start.column + 1) == (end.line, end.column));
    is_bare && get_literal_string_def("", cmd) == "["
}

pub fn check_command_with_trailing_symbol(params: &Parameters, t: &Token, out: &mut Out) {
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
        "[" if is_test_command(params, cmd) => {}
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
                .all(|c| crate::script::names::is_variable_char(dialect, c))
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
        s.push_str(&get_literal_string_ext(p, &fb).unwrap_or_default());
    }
    crate::script::names::is_variable_name(dialect, &s)
}

fn trailing_symbol_format(x: char) -> String {
    match x {
        ' ' => "space".to_string(),
        '\'' => "apostrophe".to_string(),
        '"' => "doublequote".to_string(),
        _ => format!("'{x}'"),
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_command_with_trailing_symbol;
    use super::check_equals_in_command;
    use super::check_flag_as_command;
    use super::check_lonely_dot_dash;
    use crate::test_support::codes;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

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

    #[test]
    fn prop_checkLonelyDotDash1() {
        assert!(emits(check_lonely_dot_dash, "./ file"));
    }

    #[test]
    fn prop_checkLonelyDotDash2() {
        assert!(!emits(check_lonely_dot_dash, "./file"));
    }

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
}
