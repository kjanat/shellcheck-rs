//! `printf`: a variable as the format, and too many or too few arguments.
//!
//! SC2059, SC2182, SC2183

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::words::may_become_multiple_args;
use crate::script::commands::arguments;
use crate::script::literals::get_literal_string;
use crate::script::literals::is_literal;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::Token;

/// `getPrintfFormats` from `ShellCheck.Checks.Commands`: the format string's
/// conversions as a string of type characters, `*` for each argument-consuming
/// width/precision — e.g. `"Hello %s"` -> `"s"`, `"%(%s)T %0*d\n"` -> `"T*d"`.
pub fn get_printf_formats(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    get_formats(&cs)
}

/// `getFormats`, with `regexBasedGetFormats` folded in.
///
/// Both Haskell functions read a piece, recurse on the rest of the string
/// and prepend the piece. This loop appends each piece as it reads it,
/// which gives the same order.
fn get_formats(mut cs: &[char]) -> String {
    let mut out = String::new();
    while let Some(&c) = cs.first() {
        if c != '%' {
            cs = &cs[1..];
            continue;
        }
        if cs.get(1) == Some(&'%') {
            cs = &cs[2..];
            continue;
        }
        if cs.get(1) == Some(&'(') {
            let rest = &cs[2..];
            if let Some(pos) = rest.iter().position(|&c| c == ')')
                && pos + 1 < rest.len()
            {
                out.push(rest[pos + 1]);
                cs = &rest[pos + 2..];
                continue;
            }
            break;
        }
        // regexBasedGetFormats
        let rest = &cs[1..];
        if let Some((width_star, prec_star, typ, remaining)) = match_format_re(rest) {
            if width_star {
                out.push('*');
            }
            if prec_star {
                out.push('*');
            }
            out.push(typ);
            cs = remaining;
        } else {
            out.extend(rest.iter().take(1));
            cs = rest;
        }
    }
    out
}

const PRINTF_TYPE_CHARS: &str = "diouxXfFeEgGaAcsbqQSC";

