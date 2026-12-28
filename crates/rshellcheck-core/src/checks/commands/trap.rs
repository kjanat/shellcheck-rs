//! `trap`: when its text expands, which signals it gets, and a cleanup that misses the normal exit.
//!
//! SC2064, SC2172, SC2173, SC9002

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::commands::unreachable::is_unreachable;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::checks::registry::Check;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::places::always_runs_in;
use crate::facts::places::always_runs_what_it_holds;
use crate::facts::variables::StackData;
use crate::script::commands::get_command_name;
use crate::script::commands::get_command_name_and_token;
use crate::script::commands::is_flag;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_name;
use crate::script::parser::ParseSpec;
use crate::script::parser::parse_script_as;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use crate::shells::known_commands::DECLARATION_COMMANDS;
use crate::shells::known_variables::BASH_DYNAMIC_VARIABLES;
use std::cell::LazyCell;
use std::collections::HashMap;
use std::collections::HashSet;

// Retain simple parameter identities when a double-quoted action expands at
// trap registration. Unknown substitutions remain unknown, never executable.
fn trap_action(dialect: Dialect, token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        crate::script::names::is_variable_name(dialect, &name).then(|| format!("${{{name}}}"))
    })
}

/// What a `trap` sets for which signals. The action is `None` where it takes the trap away.
fn trap_or_reset(dialect: Dialect, token: &Token) -> Option<(Option<String>, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = trap_action(dialect, args.next()?)?;
    if action == "--" {
        action = trap_action(dialect, args.next()?)?;
    } else if dialect.has(Feature::TrapOptions) && action.len() > 1 && action.starts_with('-') {
        return None;
    }
    let signals: Option<Vec<_>> = args.map(get_literal_string).collect();
    let signals = signals?;
    // `trap EXIT`
    if signals.is_empty() {
        return Some((None, vec![action]));
    }
    let has_an_action = !action.is_empty() && action != "-";
    Some((has_an_action.then_some(action), signals))
}

fn trap(dialect: Dialect, token: &Token) -> Option<(String, Vec<String>)> {
    let (action, signals) = trap_or_reset(dialect, token)?;
    Some((action?, signals))
}

/// Whether a `kill` only passes the signal on to a shell of the script, as `kill -INT $$` does. A
/// handler sends the signal again with it, after it has reset the trap.
///
/// `$BASHPID` is the shell that has the trap. In a subshell `$$` is the shell that runs the script,
/// so the handler stops that one too. It is no cleanup there either: with EXIT added,
/// `kill -TERM $$` stops the whole script each time that the subshell ends. For INT, dash does the
/// same and bash goes on.
///
/// Only the first `-word` names the signal. After it, or after `--`, bash reads `-12345` as the
/// process group 12345.
fn only_passes_the_signal_on(args: &[Token]) -> bool {
    let mut targets = 0;
    let mut signal = false;
    let mut operands = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let text = get_literal_string_ext(arg, &|part| {
            let InnerToken::T_DollarBraced { op, .. } = part else {
                return None;
            };
            Some(format!("${{{}}}", get_literal_string(op)?))
        });
        match text.as_deref() {
            Some("${$}" | "${BASHPID}") => {
                targets += 1;
                operands = true;
            }
            _ if operands => return false,
            Some("--") => operands = true,
            // The signal follows as a word of its own.
            Some("-s" | "-n") => {
                args.next();
                signal = true;
            }
            Some(flag) if !signal && flag.starts_with('-') && !flag.contains('$') => signal = true,
            _ => return false,
        }
    }
    targets > 0
}

/// Whether a `kill` sends no signal: 0, which bash also calls EXIT, only asks whether the process is
/// there, and `-l` lists the names. With more than a process behind it, an option there may name
/// another signal, so that `kill` counts as one that stops something.
fn only_asks(args: &[Token]) -> bool {
    let args: Vec<_> = args.iter().map(get_literal_string).collect();
    let args: Vec<_> = args.iter().map(|arg| arg.as_deref()).collect();
    matches!(
        args[..],
        [Some("-l" | "-L"), ..]
            | [Some("-0" | "-EXIT"), _]
            | [Some("-s" | "-n"), Some("0" | "EXIT"), _]
    )
}

/// The words behind the name of a command, also where that stands behind `command` or `builtin`.
fn arguments<'a>(command: &Token, words: &'a [Token]) -> &'a [Token] {
    let name = get_command_name_and_token(false, command).1.id();
    let at = words.iter().position(|word| word.id() == name);
    words.get(at.unwrap_or(0) + 1..).unwrap_or_default()
}

/// The text of a trap, which the shell of the script reads when the trap runs.
fn parse_action(dialect: Dialect, action: &str) -> Option<Token> {
    let spec = ParseSpec {
        filename: "-".to_string(),
        script: action.to_string(),
        ..ParseSpec::default()
    };
    parse_script_as(&spec, Some(dialect)).output.root
}

/// Whether the shell runs it as one command. With `set -e` each of them can end the script.
fn is_a_command(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_SimpleCommand { .. }
            | InnerToken::T_Arithmetic(_)
            | InnerToken::T_Condition { .. }
    )
}

/// The commands below `root` in order, without those of a function that is only defined there and of what
/// `is_left_out` says.
fn commands_below(root: &Token, is_left_out: impl Fn(&Token) -> bool) -> Vec<&Token> {
    let mut commands = Vec::new();
    let mut pending = vec![root];
    while let Some(t) = pending.pop() {
        if matches!(&*t.inner, InnerToken::T_Function { .. }) || is_left_out(t) {
            continue;
        }
        if is_a_command(t) {
            commands.push(t);
        }
        let from = pending.len();
        t.inner.for_each_child(|child| pending.push(child));
        pending[from..].reverse();
    }
    commands
}

/// Whether a command below `root` stops or removes something, or `is_a_cleanup` says so of its name.
fn cleans_up(root: &Token, is_a_cleanup: &dyn Fn(&str) -> bool) -> bool {
    let cleans = |t: &&Token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return false;
        };
        let name = get_command_name(t);
        let args = arguments(t, words);
        let is_engine = match name.as_deref() {
            Some("rm" | "rmdir") => return true,
            Some("kill") if !only_passes_the_signal_on(args) && !only_asks(args) => return true,
            Some("docker" | "podman") => true,
            Some(name) if is_a_cleanup(name) => return true,
            Some(_) => false,
            None => words.first().is_some_and(|word| {
                let mut variable = false;
                word.visit_preorder(&mut |part| {
                    variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
                });
                variable
            }),
        };
        is_engine
            && args
                .first()
                .and_then(get_literal_string)
                .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"))
    };
    commands_below(root, |_| false).iter().any(cleans)
}

/// A function that is called so cleans up, whatever is in there.
fn is_called_cleanup(name: &str) -> bool {
    name == "cleanup"
}

