//! Where a command stands: in a condition, in a function or in a subshell.
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::context::is_sourced;
use crate::facts::context::path_iter;
use crate::facts::last_commands::LastCommands;
use crate::facts::variables::Scope;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::is_command;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::literals::basename;
use crate::script::literals::get_literal_string;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_variables::PROMPT_VARIABLES;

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

/// Whether the `[ ]`, `[[ ]]` or `(( ))` around `t` holds no other test.
pub(crate) fn is_only_test_in_command(params: &Parameters, t: &Token) -> bool {
    let mut cur = t;
    loop {
        let Some(p) = params.parent(cur) else {
            return false;
        };
        match &*p.inner {
            InnerToken::T_Condition { .. } | InnerToken::T_Arithmetic(_) => return true,
            InnerToken::TA_Sequence(v) if v.len() == 1 => {
                if let Some(gp) = params.parent(p)
                    && matches!(&*gp.inner, InnerToken::T_Arithmetic(_))
                {
                    return true;
                }
                cur = p;
            }
            InnerToken::TC_Unary { op, .. } | InnerToken::TA_Unary { op, .. } if op == "!" => {
                cur = p;
            }
            InnerToken::TC_Group { .. } | InnerToken::TA_Parenthesis(_) => cur = p,
            _ => return false,
        }
    }
}

/// Whether the command that `t` belongs to is the first one that its function runs.
pub(crate) fn is_first_command_in_function(params: &Parameters, t: &Token) -> bool {
    // The innermost function around `t`, and the command in it that `t` belongs to. That is the body
    // itself in `f() [[ $? == 0 ]]`, where no `T_Redirecting` stands between them.
    let mut command = None;
    let mut c = t;
    loop {
        match &*c.inner {
            InnerToken::T_Redirecting { .. } => command = command.or(Some(c)),
            InnerToken::T_Function { body, .. } => {
                let command = command.unwrap_or(body);
                return command.id() == get_first_command_in_function(c).id();
            }
            _ => {}
        }
        match params.parent(c) {
            Some(parent) => c = parent,
            None => return false,
        }
    }
}

fn get_first_command_in_function(mut t: &Token) -> &Token {
    use InnerToken::T_AndIf;
    use InnerToken::T_Annotation;
    use InnerToken::T_BraceGroup;
    use InnerToken::T_Function;
    use InnerToken::T_IfExpression;
    use InnerToken::T_OrIf;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_Subshell;
    loop {
        t = match &*t.inner {
            T_Function { body, .. } => body,
            T_BraceGroup(cmds) | T_Subshell(cmds) if !cmds.is_empty() => &cmds[0],
            T_Annotation { token, .. } => token,
            T_AndIf { lhs, .. } | T_OrIf { lhs, .. } => lhs,
            T_Pipeline { commands, .. } if !commands.is_empty() => &commands[0],
            T_Redirecting { cmd, .. } if matches!(&*cmd.inner, T_IfExpression { .. }) => cmd,
            T_IfExpression { clauses, .. } if !clauses.is_empty() && !clauses[0].0.is_empty() => {
                &clauses[0].0[0]
            }
            _ => return t,
        };
    }
}

/// `isCaptured`: whether a pipe or a substitution around `t` reads its output.
pub(crate) fn is_captured(params: &Parameters, t: &Token) -> bool {
    let mut cur = Some(t);
    while let Some(node) = cur {
        let uses = match &*node.inner {
            InnerToken::T_Pipeline { commands, .. } => {
                commands.len() > 1
                    && !commands.last().is_some_and(|last| {
                        path_iter(params, t).any(|above| above.id() == last.id())
                    })
            }
            InnerToken::T_ProcSub { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_) => true,
            _ => false,
        };
        if uses {
            return true;
        }
        cur = params.parent(node);
    }
    false
}

/// Whether `t` is all that a `$(..)` or `` `..` `` holds, as `<file` in `$(<file)`.
pub(crate) fn is_a_whole_substitution(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t)
        .skip(1)
        .find(|parent| !matches!(&*parent.inner, InnerToken::T_Annotation { .. }))
        .is_some_and(|parent| match &*parent.inner {
            InnerToken::T_DollarExpansion(list) | InnerToken::T_Backticked(list) => list.len() == 1,
            _ => false,
        })
}

/// Whether the shell never comes to the body of the function `f`.
fn is_unreachable_function(params: &Parameters, f: &Token) -> bool {
    if let InnerToken::T_Function { body, .. } = &*f.inner {
        is_unreachable(params, body)
    } else {
        false
    }
}

