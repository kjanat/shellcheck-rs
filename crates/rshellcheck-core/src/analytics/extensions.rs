//! Diagnostics beyond the upstream rule set (SC9001–SC9002).
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as StackScope;
use crate::analyzer_lib::contains_posix;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_command_name_and_token;
use crate::analyzer_lib::is_option_set;
use crate::analyzer_lib::is_quote_free;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::path_iter;
use crate::analyzer_lib::warn;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_ext;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_modifier;
use crate::cfg::is_variable_name;
use crate::dialect::Dialect;
use crate::parser::ParseSpec;
use crate::parser::parse_script_as;
use std::cell::LazyCell;
use std::collections::HashSet;

/// Exactly one insertion, deletion, substitution, or adjacent transposition.
/// Directory separators must stay intact: compare components, not path bytes.
fn one_typo(a: &str, b: &str) -> bool {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let first = a
        .iter()
        .zip(&b)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| a.len().min(b.len()));
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a[first..] == b[first + 1..],
        std::cmp::Ordering::Greater => a[first + 1..] == b[first..],
        std::cmp::Ordering::Equal => {
            a[first + 1..] == b[first + 1..]
                || (first + 1 < a.len()
                    && a[first] == b[first + 1]
                    && a[first + 1] == b[first]
                    && a[first + 2..] == b[first + 2..])
        }
    }
}

fn interpreter_suggestion(path: &str) -> Option<String> {
    const DIRECTORIES: &[&str] = &[
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ];
    const INTERPRETERS: &[&str] = &["env", "sh", "bash", "dash", "ksh", "zsh", "ash", "busybox"];
    if !path.starts_with('/') {
        return None;
    }
    let (directory, interpreter) = path.rsplit_once('/')?;
    // A custom interpreter or an exact standard directory gives no evidence
    // of a directory typo. Never probe the checking machine's filesystem.
    if !INTERPRETERS.contains(&interpreter) || DIRECTORIES.contains(&directory) {
        return None;
    }
    let components: Vec<_> = directory.split('/').collect();
    let mut candidates = DIRECTORIES.iter().filter(|candidate| {
        let expected: Vec<_> = candidate.split('/').collect();
        if components.len() != expected.len() {
            return false;
        }
        let differences: Vec<_> = components
            .iter()
            .zip(expected)
            .filter(|(a, b)| **a != *b)
            .collect();
        differences.len() == 1 && one_typo(differences[0].0, differences[0].1)
    });
    let candidate = candidates.next()?;
    // Do not choose arbitrarily when more than one standard location is near.
    if candidates.next().is_some() {
        return None;
    }
    Some(format!("{candidate}/{interpreter}"))
}

pub(super) fn check_interpreter_path(_params: &Parameters, root: &Token, out: &mut Out) {
    root.visit_preorder(&mut |token| {
        let InnerToken::T_Script { shebang, .. } = &*token.inner else { return };
        let Some(text) = get_literal_string(shebang) else { return };
        let Some(path) = text.split_whitespace().next() else { return };
        if let Some(suggestion) = interpreter_suggestion(path) {
            warn(out, shebang.id(), 9001, &format!(
                "Possible interpreter-path typo: did you mean {suggestion}? Keep this path if it is intentional."
            ));
        }
    });
}

// Retain simple parameter identities when a double-quoted action expands at
// trap registration. Unknown substitutions remain unknown, never executable.
fn trap_action(dialect: Dialect, token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        crate::cfg::is_variable_name(dialect, &name).then(|| format!("${{{name}}}"))
    })
}

fn trap(dialect: Dialect, token: &Token) -> Option<(String, Vec<String>)> {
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
    }
    if action.is_empty() || action == "-" {
        return None;
    }
    let signals: Option<Vec<_>> = args.map(get_literal_string).collect();
    Some((action, signals?))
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
/// there, and `-l` lists the names.
fn only_asks(args: &[Token]) -> bool {
    let mut args = args.iter().map(get_literal_string);
    let first = args.next().flatten().unwrap_or_default();
    let mut signal = match first.strip_prefix('-') {
        Some("l" | "L") => return true,
        Some("s" | "n") => args.next().flatten().unwrap_or_default(),
        Some(signal) => signal.trim_start_matches(['s', 'n']).to_string(),
        None => return false,
    };
    // The last signal counts, as in `kill -0 -s TERM "$pid"`.
    while let Some(flag) = args.next() {
        let Some(flag) = flag else {
            // With another word behind it, this may be nothing, or an option such as `-s TERM`.
            if args.next().is_some() {
                return false;
            }
            break;
        };
        match flag.strip_prefix(['-']) {
            // `kill -s TERM -l` lists them too.
            Some("l" | "L") => return true,
            Some("s" | "n") => signal = args.next().flatten().unwrap_or_default(),
            Some(flag) if flag.starts_with(['s', 'n']) => signal = flag[1..].to_string(),
            _ => break,
        }
    }
    signal == "EXIT" || (!signal.is_empty() && signal.bytes().all(|digit| digit == b'0'))
}

/// The words behind the name of a command, also where that stands behind `command` or `builtin`.
fn arguments<'a>(command: &Token, words: &'a [Token]) -> &'a [Token] {
    let name = get_command_name_and_token(false, command).1.id();
    let at = words.iter().position(|word| word.id() == name);
    words.get(at.unwrap_or(0) + 1..).unwrap_or_default()
}

/// The text of a trap, which the shell of the script reads when the trap runs. ksh93 takes a `!`
/// with nothing to negate, as bash does, and the parser accepts one for bash alone.
fn parse_action(dialect: Dialect, action: &str) -> Option<Token> {
    let spec = ParseSpec {
        filename: "-".to_string(),
        script: action.to_string(),
        ..ParseSpec::default()
    };
    let parse = |dialect| parse_script_as(&spec, Some(dialect)).output.root;
    parse(dialect).or_else(|| {
        (dialect == Dialect::Ksh)
            .then(|| parse(Dialect::Bash))
            .flatten()
    })
}

