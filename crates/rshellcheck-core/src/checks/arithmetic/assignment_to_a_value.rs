//! An assignment in an expression to something that is no variable.
//!
//! SC9004

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::context::Parameters;
use crate::script::literals::only_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// Whether the shell can assign to an operand of an arithmetic expression: to a name, or to a text
/// that can expand to one. It takes `$n = 2`, and neither `2 = 3`, `$# = 2` nor `a + b = 2`.
fn can_be_assigned_to(dialect: Dialect, operand: &Token) -> bool {
    match &*operand.inner {
        InnerToken::TA_Variable { indices, .. } => indices.len() < 2 || dialect == Dialect::Ksh,
        InnerToken::TA_Expansion(pieces) => starts_a_name(dialect, pieces, false) == Some(true),
        // Busybox stopped taking `(a) = 2` with 1.35.
        InnerToken::TA_Parenthesis(inner) => {
            let is_taken = matches!(
                dialect,
                Dialect::Zsh
                    | Dialect::Mksh
                    | Dialect::Oksh
                    | Dialect::Loksh
                    | Dialect::Yash
                    | Dialect::Posh
            );
            let is_a_name = |t: &Token| {
                let is_an_operation = matches!(&*t.inner, InnerToken::TA_Trinary { .. });
                !is_an_operation && can_be_assigned_to(dialect, t)
            };
            is_taken
                && match &*inner.inner {
                    InnerToken::TA_Sequence(list) => matches!(&list[..], [one] if is_a_name(one)),
                    _ => is_a_name(inner),
                }
        }
        // `a ? 1 : c = 2` is `a ? 1 : (c = 2)` in some.
        InnerToken::TA_Trinary { els, .. } => {
            matches!(dialect, Dialect::Ksh | Dialect::Bosh) && can_be_assigned_to(dialect, els)
        }
        InnerToken::TA_Binary { rhs, .. } => {
            dialect == Dialect::Bosh && can_be_assigned_to(dialect, rhs)
        }
        InnerToken::TA_Unary { op, operand } => {
            dialect == Dialect::Bosh && !op.contains('|') && can_be_assigned_to(dialect, operand)
        }
        _ => false,
    }
}

/// Whether the text of `pieces` can start with a name. `None` where it can only be empty or a number,
/// so that what follows it decides.
fn starts_a_name(dialect: Dialect, pieces: &[Token], is_quoted: bool) -> Option<bool> {
    pieces.iter().find_map(|piece| match &*piece.inner {
        InnerToken::T_Literal(text) => {
            // Bash skips white space in quotes, as in `" a"`, and refuses `\ a`.
            let is_skipped = |c| is_quoted && [' ', '\t', '\n'].contains(&c);
            let first = text.trim_start_matches(is_skipped).chars().next()?;
            Some(crate::script::names::is_variable_start_char(dialect, first))
        }
        InnerToken::T_DollarBraced { op, .. } => match only_literal_string(op).as_str() {
            // Empty until the shell starts a background command.
            "!" => None,
            // These, and the length of a value, are always numbers.
            "?" | "$" | "#" => Some(false),
            // `${#a}` and `${#?}` are lengths, and `${#:+a}` is `$#` with an operator.
            parameter => Some(parameter.strip_prefix('#').is_none_or(|of| {
                of.chars().count() > 1
                    && !of.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })),
        },
        InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => Some(true),
        InnerToken::T_DollarBraceCommandExpansion { .. } => {
            Some(dialect.has_command_substitution_in_braces())
        }
        InnerToken::T_DoubleQuoted(text) | InnerToken::T_DollarDoubleQuoted(text)
            if dialect.takes_quotes_in_arithmetic() =>
        {
            starts_a_name(dialect, text, true)
        }
        _ => Some(false),
    })
}

/// SC9004: `$((n % 2 = 0))`, where the shell stops the command.
pub fn check_assigned_operand(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Assignment { lhs, .. } = &*t.inner
        && !can_be_assigned_to(params.dialect, lhs)
    {
        err(
            out,
            t.id(),
            9004,
            "Only a variable can be assigned to. Use == to compare, or ( ) around the assignment.",
        );
    }
}