fn is_loop(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_WhileExpression { .. }
            | InnerToken::T_UntilExpression { .. }
            | InnerToken::T_ForIn { .. }
            | InnerToken::T_ForArithmetic { .. }
            | InnerToken::T_SelectIn { .. }
    )
}

/// The kind of subshell that `t` runs in.
fn subshell_type(params: &Parameters, t: &Token) -> Option<String> {
    match lead_type(|| params.parent(t), &params.last_commands, t) {
        Scope::SubshellScope(kind) => Some(kind),
        _ => None,
    }
}

/// `isFunctionLike`.
fn is_function_like(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_Function { .. }
            | InnerToken::T_AnonymousFunction { .. }
            | InnerToken::T_BatsTest { .. }
    )
}

pub(crate) fn is_in_assignment(params: &Parameters, token: &Token) -> bool {
    let mut cur = token;
    loop {
        if matches!(&*cur.inner, InnerToken::T_Assignment { .. }) {
            return true;
        }
        match params.parent(cur) {
            Some(parent) => cur = parent,
            None => return false,
        }
    }
}

/// Whether the shell never comes to `t`, while it does come to all that `t` is in. A sourced file
/// doesn't count.
pub(crate) fn begins_unreachable_code(params: &Parameters, t: &Token) -> bool {
    // The ancestor walk usually stops at the nearest one, and `is_sourced` always walks to the root.
    is_unreachable(params, t)
        && !path_iter(params, t)
            .skip(1)
            .any(|around| is_unreachable(params, around) || is_unreachable_function(params, around))
        && !is_sourced(params, t)
}

/// Whether nothing calls the function `f`, which is in no other such function. A sourced file doesn't
/// count.
pub(crate) fn begins_an_unreachable_function(params: &Parameters, f: &Token) -> bool {
    is_unreachable_function(params, f)
        && !path_iter(params, f)
            .skip(1)
            .any(|around| is_unreachable_function(params, around))
        && !is_sourced(params, f)
}

/// Whether `t` is in a function or a Bats test.
pub(crate) fn is_in_a_function(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t).any(is_function_like)
}

/// The commands whose status the `$?` in `t` can be. `None` where that is not known.
pub(crate) fn commands_with_the_status(params: &Parameters, t: &Token) -> Option<Vec<Token>> {
    let commands = params
        .cfg_analysis
        .as_ref()?
        .get_incoming_state(t.id())?
        .exit_codes()
        .iter()
        .map(|id| params.id_map.get(id).cloned())
        .collect::<Option<Vec<Token>>>()?;
    (!commands.is_empty()).then_some(commands)
}

/// Whether the shell comes to `t` after each of the commands, whatever happens in between.
pub(crate) fn always_runs_after(params: &Parameters, t: &Token, commands: &[Token]) -> bool {
    params.cfg_analysis.as_ref().is_some_and(|analysis| {
        commands
            .iter()
            .all(|command| analysis.does_post_dominate(t.id(), command.id()))
    })
}

/// Whether one of the commands holds a `$?` other than the one with this id.
pub(crate) fn contain_another_status(token_id: Id, cond_tokens: &[Token]) -> bool {
    cond_tokens.iter().any(|cond| {
        let mut found = false;
        cond.visit_preorder(&mut |tok| {
            if tok.id() != token_id
                && let InnerToken::T_DollarBraced { op, .. } = &*tok.inner
                && crate::script::literals::get_literal_string(op).as_deref() == Some("?")
            {
                found = true;
            }
        });
        found
    })
}

/// Whether a test reads `t` as an expression, as in `[[ a[1] -eq 1 ]]`, or as the name of a variable.
pub(crate) fn is_read_as_a_variable(params: &Parameters, t: &Token) -> bool {
    use InnerToken::T_SimpleCommand;
    use InnerToken::TC_Binary;
    use InnerToken::TC_Unary;
    for node in get_path(params, t) {
        match &*node.inner {
            TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            } => {
                return ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str());
            }
            TC_Unary { op, .. } => return op == "-v",
            T_SimpleCommand { .. } => return false,
            _ => {}
        }
    }
    false
}

/// The nearest loop around the loop `t` that has the same variable. `_` doesn't count.
pub(crate) fn outer_loop_with_the_same_variable<'a>(
    params: &'a Parameters,
    t: &'a Token,
) -> Option<&'a Token> {
    let name = loop_variable(t).filter(|name| name != "_")?;
    path_iter(params, t)
        .skip(1)
        .find(|around| loop_variable(around).as_ref() == Some(&name))
}