/// Whether a command below `root` stops or removes something, or has the name of one of the
/// `functions`. A function that is only defined there runs nothing.
fn cleans_up(root: &Token, functions: &HashSet<String>) -> bool {
    let mut cleanup = false;
    let mut pending = vec![root];
    while let Some(t) = pending.pop() {
        if matches!(&*t.inner, InnerToken::T_Function { .. }) {
            continue;
        }
        t.inner.for_each_child(|child| pending.push(child));
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            continue;
        };
        let name = get_command_name(t);
        let args = arguments(t, words);
        cleanup |= name.as_deref().is_some_and(|name| {
            matches!(name, "rm" | "rmdir" | "cleanup") || functions.contains(name)
        });
        cleanup |=
            name.as_deref() == Some("kill") && !only_passes_the_signal_on(args) && !only_asks(args);
        let engine = matches!(name.as_deref(), Some("docker" | "podman"))
            || (name.is_none()
                && words.first().is_some_and(|word| {
                    let mut variable = false;
                    word.visit_preorder(&mut |part| {
                        variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
                    });
                    variable
                }));
        cleanup |= engine
            && args
                .first()
                .and_then(get_literal_string)
                .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"));
    }
    cleanup
}

/// The options of a script that decide where an error ends it.
#[derive(Clone, Copy)]
struct Options {
    nounset: bool,
    failglob: bool,
    /// Whether the script may make a variable readonly: then an assignment to it ends the script.
    readonly: bool,
}

/// What the order of the commands says about the EXIT traps of a script: the shell that runs one, and
/// what the function that it calls does by then.
///
/// The check runs nothing. A command counts as run only where the script always comes to it, and
/// where that is not sure, the trap counts as a cleanup in the shell itself.
#[derive(Default)]
struct InOrder {
    /// The last parts of pipelines that bash runs in a child although the script sets `lastpipe`.
    children: HashSet<Id>,
    /// The functions that clean up in a command of their own when the script ends.
    cleanups: HashSet<String>,
}

fn in_order(params: &Parameters, root: &Token) -> InOrder {
    let mut known = InOrder::default();
    let mut defined = HashSet::new();
    // Whether the script may have set `lastpipe`, may have stopped job control, and may have run an
    // EXIT trap.
    let (mut lastpipe, mut stopped, mut ended) = (false, false, false);
    // The shells that have started job control: the token of a subshell, or none for the script.
    let mut job_control: HashSet<Option<Id>> = HashSet::new();
    // Whether a command that fails may end the script: with `set -e`, or in a trap for ERR.
    let mut ends_on_errors = params.has_set_e();
    let options = Options {
        nounset: is_option_set("nounset", Some('u'), root),
        failglob: is_option_set("failglob", None, root),
        readonly: has_a_readonly_variable(root),
    };
    // Whether the script may have made a function readonly: then no command replaces it.
    let mut is_fixed = false;
    // An error of a special built-in ends the script in a POSIX shell.
    let is_posix = params.dialect != Dialect::Bash || contains_posix(root);
    let in_a_function = |t: &Token| {
        path_iter(params, t).any(|t| matches!(&*t.inner, InnerToken::T_Function { .. }))
    };
    root.visit_preorder(&mut |t| match &*t.inner {
        // The next round comes after all that stands in the loop.
        InnerToken::T_ForArithmetic { .. }
        | InnerToken::T_ForIn { .. }
        | InnerToken::T_SelectIn { .. }
        | InnerToken::T_WhileExpression { .. }
        | InnerToken::T_UntilExpression { .. } => {
            lastpipe |= is_option_set("lastpipe", None, t);
            t.visit_preorder(&mut |inner| stopped |= sets_job_control(inner, '+'));
        }
        InnerToken::T_Function { name, body, .. } => {
            defined.insert(name.clone());
            if cleans_up(body, &HashSet::new()) {
                known.cleanups.insert(name.clone());
            } else if !ended && !is_fixed && always_runs(params, t) {
                known.cleanups.remove(name);
            }
        }
        // Job control stops `lastpipe`. A subshell has none until it starts its own. A function can
        // run at any time and in any shell.
        InnerToken::T_Pipeline { commands, .. } if commands.len() > 1 => {
            let under_job_control =
                || !stopped && job_control.contains(&shell_of(params, &known.children, t));
            if (!lastpipe || under_job_control())
                && !in_a_function(t)
                && let Some(last) = commands.last()
            {
                known.children.insert(last.id());
            }
        }
        InnerToken::T_Condition { .. } | InnerToken::T_Arithmetic(_) => {
            ended |= ends_on_errors && !in_a_function(t);
        }
        InnerToken::T_Redirecting { redirs, .. } => {
            let may_fail = redirs.iter().any(may_fail_to_redirect);
            ended |= ends_on_errors && may_fail && !in_a_function(t);
        }
        InnerToken::T_SimpleCommand { words, .. } => {
            let name = get_command_name(t);
            let name = name.as_deref();
            lastpipe |= is_option_set("lastpipe", None, t);
            stopped |= sets_job_control(t, '+');
            // The script may have a function with the name of a built-in.
            let is_shadowed = calls_one_of(&defined, words);
            let shell = shell_of(params, &known.children, t);
            if !is_shadowed && sets_job_control(t, '-') && always_runs_in(params, shell, t) {
                job_control.insert(shell);
            }
            let literals = || arguments(t, words).iter().filter_map(get_literal_string);
            let runs_other_code = runs_other_code(params, t, words);
            lastpipe |= runs_other_code;
            stopped |= runs_other_code;
            is_fixed |= makes_readonly(t, words).0;
            ended |= options.readonly && words.is_empty() && !in_a_function(t);
            if name == Some("unset")
                && !is_shadowed
                && !ended
                && !is_fixed
                && removes_functions(t, words)
                && always_runs(params, t)
                && !may_fail_before_it_runs(params, t, options)
            {
                known
                    .cleanups
                    .retain(|name| literals().all(|word| word != *name));
            }
            // A function may end the script, and an EXIT trap of a subshell runs when that ends.
            let may_end = match name {
                _ if is_shadowed => true,
                // This one runs before each command, and may end the script there.
                Some("trap") if literals().any(|word| word == "DEBUG") => true,
                Some("exec") if closes_for_the_shell(params, t) => true,
                Some("trap") => {
                    let may_fail = ends_on_errors && !takes_its_signals(arguments(t, words));
                    ends_on_errors |= literals().any(|word| word == "ERR");
                    may_fail || !always_runs(params, t)
                }
                Some("set") if takes_its_options(arguments(t, words)) => false,
                // The script can lose a built-in behind it, such as `unset`.
                Some("enable") => true,
                _ if makes_an_integer(t, words) => true,
                _ if ends_on_errors => true,
                // A file that another one sources ends at `return`.
                Some("exit" | "eval" | "source" | "." | "kill" | "return") => true,
                Some(name) if !runs_other_code => defined.contains(name),
                _ => runs_other_code,
            };
            let may_fail = is_posix && special_built_in_may_fail(params, t, options.readonly);
            ended |= (may_end || may_fail) && !in_a_function(t);
        }
        _ => ended |= may_fail_to_expand(params, t, options) && !in_a_function(t),
    });
    known
}

