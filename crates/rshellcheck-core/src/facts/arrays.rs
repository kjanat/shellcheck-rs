//! Which variables are arrays, and where one is used as if it had one value.

use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::control_flow::CFEffect;
use crate::facts::control_flow::CFNode;
use crate::facts::control_flow::CFValue;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::set_and_shopt::option_switch;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::Scope as StackScope;
use crate::facts::variables::StackData;
use crate::facts::words::word_parts;
use crate::script::commands::has_flag;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::cell::LazyCell;
use std::collections::HashMap;
use std::collections::HashSet;

/// An array that is used as if it had one value.
#[derive(Debug, Clone, Copy)]
pub enum ArrayUse<'a> {
    /// `$a`.
    Expanded(&'a Token),
    /// `a=text` or `a+=text`.
    Assigned(&'a Token, AssignmentMode),
}

/// Where the script uses an array as if it had one value. Goes by the data flow. Without it, an array
/// is one from its assignment to the end of the script.
pub fn used_as_text(params: &Parameters) -> Vec<ArrayUse<'_>> {
    let Some(analysis) = &params.cfg_analysis else {
        let from_the_start = params.dialect.arrays_that_need_an_index();
        return used_as_text_by_order(params, from_the_start, true);
    };
    let mut found = HashSet::new();
    let mut uses = Vec::new();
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
                uses.push(ArrayUse::Expanded(t));
            }
            (
                InnerToken::T_Assignment { mode, .. },
                CFEffect::CFWriteVariable(name, CFValue::CFValueComputed(..))
                | CFEffect::CFWriteLocal(name, CFValue::CFValueComputed(..))
                | CFEffect::CFWriteGlobal(name, CFValue::CFValueComputed(..)),
            ) if analysis.writes_text_to_an_array(node, name) && found.insert(t.id()) => {
                uses.push(ArrayUse::Assigned(t, *mode));
            }
            _ => {}
        }
    }
    uses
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

