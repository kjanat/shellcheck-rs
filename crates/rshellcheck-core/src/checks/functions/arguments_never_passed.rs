//! A function that reads `$1` while nobody gives it arguments.
//!
//! SC2119, SC2120

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::context::should_ignore_code;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::variables::StackData;
use crate::facts::variables::token_variable_flow;
use crate::script::literals::e4m;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;

pub fn check_unpassed_in_functions(params: &Parameters, root: &Token, out: &mut Out) {
    // functionMap: name -> function token, for functions that reference a
    // positional parameter directly and never assign one.
    let mut function_map: HashMap<String, Token> = HashMap::new();
    for (name, t, references_positional, assigns_positional) in positional_use(params, root) {
        if references_positional && !assigns_positional {
            // Map.fromList keeps the last entry for a key in preorder.
            function_map.insert(name, t);
        }
    }

    // referenceList: (name, argumentless, callsite) for every call of a
    // tracked function.
    let mut reference_list: Vec<(String, bool, Token)> = Vec::new();
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && let Some((cmd, args)) = words.split_first()
            && let Some(str) = get_literal_string(cmd)
            && function_map.contains_key(&str)
        {
            reference_list.push((str, args.is_empty(), t.clone()));
        }
    });

    // Group by name (order within/among groups is irrelevant: output is sorted).
    let mut groups: HashMap<String, Vec<(String, bool, Token)>> = HashMap::new();
    for entry in reference_list {
        groups.entry(entry.0.clone()).or_default().push(entry);
    }

    for (name, group) in &groups {
        let all_argumentless = group.iter().all(|(_, b, _)| *b);
        if !all_argumentless {
            continue;
        }
        let func = &function_map[name];
        let ignoring = should_ignore_code(params, 2120, func);
        if ignoring {
            continue;
        }
        for (_, _, thing) in group {
            info(
                out,
                thing.id(),
                2119,
                &format!(
                    "Use {} \"$@\" if function's $1 should mean script's $1.",
                    e4m(name)
                ),
            );
        }
        warn(
            out,
            func.id(),
            2120,
            &format!("{name} references arguments, but none are ever passed."),
        );
    }
}

/// `isPositional str`.
fn is_positional(s: &str) -> bool {
    s == "*"
        || s == "@"
        || s == "#"
        || (!s.is_empty() && s != "0" && s.chars().all(|c| c.is_ascii_digit()))
}

/// `isDefaultValueModifier str`.
fn is_default_value_modifier(s: &str) -> bool {
    const HANDLES_DEFAULT: &str = "-+?";
    let chars: Vec<char> = s.chars().collect();
    match chars.as_slice() {
        [':', c, ..] | [c, ..] => HANDLES_DEFAULT.contains(*c),
        _ => false,
    }
}

/// `hasDefaultValue t` — such as `${1-x}` or `${1:-x}`.
fn has_default_value(dialect: Dialect, t: &Token) -> bool {
    if let InnerToken::T_DollarBraced { braced: true, op } = &*t.inner {
        let str = oversimplify(op).concat();
        is_default_value_modifier(&get_braced_modifier(dialect, &str))
    } else {
        false
    }
}

/// What `t` holds that counts for another scope than the one it stands in, with that scope. The shell
/// expands the redirections of a body, in `f() { ..; } >"$1"`, in each call with its arguments. The
/// words behind the body in `() { ..; } "$1"` are about what is `around` the function.
fn placed_elsewhere(t: &Token, around: Option<Id>) -> Vec<(Id, Id)> {
    let (tokens, scope) = match &*t.inner {
        InnerToken::T_Redirecting { redirs, cmd }
            if matches!(&*cmd.inner, InnerToken::T_Function { .. }) =>
        {
            (redirs, Some(cmd.id()))
        }
        InnerToken::T_AnonymousFunction { arguments, .. } => (arguments, around),
        _ => return Vec::new(),
    };
    let tokens = tokens.iter().map(Token::id);
    scope.map_or_else(Vec::new, |scope| tokens.map(|id| (id, scope)).collect())
}