/// The subshell that runs `token`, or none for the shell of the script.
fn shell_of(params: &Parameters, children: &HashSet<Id>, token: &Token) -> Option<Id> {
    let mut path = path_iter(params, token);
    path.find(|t| runs_in_a_subshell(params, t) || children.contains(&t.id()))
        .map(Token::id)
}

/// Whether a command gives a value to a variable that is always readonly in bash.
fn sets_a_variable_of_bash(command: &Token) -> bool {
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return false;
    };
    let is_fixed = |t: &Token| {
        matches!(&*t.inner, InnerToken::T_Assignment { var, .. } if matches!(
            var.as_str(),
            "UID" | "EUID" | "PPID" | "SHELLOPTS" | "BASHOPTS" | "BASH_VERSINFO"
        ))
    };
    assignments.iter().chain(words).any(is_fixed)
}

/// Whether a command runs in another process, although [`get_command_name`] gives the name behind its
/// first word: a program such as `busybox`, or `run` of Bats, which takes a subshell.
fn runs_outside_the_shell(words: &[Token]) -> bool {
    let name = words.first().and_then(get_literal_string);
    name.is_some_and(|name| matches!(name.as_str(), "busybox" | "run" | "exec"))
}

/// Whether the first word of a command names one of the `functions`.
fn calls_one_of(functions: &HashSet<String>, words: &[Token]) -> bool {
    let name = words.first().and_then(get_literal_string);
    name.is_some_and(|name| functions.contains(&name))
}

/// Whether a command may make a function readonly, and whether it may make a variable so or sets one
/// that always is.
fn makes_readonly(command: &Token, words: &[Token]) -> (bool, bool) {
    let literals = arguments(command, words)
        .iter()
        .filter_map(get_literal_string);
    let flags: String = literals.filter(|word| word.starts_with('-')).collect();
    match get_command_name(command).as_deref() {
        Some("readonly") => (flags.contains('f'), true),
        Some("declare" | "typeset" | "local") => {
            let is_readonly = flags.contains('r');
            (is_readonly && flags.contains('f'), is_readonly)
        }
        _ => (false, sets_a_variable_of_bash(command)),
    }
}

/// Whether a command declares an integer variable. A value such as `1/0` ends the script then, also
/// in a later assignment.
fn makes_an_integer(command: &Token, words: &[Token]) -> bool {
    let name = get_command_name(command);
    let mut words = arguments(command, words)
        .iter()
        .filter_map(get_literal_string);
    matches!(name.as_deref(), Some("declare" | "typeset" | "local"))
        && words.any(|word| word.starts_with('-') && word.contains('i'))
}

/// Whether a command below `root` may make a variable readonly.
fn has_a_readonly_variable(root: &Token) -> bool {
    let mut found = false;
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner {
            found |= makes_readonly(t, words).1;
        }
    });
    found
}

/// Whether each word of a `trap` behind the action is a signal that every shell knows.
fn takes_its_signals(words: &[Token]) -> bool {
    let is_known = |name: String| {
        matches!(
            name.strip_prefix("SIG").unwrap_or(&name),
            "EXIT"
                | "0"
                | "HUP"
                | "1"
                | "INT"
                | "2"
                | "QUIT"
                | "3"
                | "TERM"
                | "15"
                | "ERR"
                | "RETURN"
                | "PIPE"
                | "13"
                | "ALRM"
                | "14"
                | "USR1"
                | "USR2"
                | "WINCH"
                | "CHLD"
        )
    };
    let mut signals = words.iter().skip(1).map(get_literal_string);
    signals.all(|word| word.is_some_and(is_known))
}

/// Whether an `unset` with these words takes its options, and unsets functions of the shell.
fn removes_functions(command: &Token, words: &[Token]) -> bool {
    if runs_outside_the_shell(words) {
        return false;
    }
    // The text of an expansion may be an option.
    let words = arguments(command, words).iter().map(get_literal_string);
    let words: Option<Vec<_>> = words.collect();
    let Some(words) = words else {
        return false;
    };
    let options = || {
        let flags = words.iter().map_while(|word| word.strip_prefix('-'));
        flags.take_while(|flags| *flags != "-")
    };
    options().any(|flags| flags.contains('f'))
        && options().all(|flags| flags.chars().all(|flag| "fn".contains(flag)))
}

