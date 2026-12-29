//! Which functions use `$1`, `$2`, .. and `$@`.
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::is_positional;
use crate::facts::variables::StackData;
use crate::facts::variables::token_variable_flow;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;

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

/// A function, with what it does with the positional parameters.
pub struct Function {
    /// The name that the script gives it.
    pub name: String,
    /// The function itself.
    pub token: Token,
    /// Whether it reads one itself (`isDirectChildOf`), other than as `${1-x}`.
    pub reads_one: bool,
    /// Whether it sets one, also in a function inside it.
    pub sets_one: bool,
}

/// The functions of the script in preorder.
///
/// Upstream runs `getVariableFlow` on each function body, and nested
/// functions make that quadratic. The flow of a body holds the references
/// and assignments of each of its tokens. One walk over the whole tree
/// therefore finds the same answers. A reference counts for the function or
/// script nearest to it, and an assignment counts for every function around
/// it.
pub fn functions_of(params: &Parameters, root: &Token) -> Vec<Function> {
    /// A function or script the walk is inside.
    struct Frame {
        id: Id,
        function: Option<usize>,
        assigns: bool,
    }
    /// The open frames, and one entry per function found so far. Then what [`placed_elsewhere`] gave.
    type Open = (Vec<Frame>, Vec<Function>, HashMap<Id, Id>);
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
                        found.push(Function {
                            name: name.clone(),
                            token: t.clone(),
                            reads_one: false,
                            sets_one: false,
                        });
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
                    found[i].sets_one = frame.assigns;
                }
                if let Some(outer) = frames.last_mut() {
                    outer.assigns |= frame.assigns;
                }
            }
        },
    );
    let (_, mut found, _) = open.into_inner();
    for function in &mut found {
        function.reads_one = referenced.contains(&function.token.id());
    }
    found
}

/// A function that reads an argument, while no call gives it one.
pub struct WithoutArguments {
    /// The function.
    pub function: Function,
    /// The commands that call it.
    pub calls: Vec<Token>,
}

/// The functions that read an argument and never get one. One that nothing calls is not among them.
pub fn functions_without_arguments(params: &Parameters, root: &Token) -> Vec<WithoutArguments> {
    // Map.fromList keeps the last entry for a key in preorder.
    let mut functions: HashMap<String, (Function, Vec<(bool, Token)>)> = functions_of(params, root)
        .into_iter()
        .filter(|function| function.reads_one && !function.sets_one)
        .map(|function| (function.name.clone(), (function, Vec::new())))
        .collect();
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && let Some((name, args)) = words.split_first()
            && let Some(name) = get_literal_string(name)
            && let Some((_, calls)) = functions.get_mut(&name)
        {
            calls.push((args.is_empty(), t.clone()));
        }
    });
    functions
        .into_values()
        .filter(|(_, calls)| !calls.is_empty() && calls.iter().all(|(is_bare, _)| *is_bare))
        .map(|(function, calls)| WithoutArguments {
            function,
            calls: calls.into_iter().map(|(_, call)| call).collect(),
        })
        .collect()
}
