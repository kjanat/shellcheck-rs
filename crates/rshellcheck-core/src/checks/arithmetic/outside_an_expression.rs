//! A calculation such as `i=i+1` outside `$((..))`.
//!
//! SC2099, SC2100

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::variables::StackData;
use crate::script::literals::get_literal_string_ext;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_start_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_arithmetic_op_command(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if assignments.len() != 1 || !matches!(&*assignments[0].inner, InnerToken::T_Assignment { .. })
    {
        return;
    }
    let Some(first_word) = words.first() else {
        return;
    };
    if let Some(op) = get_glob_or_literal_string(first_word)
        && matches!(op.as_str(), "+" | "-" | "*" | "/")
    {
        warn(
            out,
            first_word.id(),
            2099,
            &format!("Use $((..)) for arithmetics, e.g. i=$((i {op} 2))"),
        );
    }
}

pub fn check_wrong_arithmetic_assignment(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if assignments.len() != 1 || !words.is_empty() {
        return;
    }
    let InnerToken::T_Assignment { value, .. } = &*assignments[0].inner else {
        return;
    };
    let Some(str) = get_normal_string(value) else {
        return;
    };
    let Some((var, op)) = match_wrong_arith(params.dialect, &str) else {
        return;
    };
    let references: std::collections::HashSet<&str> = params
        .variable_flow
        .iter()
        .filter_map(|sd| match sd {
            StackData::Assignment(_, _, name, _) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if references.contains(var.as_str()) {
        warn(
            out,
            value.id(),
            2100,
            &format!("Use $((..)) for arithmetics, e.g. i=$((i {op} 2))"),
        );
    }
}

/// `getGlobOrLiteralString`.
fn get_glob_or_literal_string(t: &Token) -> Option<String> {
    get_literal_string_ext(t, &|inner| match inner {
        InnerToken::T_Glob(s) => Some(s.clone()),
        _ => None,
    })
}

fn get_normal_string(t: &Token) -> Option<String> {
    if let InnerToken::T_NormalWord(words) = &*t.inner {
        let mut out = String::new();
        for w in words {
            match &*w.inner {
                InnerToken::T_Literal(s) | InnerToken::T_Glob(s) => out.push_str(s),
                _ => return None,
            }
        }
        Some(out)
    } else {
        None
    }
}

/// Match `^([_a-zA-Z][_a-zA-Z0-9]*)([+*-]).+$` -> (var, op), with the letters of the dialect.
fn match_wrong_arith(dialect: Dialect, s: &str) -> Option<(String, char)> {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    if n == 0 || !is_variable_start_char(dialect, chars[0]) {
        return None;
    }
    let mut i = 1;
    while i < n && is_variable_char(dialect, chars[i]) {
        i += 1;
    }
    if i >= n {
        return None;
    }
    let op = chars[i];
    if !matches!(op, '+' | '*' | '-') {
        return None;
    }
    // `.+$`: at least one more character after the operator.
    if i + 1 >= n {
        return None;
    }
    let var: String = chars[..i].iter().collect();
    Some((var, op))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_arithmetic_op_command;
    use super::check_wrong_arithmetic_assignment;
    use crate::test_support::emits;

    #[test]
    fn prop_checkArithmeticOpCommand1() {
        assert!(emits(check_arithmetic_op_command, "i=i + 1"));
    }

    #[test]
    fn prop_checkArithmeticOpCommand2() {
        assert!(emits(check_arithmetic_op_command, "foo=bar * 2"));
    }

    #[test]
    fn prop_checkArithmeticOpCommand3() {
        assert!(!emits(check_arithmetic_op_command, "foo + opts"));
    }

    #[test]
    fn prop_checkWrongArit() {
        assert!(emits(check_wrong_arithmetic_assignment, "i=i+1"));
    }

    #[test]
    fn prop_checkWrongArit2() {
        assert!(emits(check_wrong_arithmetic_assignment, "n=2; i=n*2"));
    }
}