/// Whether an `exec` closes the standard output or error. `2>&1` or `1>&2` fails after that.
fn closes_for_the_shell(params: &Parameters, exec: &Token) -> bool {
    let parent = params.parent(exec).map(|parent| &*parent.inner);
    matches!(parent, Some(InnerToken::T_Redirecting { redirs, .. })
        if redirs.iter().any(closes_an_output))
}

/// Whether a redirection is `>&-` or `2>&-`, or moves such a descriptor, as in `5>&1-`.
fn closes_an_output(redirection: &Token) -> bool {
    let InnerToken::T_FdRedirect { fd, target } = &*redirection.inner else {
        return false;
    };
    let InnerToken::T_IoDuplicate { num, .. } = &*target.inner else {
        return false;
    };
    num.ends_with('-') && (num != "-" || matches!(fd.as_str(), "" | "1" | "2" | "&"))
}

/// Whether each word of a `set` is an option that every bash has, so that the command does not fail.
fn takes_its_options(words: &[Token]) -> bool {
    let is_option = |word: String| {
        let flags = word.strip_prefix(['-', '+']);
        is_an_option_of_set(&word) || flags.is_some_and(has_options_of_set)
    };
    let mut words = words.iter().map(get_literal_string);
    words.all(|word| word.is_some_and(is_option))
}

/// Whether `name` is one that every bash takes after `set -o`.
fn is_an_option_of_set(name: &str) -> bool {
    matches!(
        name,
        "errexit" | "nounset" | "pipefail" | "xtrace" | "errtrace" | "monitor" | "noglob"
    )
}

/// Whether every bash takes all of the `flags` of a `set`.
fn has_options_of_set(flags: &str) -> bool {
    let mut flags = flags.chars();
    flags.all(|flag| "abefhkmntuvxBCEHPTo".contains(flag))
}

/// Whether a command runs code that is not in sight, or has a name that is not known.
fn runs_other_code(params: &Parameters, command: &Token, words: &[Token]) -> bool {
    if defines_an_alias(command, words) && expands_aliases(params) {
        return true;
    }
    let may_have = |flag: char| {
        let is_it = |word: String| word.starts_with('-') && word.contains(flag);
        let mut arguments = arguments(command, words).iter();
        arguments.any(|word| get_literal_string(word).is_none_or(is_it))
    };
    match get_command_name(command).as_deref() {
        Some("eval" | "source" | ".") => true,
        // These run a command or a function that they get as an argument.
        Some("mapfile" | "readarray") => may_have('C'),
        Some("compgen") => may_have('F'),
        Some("jobs") => may_have('x'),
        Some("trap") => {
            let mut literals = arguments(command, words)
                .iter()
                .filter_map(get_literal_string);
            literals.any(|word| word.contains("set") || word.contains("shopt"))
        }
        Some(_) => hides_its_command(command, words),
        None => !words.is_empty(),
    }
}

/// Whether the shell may expand aliases in the script. Bash does so with an option, or as a POSIX
/// shell.
fn expands_aliases(params: &Parameters) -> bool {
    params.dialect != Dialect::Bash
        || contains_posix(&params.root)
        || is_option_set("expand_aliases", None, &params.root)
}

/// Whether a command may define an alias. The name of a built-in can stand for something else then.
fn defines_an_alias(command: &Token, words: &[Token]) -> bool {
    let InnerToken::T_SimpleCommand { assignments, .. } = &*command.inner else {
        return false;
    };
    let sets_the_array = |t: &Token| matches!(&*t.inner, InnerToken::T_Assignment { var, .. } if var == "BASH_ALIASES");
    let is_definition =
        |word: &Token| get_literal_string(word).is_none_or(|word| word.contains('='));
    assignments.iter().chain(words).any(sets_the_array)
        || get_command_name(command).as_deref() == Some("alias")
            && arguments(command, words).iter().any(is_definition)
}

/// Whether `command` or `builtin` runs a command that stands behind options, as in
/// `command -p exit`. With `-v` or `-V`, `command` only tells what it would run.
fn hides_its_command(command: &Token, words: &[Token]) -> bool {
    let name = get_command_name(command);
    let arguments = arguments(command, words);
    let mut flags = arguments.iter().map_while(|word| {
        let word = get_literal_string(word)?;
        word.starts_with('-').then_some(word)
    });
    matches!(name.as_deref(), Some("command" | "builtin"))
        && !arguments.is_empty()
        && !flags.any(|word| word.contains(['v', 'V']))
}

/// Whether `command` is a special built-in that may fail, or sets a variable that may be readonly.
fn special_built_in_may_fail(params: &Parameters, command: &Token, has_readonly: bool) -> bool {
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return false;
    };
    // `command :` is no special built-in.
    let name = words.first().and_then(get_literal_string);
    let name = name.as_deref();
    let sets_variables = matches!(name, Some("export" | "readonly" | "unset"));
    let is_special = sets_variables
        || matches!(
            name,
            Some(
                ":" | "."
                    | "eval"
                    | "exec"
                    | "exit"
                    | "return"
                    | "set"
                    | "shift"
                    | "times"
                    | "trap"
                    | "break"
                    | "continue"
            )
        );
    let may_redirect_nowhere = || {
        let parent = params.parent(command).map(|parent| &*parent.inner);
        matches!(parent, Some(InnerToken::T_Redirecting { redirs, .. })
            if redirs.iter().any(may_fail_to_redirect))
    };
    // A word that is no name for a variable is an error too.
    let is_a_name = |word: &Token| {
        matches!(&*word.inner, InnerToken::T_Assignment { .. })
            || get_literal_string(word).is_some_and(|text| {
                text.starts_with('-') || is_variable_name(params.dialect, &text)
            })
    };
    has_readonly && (!assignments.is_empty() || sets_variables || name == Some("local"))
        || is_special && may_redirect_nowhere()
        || match name {
            Some("shift") => true,
            Some("set") => !takes_its_options(arguments(command, words)),
            _ => sets_variables && !words.iter().skip(1).all(is_a_name),
        }
}