fn is_exit(signal: &str) -> bool {
    matches!(signal, "EXIT" | "0")
}

/// The functions that clean up, by name.
struct Cleanups {
    /// Those that clean up, in a command of their own or in a function that they call.
    cleaning: HashSet<String>,
    /// Those that set an EXIT trap that cleans up, for the shell that calls them.
    covering: HashSet<String>,
    /// Those that count as empty.
    emptied: HashSet<String>,
}

/// What the functions of the script do about cleanup.
struct Functions {
    as_written: Cleanups,
    /// The same without those that do nothing any more when the script ends, where there are some.
    at_the_end: Option<Cleanups>,
}

impl Functions {
    fn of(params: &Parameters, root: &Token) -> Self {
        let mut definitions = Vec::new();
        let mut pending = vec![root];
        while let Some(t) = pending.pop() {
            if let InnerToken::T_Function { name, body, .. } = &*t.inner {
                definitions.push((name.as_str(), t, body));
            }
            let from = pending.len();
            t.inner.for_each_child(|child| pending.push(child));
            pending[from..].reverse();
        }
        let emptied = emptied_functions(params, root, &definitions);
        let as_written = Cleanups::of(params, &definitions, &HashSet::new());
        let at_the_end =
            (!emptied.is_empty()).then(|| Cleanups::of(params, &definitions, &emptied));
        Self {
            as_written,
            at_the_end,
        }
    }
}

impl Cleanups {
    fn of(
        params: &Parameters,
        definitions: &[(&str, &Token, &Token)],
        emptied: &HashSet<String>,
    ) -> Self {
        let mut definitions = definitions.to_vec();
        definitions.retain(|(name, ..)| !emptied.contains(*name));
        let in_a_subshell = |t: &Token| params.runs_in_a_subshell(t);
        // With those that call one of them, and so on.
        let with_callers =
            |definitions: &[(&str, &Token, &Token)],
             is_one: &dyn Fn(&Token, &HashSet<String>) -> bool| {
                let mut found = HashSet::new();
                loop {
                    let before = found.len();
                    for (name, _, body) in definitions {
                        if !found.contains(*name) && is_one(body, &found) {
                            found.insert((*name).to_string());
                        }
                    }
                    if found.len() == before {
                        return found;
                    }
                }
            };
        let mut found = Self {
            cleaning: with_callers(&definitions, &|body, cleaning| {
                let calls_one = |command: &Token| {
                    get_command_name(command).is_some_and(|name| cleaning.contains(&name))
                        && can_run(params, body, command)
                };
                let is_called_cleanup =
                    |name: &str| is_called_cleanup(name) && !emptied.contains(name);
                cleans_up(body, &is_called_cleanup)
                    || !cleaning.is_empty()
                        && commands_below(body, |_| false).into_iter().any(calls_one)
            }),
            covering: HashSet::new(),
            emptied: emptied.clone(),
        };
        // In `arm() { trap .. EXIT; }; arm() { :; }; arm` no call reaches the first `arm`.
        let is_called = |body: &Token| !is_unreachable(params, body);
        let called: HashSet<&str> = definitions
            .iter()
            .filter_map(|(name, _, body)| is_called(body).then_some(*name))
            .collect();
        definitions.retain(|(name, _, body)| is_called(body) || !called.contains(name));
        found.covering = with_callers(&definitions, &|body, covering| {
            let commands = commands_below(body, in_a_subshell);
            let commands = commands.into_iter().map(Some);
            found.leave_an_exit_trap(params, body, commands, covering)
        });
        found
    }

    /// Whether the commands of `scope` leave an EXIT trap that cleans up, their own or that of a
    /// function in `covering`. `None` stands for what a subshell runs.
    ///
    /// `trap - EXIT` right behind it takes it away. With work in between, the trap was there for
    /// that work, as in `trap .. EXIT; make x; trap - EXIT`.
    fn leave_an_exit_trap<'a>(
        &self,
        params: &Parameters,
        scope: &Token,
        commands: impl Iterator<Item = Option<&'a Token>>,
        covering: &HashSet<String>,
    ) -> bool {
        let is_a_cleanup = |name: &str| {
            !self.emptied.contains(name)
                && (is_called_cleanup(name) || self.cleaning.contains(name))
        };
        let mut has_one = false;
        for command in commands {
            let Some(command) = command else {
                if has_one {
                    return true;
                }
                continue;
            };
            let at_exit = trap_or_reset(params.dialect, command)
                .filter(|(_, signals)| signals.iter().any(|signal| is_exit(signal)));
            if let Some((action, _)) = at_exit {
                let action = action.and_then(|action| parse_action(params.dialect, &action));
                if action.is_some_and(|root| cleans_up(&root, &is_a_cleanup)) {
                    has_one |= can_run(params, scope, command);
                } else if always_runs_in(params, scope, command) {
                    has_one = false;
                }
                continue;
            }
            let name = get_command_name(command);
            if name.as_ref().is_some_and(|name| covering.contains(name))
                && can_run(params, scope, command)
            {
                has_one = true;
            } else if has_one && name.as_deref() != Some("trap") {
                return true;
            }
        }
        has_one
    }
}

/// Whether the shell comes to a command of the function or subshell `scope`, unlike in
/// `return; trap ..`. Nothing is known about a function that no call in the script reaches.
fn can_run(params: &Parameters, scope: &Token, command: &Token) -> bool {
    let start = match &*scope.inner {
        InnerToken::T_Function { body, .. } => body,
        _ => scope,
    };
    !is_unreachable(params, command) || is_unreachable(params, start)
}

/// The functions that the script replaces for good by one that does nothing, as in
/// `finish() { :; }`. A script that calls the function itself has done the work before.
fn emptied_functions(
    params: &Parameters,
    root: &Token,
    definitions: &[(&str, &Token, &Token)],
) -> HashSet<String> {
    let does_nothing = |command: &Token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
            return false;
        };
        words.is_empty()
            || matches!(
                get_command_name(command).as_deref(),
                Some(":" | "true" | "false" | "echo" | "printf" | "return" | "exit" | "local")
            )
    };
    let mut always_run = HashSet::new();
    let mut pending = vec![root];
    while let Some(t) = pending.pop() {
        if matches!(&*t.inner, InnerToken::T_Function { .. }) {
            always_run.insert(t.id());
        } else if always_runs_what_it_holds(t) {
            t.inner.for_each_child(|child| pending.push(child));
        }
    }
    let mut emptied = HashSet::new();
    for (name, function, body) in definitions {
        let is_empty = always_run.contains(&function.id())
            && params.cfg_analysis.is_some()
            && !is_unreachable(params, function)
            && commands_below(body, |_| false)
                .into_iter()
                .all(does_nothing);
        if is_empty {
            emptied.insert((*name).to_string());
        } else {
            emptied.remove(*name);
        }
    }
    // What the script runs, and the functions that it calls.
    let mut pending = vec![root];
    let mut called = HashSet::new();
    while !emptied.is_empty()
        && let Some(t) = pending.pop()
    {
        for name in commands_below(t, |_| false)
            .into_iter()
            .filter_map(get_command_name)
        {
            emptied.remove(&name);
            let bodies = definitions
                .iter()
                .filter(|(function, ..)| *function == name);
            let bodies: Vec<_> = bodies.map(|(_, _, body)| *body).collect();
            if called.insert(name) {
                pending.extend(bodies);
            }
        }
    }
    emptied
}

