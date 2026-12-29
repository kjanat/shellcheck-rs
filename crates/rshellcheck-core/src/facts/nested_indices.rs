//! An array with an index that stands in the index of another one, as in `$((a[b[0]]))`.
use crate::facts::context::Parameters;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// The indices in an index in the expression `t` that bash puts backslashes in before it reads them. It
/// does so where it expands something in the expression, and always in `[[ a[b[0]] -gt 1 ]]`. There the
/// whole operand stands for them.
pub fn indices_with_backslashes<'a>(params: &Parameters, t: &'a Token) -> Vec<&'a Token> {
    // The key of an associative array is a text.
    let is_associative = |name: &str| params.is_associative_before(name, t);
    let expressions = match &*t.inner {
        InnerToken::T_DollarArithmetic(inner)
        | InnerToken::T_Arithmetic(inner)
        | InnerToken::T_DollarBracket(inner) => vec![inner],
        InnerToken::T_ForArithmetic {
            init, cond, step, ..
        } => vec![init, cond, step],
        InnerToken::TC_Binary {
            typ: ConditionType::DoubleBracket,
            op,
            lhs,
            rhs,
        } if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) => {
            let operands = [lhs, rhs].into_iter();
            return operands
                .filter(|operand| has_an_index_in_an_index(operand, is_associative))
                .collect();
        }
        _ => return Vec::new(),
    };
    let mut found = Vec::new();
    for expression in expressions {
        let (has_expansion, nested) = expansions_and_nested_indices(expression, is_associative);
        if has_expansion {
            found.extend(nested);
        }
    }
    found
}

/// Whether the shell expands something in an arithmetic expression, and the arrays with an index that
/// stand in the index of another one. What is in an expansion is an expression of its own.
fn expansions_and_nested_indices(
    expression: &Token,
    is_associative: impl Fn(&str) -> bool,
) -> (bool, Vec<&Token>) {
    #[derive(Clone, Copy, PartialEq)]
    enum In {
        TheExpression,
        AnIndex,
        AKey,
    }
    let mut has_expansion = false;
    let mut nested = Vec::new();
    let mut left = vec![(expression, In::TheExpression)];
    while let Some((t, place)) = left.pop() {
        let (has_an_index, is_a_key) = match &*t.inner {
            InnerToken::T_DollarBraced { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. }
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarArithmetic(_)
            | InnerToken::T_DollarBracket(_) => {
                has_expansion = true;
                continue;
            }
            InnerToken::TA_Variable { name, indices } => (
                !indices.is_empty(),
                !indices.is_empty() && is_associative(name),
            ),
            // The index of `${name}[0]`.
            InnerToken::TA_Expansion(pieces) => {
                let is_index = |piece: &Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
                (pieces.iter().any(is_index), false)
            }
            _ => (false, false),
        };
        if has_an_index && place == In::AnIndex {
            nested.push(t);
        }
        let inside = match place {
            In::AKey => In::AKey,
            _ if has_an_index && is_a_key => In::AKey,
            _ if has_an_index => In::AnIndex,
            _ => place,
        };
        t.inner.for_each_child(|child| left.push((child, inside)));
    }
    (has_expansion, nested)
}

/// Whether an operand of `[[ .. -gt .. ]]` has an array with an index in the index of another one.
/// An expansion gives a value. Bash finds no index where the `[` stands in single quotes.
fn has_an_index_in_an_index(operand: &Token, is_associative: impl Fn(&str) -> bool) -> bool {
    enum Bracket {
        Index,
        Key,
        Other,
    }
    // The characters, and whether each stands in single quotes.
    let mut text = Vec::new();
    let mut pending = vec![operand];
    while let Some(part) = pending.pop() {
        let mut add = |part: &str, is_quoted| text.extend(part.chars().map(|c| (c, is_quoted)));
        match &*part.inner {
            InnerToken::T_NormalWord(parts) | InnerToken::T_DoubleQuoted(parts) => {
                pending.extend(parts.iter().rev());
            }
            InnerToken::T_Literal(literal) | InnerToken::T_Glob(literal) => add(literal, false),
            InnerToken::T_SingleQuoted(literal) | InnerToken::T_DollarSingleQuoted(literal) => {
                add(literal, true);
            }
            // The value can be a name.
            InnerToken::T_DollarBraced { .. } => add("_", false),
            _ => add(" ", false),
        }
    }
    let mut open = Vec::new();
    let mut name = String::new();
    for (character, is_quoted) in text {
        match character {
            '[' => {
                let has_an_index = !name.is_empty();
                let is_in_a_key = open.iter().any(|bracket| matches!(bracket, Bracket::Key));
                let is_in_an_index = open.iter().any(|bracket| matches!(bracket, Bracket::Index));
                if has_an_index && is_in_an_index && !is_in_a_key {
                    return true;
                }
                open.push(if !has_an_index || is_quoted {
                    Bracket::Other
                } else if is_associative(&name) {
                    Bracket::Key
                } else {
                    Bracket::Index
                });
            }
            ']' => {
                open.pop();
            }
            _ if character.is_alphanumeric() || character == '_' => {
                name.push(character);
                continue;
            }
            _ => {}
        }
        name.clear();
    }
    false
}
