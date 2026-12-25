//! Diagnostics beyond the upstream rule set (SC9001–SC9002).
use crate::analyzer_lib::DataSource;
use crate::analyzer_lib::DataType;
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as StackScope;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_modified_variables;
use crate::analyzer_lib::has_flag;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::warn;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_ext;
use crate::ast_lib::oversimplify;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_reference;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::collections::HashMap;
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
fn trap_action(token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        crate::cfg::is_variable_name(&name).then(|| format!("${{{name}}}"))
    })
}

fn trap(token: &Token) -> Option<(String, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = trap_action(args.next()?)?;
    if action == "--" {
        action = trap_action(args.next()?)?;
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
fn only_passes_the_signal_on(words: &[Token]) -> bool {
    let mut targets = 0;
    let mut signal = false;
    let mut operands = false;
    let mut args = words.iter().skip(1);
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

/// Whether a command with this name and these words stops or removes something.
fn cleans_up(name: Option<&str>, words: &[Token]) -> bool {
    match name {
        Some("rm" | "rmdir" | "cleanup") => true,
        Some("kill") => !only_passes_the_signal_on(words),
        Some("docker" | "podman") => has_engine_verb(words),
        Some(_) => false,
        None => words.first().is_some_and(has_variable) && has_engine_verb(words),
    }
}

/// The parsed handler `action`, when it stops or removes something.
fn cleanup_handler(action: &str) -> Option<Token> {
    let parsed =
        crate::parser::parse_script_with("-", action, true, Some(crate::interface::Shell::Bash));
    let root = parsed.root?;
    let mut cleanup = false;
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner {
            cleanup |= cleans_up(get_command_name(t).as_deref(), words);
        }
    });
    cleanup.then_some(root)
}

fn has_variable(word: &Token) -> bool {
    let mut variable = false;
    word.visit_preorder(&mut |part| {
        variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
    });
    variable
}

/// Whether a container engine with these words stops or removes a container.
fn has_engine_verb(words: &[Token]) -> bool {
    words
        .get(1)
        .and_then(get_literal_string)
        .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"))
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

/// Whether `signal` is INT, TERM or HUP, by name or by number.
fn ends_the_shell(signal: &str) -> bool {
    matches!(
        signal,
        "INT" | "SIGINT" | "2" | "TERM" | "SIGTERM" | "15" | "HUP" | "SIGHUP" | "1"
    )
}

/// What the positional parameters are called here. `shift` and `set --` change them all.
const POSITIONAL: &str = "@";
/// What the background commands of a shell are called here. A new one changes `$!` and the jobs.
const JOBS: &str = "!";

/// The variables that the text of `token` depends on. `$$` and `$0` are the same in every subshell.
fn variables_in(token: &Token) -> Vec<String> {
    let mut names = Vec::new();
    token.visit_preorder(&mut |part| match &*part.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let name = get_braced_reference(&oversimplify_concat(op));
            match name.as_str() {
                "$" | "0" => {}
                "*" | "#" => names.push(POSITIONAL.into()),
                _ if is_positional(&name) => names.push(POSITIONAL.into()),
                _ => names.push(name),
            }
        }
        InnerToken::TA_Variable { name, .. } => names.push(name.clone()),
        InnerToken::T_SimpleCommand { .. } if get_command_name(part).as_deref() == Some("jobs") => {
            names.push(JOBS.into());
        }
        _ => {}
    });
    names
}

fn is_positional(name: &str) -> bool {
    name == POSITIONAL || (!name.is_empty() && name.bytes().all(|c| c.is_ascii_digit()))
}

/// The name in a text that is one variable and nothing else, as `${name}`.
fn only_variable(text: &str) -> Option<&str> {
    let name = text.strip_prefix("${")?.strip_suffix('}')?;
    (crate::cfg::is_variable_name(name) || is_positional(name)).then_some(name)
}

/// What stands between the braces of an expansion. `${tmp:?}` and `${tmp:-text}` are the value of
/// `tmp` too.
fn expanded(op: &Token) -> String {
    let text = oversimplify_concat(op);
    let name = get_braced_reference(&text);
    let is_value = text.strip_prefix(name.as_str()).is_some_and(|rest| {
        rest.strip_prefix(':')
            .unwrap_or(rest)
            .starts_with(['?', '-', '='])
    });
    if is_value { name } else { text }
}

/// The text of a word without its quotes, with each variable as `${name}`. Two words with the same
/// text and the same variables name the same thing.
fn text_of(word: &Token) -> String {
    get_literal_string_ext(word, &|part| {
        Some(match part {
            InnerToken::T_DollarBraced { op, .. } => format!("${{{}}}", expanded(op)),
            InnerToken::T_Glob(glob) => glob.clone(),
            other => {
                let mut words = Vec::new();
                other.for_each_child(|c| words.extend(oversimplify(c)));
                format!("$({})", words.join(" "))
            }
        })
    })
    .unwrap_or_default()
}