/// Returns one entry per function, in preorder. An entry holds the
/// function's name, the function, whether its body references a positional
/// parameter that `isDirectChildOf` the function without `hasDefaultValue`,
/// and whether its body assigns one.
///
/// Upstream runs `getVariableFlow` on each function body, and nested
/// functions make that quadratic. The flow of a body holds the references
/// and assignments of each of its tokens. One walk over the whole tree
/// therefore finds the same answers. A reference counts for the function or
/// script nearest to it, and an assignment counts for every function around
/// it.
fn positional_use(params: &Parameters, root: &Token) -> Vec<(String, Token, bool, bool)> {
    /// A function or script the walk is inside.
    struct Frame {
        id: Id,
        function: Option<usize>,
        assigns: bool,
    }
    /// The open frames, and one entry per function found so far. Then what [`placed_elsewhere`] gave.
    type Open = (
        Vec<Frame>,
        Vec<(String, Token, bool, bool)>,
        HashMap<Id, Id>,
    );
    let is_scope = |t: &Token| {
        matches!(
            &*t.inner,
            InnerToken::T_Function { .. }
                | InnerToken::T_AnonymousFunction { .. }
                | InnerToken::T_Script { .. }
        )
    };
    let open: std::cell::RefCell<Open> = std::cell::RefCell::default();
    // The functions and scripts nearest to a positional reference.
    let mut referenced: HashSet<Id> = HashSet::new();
    root.visit_stack(
        &mut |t| {
            let (frames, found, placed_in) = &mut *open.borrow_mut();
            placed_in.extend(placed_elsewhere(t, frames.last().map(|frame| frame.id)));
            if let Some(&function) = placed_in.get(&t.id()) {
                frames.push(Frame {
                    id: function,
                    function: None,
                    assigns: false,
                });
            }
            let flow = token_variable_flow(
                &params.parent_map,
                &params.id_map,
                &params.last_commands,
                params.dialect,
                t,
            );
            for entry in &flow {
                match entry {
                    StackData::Reference(_, tok, str)
                        if is_positional(str) && !has_default_value(params.dialect, tok) =>
                    {
                        // `isDirectChildOf`: the function or script nearest to the reference.
                        // Above `t`, that is the innermost open frame.
                        let around = path_iter(params, tok);
                        let nearest = around
                            .take_while(|x| x.id() != t.id() || is_scope(x))
                            .find(|x| is_scope(x))
                            .map(Token::id);
                        referenced.extend(nearest.or_else(|| frames.last().map(|f| f.id)));
                    }
                    StackData::Assignment(_, _, str, _) if is_positional(str) => {
                        if let Some(frame) = frames.last_mut() {
                            frame.assigns = true;
                        }
                    }
                    _ => {}
                }
            }
            if is_scope(t) {
                let function = match &*t.inner {
                    InnerToken::T_Function { name, .. } => {
                        found.push((name.clone(), t.clone(), false, false));
                        Some(found.len() - 1)
                    }
                    _ => None,
                };
                frames.push(Frame {
                    id: t.id(),
                    function,
                    assigns: false,
                });
            }
        },
        &mut |t| {
            let (frames, found, placed_in) = &mut *open.borrow_mut();
            if (is_scope(t) || placed_in.contains_key(&t.id()))
                && let Some(frame) = frames.pop()
            {
                if let Some(i) = frame.function {
                    found[i].3 = frame.assigns;
                }
                if let Some(outer) = frames.last_mut() {
                    outer.assigns |= frame.assigns;
                }
            }
        },
    );
    let (_, mut found, _) = open.into_inner();
    for entry in &mut found {
        entry.2 = referenced.contains(&entry.1.id());
    }
    found
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unpassed_in_functions;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkUnpassedInFunctions1() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions2() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; };"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions3() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $lol; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions4() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $0; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions5() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo 'lol'; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions6() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { set -- *; echo $1; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions7() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions8() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $((1)); }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions9() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $(($b)); }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions10() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $!; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions11() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { bar() { echo $1; }; bar baz; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions12() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${!var*}; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions13() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "# shellcheck disable=SC2120\nfoo() { echo $1; }\nfoo\n"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions14() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $#; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions15() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${1-x}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions16() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${1:-x}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions17() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { mycommand ${1+--verbose}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions18() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { if mycheck; then foo ${1?Missing}; fi; }; foo"
        ));
    }
}
