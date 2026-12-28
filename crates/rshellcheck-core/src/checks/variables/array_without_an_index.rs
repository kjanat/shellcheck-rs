//! An array that is used as if it had one value.
//!
//! SC2128, SC2178, SC2179

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::control_flow::CFEffect;
use crate::facts::control_flow::CFNode;
use crate::facts::control_flow::CFValue;
use crate::facts::set_and_shopt::option_switch;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::Scope as StackScope;
use crate::facts::variables::StackData;
use crate::script::commands::has_flag;
use crate::script::literals::get_literal_string;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::cell::LazyCell;
use std::collections::HashMap;
use std::collections::HashSet;

/// Goes by the data flow. Without it, an array is one from its assignment to the end of the script.
pub fn check_array_without_index(params: &Parameters, _root: &Token, out: &mut Out) {
    let Some(analysis) = &params.cfg_analysis else {
        let from_the_start = params.dialect.arrays_that_need_an_index();
        return arrays_by_order(params, from_the_start, true, out);
    };
    let mut found = HashSet::new();
    let nodes = analysis.graph.nodes.iter();
    let effects = nodes.flat_map(|(node, label)| {
        let effects = match label {
            CFNode::CFApplyEffects(effects) => effects.as_slice(),
            _ => &[],
        };
        effects.iter().map(move |effect| (*node, effect))
    });
    for (node, effect) in effects {
        let Some(t) = params.id_map.get(&effect.id) else {
            continue;
        };
        match (&*t.inner, &effect.value) {
            (InnerToken::T_DollarBraced { op, .. }, CFEffect::CFReadVariable(name))
                if analysis.may_need_an_index(node, name)
                    && get_literal_string(op).as_ref() == Some(name)
                    && found.insert(t.id()) =>
            {
                warn_about_expanded_array(t, out);
            }
            (
                InnerToken::T_Assignment { mode, .. },
                CFEffect::CFWriteVariable(name, CFValue::CFValueComputed(..))
                | CFEffect::CFWriteLocal(name, CFValue::CFValueComputed(..))
                | CFEffect::CFWriteGlobal(name, CFValue::CFValueComputed(..)),
            ) if analysis.writes_text_to_an_array(node, name) && found.insert(t.id()) => {
                warn_about_assigned_array(t, *mode, out);
            }
            _ => {}
        }
    }
}

fn warn_about_expanded_array(place: &Token, out: &mut Out) {
    warn(
        out,
        place.id(),
        2128,
        "Expanding an array without an index only gives the first element.",
    );
}

fn warn_about_assigned_array(place: &Token, mode: AssignmentMode, out: &mut Out) {
    match mode {
        AssignmentMode::Assign => warn(
            out,
            place.id(),
            2178,
            "Variable was used as an array but is now assigned a string.",
        ),
        AssignmentMode::Append => warn(
            out,
            place.id(),
            2179,
            "Use array+=(\"item\") to append items to an array.",
        ),
    }
}

/// What the end of a scope brings back.
enum Before<'a> {
    /// The arrays before a subshell, and the variables that a function makes its own in there.
    Subshell(HashSet<&'a str>, HashSet<&'a str>),
    /// The variables of a function itself, and whether one of that name was an array before.
    Function(HashMap<&'a str, bool>),
    Other,
}

/// Whether the variable of the script behind a local one is an array. What a subshell makes of it
/// is `gone` with the subshell, and stands there meanwhile.
fn hidden_by_a_local<'s>(
    scopes: &'s mut [Before],
    name: &str,
    gone: &'s mut bool,
) -> Option<&'s mut bool> {
    let hides = |scope: &Before| match scope {
        Before::Function(own) => own.contains_key(name),
        Before::Subshell(_, own) => own.contains(name),
        Before::Other => false,
    };
    let at = scopes.iter().position(hides)?;
    let is_subshell = |scope: &Before| matches!(scope, Before::Subshell(..));
    let keeps = !scopes[at..].iter().any(is_subshell);
    *gone = match &scopes[at] {
        Before::Function(own) => own[name],
        Before::Subshell(before, _) => before.contains(name),
        Before::Other => false,
    };
    match &mut scopes[at] {
        Before::Function(own) if keeps => own.get_mut(name),
        _ => Some(gone),
    }
}

/// Whether the script runs `shopt -s localvar_inherit`. The option of a subshell ends with it.
fn locals_inherit(params: &Parameters) -> bool {
    let mut found = false;
    params.root.visit_preorder(&mut |t| {
        found = found
            || matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
                && option_switch(params.dialect, t, "localvar_inherit", None) == Some(true)
                && !path_iter(params, t).any(|t| params.runs_in_a_subshell(t));
    });
    found
}

