//! Script-structure checks (shebang, functions, aliases, reachability) from `ShellCheck.Analytics`.
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::replace_start;
use crate::checks::finding::warn;
use crate::facts::commands::get_closest_command;
use crate::facts::commands::get_command;
use crate::facts::commands::get_command_basename;
use crate::facts::commands::get_command_name;
use crate::facts::commands::get_command_sequences;
use crate::facts::commands::get_command_token_or_this;
use crate::facts::commands::is_unqualified_command;
use crate::facts::context::Parameters;
use crate::facts::context::is_sourced;
use crate::facts::context::path_iter;
use crate::facts::context::should_ignore_code;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::variables::StackData;
use crate::facts::variables::token_variable_flow;
use crate::facts::words::oversimplify;
use crate::regex_lib::mk_regex;
use crate::script::literals::basename;
use crate::script::literals::e4m;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::only_literal_string;
use crate::script::names::is_variable_name;
use crate::script::tree::Annotation;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::script::which_shell::executable_from_shebang;
use crate::shells::dialect::Dialect;
use crate::shells::known_commands::FIND_ACTIONS_WITH_A_COMMAND;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;

pub(super) fn check_shebang_parameters(_params: &Parameters, t: &Token, out: &mut Out) {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let mut t = t;
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    if let InnerToken::T_Script { shebang, .. } = &*t.inner
        && let InnerToken::T_Literal(sb) = &*shebang.inner
    {
        let re = RE.get_or_init(|| mk_regex(r"env +(-S|--split-string)"));
        let is_multi_word = sb.split_whitespace().count() > 2 && !re.is_match(sb);
        if is_multi_word {
            err(
                out,
                shebang.id(),
                2096,
                "On most OS, shebangs can only specify a single parameter.",
            );
        }
    }
}

pub(super) fn check_functions_used_externally(params: &Parameters, root: &Token, out: &mut Out) {
    let functions_aliases = functions_and_aliases(root);

    let pattern_context = |id: Id| -> String {
        match params.token_positions.get(&id) {
            Some((start, _)) => format!(" on line {}.", start.line),
            None => ".".to_string(),
        }
    };

    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let Some(name_str) = get_command_name(t) else {
            return;
        };
        let cmd_token = get_command_token_or_this(t);
        let name = basename(&name_str);
        let args = skip_over(cmd_token, words);
        let arg_strings: Vec<(String, Token)> =
            args.iter().map(|x| (only_literal_string(x), x.clone())).collect();
        let candidates = get_potential_commands(&name, &arg_strings);
        let cmd_id = cmd_token.id();
        for (_, arg) in candidates {
            if let Some(literal_arg) = get_unquoted_literal(arg)
                && let Some(&definition_id) = functions_aliases.get(&literal_arg) {
                    warn(
                        out,
                        arg.id(),
                        2033,
                        "Shell functions can't be passed to external commands. Use separate script or sh -c.",
                    );
                    info(
                        out,
                        definition_id,
                        2032,
                        &format!("This function can't be invoked via {}{}", name, pattern_context(cmd_id)),
                    );
                }
        }
    });
}