/// A word of a handler, or of a function that it calls.
#[derive(Clone, Copy)]
struct HandlerWord<'a> {
    token: &'a Token,
    /// Whether a function holds it. There `$1` is an argument of the function.
    in_function: bool,
    /// Whether its command may remove more than what the word names, as `rm -r` and `find` do.
    wide: bool,
}

/// Something that a handler names.
struct Named {
    text: String,
    /// The variables that it depends on, without those that the handler sets itself.
    variables: Vec<String>,
    wide: bool,
    /// Whether it is a pattern or a changed value, such as `$tmp.*` and `${files[@]}`.
    pattern: bool,
}

struct Cleanup {
    /// What the handler stops or removes.
    targets: Vec<Named>,
    /// All that it names.
    named: Vec<Named>,
    /// Whether it calls a function `cleanup` that the script doesn't define.
    unknown: bool,
}

/// What a command that is no `cleanup` stops or removes.
fn targets_of<'w>(name: Option<&str>, words: &'w [Token]) -> Vec<&'w Token> {
    let removes_files = matches!(name, Some("rm" | "rmdir"));
    let operands = words.iter().skip(match name {
        Some("rm" | "rmdir" | "kill") => 1,
        _ => 2,
    });
    let (variable, literal): (Vec<_>, Vec<_>) = operands.partition(|word| has_expansion(word));
    let literal = literal
        .into_iter()
        .filter(|word| !text_of(word).starts_with('-'));
    if removes_files {
        variable.into_iter().chain(literal).collect()
    } else if variable.is_empty() {
        literal.collect()
    } else {
        // The literal ones are a signal or a timeout.
        variable
    }
}

fn has_expansion(word: &Token) -> bool {
    get_literal_string(word).is_none()
}

fn is_recursive(words: &[Token]) -> bool {
    words.iter().skip(1).any(|word| {
        get_literal_string(word).is_some_and(|flag| {
            flag == "--recursive"
                || (flag.starts_with('-') && !flag.starts_with("--") && flag.contains(['r', 'R']))
        })
    })
}

/// The part of a script that one shell runs, or the body of a function.
struct TrapScope<'a> {
    token: &'a Token,
    /// The scope around it.
    parent: Option<usize>,
    /// The tokens in it, without those of the scopes in it.
    tokens: Vec<&'a Token>,
    /// The handlers of its EXIT traps that clean up.
    exits: Vec<Token>,
    /// The traps that clean up at a signal, and not without one.
    signal_traps: Vec<(&'a Token, Token)>,
}

impl<'a> TrapScope<'a> {
    const fn new(token: &'a Token, parent: Option<usize>) -> Self {
        Self {
            token,
            parent,
            tokens: Vec::new(),
            exits: Vec::new(),
            signal_traps: Vec::new(),
        }
    }

    fn is_function(&self) -> bool {
        matches!(&*self.token.inner, InnerToken::T_Function { .. })
    }

    fn visit(&mut self, token: &'a Token) {
        self.tokens.push(token);
        let Some((action, signals)) = trap(token) else {
            return;
        };
        if signals.iter().any(|s| matches!(s.as_str(), "EXIT" | "0")) {
            self.exits.extend(cleanup_handler(&action));
            return;
        }
        // RETURN and ERR are no signals: the trap also runs when a function returns or a command
        // fails. Outside a function a RETURN trap only runs in a sourced file, and a subshell of a
        // function does not run it.
        let no_signal = |s: &String| s == "ERR" || (self.is_function() && s == "RETURN");
        if !signals.iter().any(no_signal)
            && signals.iter().any(|s| ends_the_shell(s))
            && let Some(handler) = cleanup_handler(&action)
        {
            self.signal_traps.push((token, handler));
        }
    }
}

fn trap_scopes<'a>(params: &Parameters, root: &'a Token) -> Vec<TrapScope<'a>> {
    let mut scopes = vec![TrapScope::new(root, None)];
    let mut pending = Vec::new();
    root.inner.for_each_child(|c| pending.push((c, 0)));
    while let Some((token, mut scope)) = pending.pop() {
        if matches!(&*token.inner, InnerToken::T_Function { .. })
            || runs_in_a_subshell(params, token)
        {
            scopes.push(TrapScope::new(token, Some(scope)));
            scope = scopes.len() - 1;
        } else {
            scopes[scope].visit(token);
        }
        token.inner.for_each_child(|c| pending.push((c, scope)));
    }
    scopes
}

/// What the shell of a scope does to the variables, and which functions it calls.
#[derive(Default)]
struct ScopeFacts {
    sets: HashSet<String>,
    /// The variables that a function declares for itself.
    locals: HashSet<String>,
    callees: Vec<usize>,
    callers: Vec<usize>,
    /// The scope and the functions that its shell calls, and what their EXIT traps clean up.
    run: OnceCell<Vec<usize>>,
    exits: OnceCell<Vec<Cleanup>>,
    /// The variables that they set in the shell.
    changes: OnceCell<HashSet<String>>,
}