/// Whether `t` can hold a pattern that matches no file, which is an error with `failglob`.
fn may_match_nothing(params: &Parameters, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Glob(_) | InnerToken::T_Extglob { .. } => true,
        InnerToken::T_DollarBraced { .. }
        | InnerToken::T_DollarExpansion(_)
        | InnerToken::T_Backticked(_)
        | InnerToken::T_DollarBraceCommandExpansion { .. } => !is_quote_free(params, t),
        _ => false,
    }
}

/// Whether the shell may not come to run `command`, as an expansion in it may fail.
fn may_fail_before_it_runs(params: &Parameters, command: &Token, options: Options) -> bool {
    let mut may_fail = false;
    params
        .parent(command)
        .unwrap_or(command)
        .visit_preorder(&mut |t| {
            may_fail |= may_fail_to_expand(params, t, options);
        });
    may_fail
}

/// Whether `t` is an expansion that can end the script: one that needs a value, or arithmetic, which
/// fails for `1/0`.
fn may_fail_to_expand(params: &Parameters, t: &Token, options: Options) -> bool {
    if options.failglob && may_match_nothing(params, t) {
        return true;
    }
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => needs_a_value(params, op, options),
        InnerToken::T_DollarArithmetic(_) | InnerToken::T_DollarBracket(_) => true,
        InnerToken::TA_Variable { .. } => options.nounset,
        InnerToken::T_Assignment { indices, .. } => !indices.is_empty(),
        _ => false,
    }
}

/// Whether an expansion ends the script where its variable is unset: `${name?}` does, and with
/// `set -u` each one does that gives no other value. `${1=a}` does too, and so does `${name=a}` for a
/// readonly variable. `op` is what stands between the braces.
fn needs_a_value(params: &Parameters, op: &Token, options: Options) -> bool {
    let text = oversimplify_concat(op);
    let modifier = get_braced_modifier(params.dialect, &text);
    let index = modifier
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'));
    let is_plain = |index: &str| {
        matches!(index, "@" | "*") || index.bytes().all(|digit| digit.is_ascii_digit())
    };
    // `${a[0]?}`: the index stands before the operator.
    let modifier = index.map_or(&*modifier, |(_, rest)| rest);
    let is_a_part = modifier
        .strip_prefix(':')
        .is_some_and(|rest| !rest.starts_with(['?', '-', '=', '+']));
    // The arithmetic of `${a[1/0]}` and `${a:1/0}`, the name in `${!a}` and the letter in `${a@Q}`.
    if index.is_some_and(|(index, _)| !is_plain(index))
        || is_a_part
        || text.len() > 1 && text.starts_with('!')
        || modifier.starts_with('@')
    {
        return true;
    }
    match modifier
        .strip_prefix(':')
        .unwrap_or(modifier)
        .chars()
        .next()
    {
        Some('?') => true,
        Some('=') => {
            options.readonly || !text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        }
        Some('-' | '+') => false,
        // These always have a value.
        _ => options.nounset && !matches!(&*text, "?" | "#" | "$" | "-" | "0" | "@" | "*"),
    }
}

/// Whether a command is `set -m`, or `set +m` for the `sign` `+`, with any spelling of the option.
fn sets_job_control(command: &Token, sign: char) -> bool {
    let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
        return false;
    };
    if sign == '-' && runs_outside_the_shell(words) {
        return false;
    }
    let mut words = arguments(command, words).iter().map(get_literal_string);
    match get_command_name(command).as_deref() {
        Some("set") => {
            let mut starts = false;
            while let Some(word) = words.next() {
                let Some(word) = word else {
                    // This may be an option or the first positional parameter. So job control may
                    // stop behind it, and has not started for certain.
                    if sign == '-' {
                        return false;
                    }
                    continue;
                };
                // The options end at the first other word, and at `-` and `--`.
                let Some(flags) = word.strip_prefix(['-', '+']) else {
                    return starts;
                };
                if matches!(&*word, "-" | "--") {
                    return starts;
                }
                let name = flags.contains('o').then(|| words.next().flatten());
                let is_monitor = name
                    .as_ref()
                    .is_some_and(|name| name.as_deref() == Some("monitor"));
                starts |= word.starts_with(sign) && (is_monitor || flags.contains('m'));
                // With a wrong option, bash changes none of them. The script may have stopped it.
                let is_wrong = !has_options_of_set(flags)
                    || name
                        .is_some_and(|name| !name.is_some_and(|name| is_an_option_of_set(&name)));
                if sign == '-' && is_wrong {
                    return false;
                }
            }
            starts
        }
        Some("shopt") => {
            let mut words = words.peekable();
            let mut flags = String::new();
            let mut is_unknown = false;
            let may_be_flags = |word: &Option<String>| {
                word.as_ref()
                    .is_none_or(|word| word.starts_with('-') && word != "-")
            };
            while let Some(word) = words.next_if(may_be_flags) {
                match word.as_deref() {
                    Some("--") => break,
                    Some(word) => flags.push_str(&word[1..]),
                    None => is_unknown = true,
                }
            }
            // Without `-o`, `monitor` is no option of `shopt`.
            let has = |flag: char| flags.contains(flag) && flags.contains('o');
            if sign == '-' {
                let is_right = !is_unknown && flags.chars().all(|flag| "soq".contains(flag));
                is_right && has('s') && words.any(|name| name.as_deref() == Some("monitor"))
            } else {
                let mut names = words.map(|name| name.is_none_or(|name| name == "monitor"));
                is_unknown || has('u') && names.any(|is_monitor| is_monitor)
            }
        }
        _ => false,
    }
}