/// Whether `signal` is INT, TERM or HUP, by name or by number.
fn ends_the_shell(signal: &str) -> bool {
    matches!(
        signal,
        "INT" | "SIGINT" | "2" | "TERM" | "SIGTERM" | "15" | "HUP" | "SIGHUP" | "1"
    )
}

/// A `trap` with an action.
struct Trap<'a> {
    token: &'a Token,
    action: String,
    signals: Vec<String>,
}

/// An execution scope that the walk is collecting: a shell of its own or a function. It holds
/// the traps found so far and the tokens still to visit, with the last token first.
struct Scope<'a> {
    root: &'a Token,
    traps: Vec<Trap<'a>>,
    /// The simple commands so far, and `None` for what a subshell runs.
    commands: Vec<Option<&'a Token>>,
    pending: Vec<&'a Token>,
    /// The signal traps of the scopes in here that found no cleanup at exit there.
    from_inside: Vec<&'a Token>,
}

impl<'a> Scope<'a> {
    fn new(root: &'a Token) -> Self {
        let mut pending = Vec::new();
        root.inner.for_each_child(|c| pending.push(c));
        pending.reverse();
        Self {
            root,
            traps: Vec::new(),
            commands: Vec::new(),
            pending,
            from_inside: Vec::new(),
        }
    }
}

impl Functions {
    /// Whether the commands of a scope leave an EXIT trap that cleans up.
    fn clean_up_at_exit(
        &self,
        params: &Parameters,
        scope: &Token,
        commands: &[Option<&Token>],
    ) -> bool {
        let cleanups = if scope.id() == params.root.id() {
            self.at_the_end.as_ref().unwrap_or(&self.as_written)
        } else {
            &self.as_written
        };
        cleanups.leave_an_exit_trap(params, scope, commands.iter().copied(), &cleanups.covering)
    }
}

/// SC9002: a trap that cleans up on a signal, where no trap of that shell cleans up at `EXIT`.
pub fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    let functions = LazyCell::new(|| Functions::of(params, root));
    // The walk reports a nested scope as soon as it finishes collecting it,
    // before the scope around it.
    let mut scopes = vec![Scope::new(root)];
    while let Some(scope) = scopes.last_mut() {
        if let Some(token) = scope.pending.pop() {
            // A trap in a subshell cannot establish an EXIT handler in the shell around it. One in
            // a function does so only when the function is called.
            if matches!(&*token.inner, InnerToken::T_Function { .. })
                || params.runs_in_a_subshell(token)
            {
                if !matches!(&*token.inner, InnerToken::T_Function { .. }) {
                    scope.commands.push(None);
                }
                scopes.push(Scope::new(token));
                continue;
            }
            if is_a_command(token) {
                scope.commands.push(Some(token));
            }
            if let Some((action, signals)) = trap(params.dialect, token) {
                scope.traps.push(Trap {
                    token,
                    action,
                    signals,
                });
            }
            let first = scope.pending.len();
            token.inner.for_each_child(|c| scope.pending.push(c));
            scope.pending[first..].reverse();
            continue;
        }
        let Some(Scope {
            root,
            traps,
            commands,
            from_inside,
            ..
        }) = scopes.pop()
        else {
            break;
        };
        let is_function = matches!(&*root.inner, InnerToken::T_Function { .. });
        // Parsed once, and only when asked.
        let cleans_up_at_exit =
            LazyCell::new(|| functions.clean_up_at_exit(params, root, &commands));
        let mut uncovered = from_inside;
        for trap in &traps {
            // RETURN and ERR are no signals: the trap also runs when a function returns or a
            // command fails. Outside a function a RETURN trap only runs in a sourced file, and
            // a function does not run the RETURN trap that a subshell in it sets.
            let no_signal = |s: &String| is_exit(s) || s == "ERR" || (is_function && s == "RETURN");
            let signals = &trap.signals;
            if signals.iter().any(no_signal) || !signals.iter().any(|s| ends_the_shell(s)) {
                continue;
            }
            if parse_action(params.dialect, &trap.action)
                .is_some_and(|root| cleans_up(&root, &is_called_cleanup))
            {
                uncovered.push(trap.token);
            }
        }
        if uncovered.is_empty() || *cleans_up_at_exit {
            continue;
        }
        // A function runs in the shell that calls it. The shell around a pipeline or a background
        // command runs its own EXIT trap later. `( )` and `$( )` need one of their own.
        let on_its_own = matches!(
            &*root.inner,
            InnerToken::T_Subshell(_)
                | InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_)
        );
        if !on_its_own && let Some(outer) = scopes.last_mut() {
            outer.from_inside.extend(uncovered);
            continue;
        }
        for token in uncovered {
            warn(
                out,
                token.id(),
                9002,
                "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.",
            );
        }
    }
}