pub(super) fn check_unpassed_in_functions(params: &Parameters, root: &Token, out: &mut Out) {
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

/// `checkShebang` (SC2148 / SC2239 / SC2246 / SC2187).
pub(super) fn check_shebang(params: &Parameters, t: &Token, out: &mut Out) {
    // Unwrap the T_Annotation root; skip entirely if a ShellOverride is present.
    let script = match &*t.inner {
        InnerToken::T_Annotation { annotations, token } => {
            if annotations
                .iter()
                .any(|a| matches!(a, Annotation::ShellOverride(_)))
            {
                return;
            }
            token
        }
        _ => t,
    };
    if let InnerToken::T_Script { shebang, .. } = &*script.inner
        && let InnerToken::T_Literal(sb) = &*shebang.inner
    {
        let id = shebang.id();
        if !params.shell_type_specified {
            if sb.is_empty() {
                err(
                    out,
                    id,
                    2148,
                    "Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.",
                );
            }
            if executable_from_shebang(sb) == "ash" {
                warn(
                    out,
                    id,
                    2187,
                    "Ash scripts will be checked as Dash. Add '# shellcheck shell=dash' to silence.",
                );
            }
        }
        if !sb.is_empty() {
            if !sb.starts_with('/') {
                err(
                    out,
                    id,
                    2239,
                    "Ensure the shebang uses an absolute path to the interpreter.",
                );
            }
            if let Some(first) = sb.split_whitespace().next()
                && first.ends_with('/')
            {
                err(
                    out,
                    id,
                    2246,
                    "This shebang specifies a directory. Ensure the interpreter is a file.",
                );
            }
        }
    }
}

/// Calls `f` on every token in preorder, with whether the token is a Bats
/// test or lies inside one. The walk counts the open tests, so no token has
/// to search its own path.
fn visit_marking_bats_tests<'a>(root: &'a Token, mut f: impl FnMut(&'a Token, bool)) {
    let is_test = |t: &Token| matches!(&*t.inner, InnerToken::T_BatsTest { .. });
    let open = std::cell::Cell::new(0usize);
    root.visit_stack(
        &mut |t| {
            if is_test(t) {
                open.set(open.get() + 1);
            }
            f(t, open.get() > 0);
        },
        &mut |t| {
            if is_test(t) {
                open.set(open.get() - 1);
            }
        },
    );
}

pub(super) fn check_use_before_definition(params: &Parameters, root: &Token, out: &mut Out) {
    let Some(cfga) = params.cfg_analysis.as_ref() else {
        return;
    };

    let mut funcs: BTreeMap<String, Vec<(Id, bool)>> = BTreeMap::new();
    visit_marking_bats_tests(root, |t, in_bats_test| {
        if let InnerToken::T_Function { name, .. } = &*t.inner {
            funcs
                .entry(name.clone())
                .or_default()
                .push((t.id(), in_bats_test));
        }
    });

    // Green cut: no functions -> nothing to do.
    if funcs.is_empty() {
        return;
    }

    visit_marking_bats_tests(root, |t, in_bats_test| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && let Some(cmd) = words.first()
        {
            let id = t.id();
            (|| {
                let name = crate::script::literals::get_literal_string(cmd)?;
                let invocations = funcs.get(&name)?;
                if in_bats_test && invocations.iter().any(|&(_, in_test)| !in_test) {
                    return None;
                }
                // Is the function definitely being defined later?
                // Every definition has to be later: one whose order we can't
                // determine, such as in a function nothing visibly invokes,
                // may already have run.
                if !invocations
                    .iter()
                    .all(|&(c, _)| cfga.does_post_dominate(c, id))
                {
                    return None;
                }
                // Was one already defined, so it's actually a re-definition?
                if invocations
                    .iter()
                    .any(|&(c, _)| cfga.does_post_dominate(id, c))
                {
                    return None;
                }
                err(
                    out,
                    id,
                    2218,
                    "This function is only defined later. Move the definition up.",
                );
                Some(())
            })();
        }
    });
}

pub(super) fn check_alias_used_in_same_parsing_unit(
    params: &Parameters,
    root: &Token,
    out: &mut Out,
) {
    let commands: Vec<&Token> = get_command_sequences(root)
        .into_iter()
        .flat_map(|s| s.iter())
        .collect();

    let line_span = |id: Id| -> Option<(i64, i64)> {
        let (start, end) = params.token_positions.get(&id)?;
        Some((start.line, end.line))
    };
    let follows_on_line = |a: &Token, b: &Token| -> bool {
        (|| {
            let (_, end) = line_span(a.id())?;
            let (start, _) = line_span(b.id())?;
            Some(end == start)
        })()
        .unwrap_or(false)
    };

    let units = group_by_link(follows_on_line, &commands);

    for unit in units {
        // doAnalysis findCommands over each token in the unit, sharing state.
        let mut aliases: HashMap<String, Token> = HashMap::new();
        for tok in unit {
            find_alias_commands(params, tok, &mut aliases, out);
        }
    }
}

pub(super) fn check_function_declarations(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Function {
        keyword, parens, ..
    } = &*t.inner
    else {
        return;
    };
    let has_keyword = *keyword;
    let has_parens = *parens;
    let id = t.id();
    let dialect = params.dialect;
    if !has_keyword || has_parens && dialect.takes_parentheses_with_the_function_keyword() {
        return;
    }
    match (dialect.has_the_function_keyword(), has_parens) {
        (true, false) => {}
        (true, true) => err(
            out,
            id,
            2111,
            &format!(
                "{} does not allow 'function' keyword and '()' at the same time.",
                dialect.name()
            ),
        ),
        (false, true) => warn(
            out,
            id,
            2112,
            "'function' keyword is non-standard. Delete it.",
        ),
        (false, false) => warn(
            out,
            id,
            2113,
            "'function' keyword is non-standard. Use 'foo()' instead of 'function foo'.",
        ),
    }
}