/// Whether the script always comes to `token`, unless it ends before: a command of the script itself
/// that stands in nothing but `{ }`. Where a redirection fails, the shell runs nothing of its command.
fn always_runs(params: &Parameters, token: &Token) -> bool {
    always_runs_in(params, None, token)
}

/// [`always_runs`] for the commands of the subshell `shell`.
fn always_runs_in(params: &Parameters, shell: Option<Id>, token: &Token) -> bool {
    let path = path_iter(params, token).take_while(|t| Some(t.id()) != shell);
    path.skip(1).all(|t| match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } => commands.len() == 1,
        InnerToken::T_Script { .. }
        | InnerToken::T_Annotation { .. }
        | InnerToken::T_BraceGroup(_) => true,
        InnerToken::T_Redirecting { redirs, .. } => {
            !redirs.iter().any(may_fail_to_redirect) && !redirs.iter().any(closes_an_output)
        }
        _ => false,
    })
}

/// Whether a redirection is one of another file than `/dev/null`, or to a descriptor that may be
/// closed.
fn may_fail_to_redirect(redirection: &Token) -> bool {
    let mut may_fail = false;
    redirection.visit_preorder(&mut |t| {
        may_fail |= match &*t.inner {
            InnerToken::T_IoFile { file, .. } => {
                get_literal_string(file).as_deref() != Some("/dev/null")
            }
            InnerToken::T_IoDuplicate { num, .. } => !matches!(num.as_str(), "1" | "2" | "-"),
            _ => false,
        };
    });
    may_fail
}

/// Whether a subshell runs what `token` holds: a part of a pipeline, a background command, a
/// coprocess, a process substitution, `( )` or `$( )`. With `shopt -s lastpipe` the last part of a
/// pipeline runs in the shell itself.
fn runs_in_a_subshell(params: &Parameters, token: &Token) -> bool {
    matches!(&*token.inner, InnerToken::T_ProcSub { .. })
        || matches!(
            lead_type(|| params.parent(token), params.has_lastpipe(), token),
            StackScope::SubshellScope(_)
        )
}

/// [`runs_in_a_subshell`], and where bash runs a part in a child although the script sets `lastpipe`.
/// Only a script that does so has to be read in order for that.
fn runs_in_a_child(
    params: &Parameters,
    known: &LazyCell<InOrder, impl FnOnce() -> InOrder>,
    token: &Token,
) -> bool {
    runs_in_a_subshell(params, token)
        || (params.dialect == Dialect::Bash
            && params.has_lastpipe()
            && known.children.contains(&token.id()))
}