// Suppress only plain variable expansions whose lifetime is visibly stable.
// Unknown shell execution and scopes fail closed: this is not a general proof
// about arbitrary eval/source/function code or asynchronously installed traps.
fn stable_trap_variables(params: &Parameters, trap: &Token, action: &Token) -> HashSet<String> {
    let Some((trap_start, _)) = params.token_positions.get(&trap.id()) else {
        return HashSet::new();
    };
    if get_path(params, trap).iter().any(|t| {
        matches!(
            t.inner(),
            InnerToken::T_Function { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_ForArithmetic { .. }
                | InnerToken::T_WhileExpression { .. }
                | InnerToken::T_UntilExpression { .. }
                | InnerToken::T_SelectIn { .. }
                | InnerToken::T_Subshell(_)
                | InnerToken::T_Backgrounded(_)
                | InnerToken::T_KshCoprocess(_)
        )
    }) {
        return HashSet::new();
    }
    let mut assigned = HashSet::new();
    let mut changed = HashSet::new();
    let mut commands: HashMap<String, Vec<String>> = HashMap::new();
    for event in &params.variable_flow {
        if let StackData::Assignment(_, token, name, _) = event {
            let before = params
                .token_positions
                .get(&token.id())
                .is_some_and(|(_, end)| end.file == trap_start.file && end <= trap_start);
            if before {
                assigned.insert(name.clone());
            } else {
                changed.insert(name.clone());
            }
            let value = match token.inner() {
                InnerToken::T_Assignment { value, .. } => get_literal_string(value),
                _ => None,
            };
            commands
                .entry(name.clone())
                .or_default()
                .push(value.unwrap_or_default());
        }
    }
    params.root.visit_preorder(&mut |t| {
        if let InnerToken::T_Assignment { var, .. } = t.inner()
            && params
                .token_positions
                .get(&t.id())
                .is_none_or(|(_, end)| end > trap_start)
        {
            changed.insert(var.clone());
        }
    });
    assigned.retain(|n| {
        !changed.contains(n)
            && !n.starts_with("BASH")
            && !BASH_DYNAMIC_VARIABLES.contains(&n.as_str())
            && !matches!(
                n.as_str(),
                "LINENO"
                    | "_"
                    | "REPLY"
                    | "OPTIND"
                    | "OPTARG"
                    | "PIPESTATUS"
                    | "PWD"
                    | "OLDPWD"
                    | "DIRSTACK"
                    | "FUNCNAME"
                    | "GROUPS"
                    | "SHELLOPTS"
            )
    });
    if trap_execution_is_visible(params, trap, action, &assigned, &commands) {
        assigned
    } else {
        HashSet::new()
    }
}

fn trap_execution_is_visible(
    params: &Parameters,
    trap: &Token,
    action: &Token,
    assigned: &HashSet<String>,
    commands: &HashMap<String, Vec<String>>,
) -> bool {
    let action = get_literal_string_ext(action, &|t| {
        let InnerToken::T_DollarBraced { op, .. } = t else {
            return None;
        };
        let name = get_literal_string(op)?;
        is_variable_name(params.dialect, &name).then(|| format!("${{{name}}}"))
    });
    let Some(action) = action else {
        return false;
    };
    let parsed = crate::script::parser::parse_script_as(
        &crate::script::parser::ParseSpec {
            filename: "-".to_string(),
            script: action,
            ..crate::script::parser::ParseSpec::default()
        },
        Some(params.dialect),
    );
    let Some(action_root) = parsed.output.root else {
        return false;
    };
    let safe_command = |name: &str, words: &[Token]| {
        match name {
            name if DECLARATION_COMMANDS.contains(&name) => false,
            "eval" | "." | "source" | "unset" | "getopts" | "let" | "builtin" | "enable"
            | "alias" | "unalias" | "trap" | "mapfile" | "readarray" | "wait" | "bind" => false,
            "read" => words.len() == 1, // only the excluded implicit REPLY
            "command" => words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|s| matches!(s.as_str(), "-v" | "-V")),
            "printf" => words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|s| !s.starts_with('-')),
            _ => !name.is_empty(),
        }
    };
    let mut opaque = false;
    for (root, in_action) in [(&params.root, false), (&action_root, true)] {
        root.visit_preorder(&mut |t| {
            if t.id() == trap.id() && !in_action {
                return;
            }
            match t.inner() {
                InnerToken::T_Function { .. } | InnerToken::T_SourceCommand { .. } => opaque = true,
                InnerToken::T_Assignment { var, .. } if var == "IFS" => opaque = true,
                InnerToken::T_DollarBraced { op, .. } if in_action => {
                    opaque |= !get_literal_string(op)
                        .is_some_and(|name| is_variable_name(params.dialect, &name));
                }
                InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                    if let Some(name) = get_literal_string(&words[0]) {
                        opaque |= !safe_command(&name, words);
                    } else {
                        // An engine selected from literal alternatives is still
                        // resolvable; an arbitrary variable command may be eval.
                        let name = get_literal_string_ext(&words[0], &|part| {
                            let InnerToken::T_DollarBraced { op, .. } = part else {
                                return None;
                            };
                            get_literal_string(op).filter(|n| assigned.contains(n))
                        });
                        opaque |= !name.and_then(|n| commands.get(&n)).is_some_and(|values| {
                            !values.is_empty()
                                && values.iter().all(|v| {
                                    v.chars()
                                        .all(|c| c.is_ascii_alphanumeric() || "_-/.".contains(c))
                                        && safe_command(v, words)
                                })
                        });
                    }
                }
                // Trap actions must not change state themselves.
                InnerToken::T_Assignment { .. }
                | InnerToken::TA_Assignment { .. }
                | InnerToken::TA_Unary { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_SelectIn { .. }
                    if in_action =>
                {
                    opaque = true;
                }
                _ => {}
            }
        });
    }
    !opaque
}

fn trap_quote_expansions<'a>(params: &Parameters, t: &'a Token) -> Vec<(&'a Token, bool)> {
    let Some(words) = simple_command_words(t) else {
        return Vec::new();
    };
    let Some(arg) = words.get(1) else {
        return Vec::new();
    };
    // checkTrap (T_NormalWord _ [T_DoubleQuoted _ rs])
    let InnerToken::T_NormalWord(parts) = &*arg.inner else {
        return Vec::new();
    };
    if parts.len() != 1 {
        return Vec::new();
    }
    let InnerToken::T_DoubleQuoted(rs) = &*parts[0].inner else {
        return Vec::new();
    };
    let stable = stable_trap_variables(params, t, arg);
    rs.iter()
        .filter(|r| match &*r.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarArithmetic(_) => true,
            InnerToken::T_DollarBraced { op, .. } => {
                let name = oversimplify_concat(op);
                !(crate::script::names::is_variable_name(params.dialect, &name)
                    && is_readonly(params, r.id(), &name))
            }
            _ => false,
        })
        .map(|r| {
            let withheld = matches!(r.inner(), InnerToken::T_DollarBraced { op, .. }
                if get_literal_string(op).is_some_and(|name| stable.contains(&name)));
            (r, withheld)
        })
        .collect()
}

// A readonly variable can never change value, so it doesn't matter
// whether it's expanded now or when the trap runs.
fn is_readonly(params: &Parameters, id: Id, name: &str) -> bool {
    params
        .cfg_analysis
        .as_ref()
        .and_then(|cfga| cfga.get_incoming_state(id))
        .and_then(|state| state.variable_must_be_declared_readonly(name))
        .unwrap_or(false)
}

pub fn check_trap_quotes() -> CommandCheck {
    trap_quotes(false)
}

/// SC2064 for the variables in the actions of all traps: those that can change until the trap runs, or
/// the `stable` ones.
pub fn variables_in_traps(params: &Parameters, stable: bool, out: &mut Out) {
    let check = trap_quotes(stable);
    params
        .root
        .visit_preorder(&mut |t| check.run(params, t, out));
}

fn trap_quotes(stable: bool) -> CommandCheck {
    CommandCheck::new(Exactly("trap"), move |params, t, out| {
        for (expansion, is_stable) in trap_quote_expansions(params, t) {
            if is_stable == stable {
                warn(
                    out,
                    expansion.id(),
                    2064,
                    "Use single quotes, otherwise this expands now rather than when signalled.",
                );
            }
        }
    })
}