/// The variable that the loop `t` counts with, or goes through a list with.
fn loop_variable(t: &Token) -> Option<String> {
    match &*t.inner {
        InnerToken::T_ForIn { var, .. } => Some(var.clone()),
        InnerToken::T_ForArithmetic { init, .. } => {
            // TA_Sequence [TA_Assignment "=" (TA_Variable var _) _]
            if let InnerToken::TA_Sequence(seq) = &*init.inner
                && seq.len() == 1
                && let InnerToken::TA_Assignment { op, lhs, .. } = &*seq[0].inner
                && op == "="
                && let InnerToken::TA_Variable { name, .. } = &*lhs.inner
            {
                return Some(name.clone());
            }
            None
        }
        _ => None,
    }
}

/// Whether `t` is in `(( ))`, `$(( ))` or the index of an assignment, and not in an argument of a
/// command such as `let`.
pub(crate) fn is_in_an_expression(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t)
        .find_map(|around| match &*around.inner {
            InnerToken::T_Arithmetic(_)
            | InnerToken::T_DollarArithmetic(_)
            | InnerToken::T_ForArithmetic { .. }
            | InnerToken::T_Assignment { .. } => Some(true),
            InnerToken::T_SimpleCommand { .. } => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// Whether no pipe and no redirection is around `t`.
pub(crate) fn has_the_streams_of_the_script(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t).all(|around| match &*around.inner {
        InnerToken::T_Pipeline { commands, .. } => commands.len() < 2,
        InnerToken::T_Redirecting { redirs, .. } => redirs.is_empty(),
        _ => true,
    })
}

/// The stage of a pipeline that the simple command `t` is, where that stands behind a `|`.
pub(crate) fn stage_behind_a_pipe<'a>(params: &'a Parameters, t: &'a Token) -> Option<&'a Token> {
    let mut around = path_iter(params, t).skip(1);
    let (stage, pipeline) = (around.next()?, around.next()?);
    let InnerToken::T_Pipeline { commands, .. } = &*pipeline.inner else {
        return None;
    };
    let is_behind = commands.iter().skip(1).any(|c| c.id() == stage.id());
    is_behind.then_some(stage)
}

/// What the nearest `while` loop around `t` repeats.
pub(crate) fn body_of_the_while_loop<'a>(
    params: &'a Parameters,
    t: &'a Token,
) -> Option<&'a Vec<Token>> {
    path_iter(params, t)
        .take_while(|around| !matches!(&*around.inner, InnerToken::T_Script { .. }))
        .find_map(|around| match &*around.inner {
            InnerToken::T_WhileExpression { body, .. } => Some(body),
            _ => None,
        })
}

/// The command that the assignment `t` is an argument of, as in `declare -A a=(..)`, or `t` itself.
pub(crate) fn command_with_the_assignment<'a>(params: &'a Parameters, t: &'a Token) -> &'a Token {
    params
        .parent(t)
        .filter(|around| matches!(&*around.inner, InnerToken::T_SimpleCommand { .. }))
        .unwrap_or(t)
}

/// The operator of the redirection that names the file `t`, as `>` in `>t`.
pub(crate) fn redirection_to<'a>(params: &'a Parameters, t: &'a Token) -> Option<&'a Token> {
    let parent = params.parent(t)?;
    if let InnerToken::T_IoFile { op, .. } = &*parent.inner {
        Some(op)
    } else {
        None
    }
}

/// Whether `t` is in a `${..}` of the same word, or is a part of the regular expression behind `=~`.
pub(crate) fn is_in_an_expansion_or_regex(params: &Parameters, t: &Token) -> bool {
    let mut inner = None;
    for around in path_iter(params, t) {
        match &*around.inner {
            InnerToken::TC_Binary { op, rhs, .. } if op == "=~" && inner.is_some() => {
                return inner == Some(rhs.id());
            }
            InnerToken::T_Redirecting { .. } => return false,
            InnerToken::T_DollarBraced { .. } => return true,
            _ => inner = Some(around.id()),
        }
    }
    false
}

/// Whether `t` is the name in `$t=value`, which the shell runs as a command.
pub(crate) fn is_an_assigned_name(params: &Parameters, t: &Token) -> bool {
    let path = get_path(params, t);
    if path.len() < 3 {
        return false;
    }
    // path[1] must be a T_NormalWord (me : T_Literal "=..." : _) with me == t.
    let normalword = &path[1];
    let (parts, parent_id) = match &*normalword.inner {
        InnerToken::T_NormalWord(parts) => (parts, normalword.id()),
        _ => return false,
    };
    if parts.len() < 2 {
        return false;
    }
    let me_ok = parts[0].id() == t.id();
    let lit_ok = matches!(&*parts[1].inner, InnerToken::T_Literal(s) if s.starts_with('='));
    if !(me_ok && lit_ok) {
        return false;
    }
    // path[2] is T_SimpleCommand whose first word == normalword.
    match &*path[2].inner {
        InnerToken::T_SimpleCommand { words, .. } => {
            words.first().map(crate::script::tree::Token::id) == Some(parent_id)
        }
        _ => false,
    }
}