/// Whether `signal` is INT, TERM or HUP, by name or by number.
fn ends_the_shell(signal: &str) -> bool {
    matches!(
        signal,
        "INT" | "SIGINT" | "2" | "TERM" | "SIGTERM" | "15" | "HUP" | "SIGHUP" | "1"
    )
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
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
                pending,
                from_inside: Vec::new(),
            }
        }
    }
    let known = LazyCell::new(|| in_order(params, root));
    // The walk reports a nested scope as soon as it finishes collecting it,
    // before the scope around it.
    let mut scopes = vec![Scope::new(root)];
    while let Some(scope) = scopes.last_mut() {
        if let Some(token) = scope.pending.pop() {
            // A trap in a subshell cannot establish an EXIT handler in the shell around it. One in
            // a function does so only when the function is called.
            if matches!(&*token.inner, InnerToken::T_Function { .. })
                || runs_in_a_child(params, &known, token)
            {
                scopes.push(Scope::new(token));
                continue;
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
            from_inside,
            ..
        }) = scopes.pop()
        else {
            break;
        };
        let is_function = matches!(&*root.inner, InnerToken::T_Function { .. });
        let exit = |s: &String| matches!(s.as_str(), "EXIT" | "0");
        // Whether a trap of this scope cleans up at exit. Parsed once, and only when asked.
        let cleans_up_at_exit = LazyCell::new(|| {
            traps.iter().any(|trap| {
                trap.signals.iter().any(exit)
                    && parse_action(params.dialect, &trap.action)
                        .is_some_and(|root| cleans_up(&root, &known.cleanups))
            })
        });
        let mut uncovered = from_inside;
        for trap in &traps {
            // RETURN and ERR are no signals: the trap also runs when a function returns or a
            // command fails. Outside a function a RETURN trap only runs in a sourced file, and
            // a function does not run the RETURN trap that a subshell in it sets.
            let no_signal = |s: &String| exit(s) || s == "ERR" || (is_function && s == "RETURN");
            let signals = &trap.signals;
            if signals.iter().any(no_signal) || !signals.iter().any(|s| ends_the_shell(s)) {
                continue;
            }
            if parse_action(params.dialect, &trap.action)
                .is_some_and(|root| cleans_up(&root, &HashSet::new()))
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

#[cfg(test)]
mod tests {
    use crate::check_script;
    use crate::interface::CheckSpec;
    fn codes(script: &str, enable: &[&str]) -> Vec<i64> {
        check_script(&CheckSpec {
            filename: "test.bash".into(),
            script: script.into(),
            optional_checks: enable.iter().map(|s| (*s).into()).collect(),
            ..CheckSpec::default()
        })
        .comments
        .into_iter()
        .map(|c| c.comment.code)
        .collect()
    }
    #[test]
    fn directory_typos_use_spelling_distance() {
        for (bad, expected) in [
            ("/use/bin/bash", "/usr/bin/bash"),
            ("/usr/bni/env", "/usr/bin/env"),
            ("/usrr/bin/sh", "/usr/bin/sh"),
            ("/ur/bin/dash", "/usr/bin/dash"),
            ("/usr/locla/bin/bash", "/usr/local/bin/bash"),
            ("/usr/local/bim/ksh", "/usr/local/bin/ksh"),
        ] {
            assert_eq!(
                super::interpreter_suggestion(bad).as_deref(),
                Some(expected),
                "{bad}"
            );
        }
        for valid in [
            "/opt/company/bin/bash",
            "/nix/store/abc/bin/bash",
            "/usr/bin/bash",
            "/usr/local/bin/bash",
            "/usr/custom/bash",
            "x/bin/bash",
            "usr/bin/bash",
            "/use/bin/company-shell",
        ] {
            assert_eq!(super::interpreter_suggestion(valid), None, "{valid}");
        }
        assert!(super::one_typo("bni", "bin"));
        assert!(!super::one_typo("bin", "bin"));
        assert!(!super::one_typo("company", "bin"));
    }

    #[test]
    fn interpreter_typo_is_default_and_preserves_custom_paths() {
        assert!(!codes("\n#!'/bin/sh", &[]).contains(&9001));
        let bad = "#!/use/bin/env bash\necho ok";
        assert!(codes(bad, &[]).contains(&9001));
        assert!(
            !codes(
                "#!/use/bin/env bash\n# shellcheck disable=9001\necho ok",
                &[]
            )
            .contains(&9001)
        );
        for path in [
            "/usr/bin/env bash",
            "/opt/custom/bash",
            "/use/bin/custom-shell",
            "/nix/store/custom/bin/bash",
        ] {
            assert!(!codes(&format!("#!{path}\necho ok"), &[]).contains(&9001));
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
        assert!(codes(script, &[]).contains(&9002));
        let covered = script.replace("SIGINT", "EXIT SIGINT");
        assert!(!codes(&covered, &[]).contains(&9002));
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'docker stop \"$id\"' EXIT INT",
            "trap 'cleanup' 0 2",
            "trap 'cleanup' INT; trap 'cleanup' EXIT",
            "trap 'echo interrupted' INT",
            "trap '' INT",
            "trap - INT",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        assert!(codes("trap 'cleanup' INT", &[]).contains(&9002));
        assert!(!codes("# shellcheck disable=9002\ntrap 'cleanup' INT", &[]).contains(&9002));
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
            assert!(!codes(script, &[]).contains(&9002), "{script}");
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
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
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }; g() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }",
            "(f() { trap 'cleanup' INT; }); trap 'cleanup' EXIT",
        ] {
            assert_eq!(
                codes(script, &[]).iter().filter(|&&c| c == 9002).count(),
                1,
                "{script}"
            );
        }
    }

    /// Bash leaves the file at a normal exit: a RETURN trap outside a function runs when a
    /// sourced file ends, and not when a script does.
    #[test]
    fn a_return_trap_outside_a_function_is_no_cleanup_at_exit() {
        assert!(codes("trap 'rm -f \"$tmp\"' RETURN INT TERM", &[]).contains(&9002));
        assert!(!codes("f() { trap 'rm -f \"$tmp\"' RETURN INT TERM; }", &[]).contains(&9002));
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
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "f() { (g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g); }; f",
            "f() { if true; then { trap 'rm -f \"$tmp\"' RETURN INT; }; fi; }; f",
            "f() { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; true | g; }; f",
            "f() { true | { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g; }; }; f",
            "shopt -s lastpipe; f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
    }

    fn assert_9002(warned: &[&str], silent: &[&str]) {
        let count = |script| codes(script, &[]).iter().filter(|&&c| c == 9002).count();
        for script in warned {
            assert_eq!(count(script), 1, "{script}");
        }
        for script in silent {
            assert_eq!(count(script), 0, "{script}");
        }
    }

    /// Bash leaves the file at a normal exit in the first list. In the second one the signal traps clean
    /// nothing up, or the last trap does stop the process.
    #[test]
    fn a_kill_that_sends_no_signal_is_no_cleanup() {
        for probe in [
            "kill -0 \"$pid\"",
            "kill -s 0 \"$pid\"",
            "kill -n 0 \"$pid\"",
            "kill -EXIT \"$pid\"",
            "kill -l",
            "command kill -0 \"$pid\"",
            "kill -s TERM -s 0 \"$pid\"",
            // Only `-s` and `-n` can follow. Bash takes this one as a process, and stops none.
            "kill -0 -TERM \"$pid\"",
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
                "trap 'kill \"$pid\"' INT; trap 'kill -0 -n 15 \"$pid\"' EXIT; work",
                "trap 'kill \"$pid\"' INT; trap 'kill -0 $flags -s TERM \"$pid\"' EXIT; work",
                "flags='-s TERM'; trap 'kill \"$pid\"' INT; trap 'kill -0 $flags \"$pid\"' EXIT; work",
            ],
        );
    }

    /// Bash leaves the file at a normal exit in the first list, where `end` has nothing left to remove
    /// it. In the second list the first `end` runs, or may run, before another one replaces it.
    #[test]
    fn a_cleanup_function_that_is_replaced_before_the_exit_is_none() {
        let traps = "end() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; trap end EXIT";
        for (rest, count) in [
            ("end() { :; }; work", 1),
            ("work || exit_code=1; { end() { :; }; }", 1),
            ("unset -f end; work", 1),
            ("fail() { exit 1; }; end() { :; }; work", 1),
            ("end() { :; }; end() { rm -f \"$tmp\"; }; work", 0),
            ("work; exit; end() { :; }", 0),
            ("while true; do work && exit; done; end() { :; }", 0),
            ("main() { work; exit; }; main; end() { :; }", 0),
            ("work; end; end() { :; }", 0),
            ("work; \"$1\"; end() { :; }", 0),
            (". ./main.sh; end() { :; }", 0),
            ("if work; then end() { :; }; fi", 0),
            ("work && unset -f end", 0),
            ("command unset -f end; work", 1),
            ("builtin unset -f end; work", 1),
            // Another process can't take the function away.
            ("busybox unset -f end; work", 0),
            ("run unset -f end; work", 0),
            ("(end() { :; }); work", 0),
            ("stop() { end() { :; }; }; work", 0),
            // Here a command that fails ends the script.
            ("set -e; work; end() { :; }", 0),
            ("set -e; [[ $1 ]]; end() { :; }", 0),
            ("set -e; (( $# )); end() { :; }", 0),
            ("set -e; work; unset -f end", 0),
            ("trap 'exit 1' ERR; work; end() { :; }", 0),
            ("set -e; end() { :; }; work", 1),
            ("set -e; fail() { work; }; unset -f end; fail", 1),
            // And here a variable without a value does.
            ("set -u; echo \"$name\"; end() { :; }", 0),
            ("set -o nounset; x=${name%/}; end() { :; }", 0),
            ("set -u; echo $((name + 1)); unset -f end", 0),
            (": \"${name?}\"; end() { :; }", 0),
            (": \"${name:?no name}\"; end() { :; }", 0),
            ("set -u; : \"${name:-a}${name+b} $# $?\"; end() { :; }", 1),
            ("set -u; end() { :; }; echo \"$name\"", 1),
            ("echo \"$name\"; end() { :; }", 1),
            // The shell refuses to replace the function, or does not come to run `unset`.
            ("readonly -f end; unset -f end", 0),
            ("readonly -f end; end() { :; }", 0),
            ("declare -fr end; unset -f end", 0),
            ("typeset -r -f end; unset -f end", 0),
            ("unset -f end \"${name?}\"", 0),
            ("x=${name?} unset -f end", 0),
            ("unset -f end 2>\"${name?}\"", 0),
            ("unset -f end >/missing/file", 0),
            ("readonly x=1; declare -f; unset -f end 2>/dev/null", 1),
        ] {
            let script = format!("{traps}; {rest}");
            let found = codes(&script, &[]).iter().filter(|&&c| c == 9002).count();
            assert_eq!(found, count, "{script}");
        }
        // The subshell runs its trap before the script comes to the second `end`.
        assert_9002(
            &[],
            &[
                "end() { rm -f \"$tmp\"; }; (trap 'rm -f \"$tmp\"' INT; trap end EXIT; work); end() { :; }",
            ],
        );
    }

    /// Bash 5.2 leaves the file at a normal exit in the first list: it runs the last part of the
    /// pipeline in a child, because `lastpipe` comes later or because of job control. It removes the
    /// file in the other ones.
    #[test]
    fn lastpipe_only_counts_where_it_works() {
        let set_in = |script: &str| script.replace("PIPE", "true | trap 'rm -f \"$tmp\"' EXIT");
        let warned = [
            "PIPE; shopt -s lastpipe; work",
            "PIPE; on() { shopt -s lastpipe; }; on; work",
            "for i in 1 2; do PIPE; done; shopt -s lastpipe",
            "(PIPE; work); shopt -s lastpipe",
            "shopt -s lastpipe; set -m; PIPE; work",
            "set -m; shopt -s lastpipe; PIPE; work",
            "set -o monitor; shopt -s lastpipe; PIPE; work",
            "set -eo monitor; shopt -s lastpipe; PIPE; work",
            "set -o errexit -m positional; shopt -s lastpipe; PIPE; work",
            "set -m; set positional +m; shopt -s lastpipe; PIPE; work",
            "set -m; shopt -s lastpipe; if work; then PIPE; fi",
            "set -m; shopt -s lastpipe; PIPE; set +m",
            "shopt -so monitor; shopt -s lastpipe; PIPE",
            "set -m; shopt -u monitor; shopt -s lastpipe; PIPE",
            "set -m; shopt -s lastpipe; PIPE; eval 'set +m'",
        ];
        let silent = [
            "shopt -s lastpipe; PIPE; work",
            "for i in 1 2; do PIPE; shopt -s lastpipe; done",
            "on() { shopt -s lastpipe; }; on; PIPE",
            "set -m; set +m; shopt -s lastpipe; PIPE",
            "busybox set -m; shopt -s lastpipe; PIPE",
            "set -m; set +o monitor; shopt -s lastpipe; PIPE",
            "set -m; shopt -uo monitor; shopt -s lastpipe; PIPE",
            "off() { set +m; }; set -m; off; shopt -s lastpipe; PIPE",
            "work && set -m; shopt -s lastpipe; PIPE",
            "set -m; shopt -s lastpipe; for i in 1 2; do PIPE; set +m; done",
            "set -- -m; shopt -s lastpipe; PIPE",
            "set - -m; shopt -s lastpipe; PIPE",
            "set positional -m; shopt -s lastpipe; PIPE",
            "set -o errexit monitor; shopt -s lastpipe; PIPE",
            "set \"$1\" -m; shopt -s lastpipe; PIPE",
            "set -m; set \"$1\" +m; shopt -s lastpipe; PIPE",
            "shopt -s monitor; shopt -s lastpipe; PIPE",
            "set -m; eval 'set +m'; shopt -s lastpipe; PIPE",
            "set -m; . ./options.sh; shopt -s lastpipe; PIPE",
            "set -m; \"$1\" +m; shopt -s lastpipe; PIPE",
            "set -m; trap 'set +m' DEBUG; shopt -s lastpipe; PIPE",
        ];
        for script in warned {
            let script = format!("trap 'rm -f \"$tmp\"' INT; {}", set_in(script));
            assert_9002(&[&script], &[]);
        }
        for script in silent {
            let script = format!("trap 'rm -f \"$tmp\"' INT; {}", set_in(script));
            assert_9002(&[], &[&script]);
        }
        for script in [
            // A subshell has no job control, so there the last part runs in the subshell itself.
            "set -m; shopt -s lastpipe; (trap 'rm -f \"$tmp\"' INT; PIPE; work)",
            "f() { trap 'rm -f \"$tmp\"' INT; PIPE; }; shopt -s lastpipe; f",
        ] {
            assert_9002(&[], &[&set_in(script)]);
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
}
