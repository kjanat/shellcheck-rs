//! What is a number, and which kind.

use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::get_unmodified_parameter_expansion;
use crate::facts::expansions::is_counting_reference;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::get_word_parts;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// Whether a value in `x+=value` is a number, or the name of a variable that can hold one, with or without `$`.
fn is_number(
    dialect: Dialect,
    state: &crate::facts::data_flow::ProgramState,
    word: &Token,
) -> bool {
    let unquoted_literal = get_unquoted_literal(word);
    let is_empty = unquoted_literal.as_deref() == Some("");
    let is_unquoted_number = !is_empty
        && unquoted_literal
            .as_ref()
            .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit()));
    let is_numerical_variable_name = unquoted_literal
        .as_ref()
        .and_then(|str| state.variable_may_be_assigned_integer(str))
        .unwrap_or(false);
    let is_numerical_variable_expansion = match &*word.inner {
        InnerToken::T_NormalWord(parts) if parts.len() == 1 => {
            get_unmodified_parameter_expansion(dialect, &parts[0])
                .and_then(|str| state.variable_may_be_assigned_integer(&str))
                .unwrap_or(false)
        }
        _ => false,
    };
    is_unquoted_number || is_numerical_variable_name || is_numerical_variable_expansion
}

/// `isNum`: whether an operand of a test is, or can be, a number.
pub fn can_be_a_number(params: &Parameters, t: &Token) -> bool {
    let parts = get_word_parts(t);
    if parts.len() == 1 {
        match &*parts[0].inner {
            InnerToken::T_DollarArithmetic(_) => return true,
            InnerToken::T_DollarBraced { op: content, .. } => {
                let id = parts[0].id();
                let str = oversimplify(content).concat();
                let var = get_braced_reference(params.dialect, &str);
                return params
                    .cfg_analysis
                    .as_ref()
                    .and_then(|cfga| cfga.get_incoming_state(id))
                    .and_then(|state| state.variable_may_be_assigned_integer(&var))
                    .unwrap_or(false);
            }
            _ => {}
        }
    }
    let o = oversimplify(t);
    o.len() == 1 && o[0].chars().all(|c| c.is_ascii_digit())
}

/// Whether the script writes out a number with a point, such as `1.5`.
pub fn is_fraction(t: &Token) -> bool {
    let o = oversimplify(t);
    // The regular expression looks at each line.
    o.len() == 1 && o[0].split('\n').any(matches_float)
}

/// `matchRegex "^[-+]?[0-9]+\.[0-9]+$"` — implemented directly to avoid a regex dep.
const fn matches_float(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let n = bytes.len();
    if i < n && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start_int = i;
    while i < n && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_int {
        return false; // need at least one digit
    }
    if i >= n || bytes[i] != b'.' {
        return false;
    }
    i += 1;
    let start_frac = i;
    while i < n && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_frac {
        return false; // need at least one digit after the dot
    }
    i == n
}

/// Whether the value cannot be a fraction, also where the shell has them. `n` can be `1.5`.
pub fn is_a_whole_number(params: &Parameters, t: &Token) -> bool {
    let is_declared_integer = |name: &str| {
        params
            .cfg_analysis
            .as_ref()
            .and_then(|cfga| cfga.get_incoming_state(t.id()))
            .and_then(|state| state.variable_may_be_declared_integer(name))
            .unwrap_or(false)
    };
    match &*t.inner {
        InnerToken::TA_Parenthesis(inner) => is_a_whole_number(params, inner),
        InnerToken::TA_Sequence(parts) => {
            parts.last().is_some_and(|t| is_a_whole_number(params, t))
        }
        InnerToken::TA_Unary { operand, .. } => is_a_whole_number(params, operand),
        InnerToken::TA_Binary { lhs, rhs, .. } => {
            is_a_whole_number(params, lhs) && is_a_whole_number(params, rhs)
        }
        InnerToken::TA_Variable { name, indices } => {
            indices.is_empty() && is_declared_integer(name)
        }
        InnerToken::TA_Expansion(parts) => match &parts[..] {
            [part] if is_counting_reference(part) => true,
            [part] => {
                let is_number = |literal: String| literal.chars().all(|c| c.is_ascii_digit());
                get_literal_string(part).is_some_and(is_number)
                    || get_unmodified_parameter_expansion(params.dialect, part)
                        .is_some_and(|name| is_declared_integer(&name))
            }
            _ => false,
        },
        _ => false,
    }
}

/// Whether the assignment `id`, which is `var+=value`, adds the digits of a number to a text.
pub fn appends_a_number_to_text(params: &Parameters, id: Id, var: &str, value: &Token) -> bool {
    params
        .cfg_analysis
        .as_ref()
        .and_then(|analysis| analysis.get_incoming_state(id))
        .is_some_and(|state| {
            is_number(params.dialect, &state, value)
                && !state.variable_may_be_declared_integer(var).unwrap_or(false)
        })
}
