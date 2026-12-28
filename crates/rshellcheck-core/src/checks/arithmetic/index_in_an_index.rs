//! An index in an index next to an expansion, where some versions of bash stop.
//!
//! SC9006

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// SC9006: `$((a[b[0]] + $i))`. Where the shell expands something in the expression, bash 5.2 to
/// 5.3.2 puts backslashes before the brackets in an index, and then can't read `b\[0\]`.
pub fn check_index_in_an_index(params: &Parameters, t: &Token, out: &mut Out) {
    if !(params.dialect)
        .support(Feature::BreaksOnAnIndexInAnIndex)
        .was_ever_there()
    {
        return;
    }
    let report = |place: &Token, out: &mut Out| {
        warn(
            out,
            place.id(),
            9006,
            "Bash 5.2 to 5.3.2 can't read an index in an index here. Use $((..)) around the inner array.",
        );
    };
    // The key of an associative array is a text.
    let state = params.state_before(t);
    let is_associative = |name: &str| {
        let state = state.filter(|state| state.knows(name));
        state.map_or_else(
            || params.associative_arrays().contains(name),
            |state| state.may_be_associative(name),
        )
    };
    let expressions = match &*t.inner {
        InnerToken::T_DollarArithmetic(inner)
        | InnerToken::T_Arithmetic(inner)
        | InnerToken::T_DollarBracket(inner) => vec![inner],
        InnerToken::T_ForArithmetic {
            init, cond, step, ..
        } => vec![init, cond, step],
        // `[[ a[b[0]] -gt 1 ]]`, where bash always puts the backslashes.
        InnerToken::TC_Binary {
            typ: ConditionType::DoubleBracket,
            op,
            lhs,
            rhs,
        } if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) => {
            for operand in [lhs, rhs] {
                if has_an_index_in_an_index(operand, is_associative) {
                    report(operand, out);
                }
            }
            return;
        }
        _ => return,
    };
    for expression in expressions {
        let (has_expansion, nested) = expansions_and_nested_indices(expression, is_associative);
        for index in nested.iter().filter(|_| has_expansion) {
            report(index, out);
        }
    }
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

#[cfg(test)]
mod tests {
    use crate::test_support::codes_in_bash;

    /// Each was run in bash 4.0 to 5.3. The first ones stop 5.2 and 5.3.0 and no other version.
    #[test]
    fn an_index_in_an_index_next_to_an_expansion_is_reported() {
        for script in [
            "echo $(( a[b[0]] + ${1:-0} ))",
            "echo $(( a[b[0]] + \"$i\" ))",
            "echo $(( a[b[0]] + ${#b[@]} ))",
            "echo $(( a[b[0]] + $(echo 0) ))",
            "echo $(( a[b[0]] + $((i)) ))",
            "echo $(( a[b[$i]] ))",
            "declare -A m; echo $(( a[m[k]] + $i ))",
            "echo $(( a[$i ? b[0] : 1] ))",
            "echo $(( ${n}[b[0]] ))",
            "echo $[ a[b[0]] + $i ]",
            "echo ${a[$(( b[b[0]] + $i ))]}",
            "(( a[b[0]] = $i ))",
            "for ((j=a[b[0]]+$i; j<44; j++)); do :; done",
            "[[ a[b[0]] -gt 1 ]]",
            "[[ 1 -lt a[b[0]] ]]",
            "[[ a[b[$i]] -gt 1 ]]",
            "[[ \"a[b[0]]\" -gt 1 ]]",
            "[[ a[b[0]]+1 -gt 1 ]]",
            "[[ $n[b[0]] -gt 1 ]]",
            "declare -A m; [[ a[m[k]] -gt 1 ]]",
            "declare -A m; echo $(( a[b[0]] + m[$i] ))",
            "[[ a['b[0]'] -gt 1 ]]",
            "[[ a[$'b[0]'] -gt 1 ]]",
            "[[ 'a'[b[0]] -gt 1 ]]",
        ] {
            assert!(codes_in_bash(script).contains(&9006), "{script}");
        }
        for script in [
            "echo $(( a[b[0]] + 0 ))",
            "echo $(( a[b[0]] + i ))",
            "echo $(( a[b[0]] ))$i",
            "echo $(( a[${b[0]}] + $i ))",
            "echo $(( ${n}[${b[0]}] ))",
            "echo $(( a[$((b[0]))] + $i ))",
            "echo $(( $(( a[b[0]] )) + $i ))",
            "echo $(( ${a[b[0]]} + $i ))",
            "echo $(( b[0] + a[1] + $i ))",
            "let \"x = a[b[0]] + $i\"",
            "for ((j=a[b[0]]; j<43+$i; j++)); do :; done",
            "declare -A m; echo $(( m[k[0]] + $i ))",
            "[[ a[${b[0]}] -gt 1 ]]",
            "[[ a[$((b[0]))] -gt 1 ]]",
            "[[ a[b]+a[b] -gt 1 ]]",
            "[[ ${a[b[0]]} -gt 1 ]]",
            "[[ 'a[b[0]]' -gt 1 ]]",
            "[[ a[b[0]] = x ]]",
            "declare -A m; [[ m[k[0]] -eq 0 ]]",
            "declare -A m; [[ m[a[b[0]]] -eq 0 ]]",
            "declare -A m; echo $(( m[a[b[0]]] + $i ))",
            "[[ 0+'a[b[0]]' -gt 1 ]]",
            "[[ 'a[b'[0]] -gt 1 ]]",
        ] {
            assert!(!codes_in_bash(script).contains(&9006), "{script}");
        }
        assert!(!codes_in_bash("#!/bin/ksh\necho $(( a[b[0]] + $i ))").contains(&9006));
    }
}
