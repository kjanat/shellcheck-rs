//! `[index]=value` in an array, written wrong or left out.
//!
//! SC2190, SC2191, SC2192

use crate::checks::finding::Out;
use crate::checks::finding::surround_with;
use crate::checks::finding::warn;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::interface::Fix;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2190, SC2191 and SC2192 for the elements of an array.
pub fn check_array_assignment_indices(params: &Parameters, t: &Token, out: &mut Out) {
    let is_associative = |name: &str, at: &Token| params.is_associative_after(name, at);
    indices_in_arrays_where(params, t, is_associative, out);
}

/// The warnings, where `is_associative` says it of a variable behind a command or an assignment.
pub fn indices_in_arrays_where(
    params: &Parameters,
    t: &Token,
    is_associative: impl Fn(&str, &Token) -> bool,
    out: &mut Out,
) {
    if let InnerToken::T_Assignment {
        var,
        indices,
        value,
        ..
    } = &*t.inner
        && indices.is_empty()
        && let InnerToken::T_Array(list) = &*value.inner
    {
        // `declare -A a=(..)` makes the array.
        let command = params.parent(t);
        let command = command.filter(|t| matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }));
        let is_assoc = is_associative(var, command.unwrap_or(t));
        for el in list {
            caai_check_element(params, is_assoc, el, out);
        }
    }
}

fn caai_empty_value_id(value: &Token) -> Option<Id> {
    match &*value.inner {
        InnerToken::T_Literal(s) if s.is_empty() => Some(value.id()),
        InnerToken::T_NormalWord(parts) if parts.len() == 1 => match &*parts[0].inner {
            InnerToken::T_Literal(s) if s.is_empty() => Some(parts[0].id()),
            _ => None,
        },
        _ => None,
    }
}

fn caai_check_element(params: &Parameters, is_associative: bool, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_IndexedElement { value, .. } => {
            // Haskell matches `T_IndexedElement _ _ (T_Literal id "")`; this parser
            // wraps an empty element value in a single-literal T_NormalWord.
            if let Some(lit_id) = caai_empty_value_id(value) {
                warn(
                    out,
                    lit_id,
                    2192,
                    "This array element has no value. Remove spaces after = or use \"\" for empty string.",
                );
            }
        }
        InnerToken::T_NormalWord(parts) => {
            // literalEquals: parts that are `<digits>=...`.
            let mut literal_equals: Vec<(Id, Fix)> = Vec::new();
            for p in parts {
                if let InnerToken::T_Literal(str) = &*p.inner {
                    let before: String = str.chars().take_while(|&c| c != '=').collect();
                    let has_eq = before.len() < str.len();
                    if before.chars().all(|c| c.is_ascii_digit()) && has_eq {
                        literal_equals.push((p.id(), surround_with(params, p.id(), "\"")));
                    }
                }
            }
            if literal_equals.is_empty() && is_associative {
                warn(
                    out,
                    t.id(),
                    2190,
                    "Elements in associative arrays need index, e.g. array=( [index]=value ) .",
                );
            } else {
                for (id, fix) in literal_equals {
                    warn_with_fix(
                        out,
                        id,
                        2191,
                        "The = here is literal. To assign by index, use ( [index]=value ) with no spaces. To keep as literal, quote it.",
                        fix,
                    );
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_array_assignment_indices;
    use crate::test_support::emits;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkArrayAssignmentIndices1() {
        assert!(emits(
            check_array_assignment_indices,
            "declare -A foo; foo=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices2() {
        assert!(!emits(
            check_array_assignment_indices,
            "declare -a foo; foo=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices3() {
        assert!(!emits(
            check_array_assignment_indices,
            "declare -A foo; foo=([i]=bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices4() {
        assert!(emits(
            check_array_assignment_indices,
            "typeset -A foo; foo+=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices5() {
        assert!(emits(check_array_assignment_indices, "arr=( [foo]= bar )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices6() {
        assert!(emits(check_array_assignment_indices, "arr=( [foo] = bar )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices7() {
        assert!(!emits(check_array_assignment_indices, "arr=( var=value )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices8() {
        assert!(!emits(check_array_assignment_indices, "arr=( [foo]=bar )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices9() {
        assert!(!emits(check_array_assignment_indices, "arr=( [foo]=\"\" )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices10() {
        assert!(emits(
            check_array_assignment_indices,
            "declare -A arr; arr=( var=value )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices11() {
        assert!(emits(check_array_assignment_indices, "arr=( 1=value )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices12() {
        assert!(emits(check_array_assignment_indices, "arr=( $a=value )"));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices13() {
        assert!(emits(
            check_array_assignment_indices,
            "arr=( $((1+1))=value )"
        ));
    }

    #[test]
    fn an_associative_array_declared_behind_builtin_or_command_is_associative() {
        for prefix in ["", "builtin ", "command "] {
            for name in ["declare", "local", "typeset"] {
                assert!(
                    emits(
                        check_array_assignment_indices,
                        &format!("{prefix}{name} -A foo; foo=(bar)")
                    ),
                    "{prefix}{name}"
                );
                assert!(
                    !tree_emits(
                        crate::checks::variables::unassigned::check_unassigned_references,
                        &format!("{prefix}{name} -A foo; foo=([bar]=1); foo[baz]=2")
                    ),
                    "{prefix}{name}"
                );
            }
        }
    }
}