pub(super) fn check_blatant_recursion(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Function { name, body, .. } = &*t.inner else {
        return;
    };
    // The commands of a loop, a body that upstream refuses, need not run.
    let (InnerToken::T_BraceGroup(commands) | InnerToken::T_Subshell(commands)) = &*body.inner
    else {
        return;
    };
    let Some(first) = commands.first() else {
        return;
    };
    recursion_check_list(params, name, first, out);
}

pub(super) fn check_command_is_unreachable(params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Pipeline { .. } => {
            (|| {
                let cfga = params.cfg_analysis.as_ref()?;
                let state = cfga.get_incoming_state(t.id())?;
                if state.state_is_reachable() {
                    return None;
                }
                // All guards are upstream's. The ancestor walk runs first. It usually
                // stops at the nearest ancestor, and `isSourced` always walks to the root.
                if path_iter(params, t)
                    .skip(1)
                    .any(|a| is_unreachable(params, a) || is_unreachable_function(params, a))
                {
                    return None;
                }
                if is_sourced(params, t) {
                    return None;
                }
                info(
                    out,
                    t.id(),
                    2317,
                    "Command appears to be unreachable. Check usage (or ignore if invoked indirectly).",
                );
                Some(())
            })();
        }
        // As in Haskell, the path is walked lazily. Only an unreachable function
        // walks it, and only up to the first unreachable function around it.
        InnerToken::T_Function { .. }
            if is_unreachable_function(params, t)
                && !path_iter(params, t)
                    .skip(1)
                    .any(|a| is_unreachable_function(params, a))
                && !is_sourced(params, t) =>
        {
            info(
                out,
                t.id(),
                2329,
                "This function is never invoked. Check usage (or ignored if invoked indirectly).",
            );
        }
        _ => {}
    }
}

pub(super) fn check_overwritten_exit_code(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
        && crate::script::literals::get_literal_string(op).as_deref() == Some("?")
    {
        overwritten_check(params, t, out);
    }
}

/// `functions t` + `aliases t`, unioned left-biased (functions win).
fn functions_and_aliases(root: &Token) -> HashMap<String, Id> {
    // functions: Map.fromList over the preorder list; last-in-list wins, i.e.
    // the FIRST function encountered in preorder is retained (the list is built
    // by prepending). We reproduce "first encountered wins".
    let mut functions: HashMap<String, Id> = HashMap::new();
    let mut aliases: HashMap<String, Id> = HashMap::new();
    root.visit_preorder(&mut |t| match &*t.inner {
        InnerToken::T_Function { name, .. } => {
            functions.entry(name.clone()).or_insert_with(|| t.id());
        }
        InnerToken::T_SimpleCommand { words, .. }
            if !words.is_empty() && is_unqualified_command(t, "alias") =>
        {
            for arg in &words[1..] {
                let string = only_literal_string(arg);
                if string.contains('=') {
                    let key: String = string.chars().take_while(|c| *c != '=').collect();
                    aliases.entry(key).or_insert_with(|| arg.id());
                }
            }
        }
        _ => {}
    });
    // Map.union functions aliases  (left-biased: functions override aliases)
    let mut combined = aliases;
    for (k, v) in functions {
        combined.insert(k, v);
    }
    combined
}

/// `skipOver t list` = drop everything up to and including the token `t`.
fn skip_over(tok: &Token, list: &[Token]) -> Vec<Token> {
    list.iter()
        .position(|c| c.id() == tok.id())
        .map_or_else(Vec::new, |i| list[i + 1..].to_vec())
}