/// `checkArrayWithoutIndex`. For upstream, an array of a function or a subshell is one in the rest
/// of the script too. With `has_scopes` it ends there.
pub fn arrays_by_order(
    params: &Parameters,
    from_the_start: impl Iterator<Item = &'static str>,
    has_scopes: bool,
    out: &mut Out,
) {
    // doVariableFlowAnalysis readF writeF defaultSet (variableFlow params)
    let mut arrays: HashSet<&str> = from_the_start.collect();
    let mut scopes = Vec::new();
    let locals_inherit = LazyCell::new(|| locals_inherit(params));
    for sd in &params.variable_flow {
        match sd {
            StackData::Reference(_base, place, _name) => {
                // readF _ (T_DollarBraced id _ token) _
                if let InnerToken::T_DollarBraced { op, .. } = &*place.inner
                    && let Some(name) = get_literal_string(op)
                    && arrays.contains(name.as_str())
                {
                    warn_about_expanded_array(place, out);
                }
            }
            StackData::Assignment(base, place, name, dt) => {
                let function = scopes
                    .iter()
                    .rposition(|scope| matches!(scope, Before::Function(_)));
                let in_function = function.map_or(&mut [][..], |start| &mut scopes[start..]);
                let is_own = in_function.iter().any(|scope| match scope {
                    Before::Function(own) => own.contains_key(name.as_str()),
                    Before::Subshell(_, own) => own.contains(name.as_str()),
                    Before::Other => false,
                });
                let is_local = !in_function.is_empty() && makes_local(params, base);
                if is_local && !is_own {
                    let was_an_array = arrays.contains(name.as_str());
                    if !has_flag(base, "I") && !*locals_inherit {
                        arrays.remove(name.as_str());
                    }
                    for scope in in_function.iter_mut().rev() {
                        match scope {
                            Before::Function(own) => _ = own.insert(name, was_an_array),
                            Before::Subshell(_, own) => _ = own.insert(name),
                            Before::Other => continue,
                        }
                        break;
                    }
                }
                let mut gone = false;
                let mut hidden = if has_flag(base, "g") {
                    hidden_by_a_local(&mut scopes, name, &mut gone)
                } else {
                    None
                };
                let was_an_array = hidden
                    .as_deref()
                    .map_or_else(|| arrays.contains(name.as_str()), |hidden| *hidden);
                let is_an_array = match (dt, &*place.inner) {
                    // writeF _ (T_Assignment id mode name [] _) _ (DataString _)
                    (DataType::DataString(_), InnerToken::T_Assignment { mode, indices, .. })
                        if indices.is_empty() =>
                    {
                        if was_an_array {
                            warn_about_assigned_array(place, *mode, out);
                        }
                        was_an_array
                    }
                    // writeF _ t name (DataArray _)
                    (DataType::DataArray(_), _) => true,
                    // `local a` leaves the array that the function has.
                    (DataType::DataString(DataSource::SourceDeclaration), _) if has_scopes => {
                        was_an_array
                    }
                    // writeF _ expr name _
                    (DataType::DataString(_), _) => is_indexed(place),
                };
                let is_an_array =
                    is_an_array || is_local && ["a", "A"].iter().any(|flag| has_flag(base, flag));
                if let Some(hidden) = &mut hidden {
                    **hidden = is_an_array;
                } else if is_an_array {
                    arrays.insert(name);
                } else {
                    arrays.remove(name.as_str());
                }
            }
            StackData::StackScope(scope) if has_scopes => scopes.push(match scope {
                StackScope::SubshellScope(_) => Before::Subshell(arrays.clone(), HashSet::new()),
                StackScope::FunctionScope => Before::Function(HashMap::new()),
                StackScope::NoneScope => Before::Other,
            }),
            StackData::StackScopeEnd if has_scopes => match scopes.pop() {
                Some(Before::Subshell(before, _)) => arrays = before,
                Some(Before::Function(own)) => {
                    for (name, was_an_array) in own {
                        if was_an_array {
                            arrays.insert(name);
                        } else {
                            arrays.remove(name);
                        }
                    }
                }
                _ => {}
            },
            StackData::StackScope(_) | StackData::StackScopeEnd => {}
        }
    }
}

/// `isIndexed (T_Assignment _ _ _ (_:_) _) = True`.
fn is_indexed(expr: &Token) -> bool {
    matches!(&*expr.inner, InnerToken::T_Assignment { indices, .. } if !indices.is_empty())
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_array_without_index;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkArrayWithoutIndex1() {
        assert!(tree_emits(
            check_array_without_index,
            "foo=(a b); echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex2() {
        assert!(!tree_emits(
            check_array_without_index,
            "foo='bar baz'; foo=($foo); echo ${foo[0]}"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex3() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc foo while true; do echo cow; done; echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex4() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc tail -f log; echo $COPROC"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex5() {
        assert!(tree_emits(check_array_without_index, "a[0]=foo; echo $a"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex6() {
        assert!(tree_emits(check_array_without_index, "echo $PIPESTATUS"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex7() {
        assert!(tree_emits(check_array_without_index, "a=(a b); a+=c"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex8() {
        assert!(tree_emits(
            check_array_without_index,
            "declare -a foo; foo=bar;"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex9() {
        assert!(tree_emits(
            check_array_without_index,
            "read -r -a arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex10() {
        assert!(tree_emits(
            check_array_without_index,
            "read -ra arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex11() {
        assert!(!tree_emits(
            check_array_without_index,
            "read -rpfoobar r; r=42"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex12() {
        assert!(!tree_emits(
            check_array_without_index,
            "#!/bin/sh\nPIPESTATUS=foo"
        ));
    }
}