pub fn check_nonportable_signals() -> CommandCheck {
    CommandCheck::new(Exactly("trap"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = word_args(words);
        match args.split_first() {
            Some((first, rest)) if !is_flag(first) => {
                for param in rest {
                    trap_check(param, out);
                }
            }
            _ => {}
        }
    })
}

fn trap_check(param: &Token, out: &mut Out) {
    let Some(str) = get_literal_string(param) else {
        return;
    };
    let id = param.id();
    // checkNumeric
    if !str.is_empty()
        && str.chars().all(|c| c.is_ascii_digit())
        && str != "0"
        && !matches!(str.as_str(), "1" | "2" | "3" | "6" | "9" | "14" | "15")
    {
        warn(
            out,
            id,
            2172,
            "Trapping signals by number is not well defined. Prefer signal names.",
        );
    }
    // checkUntrappable
    let lower = str.to_lowercase();
    if matches!(
        lower.as_str(),
        "kill" | "9" | "sigkill" | "stop" | "sigstop"
    ) {
        err(out, id, 2173, "SIGKILL/SIGSTOP can not be trapped.");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_nonportable_signals;
    use super::check_trap_quotes;
    use crate::check_script;
    use crate::interface::CheckSpec;
    use crate::test_support::codes_in_bash;
    use crate::test_support::emits;

    #[test]
    fn a_function_covers_the_exit_only_where_a_call_reaches_it() {
        const ARM: &str = "arm() { trap 'rm -f \"$tmp\"' EXIT; }";
        const EMPTY: &str = "arm() { :; }";
        const INT: &str = "trap 'rm -f \"$tmp\"' INT";
        const EXIT: &str = "trap 'rm -f \"$tmp\"' EXIT";
        for (script, expected) in [
            (format!("{ARM}; {EMPTY}; {INT}; arm"), true),
            (format!("{ARM}; {EMPTY}; f() {{ arm; }}; {INT}; f"), true),
            (format!("{ARM}; {INT}; arm"), false),
            (format!("{EMPTY}; {ARM}; {INT}; arm"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}; arm"), false),
            (format!("{ARM}; if a; then {EMPTY}; fi; {INT}; arm"), false),
            // A command behind a `return` or an `exit` does not run.
            (format!("arm() {{ return; {EXIT}; }}; {INT}; arm"), true),
            (
                format!("arm() {{ a && return; {EXIT}; }}; {INT}; arm"),
                false,
            ),
            (format!("{ARM}; f() {{ return; arm; }}; {INT}; f"), true),
            (format!("{INT}; exit; {EXIT}"), true),
            (format!("{ARM}; {INT}; exit; arm"), true),
            (format!("{INT}; f() {{ {EXIT}; }}; \"$1\""), true),
            (format!("f() {{ {INT}; {EXIT}; }}; \"$1\""), false),
            // The trap is gone before there is any work.
            (format!("{ARM}; {INT}; arm; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap 0"), true),
            (format!("{INT}; {EXIT}; trap 'echo a' EXIT"), true),
            (
                format!("arm() {{ {EXIT}; trap '' EXIT; }}; {INT}; arm"),
                true,
            ),
            (format!("{INT}; {EXIT}; trap - INT"), false),
            (format!("{INT}; {EXIT}; make; trap - EXIT"), false),
            (format!("{INT}; {EXIT}; (make); trap - EXIT"), false),
            (format!("{INT}; {EXIT}; a && trap - EXIT"), false),
            (format!("{INT}; {EXIT}; trap - EXIT; {EXIT}"), false),
            // What the EXIT trap calls does nothing any more.
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; a() {{ :; }}; trap b EXIT; {INT}"),
                true,
            ),
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; trap b EXIT; {INT}"),
                false,
            ),
        ] {
            assert_eq!(codes_in_bash(&script).contains(&9002), expected, "{script}");
        }
    }

    #[test]
    fn issue_4_expanded_container_cleanup_is_detected_by_default() {
        // kjanat/zed-editor@65953ede7e, script/mitm-proxy.sh:19.
        let script = r#"#!/usr/bin/env bash
    set -euo pipefail
    ENGINE=docker
    CONTAINER_ID=container
    trap "${ENGINE} stop \"$CONTAINER_ID\" 1> /dev/null || true; exit 1" SIGINT
    read
    http_proxy=http://localhost:9876 cargo run
    ${ENGINE} stop "${CONTAINER_ID}" 2>/dev/null || true
    "#;
        assert!(codes_in_bash(script).contains(&9002));
        let covered = script.replace("SIGINT", "EXIT SIGINT");
        assert!(!codes_in_bash(&covered).contains(&9002));
    }

    #[test]
    fn signal_cleanup_needs_exit_coverage_in_the_same_scope() {
        for script in [
            "trap 'docker stop \"$id\"' INT",
            "trap '\"$ENGINE\" stop \"$CONTAINER_ID\"' SIGINT",
            r#"ENGINE=docker; CONTAINER_ID=abc; trap "$ENGINE stop $CONTAINER_ID" SIGINT"#,
            "trap -- 'rm -f \"$tmp\"' 2 15",
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "trap 'cleanup' INT; (trap 'cleanup' EXIT)",
            "(trap 'cleanup' INT); trap 'cleanup' EXIT",
            "f() { (trap 'cleanup' INT); }; trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'echo done' EXIT",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'docker stop \"$id\"' EXIT INT",
            "trap 'cleanup' 0 2",
            "trap 'cleanup' INT; trap 'cleanup' EXIT",
            "trap 'echo interrupted' INT",
            "trap '' INT",
            "trap - INT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        assert!(codes_in_bash("trap 'cleanup' INT").contains(&9002));
        assert!(!codes_in_bash("# shellcheck disable=9002\ntrap 'cleanup' INT").contains(&9002));
    }

    /// ksh93 runs the `rm` in the first trap. dash, mksh and yash refuse the text, and run nothing.
    #[test]
    fn a_trap_with_nothing_to_negate_cleans_up_where_the_shell_takes_it() {
        let warns = |shell: &str| {
            let script = format!("#!/bin/{shell}\ntrap '!; rm -f \"$tmp\"' INT\n");
            let spec = CheckSpec {
                script,
                ..CheckSpec::default()
            };
            let comments = check_script(&spec).comments;
            comments.iter().any(|c| c.comment.code == 9002)
        };
        assert!(warns("bash"));
        assert!(warns("ksh"));
        for shell in ["dash", "mksh", "yash"] {
            assert!(!warns(shell), "{shell}");
        }
    }

    /// Bash removes the file at a normal exit in the first three, when `f` returns in the fourth
    /// and when a command fails in the fifth. The last two handlers send the signal again and
    /// stop nothing.
    #[test]
    fn a_trap_that_is_not_the_only_cleanup_is_left_alone() {
        for script in [
            "trap 'rm -f \"$tmp\"' EXIT; trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap cleanup EXIT; trap 'cleanup; exit 130' INT TERM",
            "trap 'rm -f \"$tmp\"' EXIT; trap 'kill \"$child\"; exit 1' INT TERM",
            "f() { trap 'rm -f \"$tmp\"; trap - RETURN' RETURN INT TERM; }",
            "trap 'rm -f \"$tmp\"' ERR INT",
            "trap 'echo INT >&2; trap - INT; kill -INT $BASHPID' INT",
            "trap 'trap - INT; kill -s INT \"$$\"' INT",
            "trap 'trap - INT; kill -INT -- $$' INT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap 'kill \"$child\"' INT",
            "trap 'kill -- -$$' INT",
            "trap 'kill -INT $$ \"$child\"' INT",
            "trap 'kill 0' INT",
            "trap 'kill -TERM -- -12345 $$' INT",
            "trap 'kill -TERM -12345 $$' INT",
            "trap 'kill -s TERM -12345 $$' INT",
            "trap 'kill -INT $$' EXIT; trap 'rm -f \"$tmp\"' INT",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
    }

    /// A function runs in the shell that calls it. Bash and dash remove the file at a normal
    /// exit in the first list, whether `f` is called or not. In the second list the EXIT trap
    /// is only set when `f` is called, so bash leaves the file without the call.
    #[test]
    fn an_exit_trap_around_a_function_covers_the_traps_it_sets() {
        for script in [
            "f() { trap 'rm -f \"$tmp\"; exit 130' INT; }; trap 'rm -f \"$tmp\"' EXIT; f",
            "f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT",
            "trap 'cleanup' EXIT; f() { g() { trap 'cleanup' TERM; }; }",
            "(f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT)",
            // This only shows the trap.
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap -p EXIT",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }; g() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }",
            "(f() { trap 'cleanup' INT; }); trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap - EXIT",
        ] {
            assert_eq!(
                codes_in_bash(script).iter().filter(|&&c| c == 9002).count(),
                1,
                "{script}"
            );
        }
    }

    /// Bash leaves the file at a normal exit: a RETURN trap outside a function runs when a
    /// sourced file ends, and not when a script does.
    #[test]
    fn a_return_trap_outside_a_function_is_no_cleanup_at_exit() {
        assert!(codes_in_bash("trap 'rm -f \"$tmp\"' RETURN INT TERM").contains(&9002));
        assert!(!codes_in_bash("f() { trap 'rm -f \"$tmp\"' RETURN INT TERM; }").contains(&9002));
    }

    /// Bash leaves the file in the first list: the RETURN trap of a subshell does not run when
    /// that ends, nor when the function around it returns. It removes the file in the second
    /// list, where the shell of a function that returns has the trap. With `lastpipe` that is
    /// so for the last part of a pipeline.
    #[test]
    fn a_return_trap_in_a_subshell_of_a_function_is_no_cleanup_at_exit() {
        for script in [
            "f() { (trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { x=$(trap 'rm -f \"$tmp\"' RETURN INT; echo x); }; f",
            "f() { x=`trap 'rm -f \"$tmp\"' RETURN INT; echo x`; }; f",
            "f() ( trap 'rm -f \"$tmp\"' RETURN INT ); f",
            "f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } |& cat; }; f",
            "f() { echo a | while read -r l; do trap 'rm -f \"$tmp\"' RETURN INT; done; }; f",
            "shopt -s lastpipe; f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } & wait; }; f",
            "f() { cat < <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { cat <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { true > >(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { coproc { trap 'rm -f \"$tmp\"' RETURN INT; }; wait; }; f",
        ] {
            assert!(codes_in_bash(script).contains(&9002), "{script}");
        }
        for script in [
            "f() { (g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g); }; f",
            "f() { if true; then { trap 'rm -f \"$tmp\"' RETURN INT; }; fi; }; f",
            "f() { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; true | g; }; f",
            "f() { true | { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g; }; }; f",
            "shopt -s lastpipe; f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
        ] {
            assert!(!codes_in_bash(script).contains(&9002), "{script}");
        }
    }

    fn assert_9002(warned: &[&str], silent: &[&str]) {
        let count = |script| codes_in_bash(script).iter().filter(|&&c| c == 9002).count();
        for script in warned {
            assert_eq!(count(script), 1, "{script}");
        }
        for script in silent {
            assert_eq!(count(script), 0, "{script}");
        }
    }

    /// Bash leaves the file at a normal exit in the first list. In the second one the signal traps clean
    /// nothing up, or the last trap may stop the process.
    #[test]
    fn a_kill_that_sends_no_signal_is_no_cleanup() {
        for probe in [
            "kill -0 \"$pid\"",
            "kill -0 $pid",
            "kill -s 0 \"$pid\"",
            "kill -n 0 \"$pid\"",
            "kill -EXIT \"$pid\"",
            "kill -l",
            "command kill -0 \"$pid\"",
        ] {
            assert_9002(
                &[&format!(
                    "trap 'rm -f \"$tmp\"' INT; trap '{probe}' EXIT; work"
                )],
                &[&format!("trap '{probe}' INT; work")],
            );
        }
        assert_9002(
            &["trap 'command kill \"$pid\"' INT"],
            &[
                "trap 'command kill -INT $$' INT",
                "trap 'rm -f \"$tmp\"' INT; trap 'kill -0 \"$pid\" && kill \"$pid\"' EXIT; work",
                "trap 'kill \"$pid\"' INT; trap 'kill -0 -s TERM \"$pid\"' EXIT; work",
                "flags='-s TERM'; trap 'kill \"$pid\"' INT; trap 'kill -0 $flags \"$pid\"' EXIT; work",
            ],
        );
    }

    /// Each of these removes the file at a normal exit in bash, whatever becomes of `end` elsewhere.
    #[test]
    fn a_function_that_cleans_up_counts_wherever_the_script_changes_it() {
        let traps = "end() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; trap end EXIT";
        for rest in [
            "busybox unset -f end; work",
            "trap 'exit 1' debug; unset -f end",
            "(unset -f end); work",
            "work; exit; end() { :; }",
        ] {
            assert_9002(&[], &[&format!("{traps}; {rest}")]);
        }
    }

    /// With `rm -f "$tmp"` as the cleanup, bash leaves the file at a normal exit in the first list:
    /// the EXIT trap belongs to another shell than the signal trap, and runs when that one ends.
    /// Where both shells run at once, the file only goes when it is there by then. Bash removes it
    /// in the second list. Dash does the same for the shapes that it reads.
    #[test]
    fn an_exit_trap_belongs_to_the_shell_that_sets_it() {
        assert_9002(
            &[
                "trap 'rm -f \"$tmp\"' INT; trap 'rm -f -- \"$tmp\"' EXIT | cat; touch \"$tmp\"",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "trap 'cleanup' INT; { trap 'cleanup' EXIT; } |& cat; work",
                "trap 'cleanup' INT; trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | while read -r _; do trap 'cleanup' EXIT; done; work",
                "trap 'cleanup' INT; cat < <(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; true > >(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; coproc { trap 'cleanup' EXIT; }; wait; work",
                "trap 'cleanup' INT; (trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=$(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=`trap 'cleanup' EXIT`; work",
                "{ trap 'cleanup' INT; work; } | { trap 'cleanup' EXIT; }",
                "{ trap 'cleanup' EXIT; } | { trap 'cleanup' INT; work; }",
                "{ trap 'rm -f \"$tmp\"' EXIT; } | { trap 'rm -f \"$tmp\"' INT; work; }",
                "{ trap 'cleanup' EXIT; } & { trap 'cleanup' INT; work; } & wait",
                "{ trap 'cleanup' INT; { trap 'cleanup' EXIT; } | cat; work; } & wait",
                "f() { trap 'cleanup' INT; trap 'cleanup' EXIT | cat; work; }; f",
                "shopt -s lastpipe; trap 'cleanup' INT; trap 'cleanup' EXIT | true; work",
            ],
            &[
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat",
                "true | { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }",
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } & wait",
                "cat < <(trap 'cleanup' INT; trap 'cleanup' EXIT; work)",
                "coproc { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }; wait",
                "{ { trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat; } & wait",
                "shopt -s lastpipe; trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "shopt -s lastpipe; { trap 'cleanup' INT; true | trap 'cleanup' EXIT; work; } & wait",
            ],
        );
    }

    /// The shell around a pipeline part, a background command, a coprocess, a process substitution
    /// or a function runs its own EXIT trap when it ends. With `rm -f "$tmp"` as the cleanup, bash
    /// and dash remove the file then. So the check looks for an EXIT trap there too. `( )` and
    /// `$( )` need one of their own.
    #[test]
    fn an_exit_trap_covers_the_pipelines_and_background_commands_below_it() {
        for below in [
            "{ trap 'cleanup' INT; work; } | cat",
            "true | { trap 'cleanup' INT; work; }",
            "{ trap 'cleanup' INT; work; } & wait",
            "cat < <(trap 'cleanup' INT; work)",
            "coproc { trap 'cleanup' INT; work; }; wait",
            "{ { trap 'cleanup' INT; work; } | cat; } & wait",
            "f() { { trap 'cleanup' INT; } & wait; }",
            "f() { trap 'cleanup' INT; }; f | cat",
            "{ f() { trap 'cleanup' INT; }; f; } | cat",
        ] {
            assert_9002(
                &[below, &format!("trap 'echo done' EXIT; {below}")],
                &[
                    &format!("{below}; trap 'cleanup' EXIT"),
                    &format!("trap 'rm -f \"$tmp\"' EXIT; {below}"),
                    &format!("(trap 'cleanup' EXIT; {below})"),
                    &format!("g() {{ trap 'cleanup' EXIT; {below}; }}; g"),
                ],
            );
        }
    }

    /// Bash and dash remove the file at a normal exit in the second list, where the function that the
    /// EXIT trap calls does it. They leave it in the first list.
    #[test]
    fn an_exit_trap_may_clean_up_in_a_function_with_any_name() {
        assert_9002(
            &[
                "finish() { echo \"rm $tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { kill -INT $$; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap 'echo finish' EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT | cat; trap 'rm -f \"$tmp\"' INT",
                // This only defines the function that would remove the file.
                "finish() { inner() { rm -f \"$tmp\"; }; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "trap 'finish() { rm -f \"$tmp\"; }' EXIT; trap 'rm -f \"$tmp\"' INT",
            ],
            &[
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"; exit 1' INT",
                "on_exit() { status=$?; cleanup; exit $status; }; trap 'on_exit 1' 0; trap 'cleanup' INT",
                "main() { trap finish EXIT; trap 'rm -f \"$tmp\"' INT; work; }; finish() { if [ \"$tmp\" ]; then rm -f \"$tmp\"; fi; }; main",
                "function finish { rm -f \"$tmp\"; }; trap finish EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                // The name says nothing in a trap for a signal.
                "finish() { rm -f \"$tmp\"; }; trap finish INT",
            ],
        );
    }

    /// Bash and dash leave the file in the first list, and remove it at a normal end in the second.
    #[test]
    fn an_exit_trap_calls_the_function_that_is_there_at_the_end() {
        const BEFORE: &str = "finish() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; \
            trap finish EXIT";
        assert_9002(
            &[
                &format!("{BEFORE}; finish() {{ :; }}; work"),
                &format!("{BEFORE}; {{ finish() {{ echo done; }}; }}; work"),
                &format!("{BEFORE}; if [ \"$1\" ]; then exit 1; fi; finish() {{ :; }}; work"),
                "cleanup() { rm \"$tmp\"; }; cleanup() { :; }; trap 'rm \"$tmp\"' INT; trap cleanup EXIT",
            ],
            &[
                &format!("{BEFORE}; work"),
                &format!("{BEFORE}; work; exit; finish() {{ :; }}"),
                &format!("{BEFORE}; work; finish; finish() {{ :; }}"),
                &format!("{BEFORE}; if [ \"$1\" ]; then finish() {{ :; }}; fi; work"),
                &format!("{BEFORE}; keep() {{ finish() {{ :; }}; }}; work"),
                &format!("{BEFORE}; (finish() {{ :; }}); work"),
                &format!("{BEFORE}; finish() {{ :; }}; finish() {{ rm -f \"$tmp\"; }}; work"),
                &format!("{BEFORE}; finish() {{ umount \"$tmp\"; }}; work"),
                &format!("({BEFORE}; work); finish() {{ :; }}"),
            ],
        );
    }

    /// Bash and dash remove the file at a normal end in the second list, and leave it in the first.
    #[test]
    fn a_function_can_set_the_exit_trap_and_another_one_can_clean_up() {
        const INIT: &str = "init() { trap 'rm -f \"$tmp\"' EXIT; }";
        const ON_INT: &str = "trap 'rm -f \"$tmp\"; exit 1' INT";
        assert_9002(
            &[
                &format!("{INIT}; {ON_INT}; work"),
                &format!("{INIT}; (init); {ON_INT}; work"),
                &format!("{INIT}; init | cat; {ON_INT}; work"),
                &format!("init() (trap 'rm -f \"$tmp\"' EXIT); init; {ON_INT}; work"),
                &format!("init() {{ trap 'echo done' EXIT; }}; init; {ON_INT}; work"),
            ],
            &[
                &format!("{INIT}; init; {ON_INT}; work"),
                &format!("{ON_INT}; {INIT}; init; work"),
                &format!("main() {{ init; {ON_INT}; work; }}; {INIT}; main"),
                &format!("{INIT}; start() {{ init; }}; start; {ON_INT}; work"),
                &format!("{INIT}; (init; {ON_INT}; work)"),
                &format!(
                    "remove() {{ rm -f \"$tmp\"; }}; finish() {{ remove; }}; trap finish EXIT; {ON_INT}"
                ),
            ],
        );
    }

    /// The last part of a pipeline runs in a child above `shopt -s lastpipe`, and with `set -m`.
    #[test]
    fn an_exit_trap_at_the_end_of_a_pipeline_needs_lastpipe_to_work_there() {
        const TRAPS: &str = "trap 'rm -f \"$1\"' INT; : | trap 'rm -f \"$1\"' EXIT; touch \"$1\"";
        assert_9002(
            &[
                &format!("{TRAPS}; shopt -s lastpipe"),
                &format!("shopt -s lastpipe; set -m; {TRAPS}"),
            ],
            &[&format!("shopt -s lastpipe; {TRAPS}")],
        );
    }

    /// In a subshell `$$` is the shell that runs the script and `$BASHPID` is the subshell. Bash
    /// stops the script when a handler with `kill -TERM $$` gets the signal, and only the subshell
    /// for `$BASHPID`. With EXIT added to the trap, it does the same at every normal end. Neither
    /// handler is a cleanup that misses EXIT.
    #[test]
    fn a_handler_that_passes_the_signal_on_is_no_cleanup_in_a_subshell() {
        for target in ["$$", "$BASHPID"] {
            for action in [
                format!("trap 'kill -TERM {target}' INT"),
                format!("trap 'trap - INT; kill -INT {target}' INT"),
            ] {
                assert_9002(
                    &[],
                    &[
                        &format!("{action}; work"),
                        &format!("({action}; work)"),
                        &format!("x=$({action}; work)"),
                        &format!("{{ {action}; work; }} | cat"),
                        &format!("true | {{ {action}; work; }}"),
                        &format!("{{ {action}; work; }} & wait"),
                        &format!("cat < <({action}; work)"),
                        &format!("coproc {{ {action}; work; }}; wait"),
                        &format!("shopt -s lastpipe; true | {{ {action}; work; }}"),
                    ],
                );
            }
            assert_9002(
                &[&format!(
                    "(trap 'rm -f \"$tmp\"; trap - INT; kill -INT {target}' INT; work)"
                )],
                &[],
            );
        }
    }

    #[test]
    fn stable_trap_values_need_no_delayed_expansion_advice() {
        for script in [
            r#"value=old; trap "echo $value" EXIT"#,
            r#"if true; then ENGINE=docker; else ENGINE=podman; fi
    CONTAINER_ID="$($ENGINE run image)"
    trap "${ENGINE} stop \"$CONTAINER_ID\"; exit 1" INT
    read
    cargo run
    $ENGINE stop "$CONTAINER_ID""#,
        ] {
            assert!(!emits(check_trap_quotes(), script), "{script}");
        }
        for script in [
            r#"value=old; trap "echo $value" EXIT; value=new"#,
            r#"value=old; trap "echo $value" EXIT; value=new sleep 1"#,
            r#"value=old; trap "echo $value" EXIT; eval "$code""#,
            r#"value=old; trap "echo $value" EXIT; source config"#,
            r#"value=old; trap "echo $value" EXIT; read value"#,
            r#"value=old; trap "echo $value" EXIT; printf -v value new"#,
            r#"value=old; trap "echo $value" EXIT; fn() { value=new; }; fn"#,
            r#"f() { local value=old; trap "echo $value" EXIT; }; f"#,
            r#"for value in a b; do trap "echo $value" EXIT; done"#,
            r#"RANDOM=1; trap "echo $RANDOM" EXIT"#,
            r#"value=old; trap "value=new; echo $value" EXIT"#,
            r#"value=old; trap "echo $value" EXIT; $unknown"#,
            r#"cmd='read -r'; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"IFS=a; cmd=aread; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"value=old; trap "echo $value" EXIT; mapfile value"#,
            r#"PWD=/tmp; trap "echo $PWD" EXIT; cd /"#,
            r#"value=old; trap "echo $value; echo \${value:=new}" EXIT"#,
            r#"value=old; trap "echo $(date) $value" EXIT"#,
        ] {
            assert!(emits(check_trap_quotes(), script), "{script}");
        }
    }

    #[test]
    fn prop_checkTrapQuotes1() {
        assert!(emits(check_trap_quotes(), "trap \"echo $num\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes1a() {
        assert!(emits(check_trap_quotes(), "trap \"echo `ls`\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes2() {
        assert!(!emits(check_trap_quotes(), "trap 'echo $num' INT"));
    }

    #[test]
    fn prop_checkTrapQuotes3() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $((1+num))\" EXIT DEBUG"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes4() {
        assert!(!emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes5() {
        assert!(!emits(
            check_trap_quotes(),
            "num=1; readonly num; trap \"echo ${num}\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes6() {
        assert!(!emits(
            check_trap_quotes(),
            "declare -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes7() {
        assert!(!emits(
            check_trap_quotes(),
            "typeset -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes8() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $num\" INT; readonly num"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes9() {
        assert!(emits(
            check_trap_quotes(),
            "declare num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes10() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes11() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; f() { local num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes12() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { local -r num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes13() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num $other\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes14() {
        assert!(emits(
            check_trap_quotes(),
            "[ \"$1\" ] && readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes15() {
        assert!(!emits(
            check_trap_quotes(),
            "if [ \"$1\" ]; then readonly num=1; else readonly num=2; fi; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes16() {
        assert!(emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes17() {
        assert!(emits(
            check_trap_quotes(),
            "readonly -f num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes18() {
        assert!(!emits(
            check_trap_quotes(),
            "builtin readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes19() {
        assert!(emits(
            check_trap_quotes(),
            "f() { local -r num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes20() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { declare -gr num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkNonportableSignals1() {
        assert!(emits(check_nonportable_signals(), "trap f 8"));
    }

    #[test]
    fn prop_checkNonportableSignals2() {
        assert!(!emits(check_nonportable_signals(), "trap f 0"));
    }

    #[test]
    fn prop_checkNonportableSignals3() {
        assert!(!emits(check_nonportable_signals(), "trap f 14"));
    }

    #[test]
    fn prop_checkNonportableSignals4() {
        assert!(emits(check_nonportable_signals(), "trap f SIGKILL"));
    }

    #[test]
    fn prop_checkNonportableSignals5() {
        assert!(emits(check_nonportable_signals(), "trap f 9"));
    }

    #[test]
    fn prop_checkNonportableSignals6() {
        assert!(emits(check_nonportable_signals(), "trap f stop"));
    }

    #[test]
    fn prop_checkNonportableSignals7() {
        assert!(!emits(check_nonportable_signals(), "trap 'stop' int"));
    }
}