/// `getPotentialCommands name argAndString`.
fn get_potential_commands<'a>(
    name: &str,
    arg_and_string: &'a [(String, Token)],
) -> Vec<&'a (String, Token)> {
    let is_flag = |x: &(String, Token)| x.0.starts_with('-');
    let drop_flags = |list: &'a [(String, Token)]| -> &'a [(String, Token)] {
        let i = list.iter().take_while(|x| is_flag(x)).count();
        &list[i..]
    };
    let first_non_flag =
        || -> Vec<&'a (String, Token)> { drop_flags(arg_and_string).iter().take(1).collect() };
    match name {
        "chroot" | "screen" | "sudo" | "doas" | "run0" | "xargs" | "tmux" => first_non_flag(),
        "timeout" | "ssh" => drop_flags(arg_and_string).iter().skip(1).take(1).collect(),
        "find" => {
            let i = arg_and_string
                .iter()
                .take_while(|x| !FIND_ACTIONS_WITH_A_COMMAND.contains(&x.0.as_str()))
                .count();
            arg_and_string[i..].iter().skip(1).take(1).collect()
        }
        _ => Vec::new(),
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

/// `groupByLink`: group consecutive elements where each adjacent pair links.
fn group_by_link<T: Copy, F: Fn(T, T) -> bool>(f: F, list: &[T]) -> Vec<Vec<T>> {
    let mut out: Vec<Vec<T>> = vec![];
    let mut current: Vec<T> = vec![];
    for &item in list {
        if let Some(&prev) = current.last()
            && !f(prev, item)
        {
            out.push(std::mem::take(&mut current));
        }
        current.push(item);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn find_alias_commands(
    params: &Parameters,
    t: &Token,
    aliases: &mut HashMap<String, Token>,
    out: &mut Out,
) {
    // preorder: run on t, then on its children.
    t.visit_preorder(&mut |n| process_alias_node(params, n, aliases, out));
}

fn process_alias_node(
    params: &Parameters,
    t: &Token,
    aliases: &mut HashMap<String, Token>,
    out: &mut Out,
) {
    let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
        return;
    };
    let Some((cmd, args)) = words.split_first() else {
        return;
    };
    match get_unquoted_literal(cmd).as_deref() {
        Some("alias") => {
            for arg in args {
                add_alias(params.dialect, arg, aliases);
            }
        }
        Some(name) if !name.contains('/') => {
            if let Some(alias) = aliases.get(name)
                && !(is_sourced(params, t) || should_ignore_code(params, 2262, alias))
            {
                warn(
                    out,
                    alias.id(),
                    2262,
                    "This alias can't be defined and used in the same parsing unit. Use a function instead.",
                );
                info(
                    out,
                    t.id(),
                    2263,
                    "Since they're in the same parsing unit, this command will not refer to the previously mentioned alias.",
                );
            }
        }
        _ => {}
    }
}

fn add_alias(dialect: Dialect, arg: &Token, aliases: &mut HashMap<String, Token>) {
    let full = get_literal_string_def("-", arg);
    let (name, value) = full
        .find('=')
        .map_or((full.as_str(), ""), |i| (&full[..i], &full[i..]));
    if is_variable_name(dialect, name) && !value.is_empty() {
        // insertWith (\new old -> old): keep the first inserted.
        aliases
            .entry(name.to_string())
            .or_insert_with(|| arg.clone());
    }
}

/// `getCommandNameAndToken True` (direct): the first word literal.
fn direct_command_name_and_token(cmd: &Token) -> (Option<String>, &Token) {
    if let Some(c) = get_command(cmd)
        && let InnerToken::T_SimpleCommand { words, .. } = &*c.inner
        && let Some(w) = words.first()
        && let Some(s) = get_literal_string(w)
    {
        return (Some(s), w);
    }
    (None, cmd)
}

fn recursion_check_list(params: &Parameters, name: &str, mut t: &Token, out: &mut Out) {
    loop {
        t = match &*t.inner {
            InnerToken::T_Backgrounded(inner) | InnerToken::T_KshCoprocess(inner) => inner,
            InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => lhs,
            _ => break,
        };
    }
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner {
        for cmd in commands {
            recursion_check_command(params, name, cmd, out);
        }
    }
}

fn recursion_check_command(params: &Parameters, name: &str, cmd: &Token, out: &mut Out) {
    let (invoked, tok) = direct_command_name_and_token(cmd);
    if let Some(invoked) = invoked
        && name == invoked
    {
        err_with_fix(
            out,
            tok.id(),
            2264,
            "This function unconditionally re-invokes itself. Missing 'command'?",
            fix_with(vec![replace_start(params, tok.id(), 0, "command ")]),
        );
    }
}

pub(super) fn is_unreachable(params: &Parameters, t: &Token) -> bool {
    (|| {
        let cfga = params.cfg_analysis.as_ref()?;
        let state = cfga.get_incoming_state(t.id())?;
        Some(!state.state_is_reachable())
    })()
    .unwrap_or(false)
}

fn is_unreachable_function(params: &Parameters, f: &Token) -> bool {
    if let InnerToken::T_Function { body, .. } = &*f.inner {
        is_unreachable(params, body)
    } else {
        false
    }
}

fn overwritten_check(params: &Parameters, t: &Token, out: &mut Out) {
    let id = t.id();
    (|| {
        let cfga = params.cfg_analysis.as_ref()?;
        let state = cfga.get_incoming_state(id)?;
        let exit_code_ids = state.exit_codes();
        if exit_code_ids.is_empty() {
            return None;
        }
        // traverse (Map.lookup) — all must be present.
        let mut exit_code_tokens: Vec<Token> = Vec::new();
        for k in exit_code_ids {
            let tok = params.id_map.get(k)?;
            exit_code_tokens.push(tok.clone());
        }

        let in_assignment = is_in_assignment(params, t);
        let cond_has_dollar_q = condition_contains_dollar_question(id, &exit_code_tokens);
        let suppress = in_assignment && !cond_has_dollar_q;
        if exit_code_tokens.iter().all(is_condition)
            && !used_unconditionally(params, t, exit_code_ids)
            && !suppress
        {
            warn(
                out,
                id,
                2319,
                "This $? refers to a condition, not a command. Assign to a variable to avoid it being overwritten.",
            );
        }
        if exit_code_tokens.iter().all(|c| is_printing(params, c)) && !suppress {
            warn(
                out,
                id,
                2320,
                "This $? refers to echo/printf, not a previous command. Assign to variable to avoid it being overwritten.",
            );
        }
        Some(())
    })();
}

fn is_condition(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Condition { .. } => true,
        InnerToken::T_SimpleCommand { .. } => get_command_name(t).as_deref() == Some("test"),
        _ => false,
    }
}

fn used_unconditionally(params: &Parameters, t: &Token, test_ids: &im_rc::OrdSet<Id>) -> bool {
    let Some(cfga) = params.cfg_analysis.as_ref() else {
        return false;
    };
    test_ids.iter().all(|&c| cfga.does_post_dominate(t.id(), c))
}

fn is_printing(params: &Parameters, t: &Token) -> bool {
    if has_redirection(params, t) == Some(true) {
        // If the command writes somewhere, that's probably what the user wanted to check
        false
    } else {
        matches!(get_command_basename(t).as_deref(), Some("echo" | "printf"))
    }
}

fn has_redirection(params: &Parameters, simple_cmd: &Token) -> Option<bool> {
    // The CFG annotates exit statuses with their SimpleCommand, so we have to look up the surrounding Redircting:
    let InnerToken::T_Redirecting { redirs, .. } = &*get_closest_command(params, simple_cmd)?.inner
    else {
        return None;
    };
    Some(!redirs.is_empty())
}

fn is_in_assignment(params: &Parameters, token: &Token) -> bool {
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

/// `conditionContainsDollarQuestion`: another `$?` sits inside one of the
/// commands whose exit code this `$?` reads.
fn condition_contains_dollar_question(token_id: Id, cond_tokens: &[Token]) -> bool {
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

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn prop_groupByLink1() {
        assert_eq!(
            group_by_link(|a: i64, b| a + 1 == b, &[1, 2, 3, 2, 3, 7, 8, 9]),
            [vec![1, 2, 3], vec![2, 3], vec![7, 8, 9]]
        );
    }

    #[test]
    fn prop_groupByLink2() {
        assert_eq!(
            group_by_link(|a: (), b: ()| a.eq(&b), &[]),
            Vec::<Vec<()>>::new()
        );
    }

    #[test]
    fn prop_checkFunctionsUsedExternally1() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; xargs -0 f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2b() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2c() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f -exec f {} +"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally3() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "f() { :; }; echo f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally4() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; run0 \"foo\""
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally5() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally6() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host echo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally7() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "install() { :; }; sudo apt-get install foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally8() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; command sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally9() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; exec -c doas foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally10() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; timeout -p 10 foo"
        ));
    }

    // SC2119 / SC2120 — checkUnpassedInFunctions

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

    // SC2089 / SC2090 — checkQuotesInLiterals

    #[test]
    fn prop_checkShebangParameters1() {
        assert!(tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebangParameters2() {
        assert!(!tree_emits(check_shebang_parameters, "#! /bin/sh  -l "));
    }

    #[test]
    fn prop_checkShebangParameters3() {
        assert!(!tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env -S bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebangParameters4() {
        assert!(!tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env --split-string bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebang1() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebang2() {
        assert!(!tree_emits(check_shebang, "#! /bin/sh  -l "));
    }

    #[test]
    fn prop_checkShebang3() {
        assert!(tree_emits(check_shebang, "ls -l"));
    }

    #[test]
    fn prop_checkShebang4() {
        assert!(!tree_emits(check_shebang, "#shellcheck shell=sh\nfoo"));
    }

    #[test]
    fn prop_checkShebang5() {
        assert!(tree_emits(check_shebang, "#!/usr/bin/env ash"));
    }

    #[test]
    fn prop_checkShebang6() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env ash\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang7() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env ash\n# shellcheck shell=sh\n"
        ));
    }

    #[test]
    fn prop_checkShebang8() {
        assert!(tree_emits(check_shebang, "#!bin/sh\ntrue"));
    }

    #[test]
    fn prop_checkShebang9() {
        assert!(!tree_emits(check_shebang, "# shellcheck shell=sh\ntrue"));
    }

    #[test]
    fn prop_checkShebang10() {
        assert!(!tree_emits(
            check_shebang,
            "#!foo\n# shellcheck shell=sh ignore=SC2239\ntrue"
        ));
    }

    #[test]
    fn prop_checkShebang11() {
        assert!(tree_emits(check_shebang, "#!/bin/sh/\ntrue"));
    }

    #[test]
    fn prop_checkShebang12() {
        assert!(tree_emits(check_shebang, "#!/bin/sh/ -xe\ntrue"));
    }

    #[test]
    fn prop_checkShebang13() {
        assert!(!tree_emits(check_shebang, "#!/bin/busybox sh"));
    }

    #[test]
    fn prop_checkShebang14() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox sh\n# shellcheck shell=sh\n"
        ));
    }

    #[test]
    fn prop_checkShebang15() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox sh\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang16() {
        assert!(!tree_emits(check_shebang, "#!/bin/busybox ash"));
    }

    #[test]
    fn prop_checkShebang17() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox ash\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang18() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox ash\n# shellcheck shell=sh\n"
        ));
    }

    // checkForInQuoted

    #[test]
    fn prop_checkFunctionDeclarations1() {
        assert!(emits(
            check_function_declarations,
            "#!/bin/ksh\nfunction foo() { command foo --lol \"$@\"; }"
        ));
    }

    #[test]
    fn prop_checkFunctionDeclarations2() {
        assert!(emits(
            check_function_declarations,
            "#!/bin/dash\nfunction foo { lol; }"
        ));
    }

    #[test]
    fn prop_checkFunctionDeclarations3() {
        assert!(!emits(check_function_declarations, "foo() { echo bar; }"));
    }

    // checkStderrPipe

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit1() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; x"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit2() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y\nx"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit3() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "{ alias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit4() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; 'x';"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit5() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit6() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nalias x=z\nx\n}"
        ));
    }

    // checkBlatantRecursion

    #[test]
    fn prop_checkBlatantRecursion1() {
        assert!(emits(check_blatant_recursion, ":(){ :|:& };:"));
    }

    #[test]
    fn prop_checkBlatantRecursion2() {
        assert!(emits(check_blatant_recursion, "f() { f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion3() {
        assert!(!emits(check_blatant_recursion, "f() { command f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion4() {
        assert!(emits(
            check_blatant_recursion,
            "cd() { cd \"$lol/$1\" || exit; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion5() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { [ -z \"$1\" ] || cd \"$1\"; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion6() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { something; cd $1; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion7() {
        assert!(!emits(check_blatant_recursion, "cd() { builtin cd $1; }"));
    }

    // checkAssignToSelf

    #[test]
    fn prop_checkUseBeforeDefinition8() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition9() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nsetup() { f() { true; }; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition10() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' {\n f\n f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition11() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nf\n@test 'foo' { true; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition12() {
        assert!(!tree_emits(
            check_use_before_definition,
            "setup() { f() { true; }; }; f; f() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition13() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nsetup() { f() { true; }; }\n@test \"a\" {\n  f\n}\n@test \"b\" {\n  f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition1() {
        assert!(tree_emits(check_use_before_definition, "f; f() { true; }"));
    }

    #[test]
    fn prop_checkUseBeforeDefinition2() {
        assert!(!(tree_emits(check_use_before_definition, "f() { true; }; f")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition3() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "if ! mycmd --version; then mycmd() { true; }; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition4() {
        assert!(!(tree_emits(check_use_before_definition, "mycmd || mycmd() { f; }")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition5() {
        assert!(tree_emits(
            check_use_before_definition,
            "false || mycmd; mycmd() { f; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition6() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "f() { one; }; f; f() { two; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition7() {
        assert!(!tree_emits(
            check_use_before_definition,
            "f() { true; }\nreturn\necho \"$(f)\"\necho \"$(f)\""
        ));
    }

    // SC2317/2329 checkCommandIsUnreachable

    #[test]
    fn prop_checkCommandIsUnreachable1() {
        assert!(emits(check_command_is_unreachable, "foo; bar; exit; baz"));
    }

    #[test]
    fn prop_checkCommandIsUnreachable2() {
        assert!(emits(
            check_command_is_unreachable,
            "die() { exit; }; foo; bar; die; baz"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable3() {
        assert!(!(emits(check_command_is_unreachable, "foo; bar || exit; baz")));
    }

    #[test]
    fn prop_checkCommandIsUnreachable4() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { foo; };    # Maybe sourced"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable5() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { foo; }; exit  # Not sourced"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable6() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable7() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in *) return;; foo) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable8() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in foo) : ;;& *) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable9() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; bar) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable10() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;& foo) : ;;& bar) return;; esac; echo x; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkCommandIsUnreachable11() {
        assert!(emits(
            check_command_is_unreachable,
            "f() { case x in *) : ;& foo) return;; esac; echo x; }; f"
        ));
    }

    #[test]
    fn prop_checkCommandIsUnreachable12() {
        assert!(
            !(emits(
                check_command_is_unreachable,
                "f() { case x in *) : ;;& foo) return;; *) :;; esac; echo x; }; f"
            ))
        );
    }

    // SC2319/2320 checkOverwrittenExitCode

    #[test]
    fn prop_checkOverwrittenExitCode1() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -eq 1 ] || [ $? -eq 2 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode2() {
        assert!(!(emits(check_overwritten_exit_code, "x; [ $? -eq 1 ]")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode3() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; echo \"Exit is $?\"; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode4() {
        assert!(
            !(emits(
                check_overwritten_exit_code,
                "x; [ $? -eq 0 ] && echo Success"
            ))
        );
    }

    #[test]
    fn prop_checkOverwrittenExitCode5() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; if [ $? -eq 0 ]; then var=$?; fi"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode6() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -gt 0 ] && fail=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode7() {
        assert!(!(emits(check_overwritten_exit_code, "[ 1 -eq 2 ]; status=$?")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode8() {
        assert!(!(emits(check_overwritten_exit_code, "[ 1 -eq 2 ]; exit $?")));
    }

    #[test]
    fn prop_checkOverwrittenExitCode9() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[[ -e \"./lockfile\" ]] || retval=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode10() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[ -e \"./lockfile\" ] || retval=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode11() {
        assert!(!emits(
            check_overwritten_exit_code,
            "[ 1 -eq 2 ] && status=$?"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode12() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; printf '%d' $?; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode13() {
        assert!(!emits(
            check_overwritten_exit_code,
            "read -r x; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode14() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x; echo $! > pid; [ $? -eq 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode15() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x; printf \"%s\" \"$passwd\" >> /etc/passwd; [ $? -gt 0 ]"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode16() {
        assert!(!emits(
            check_overwritten_exit_code,
            "x & echo $! > /var/something/pid; [ $? -eq 0 ] || ..."
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode5a() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; if [ $? -eq 0 ]; then exit $?; fi"
        ));
    }

    #[test]
    fn prop_checkOverwrittenExitCode6a() {
        assert!(emits(
            check_overwritten_exit_code,
            "x; [ $? -eq 0 ] && exit $?"
        ));
    }
}