/// The scopes of a script with what it takes to compare the traps of two shells.
struct TrapScopes<'a> {
    scopes: Vec<TrapScope<'a>>,
    facts: Vec<ScopeFacts>,
    functions: HashMap<&'a str, Vec<usize>>,
    /// The variables that the values of a variable are made from.
    origins: HashMap<String, HashSet<String>>,
}

impl<'a> TrapScopes<'a> {
    fn new(scopes: Vec<TrapScope<'a>>) -> Self {
        let mut functions: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, scope) in scopes.iter().enumerate() {
            if let InnerToken::T_Function { name, .. } = &*scope.token.inner {
                functions.entry(name).or_default().push(index);
            }
        }
        let facts = scopes.iter().map(|_| ScopeFacts::default()).collect();
        let mut this = Self {
            scopes,
            facts,
            functions,
            origins: HashMap::new(),
        };
        // `${tmp:=value}` sets nothing when the script has set `tmp` elsewhere.
        let mut defaults = Vec::new();
        for index in 0..this.scopes.len() {
            this.collect(index, &mut defaults);
        }
        if !defaults.is_empty() {
            let sets = this.facts.iter().flat_map(|facts| &facts.sets);
            let assigned: HashSet<String> = sets.cloned().collect();
            defaults.retain(|(_, name)| !assigned.contains(name));
        }
        for (index, name) in defaults {
            this.facts[index].sets.insert(name);
        }
        this
    }

    fn collect(&mut self, index: usize, defaults: &mut Vec<(usize, String)>) {
        let scope = &self.scopes[index];
        let is_function = scope.is_function();
        if let Some(parent) = scope.parent
            && matches!(
                &*scope.token.inner,
                InnerToken::T_Backgrounded(_) | InnerToken::T_CoProcBody(_)
            )
        {
            self.facts[parent].sets.insert(JOBS.into());
        }
        let mut called = HashSet::new();
        for token in &scope.tokens {
            let name = get_command_name(token);
            let declares_local = is_function
                && matches!(name.as_deref(), Some("local" | "declare" | "typeset"))
                && !has_flag(token, "g");
            for (_, _, variable, data) in get_modified_variables(token) {
                let (DataType::DataString(source) | DataType::DataArray(source)) = data;
                if let DataSource::SourceFrom(values) = &source {
                    let origins = self.origins.entry(variable.clone()).or_default();
                    origins.extend(values.iter().flat_map(variables_in));
                }
                if declares_local {
                    self.facts[index].locals.insert(variable);
                } else if matches!(&*token.inner, InnerToken::T_DollarBraced { .. }) {
                    defaults.push((index, variable));
                } else if !matches!(
                    source,
                    DataSource::SourceDeclaration | DataSource::SourceChecked
                ) {
                    self.facts[index].sets.insert(variable);
                }
            }
            let facts = &mut self.facts[index];
            match (name.as_deref(), &*token.inner) {
                (Some("shift"), _) => {
                    facts.sets.insert(POSITIONAL.into());
                }
                (Some("eval"), InnerToken::T_SimpleCommand { words, .. }) => {
                    facts.sets.extend(set_by_eval(words));
                }
                _ => {}
            }
            for &callee in name
                .and_then(|name| self.functions.get(name.as_str()))
                .into_iter()
                .flatten()
            {
                // A function that calls itself has another caller, or none.
                if callee != index && called.insert(callee) {
                    self.facts[index].callees.push(callee);
                    self.facts[callee].callers.push(index);
                }
            }
        }
    }

    /// The scope and the functions that its shell calls.
    fn with_callees(&self, scope: usize) -> Vec<usize> {
        let mut found = vec![scope];
        let mut seen = HashSet::from([scope]);
        let mut next = 0;
        while let Some(&index) = found.get(next) {
            next += 1;
            let callees = self.facts[index].callees.iter().copied();
            found.extend(callees.filter(|&callee| seen.insert(callee)));
        }
        found
    }

    /// The variables that the values of `names` are made from.
    fn origins_of(&self, names: &[String]) -> HashSet<&str> {
        let mut found = HashSet::new();
        let mut pending: Vec<&str> = names.iter().map(String::as_str).collect();
        while let Some(name) = pending.pop() {
            for origin in self.origins.get(name).into_iter().flatten() {
                if found.insert(origin.as_str()) {
                    pending.push(origin);
                }
            }
        }
        found
    }

    /// Reads what a handler cleans up, also in the functions of the script that it calls.
    fn cleanup(&self, handler: &Token) -> Cleanup {
        // The words that the handler sets a variable to. An argument of a function is one too.
        let mut values: HashMap<&str, Vec<HandlerWord>> = HashMap::new();
        let mut targets = Vec::new();
        let mut named = Vec::new();
        let mut unknown = false;
        let mut seen = HashSet::new();
        let mut pending = vec![(handler, false)];
        while let Some((token, in_function)) = pending.pop() {
            let word = |token, wide| HandlerWord {
                token,
                in_function,
                wide,
            };
            match &*token.inner {
                InnerToken::T_ForIn { var, items, .. }
                | InnerToken::T_SelectIn { var, items, .. } => {
                    let items = items.iter().map(|item| word(item, false));
                    named.extend(items.clone());
                    values.entry(var).or_default().extend(items);
                }
                InnerToken::T_Assignment { var, value, .. } => {
                    named.push(word(value, false));
                    values.entry(var).or_default().push(word(value, false));
                }
                InnerToken::T_SimpleCommand { words, .. } => {
                    let name = get_command_name(token);
                    let name = name.as_deref();
                    let functions = name.and_then(|name| self.functions.get(name));
                    let arguments = words.iter().skip(1);
                    if let Some(functions) = functions {
                        let arguments = arguments.clone().map(|argument| word(argument, false));
                        values.entry(POSITIONAL).or_default().extend(arguments);
                        for &function in functions {
                            if seen.insert(function) {
                                self.scopes[function]
                                    .token
                                    .inner
                                    .for_each_child(|c| pending.push((c, true)));
                            }
                        }
                    } else if name == Some("cleanup") {
                        unknown = true;
                    } else if cleans_up(name, words) {
                        targets.extend(targets_of(name, words).into_iter().map(|t| word(t, false)));
                    }
                    let wide = match name {
                        Some("rm") => is_recursive(words),
                        Some(
                            "rmdir" | "kill" | "docker" | "podman" | "echo" | "printf" | "trap"
                            | "exit" | "return" | "cd" | "[" | "test" | "wait" | "local"
                            | "declare" | "typeset",
                        )
                        | None => false,
                        Some(_) => functions.is_none(),
                    };
                    if !matches!(name, Some("echo" | "printf")) {
                        named.extend(arguments.map(|argument| word(argument, wide)));
                    }
                }
                _ => {}
            }
            token
                .inner
                .for_each_child(|c| pending.push((c, in_function)));
        }
        if targets.is_empty() {
            // Only the name of a function `cleanup` tells that it cleans up.
            targets.extend(named.iter().filter(|word| has_expansion(word.token)));
        }
        Cleanup {
            targets: resolve(targets, &values),
            named: resolve(named, &values),
            unknown,
        }
    }

    /// Whether the EXIT trap `exit` of a shell around cleans up `target`. `own` holds what the
    /// shells between them have set.
    fn covers(&self, exit: &Cleanup, target: &Named, own: &BTreeSet<&str>) -> bool {
        // Whether the variables have the same value in both shells.
        let same_values = !target
            .variables
            .iter()
            .any(|name| own.contains(name.as_str()));
        if same_values && exit.unknown {
            return true;
        }
        let origins = self.origins_of(&target.variables);
        exit.named.iter().any(|named| {
            // `rm -r "$dir"` removes a file with a name made from `$dir`, wherever it was set.
            let holds = (named.pattern || (named.wide && only_variable(&named.text).is_some()))
                && named
                    .variables
                    .iter()
                    .any(|name| origins.contains(name.as_str()) && !own.contains(name.as_str()));
            holds || (same_values && self.names(named, target))
        })
    }

    /// Whether `named` names `target` too, where the variables have the same values for both.
    fn names(&self, named: &Named, target: &Named) -> bool {
        let shares = |names: &[String]| names.iter().any(|name| target.variables.contains(name));
        (named.text == target.text && named.variables == target.variables)
            // A file in a directory.
            || (named.wide
                && !named.text.is_empty()
                && named.variables.iter().all(|name| target.variables.contains(name))
                && target
                    .text
                    .strip_prefix(&named.text)
                    .is_some_and(|rest| rest.starts_with('/')))
            || (named.pattern && (shares(&named.variables) || starts_like(&named.text, target)))
            // A list of files, such as `files=("$tmp")`.
            || {
                let origins = self.origins_of(&named.variables);
                target.variables.iter().any(|name| origins.contains(name.as_str()))
            }
    }

    fn callees(&self, scope: usize) -> &[usize] {
        self.facts[scope]
            .run
            .get_or_init(|| self.with_callees(scope))
    }

    /// What the EXIT traps clean up that a scope and the functions that it calls set.
    fn exit_cleanups(&self, scope: usize) -> &[Cleanup] {
        self.facts[scope].exits.get_or_init(|| {
            let run = self.callees(scope).iter();
            run.flat_map(|&s| &self.scopes[s].exits)
                .map(|handler| self.cleanup(handler))
                .collect()
        })
    }

    /// Whether every shell that runs the trap `handler` of `scope` cleans up at its normal end, or
    /// a shell around it does.
    ///
    /// An EXIT trap of the same shell counts whatever it cleans up. One of a shell around it has to
    /// name the same things, and the shells between them must not have changed the variables.
    fn is_covered(&self, scope: usize, handler: &Token) -> bool {
        let cleanup = self.cleanup(handler);
        let mut depends_on: HashSet<&str> = HashSet::new();
        for target in &cleanup.targets {
            depends_on.extend(target.variables.iter().map(String::as_str));
            depends_on.extend(self.origins_of(&target.variables));
        }
        let mut seen = HashSet::new();
        // The scopes still to look at. With each comes which of the variables have another value
        // around the scopes that led to it, and whether one of these is a subshell.
        let mut pending = vec![(scope, BTreeSet::new(), false)];
        while let Some((index, mut own, in_subshell)) = pending.pop() {
            if !seen.insert((index, own.clone(), in_subshell)) {
                continue;
            }
            let run = self.callees(index);
            if !in_subshell && run.iter().any(|&s| !self.scopes[s].exits.is_empty()) {
                continue;
            }
            if in_subshell {
                let exits = self.exit_cleanups(index);
                let covered = |t| exits.iter().any(|exit| self.covers(exit, t, &own));
                if !exits.is_empty() && cleanup.targets.iter().all(covered) {
                    continue;
                }
            }
            let scope = &self.scopes[index];
            let Some(parent) = scope.parent else {
                return false;
            };
            if scope.is_function() {
                let locals = &self.facts[index].locals;
                let is_own = |name: &&str| *name == POSITIONAL || locals.contains(*name);
                own.extend(depends_on.iter().copied().filter(is_own));
                // The shell that calls it runs it. Without a call, that is taken to be the shell
                // that defines it.
                let callers = &self.facts[index].callers;
                let callers = if callers.is_empty() {
                    std::slice::from_ref(&parent)
                } else {
                    callers
                };
                pending.extend(callers.iter().map(|&c| (c, own.clone(), in_subshell)));
            } else {
                if cleanup.unknown {
                    return false;
                }
                let changes = self.changes(index);
                let is_own = |name: &&str| *name == "BASHPID" || changes.contains(*name);
                own.extend(depends_on.iter().copied().filter(is_own));
                pending.push((parent, own, true));
            }
        }
        true
    }

    /// The variables that `scope` and the functions that it calls set in its shell.
    fn changes(&self, scope: usize) -> &HashSet<String> {
        self.facts[scope].changes.get_or_init(|| {
            let mut changes = self.facts[scope].sets.clone();
            for &callee in self.callees(scope).iter().skip(1) {
                let ScopeFacts { sets, locals, .. } = &self.facts[callee];
                let is_global = |name: &&String| *name != POSITIONAL && !locals.contains(*name);
                changes.extend(sets.iter().filter(is_global).cloned());
            }
            changes
        })
    }
}

