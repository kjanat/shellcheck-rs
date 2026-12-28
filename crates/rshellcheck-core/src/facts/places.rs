//! Where a command stands: in a condition, in a function or in a subshell.
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::last_commands::LastCommands;
use crate::facts::variables::Scope;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::is_command;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Whether the shell runs `command` each time that it runs `scope`, as far as it comes.
pub fn always_runs_in(params: &Parameters, scope: &Token, command: &Token) -> bool {
    path_iter(params, command)
        .skip(1)
        .take_while(|parent| parent.id() != scope.id())
        .all(always_runs_what_it_holds)
}

/// `leadType`: the scope that `t` opens. `parent` looks up the parent of `t`.
pub(crate) fn lead_type<'a>(
    parent: impl FnOnce() -> Option<&'a Token>,
    last_commands: &LastCommands,
    t: &Token,
) -> Scope {
    use InnerToken::T_Backgrounded;
    use InnerToken::T_Backticked;
    use InnerToken::T_BatsTest;
    use InnerToken::T_CoProcBody;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_KshCoprocess;
    use InnerToken::T_Redirecting;
    use InnerToken::T_Subshell;
    let s = |x: &str| Scope::SubshellScope(x.to_string());
    match &*t.inner {
        T_DollarExpansion(_) => s("$(..) expansion"),
        T_Backticked(_) => s("`..` expansion"),
        T_Backgrounded(_) => s("backgrounding &"),
        T_KshCoprocess(_) => s("backgrounding |&"),
        T_Subshell(_) => s("(..) group"),
        T_BatsTest { .. } => s("@bats test"),
        InnerToken::T_Function { .. } | InnerToken::T_AnonymousFunction { .. } => {
            Scope::FunctionScope
        }
        T_CoProcBody(_) => s("coproc"),
        T_Redirecting { .. } => {
            if causes_subshell(parent(), last_commands, t) {
                s("pipeline")
            } else {
                Scope::NoneScope
            }
        }
        _ => Scope::NoneScope,
    }
}

fn causes_subshell(parent: Option<&Token>, last_commands: &LastCommands, t: &Token) -> bool {
    parent.is_some_and(|parent| match &*parent.inner {
        InnerToken::T_Pipeline { commands, .. } => {
            commands.len() >= 2
                && !(commands.last().map(Token::id) == Some(t.id())
                    && last_commands.run_in_the_shell(parent.id()))
        }
        _ => false,
    })
}

/// Condition-children of a parent node, per `isCondition`'s `getConditionChildren`.
pub(crate) fn condition_children(t: &Token) -> Vec<&Token> {
    match &*t.inner {
        InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => vec![lhs],
        InnerToken::T_IfExpression { clauses, .. } => {
            // concatMap (take 1 . reverse . fst) conditions
            clauses.iter().filter_map(|(cond, _)| cond.last()).collect()
        }
        InnerToken::T_WhileExpression { condition, .. }
        | InnerToken::T_UntilExpression { condition, .. } => condition.last().into_iter().collect(),
        _ => vec![],
    }
}

/// `isCondition (getPath ..)`: walking from `t` up to the root, is each node a
/// condition-child of its parent (or is any node a bats test)?
pub(crate) fn in_condition(params: &Parameters, t: &Token) -> bool {
    let mut child = t;
    loop {
        // `go _ _ T_BatsTest{} = True`: any node examined that is a bats test.
        if matches!(&*child.inner, InnerToken::T_BatsTest { .. }) {
            return true;
        }
        let Some(parent) = params.parent(child) else {
            return false;
        };
        if condition_children(parent)
            .iter()
            .any(|c| c.id() == child.id())
        {
            return true;
        }
        child = parent;
    }
}

/// Whether the data flow shows that the shell never comes to `t`.
pub(crate) fn is_unreachable(params: &Parameters, t: &Token) -> bool {
    let analysis = params.cfg_analysis.as_ref();
    analysis
        .and_then(|analysis| analysis.get_incoming_state(t.id()))
        .is_some_and(|state| !state.state_is_reachable())
}

/// Whether `t` is the body of a function, such as the braces of `f() { ..; }`.
#[must_use]
pub fn is_function_body(params: &Parameters, t: &Token) -> bool {
    matches!(
        params.parent(t).map(|p| &*p.inner),
        Some(InnerToken::T_Function { .. })
    )
}

/// Whether the shell that runs `t` runs what `t` holds, itself and whatever happened before.
pub(crate) fn always_runs_what_it_holds(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Script { .. }
        | InnerToken::T_Annotation { .. }
        | InnerToken::T_BraceGroup(_)
        | InnerToken::T_Include(_)
        | InnerToken::T_SourceCommand { .. }
        | InnerToken::T_Redirecting { .. }
        | InnerToken::T_Banged(_) => true,
        InnerToken::T_Pipeline { commands, .. } => commands.len() == 1,
        _ => false,
    }
}

/// `isFunction`.
pub(crate) fn is_function(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Function { .. })
}

/// `usedAsCommandName`.
pub(crate) fn used_as_command_name(params: &Parameters, token: &Token) -> bool {
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    use InnerToken::T_SimpleCommand;
    let mut current_id = token.id();
    let mut node = params.parent(token);
    while let Some(t) = node {
        match &*t.inner {
            T_NormalWord(list) if list.len() == 1 && list[0].id() == current_id => {
                current_id = t.id();
                node = params.parent(t);
            }
            T_DoubleQuoted(list) if list.len() == 1 && list[0].id() == current_id => {
                current_id = t.id();
                node = params.parent(t);
            }
            T_SimpleCommand { words, .. } if !words.is_empty() => {
                return words[0].id() == current_id
                    || get_command_token_or_this(t).id() == current_id;
            }
            _ => return false,
        }
    }
    false
}

/// `isParamTo tree cmd t`.
pub(crate) fn is_param_to(params: &Parameters, cmd: &str, t: &Token) -> bool {
    let mut cur = t;
    loop {
        let Some(parent) = params.parent(cur) else {
            return false;
        };
        match &*parent.inner {
            InnerToken::T_SingleQuoted(_)
            | InnerToken::T_DoubleQuoted(_)
            | InnerToken::T_NormalWord(_) => {
                cur = parent;
            }
            InnerToken::T_SimpleCommand { .. } | InnerToken::T_Redirecting { .. } => {
                return is_command(parent, cmd);
            }
            _ => return false,
        }
    }
}

/// `getClosestCommand`: nearest enclosing `T_Redirecting` on the path, stopping
/// at the enclosing `T_Script`.
pub(crate) fn get_closest_command<'a>(params: &'a Parameters, t: &'a Token) -> Option<&'a Token> {
    // `findFirst findCommand $ getPath tree t`, walking the path by reference.
    let mut cur = t;
    loop {
        match &*cur.inner {
            InnerToken::T_Redirecting { .. } => return Some(cur),
            InnerToken::T_Script { .. } => return None,
            _ => {}
        }
        cur = params.parent(cur)?;
    }
}