/// The same by the order of the lines. For upstream, an array of a function or a subshell is one in the rest
/// of the script too. With `has_scopes` it ends there.
pub fn used_as_text_by_order(
    params: &Parameters,
    from_the_start: impl Iterator<Item = &'static str>,
    has_scopes: bool,
) -> Vec<ArrayUse<'_>> {
    // doVariableFlowAnalysis readF writeF defaultSet (variableFlow params)
    let mut arrays: HashSet<&str> = from_the_start.collect();
    let mut scopes = Vec::new();
    let mut uses = Vec::new();
    let locals_inherit = LazyCell::new(|| locals_inherit(params));
    for sd in &params.variable_flow {
        match sd {
            StackData::Reference(_base, place, _name) => {
                // readF _ (T_DollarBraced id _ token) _
                if let InnerToken::T_DollarBraced { op, .. } = &*place.inner
                    && let Some(name) = get_literal_string(op)
                    && arrays.contains(name.as_str())
                {
                    uses.push(ArrayUse::Expanded(place));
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
                            uses.push(ArrayUse::Assigned(place, *mode));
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
    uses
}

/// `isIndexed (T_Assignment _ _ _ (_:_) _) = True`.
fn is_indexed(expr: &Token) -> bool {
    matches!(&*expr.inner, InnerToken::T_Assignment { indices, .. } if !indices.is_empty())
}

/// Where the reference `t` to the variable `name` is an index, as `i` in `${a[$i]}`: the reference
/// to the array, and the name of the array.
fn array_with_the_index<'a>(
    params: &'a Parameters,
    name: &str,
    t: &'a Token,
) -> Option<(Token, String)> {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let reference = get_braced_reference(params.dialect, &oversimplify_concat(op));
            if reference != name {
                return None;
            }
            // parent must be T_NormalWord
            let parent_word = params.parent(t)?;
            if !matches!(&*parent_word.inner, InnerToken::T_NormalWord(_)) {
                return None;
            }
            // grandparent must be T_DollarBraced whose op word-parts are [Literal, index, Literal, ..]
            let grandparent = params.parent(parent_word)?;
            let InnerToken::T_DollarBraced {
                op: parent_list, ..
            } = &*grandparent.inner
            else {
                return None;
            };
            let gp_parts = word_parts(parent_list);
            if gp_parts.len() < 3 {
                return None;
            }
            if !matches!(&*gp_parts[0].inner, InnerToken::T_Literal(_)) {
                return None;
            }
            let index = gp_parts[1];
            if !matches!(&*gp_parts[2].inner, InnerToken::T_Literal(_)) {
                return None;
            }
            let str = oversimplify_concat(parent_word);
            let modifier = get_braced_modifier(params.dialect, &str);
            if index.id() != t.id() {
                return None;
            }
            if !modifier.starts_with("[${VAR}]") {
                return None;
            }
            Some((t.clone(), get_braced_reference(params.dialect, &str)))
        }
        InnerToken::T_NormalWord(_) => {
            let parent = params.parent(t)?;
            let InnerToken::T_DollarBraced {
                op: parent_list, ..
            } = &*parent.inner
            else {
                return None;
            };
            let str = oversimplify_concat(t);
            let modifier = get_braced_modifier(params.dialect, &str);
            let _ = parent_list;
            if !modifier.starts_with(&format!("[{name}]")) {
                return None;
            }
            let pstr = oversimplify_concat(match &*parent.inner {
                InnerToken::T_DollarBraced { op, .. } => op,
                _ => return None,
            });
            Some((parent.clone(), get_braced_reference(params.dialect, &pstr)))
        }
        InnerToken::TA_Variable {
            name: reference,
            indices,
        } if indices.is_empty() => {
            if reference != name {
                return None;
            }
            // parent TA_Sequence [element] where element == t
            let seq = params.parent(t)?;
            let seq_elems = match &*seq.inner {
                InnerToken::TA_Sequence(l) if l.len() == 1 => l,
                _ => return None,
            };
            if seq_elems[0].id() != t.id() {
                return None;
            }
            // parent TA_Variable arrayName [element] where element == seq
            let arr = params.parent(seq)?;
            match &*arr.inner {
                InnerToken::TA_Variable {
                    name: array_name,
                    indices,
                } if indices.len() == 1 => {
                    if indices[0].id() != seq.id() {
                        return None;
                    }
                    Some((arr.clone(), array_name.clone()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// A value of an array that is used as an index of that array.
pub struct ValueAsIndex {
    /// The word of the loop that gives the values, as `"${a[@]}"`.
    pub values: Token,
    /// The variable that holds the value.
    pub name: String,
    /// The place that uses it as an index, as `${a[$i]}`.
    pub used_in: Token,
}

/// The values in a `for i in "${a[@]}"` that the loop uses as an index of `a`.
pub fn values_used_as_indices(params: &Parameters) -> Vec<ValueAsIndex> {
    /// A loop, and each word that gives the values of an array, with the name of that array.
    type Loop<'a> = (&'a Token, Vec<(&'a Token, String)>);
    // By the variable of the loop.
    let mut loops: HashMap<&str, Loop> = HashMap::new();
    let mut found = Vec::new();
    for entry in &params.variable_flow {
        match entry {
            StackData::Assignment(
                base,
                _,
                name,
                DataType::DataString(DataSource::SourceFrom(words)),
            ) if matches!(&*base.inner, InnerToken::T_ForIn { .. }) => {
                let arrays = words
                    .iter()
                    .filter_map(|word| Some((word, array_of_the_values(params.dialect, word)?)));
                loops.insert(name, (base, arrays.collect()));
            }
            StackData::Assignment(_, _, name, _) => {
                loops.remove(name.as_str());
            }
            StackData::Reference(_, token, name) => {
                if let Some((around, arrays)) = loops.get(name.as_str())
                    && let Some((used_in, array)) = array_with_the_index(params, name, token)
                    && let Some((values, _)) = arrays.iter().find(|(_, name)| *name == array)
                    && path_iter(params, token).any(|t| t.id() == around.id())
                {
                    found.push(ValueAsIndex {
                        values: (*values).clone(),
                        name: name.clone(),
                        used_in,
                    });
                }
            }
            _ => {}
        }
    }
    found
}

/// The array of which the word gives all values, as `a` in `"${a[@]}"`.
fn array_of_the_values(dialect: Dialect, t: &Token) -> Option<String> {
    let parts = word_parts(t);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        let str = oversimplify_concat(op);
        if get_braced_modifier(dialect, &str) == "[@]" && !str.starts_with('!') {
            return Some(get_braced_reference(dialect, &str));
        }
    }
    None
}