/// The variables that `eval` sets in a text that the script holds.
fn set_by_eval(words: &[Token]) -> Vec<String> {
    let text: Vec<_> = words.iter().skip(1).map(text_of).collect();
    let parsed = crate::parser::parse_script_with(
        "-",
        &text.join(" "),
        true,
        Some(crate::interface::Shell::Bash),
    );
    let mut names = Vec::new();
    if let Some(root) = parsed.root {
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_Assignment { var, .. } = &*t.inner {
                names.push(var.clone());
            }
        });
    }
    names
}

/// The words with the variables that the handler sets replaced by their values.
fn resolve(words: Vec<HandlerWord>, values: &HashMap<&str, Vec<HandlerWord>>) -> Vec<Named> {
    let values_of = |name: &str, in_function: bool| {
        if !is_positional(name) {
            values.get(name)
        } else if in_function {
            values.get(POSITIONAL)
        } else {
            None
        }
    };
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = words;
    while let Some(word) = pending.pop() {
        if let InnerToken::T_Array(elements) = &*word.token.inner {
            pending.extend(elements.iter().map(|token| HandlerWord { token, ..word }));
            continue;
        }
        let mut text = text_of(word.token);
        if let Some(name) = only_variable(&text)
            && let Some(values) = values_of(name, word.in_function)
        {
            if seen.insert((name.to_string(), word.wide)) {
                pending.extend(values.iter().map(|value| HandlerWord {
                    wide: word.wide || value.wide,
                    ..*value
                }));
            }
            continue;
        }
        let mut variables = Vec::new();
        let mut replaced = HashSet::new();
        let mut names: Vec<_> = variables_in(word.token)
            .into_iter()
            .map(|name| (name, word.in_function))
            .collect();
        names.reverse();
        while let Some((name, in_function)) = names.pop() {
            if let Some(values) = values_of(&name, in_function) {
                if replaced.insert(name) {
                    names.extend(values.iter().flat_map(|value| {
                        let names = variables_in(value.token).into_iter();
                        names.map(|name| (name, value.in_function))
                    }));
                }
            } else {
                variables.push(name);
            }
        }
        // `kill -- "-$pid"` stops the group of the process.
        if !variables.is_empty()
            && let Some(rest) = text.strip_prefix('-')
        {
            text = rest.into();
        }
        if text.len() > 1 && text.ends_with('/') {
            text.pop();
        }
        // A job number.
        if text.starts_with('%') {
            variables.push(JOBS.into());
        }
        resolved.push(Named {
            pattern: is_pattern(word.token),
            wide: word.wide,
            text,
            variables,
        });
    }
    resolved
}

