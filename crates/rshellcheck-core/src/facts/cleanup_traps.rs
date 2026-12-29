//! Which traps clean up, and whether the shell also does that when it ends without a signal.

use crate::facts::context::Parameters;
use crate::facts::places::always_runs_in;
use crate::facts::places::always_runs_what_it_holds;
use crate::facts::places::is_unreachable;
use crate::facts::traps::parse_action;
use crate::facts::traps::trap;
use crate::facts::traps::trap_or_reset;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_command_name;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_ext;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::cell::LazyCell;
use std::collections::HashSet;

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
        let args = effective_arguments(t);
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

/// The traps that clean up on a signal, where no trap of that shell cleans up at `EXIT`.
pub fn traps_that_miss_the_exit<'a>(params: &Parameters, root: &'a Token) -> Vec<&'a Token> {
    let mut missing = Vec::new();
    let functions = LazyCell::new(|| Functions::of(params, root));
    // A nested scope comes before the scope around it.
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
        missing.extend(uncovered);
    }
    missing
}