/// Whether a command is `[ = b ]`, where the parser has said what is wrong with the test.
pub(crate) fn is_a_test_with_an_error(params: &Parameters, command: &Token) -> bool {
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return false;
    };
    let start = |t: &Token| {
        let (start, _) = params.token_positions.get(&t.id())?;
        Some((start.line, start.column))
    };
    // The parser reads no test behind `x=1` or `>file`.
    let is_after_a_redirection = || {
        params.parent(command).is_some_and(|parent| {
            matches!(&*parent.inner, InnerToken::T_Redirecting { redirs, .. }
                if redirs.first().is_some_and(|first| start(first) < start(&words[0])))
        })
    };
    // The parser reads no test at `"["` or `\[` either.
    let is_plain = |t: &Token| {
        params
            .token_positions
            .get(&t.id())
            .is_some_and(|(start, end)| (start.line, start.column + 1) == (end.line, end.column))
    };
    words
        .first()
        .is_some_and(|name| get_literal_string(name).as_deref() == Some("[") && is_plain(name))
        && assignments.is_empty()
        && !is_after_a_redirection()
}

/// `isOkAssignment`: whether `t` is the text of a prompt, or the argument of `-v`. The shell expands
/// those itself.
pub(crate) fn is_expanded_later(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t)
        .take(3)
        .any(|around| match &*around.inner {
            InnerToken::T_Assignment { var, .. } => PROMPT_VARIABLES.contains(&var.as_str()),
            InnerToken::TC_Unary { op, .. } => op == "-v",
            _ => false,
        })
}

/// Whether `t` is the script of an `sh -c`, also behind another command, as in
/// `runc exec ctr sh -c 'echo $HOME'`.
pub(crate) fn is_a_script_for_a_shell(params: &Parameters, t: &Token) -> bool {
    let Some(command) = get_closest_command(params, t) else {
        return false;
    };
    let InnerToken::T_Redirecting { cmd, .. } = &*command.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
        return false;
    };
    let path = get_path(params, t);
    let before: Vec<String> = words
        .iter()
        .take_while(|word| !path.iter().any(|node| node.id() == word.id()))
        .map(|word| get_literal_string(word).unwrap_or_default())
        .collect();
    before.iter().enumerate().any(|(index, word)| {
        Dialect::from_name(&basename(word)).is_some()
            && shell_options_end_with_dash_c(&before[index + 1..])
    })
}

fn shell_options_end_with_dash_c(mut options: &[String]) -> bool {
    while let Some((flag, rest)) = options.split_first() {
        if rest.is_empty() {
            return flag.strip_prefix('-').is_some_and(|letters| {
                letters.contains('c') && letters.bytes().all(|byte| byte.is_ascii_alphabetic())
            });
        }
        if matches!(flag.as_str(), "-o" | "+o" | "-O" | "+O") {
            options = &rest[1..];
        } else if flag.starts_with(['-', '+']) {
            options = rest;
        } else {
            return false;
        }
    }
    false
}

/// What a `break` or `continue` leaves.
pub(crate) enum Left {
    /// The loop, as it should.
    Loop,
    /// Only a subshell in the loop, of this kind.
    Subshell(String),
    /// There is no loop around it, but it is in a function.
    Function,
    /// There is no loop around it.
    Nothing,
}

/// What the `break` or `continue` in `t` leaves.
pub(crate) fn what_a_break_leaves(params: &Parameters, t: &Token) -> Left {
    let around = || path_iter(params, t);
    if around().any(is_loop) {
        // The nearest loop or subshell. The body of a function doesn't stop a `break`.
        return around()
            .filter(|t| !is_function(t))
            .find_map(|t| {
                subshell_type(params, t)
                    .map(Left::Subshell)
                    .or_else(|| is_loop(t).then_some(Left::Loop))
            })
            .unwrap_or(Left::Loop);
    }
    // The nearest function or subshell.
    around()
        .find(|t| is_function(t) || subshell_type(params, t).is_some())
        .filter(|t| is_function(t))
        .map_or(Left::Nothing, |_| Left::Function)
}