/// Whether the text before the first glob character of `pattern` starts the target.
fn starts_like(pattern: &str, target: &Named) -> bool {
    let start = pattern.split(['*', '?', '[', '{', '$']).next();
    start.is_some_and(|start| !start.is_empty() && target.text.starts_with(start))
}

/// Whether a word is more than text and the values of variables.
fn is_pattern(word: &Token) -> bool {
    let mut pattern = false;
    word.visit_preorder(&mut |part| {
        pattern |= match &*part.inner {
            InnerToken::T_DollarBraced { op, .. } => {
                let name = expanded(op);
                name != "$" && !crate::cfg::is_variable_name(&name) && !is_positional(&name)
            }
            InnerToken::T_Glob(_)
            | InnerToken::T_Extglob { .. }
            | InnerToken::T_BraceExpansion(_)
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_) => true,
            _ => false,
        };
    });
    pattern
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    let mut scopes = trap_scopes(params, root);
    let mut has_exits = false;
    for scope in &mut scopes {
        if !scope.exits.is_empty() {
            has_exits = true;
            scope.signal_traps.clear();
        }
    }
    if scopes.iter().all(|scope| scope.signal_traps.is_empty()) {
        return;
    }
    let scopes = TrapScopes::new(scopes);
    for (index, scope) in scopes.scopes.iter().enumerate() {
        for (token, handler) in &scope.signal_traps {
            if !has_exits || !scopes.is_covered(index, handler) {
                warn(
                    out,
                    token.id(),
                    9002,
                    "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.",
                );
            }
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

    /// The shell around a subshell runs its own EXIT trap later. Bash and dash remove the file at a
    /// normal exit in the second list, where the script names it outside the subshell. An EXIT trap
    /// in the subshell would remove it too early. They leave the file or the process in the first
    /// list, where only the subshell knows it or the EXIT trap names something else. What a function
    /// `cleanup` does that the script doesn't define is not known, so it warns there.
    #[test]
    fn an_exit_trap_covers_what_a_subshell_has_not_named_itself() {
        let exit = "trap 'rm -f \"$tmp\"' EXIT; ";
        let own = [
            "{ trap 'rm -f \"$tmp\"' INT; tmp=$(mktemp); } | cat",
            "true | { read -r tmp; trap 'rm -f \"$tmp\"' INT; }",
            "{ tmp=$(mktemp); trap 'rm -f \"$tmp\"; exit 1' INT; } & wait",
            "(tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT)",
            "cat < <(tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT)",
            "coproc { tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT; }; wait",
            "{ set_name() { tmp=$(mktemp); }; set_name; trap 'rm -f \"$tmp\"' INT; } & wait",
            "{ sleep 9 & child=$!; trap 'kill \"$child\"' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill $!' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill $(jobs -p)' TERM; wait; } | cat",
            "{ sleep 9 & trap 'kill -- -$BASHPID' TERM; wait; } | cat",
            "{ tmp=$(mktemp); { trap 'rm -f \"$tmp\"' INT; work; } & wait; } | cat",
            "f() { { tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT; } & wait; }; f",
            "f() { { trap 'cleanup' INT; } & wait; }; f",
            "{ trap 'cleanup' INT; work; } | cat",
            "{ trap 'rm -f /tmp/lock' INT; work; } | cat",
        ];
        let known = [
            "{ trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "{ trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT; work; } & wait",
            "(trap 'rm -f \"$tmp\"; exit 1' INT; work)",
            "x=$(trap 'rm -f \"$tmp\"' INT; work)",
            "cat < <(trap 'rm -f \"$tmp\"' INT; work)",
            "coproc { trap 'rm -f \"$tmp\"' INT; work; }; wait",
            "{ { trap 'rm -f \"$tmp\"' INT; work; } | cat; } & wait",
            "f() { { trap 'rm -f \"$tmp\"' INT; work; } & wait; }; f",
            "(f() { trap 'rm -f \"$tmp\"' INT; }; f; work)",
        ];
        for script in own {
            assert_9002(
                &[&format!("{exit}{script}"), &format!("{script}; {exit}")],
                &[],
            );
        }
        for script in known {
            assert_9002(
                &[script],
                &[&format!("{exit}{script}"), &format!("{script}; {exit}")],
            );
        }
    }

    /// Bash and dash leave the file at a normal exit in the first list, and remove it in the second
    /// one. An EXIT trap in a subshell only covers the functions that this subshell calls. A
    /// function that sets an EXIT trap may never be called, so it covers nothing without a call.
    #[test]
    fn an_exit_trap_covers_the_functions_that_its_shell_calls() {
        let script = |main: &str| {
            format!("cleanup() {{ rm -f \"$tmp\"; }}; f() {{ trap 'cleanup' INT; work; }}; {main}")
        };
        for main in [
            "{ g() { trap 'cleanup' EXIT; }; f; } | cat",
            "{ f; } | cat",
            "{ trap 'cleanup' EXIT; } | cat; f",
            "f; (trap 'rm -f ./other' EXIT; work)",
            "g() { (trap 'rm -f ./other' EXIT; work); }; g; f",
            "x=$(trap 'rm -f ./other' EXIT; work); f",
            "(trap 'cleanup' EXIT; f); f",
            "g() { h() { trap 'cleanup' INT; }; (trap 'rm -f ./other' EXIT); h; }; g",
        ] {
            assert!(codes(&script(main), &[]).contains(&9002), "{main}");
        }
        assert_9002(
            &["f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT; { f; } | cat"],
            &[
                &script("{ trap 'cleanup' EXIT; f; } | cat"),
                &script("{ trap 'cleanup' EXIT; f; } & wait"),
                &script("(trap 'cleanup' EXIT; f)"),
                &script("g() { f; }; { trap 'cleanup' EXIT; g; } | cat"),
                &script("g() { { trap 'cleanup' EXIT; f; } | cat; }; g"),
                &script("trap 'cleanup' EXIT; { f; } | cat"),
                &script("g() { trap 'cleanup' EXIT; f; }; g"),
                &script("g() { trap 'cleanup' EXIT; }; g; f"),
                &script("f() { trap 'cleanup' INT; [ \"$1\" ] || f 1; }; trap 'cleanup' EXIT; f"),
            ],
        );
    }

    /// The handlers in a subshell and around it run the function `cleanup` that the script defines.
    /// Bash and dash remove the file at a normal exit in the second list, and leave it in the first.
    #[test]
    fn a_defined_cleanup_function_tells_what_it_cleans_up() {
        let around = "cleanup() { rm -f \"$tmp\"; }; trap cleanup EXIT; ";
        for subshell in [
            "{ BODY } | cat",
            "true | { BODY }",
            "{ BODY } & wait",
            "(BODY)",
            "x=$(BODY)",
            "cat < <(BODY)",
            "coproc { BODY }; wait",
            "echo a | while read -r l; do BODY done",
            "f() { { BODY } | cat; }; f",
            "f() { BODY }; f | cat",
        ] {
            let script = |body: &str| format!("{around}{}", subshell.replace("BODY", body));
            assert_9002(
                &[&script("tmp=$(mktemp); trap 'cleanup; exit 1' INT; work;")],
                &[
                    &script("trap cleanup INT TERM; work;"),
                    &script("trap 'cleanup; exit 1' INT; work;"),
                    &script("trap 'rm -f \"$tmp\"' INT; work;"),
                ],
            );
        }
        let below = "{ trap cleanup INT; work; } | cat";
        for body in [
            "remove; }; remove() { rm -f \"$tmp\"",
            "local file=$tmp; rm -f \"$file\"",
            "for file in \"$tmp\" \"$log\"; do rm -f \"$file\"; done",
            "status=$?; rm -f \"$tmp\"; exit $status",
            "find \"$tmp\" -delete",
        ] {
            let function = format!("cleanup() {{ {body}; }}; trap cleanup EXIT; ");
            assert_9002(
                &[&format!("{function}{{ tmp=$(mktemp); {below}; }} & wait")],
                &[
                    &format!("{function}{below}"),
                    &format!("{function}{{ status=1; {below}; }} & wait"),
                ],
            );
        }
        assert_9002(
            &[],
            &[
                "cleanup() { rm -f \"$1\"; }; trap 'cleanup \"$tmp\"' EXIT; { trap 'cleanup \"$tmp\"' INT; work; } | cat",
                "f() { trap cleanup EXIT; { trap cleanup INT; work; } | cat; }; cleanup() { rm -f \"$tmp\"; }; f",
            ],
        );
    }

    /// Bash and dash leave the file at a normal exit in the first list, where the EXIT trap around
    /// the subshell removes something else. They remove it in the second list.
    #[test]
    fn an_exit_trap_around_a_subshell_has_to_name_the_same_thing() {
        assert_9002(
            &[
                "trap 'rm -f ./o' EXIT; (trap 'rm -f ./lock' INT; touch ./lock)",
                "trap 'rm -f ./o' EXIT; x=$(trap 'rm -f ./lock; exit 1' INT; touch ./lock)",
                "trap 'rm -f \"$other\"' EXIT; (trap 'rm -f \"$tmp\"; exit 1' INT; work)",
                "trap 'kill \"$child\"' EXIT; (trap 'rm -f \"$tmp\"; exit 1' INT; work)",
                "trap 'rm -f \"$tmp\"' EXIT; (trap 'rm -f \"$tmp.part\"; exit 1' INT; work)",
                "trap 'rm -f \"$tmp\"' EXIT; { trap 'rm -f \"$tmp\" ./lock' INT; work; } | cat",
                "trap 'echo \"$tmp\"; rm -f ./o' EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                "a=$dir/a b=$dir/b; trap 'rm -rf \"$a\"' EXIT; (trap 'rm -f \"$b\"' INT; work)",
                "trap 'rm -rf ./w*' EXIT; { trap 'rm -f ./v1' INT; work; } | cat",
            ],
            &[
                "trap 'rm -f ./lock ./o' EXIT; { trap 'rm -f ./lock' INT; work; } | cat",
                "trap 'rm -f \"$tmp\"' EXIT; { trap 'rm -f -- ${tmp:?}; exit 1' INT; work; } | cat",
                "trap 'rm -f \"$tmp\" \"$tmp\".*' EXIT; { trap 'rm -f \"$tmp.part\"' INT; work; } | cat",
                "trap 'rm -rf ./d' EXIT; { trap 'rm -f ./d/x' INT; work; } | cat",
                "trap 'rm -rf \"$d\"' EXIT; { trap 'rm -f \"$d/x\"' INT; work; } | cat",
                "trap 'rm -rf \"${d:?}/\"' EXIT; { trap 'rm -f \"$d/x\"' INT; work; } | cat",
                "trap 'rm -rf \"$d\"' EXIT; x=$d/x; { trap 'rm -f \"$x\"' INT; work; } | cat",
                "trap 'rm -rf \"$d\"' EXIT; { x=$(mktemp -p \"$d\"); trap 'rm -f \"$x\"' INT; } | cat",
                "files=(\"$tmp\" ./b); trap 'rm -f \"${files[@]}\"' EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                "trap 'for f in \"$tmp\" ./b; do rm -f \"$f\"; done' EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                "trap 'rm -rf ./w*' EXIT; { trap 'rm -f ./w1' INT; work; } | cat",
                "trap 'kill \"$child\"' EXIT; { trap 'kill -s TERM -- \"-$child\"' INT; work; } | cat",
            ],
        );
    }

    /// Bash leaves the file at a normal exit in the first list, where the subshell changes a
    /// variable of the handler, itself or in a function. It removes the file in the second list,
    /// where the value stays.
    #[test]
    fn a_subshell_that_changes_a_variable_of_the_handler_names_it_itself() {
        let exit = "trap 'rm -f \"$tmp\"' EXIT; ";
        for script in [
            "new() { tmp=$(mktemp); }; (new; trap 'rm -f \"$tmp\"; exit 1' INT; work)",
            "new() { tmp=$(mktemp); }; g() { new; }; { g; trap 'rm -f \"$tmp\"; exit 1' INT; } | cat",
            "f() { tmp=$(mktemp); (trap 'rm -f \"$tmp\"; exit 1' INT; work); }; (f)",
            "f() { local tmp; tmp=$(mktemp); (trap 'rm -f \"$tmp\"; exit 1' INT; work); }; f",
            "(trap 'rm -f \"$tmp\"; exit 1' INT; eval \"tmp=./z\"; work)",
            "(a=./a b=./b; trap 'for f in \"$a\" \"$b\"; do rm -f \"$f\"; done; exit 1' INT; work)",
            "f() { trap 'rm -f \"$tmp\"' INT; work; }; (tmp=./z; f)",
        ] {
            assert_9002(&[&format!("{exit}{script}")], &[]);
        }
        for script in [
            "f() { tmp=$(mktemp); (trap 'rm -f \"$tmp\"; exit 1' INT; work); }; f",
            "{ export tmp; trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "{ readonly tmp; trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "{ h() { local tmp=1; }; h; trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "tmp=./T; { : \"${tmp:=./x}\"; trap 'rm -f \"$tmp\"' INT; work; } | cat",
            "{ [ -n \"$tmp\" ] && trap 'rm -f \"$tmp\"' INT; work; } | cat",
        ] {
            assert_9002(&[], &[&format!("{exit}{script}")]);
        }
        let both = |remove: &str, before: &str| {
            format!("trap '{remove}' EXIT; {{ {before} trap '{remove}' INT; work; }} | cat")
        };
        assert_9002(
            &[
                &both("rm -f \"$1\"", "set -- ./b;"),
                &both("rm -f \"$1\"", "shift;"),
                &both("rm -f \"$x\"", ": \"${x:=./x}\";"),
                &both("kill $!", "sleep 9 &"),
                &both("kill %1", "sleep 9 &"),
                &both("kill $(jobs -p)", "sleep 9 &"),
                &both("rm -f \"./x.$BASHPID\"", ""),
                "f() { trap 'rm -f \"$1\"' INT; work; }; trap 'rm -f \"$1\"' EXIT; { f ./b; } | cat",
            ],
            &[
                &both("rm -f \"$1\"", ""),
                &both("kill $!", ""),
                &both("kill %1", ""),
                &both("kill $(jobs -p)", ""),
                &both("rm -f \"./${0##*/}.lock\"", ""),
                &both("rm -f \"./$(basename \"$0\").$$\"", "set -- ./b;"),
                "f() { trap 'rm -f \"$1\"' EXIT; { trap 'rm -f \"$1\"' INT; work; } | cat; exit; }; f ./b",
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