/// Manual match of
/// `^#?-?\+? ?0?(\*|\d*)\.?(\d*|\*)(hh|h|l|ll|q|L|j|z|Z|t)?([diouxXfFeEgGaAcsbqQSC])((\n|.)*)`
/// Returns (`width_is_star`, `precision_is_star`, `type_char`, `remaining_after_type`).
fn match_format_re(rest: &[char]) -> Option<(bool, bool, char, &[char])> {
    let mut i = 0usize;
    // flags: #? -? +? space? 0?  (each optional, fixed order)
    if rest.get(i) == Some(&'#') {
        i += 1;
    }
    if rest.get(i) == Some(&'-') {
        i += 1;
    }
    if rest.get(i) == Some(&'+') {
        i += 1;
    }
    if rest.get(i) == Some(&' ') {
        i += 1;
    }
    if rest.get(i) == Some(&'0') {
        i += 1;
    }
    // width: (\*|\d*)
    let width_star;
    if rest.get(i) == Some(&'*') {
        width_star = true;
        i += 1;
    } else {
        width_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // \.?
    if rest.get(i) == Some(&'.') {
        i += 1;
    }
    // precision: (\d*|\*) — '*' only via backtracking; equivalently, '*' here is star.
    let prec_star;
    if rest.get(i) == Some(&'*') {
        prec_star = true;
        i += 1;
    } else {
        prec_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // length modifier (hh|h|l|ll|q|L|j|z|Z|t)? — greedy, but only if a type char
    // then follows (regex backtracking). Alternation preference order preserved.
    let type_at = |j: usize| -> Option<char> {
        rest.get(j)
            .copied()
            .filter(|c| PRINTF_TYPE_CHARS.contains(*c))
    };
    let mods = ["hh", "h", "l", "ll", "q", "L", "j", "z", "Z", "t"];
    let mut chosen_len = 0usize;
    for m in mods {
        let mc: Vec<char> = m.chars().collect();
        if i + mc.len() <= rest.len()
            && rest[i..i + mc.len()] == mc[..]
            && type_at(i + mc.len()).is_some()
        {
            chosen_len = mc.len();
            break;
        }
    }
    let type_pos = i + chosen_len;
    let typ = type_at(type_pos)?;
    Some((width_star, prec_star, typ, &rest[type_pos + 1..]))
}

pub fn check_printf_var() -> CommandCheck {
    CommandCheck::new(Exactly("printf"), |_params, te, out| {
        // f: skip leading `--`, `-v var`, `-vVAR`.
        let mut rest = arguments(te);
        loop {
            let Some(first) = rest.first() else {
                return;
            };
            let s = get_literal_string(first);
            if s.as_deref() == Some("--") {
                rest = &rest[1..];
                continue;
            }
            if s.as_deref() == Some("-v") && rest.len() >= 2 {
                rest = &rest[2..];
                continue;
            }
            if let Some(st) = &s
                && st.len() >= 3
                && st.starts_with("-v")
            {
                rest = &rest[1..];
                continue;
            }
            printf_check(first, &rest[1..], out);
            return;
        }
    })
}

/// `check format more`.
fn printf_check(format: &Token, more: &[Token], out: &mut Out) {
    if let Some(string) = get_literal_string(format) {
        let formats = get_printf_formats(&string);
        let format_count = formats.chars().count();
        let arg_count = more.len();
        let pluralise = |word: &str, n: usize| {
            if n == 1 {
                word.to_string()
            } else {
                format!("{word}s")
            }
        };
        if arg_count == 0 && format_count == 0 {
            // This is fine
        } else if format_count == 0 && arg_count > 0 {
            err(
                out,
                format.id(),
                2182,
                "This printf format string has no variables. Other arguments are ignored.",
            );
        } else if more.iter().any(may_become_multiple_args) {
            // We don't know so trust the user
        } else if arg_count < format_count && printf_only_trailing_ts(&formats, arg_count) {
            // Allow trailing %()Ts since they use the current time
        } else if arg_count > 0 && arg_count.is_multiple_of(format_count) {
            // Great: a suitable number of arguments
        } else {
            warn(
                out,
                format.id(),
                2183,
                &format!(
                    "This format string has {} {}, but is passed {}{}.",
                    format_count,
                    pluralise("variable", format_count),
                    arg_count,
                    pluralise(" argument", arg_count)
                ),
            );
        }
    }
    if !(oversimplify_concat(format).contains('%') || is_literal(format)) {
        info(
            out,
            format.id(),
            2059,
            "Don't use variables in the printf format string. Use printf '..%s..' \"$foo\".",
        );
    }
}

fn printf_only_trailing_ts(formats: &str, arg_count: usize) -> bool {
    formats.chars().skip(arg_count).all(|c| c == 'T')
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_printf_var;
    use super::get_printf_formats;
    use crate::test_support::emits;

    #[test]
    fn prop_checkGetPrintfFormats1() {
        assert_eq!(get_printf_formats("%s"), "s");
    }

    #[test]
    fn prop_checkGetPrintfFormats2() {
        assert_eq!(get_printf_formats("%0*s"), "*s");
    }

    #[test]
    fn prop_checkGetPrintfFormats3() {
        assert_eq!(get_printf_formats("%(%s)T"), "T");
    }

    #[test]
    fn prop_checkGetPrintfFormats4() {
        assert_eq!(get_printf_formats("%d%%%(%s)T"), "dT");
    }

    #[test]
    fn prop_checkGetPrintfFormats5() {
        assert_eq!(
            get_printf_formats("%bPassed: %d, %bFailed: %d%b, Skipped: %d, %bErrored: %d%b\\n"),
            "bdbdbdbdb"
        );
    }

    #[test]
    fn prop_checkGetPrintfFormats6() {
        assert_eq!(get_printf_formats("%s%s"), "ss");
    }

    #[test]
    fn prop_checkGetPrintfFormats7() {
        assert_eq!(get_printf_formats("%s\n%s"), "ss");
    }

    #[test]
    fn prop_checkGetPrintfFormats8() {
        assert_eq!(get_printf_formats("%ld"), "d");
    }

    #[test]
    fn prop_checkGetPrintfFormats9() {
        assert_eq!(get_printf_formats("%lld"), "d");
    }

    #[test]
    fn prop_checkGetPrintfFormats10() {
        assert_eq!(get_printf_formats("%Q"), "Q");
    }

    #[test]
    fn prop_checkPrintfVar1() {
        assert!(emits(check_printf_var(), "printf \"Lol: $s\""));
    }

    #[test]
    fn prop_checkPrintfVar2() {
        assert!(!emits(check_printf_var(), "printf 'Lol: $s'"));
    }

    #[test]
    fn prop_checkPrintfVar3() {
        assert!(emits(check_printf_var(), "printf -v cow $(cmd)"));
    }

    #[test]
    fn prop_checkPrintfVar4() {
        assert!(!emits(check_printf_var(), "printf \"%${count}s\" var"));
    }

    #[test]
    fn prop_checkPrintfVar5() {
        assert!(emits(check_printf_var(), "printf '%s %s %s' foo bar"));
    }

    #[test]
    fn prop_checkPrintfVar6() {
        assert!(emits(check_printf_var(), "printf foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar7() {
        assert!(emits(check_printf_var(), "printf -- foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar8() {
        assert!(!emits(
            check_printf_var(),
            "printf '%s %s %s' \"${var[@]}\""
        ));
    }

    #[test]
    fn prop_checkPrintfVar9() {
        assert!(!emits(check_printf_var(), "printf '%s %s %s\\n' *.png"));
    }

    #[test]
    fn prop_checkPrintfVar10() {
        assert!(!emits(check_printf_var(), "printf '%s %s %s' foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar11() {
        assert!(!emits(check_printf_var(), "printf '%(%s%s)T' -1"));
    }

    #[test]
    fn prop_checkPrintfVar12() {
        assert!(emits(check_printf_var(), "printf '%s %s\\n' 1 2 3"));
    }

    #[test]
    fn prop_checkPrintfVar13() {
        assert!(!emits(check_printf_var(), "printf '%s %s\\n' 1 2 3 4"));
    }

    #[test]
    fn prop_checkPrintfVar14() {
        assert!(emits(check_printf_var(), "printf '%*s\\n' 1"));
    }

    #[test]
    fn prop_checkPrintfVar15() {
        assert!(!emits(check_printf_var(), "printf '%*s\\n' 1 2"));
    }

    #[test]
    fn prop_checkPrintfVar16() {
        assert!(!emits(check_printf_var(), "printf $'string'"));
    }

    #[test]
    fn prop_checkPrintfVar17() {
        assert!(emits(check_printf_var(), "printf '%-*s\\n' 1"));
    }

    #[test]
    fn prop_checkPrintfVar18() {
        assert!(!emits(check_printf_var(), "printf '%-*s\\n' 1 2"));
    }

    #[test]
    fn prop_checkPrintfVar19() {
        assert!(!emits(check_printf_var(), "printf '%(%s)T'"));
    }

    #[test]
    fn prop_checkPrintfVar20() {
        assert!(!emits(check_printf_var(), "printf '%d %(%s)T' 42"));
    }

    #[test]
    fn prop_checkPrintfVar21() {
        assert!(emits(check_printf_var(), "printf '%d %(%s)T'"));
    }

    #[test]
    fn prop_checkPrintfVar22() {
        assert!(emits(
            check_printf_var(),
            "printf '%s
    %s' foo"
        ));
    }

    #[test]
    fn prop_checkPrintfVar23() {
        assert!(!emits(check_printf_var(), "printf -vTODAY '%(%Y)T'"));
    }
}
