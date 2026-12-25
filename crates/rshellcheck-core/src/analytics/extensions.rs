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
use std::collections::hash_map::Entry;
use std::rc::Rc;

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

/// The words of a `trap` that sets a handler: the handler and the signals.
fn trap(token: &Token) -> Option<(&Token, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = args.next()?;
    if get_literal_string(action).as_deref() == Some("--") {
        action = args.next()?;
    }
    if matches!(get_literal_string(action).as_deref(), Some("" | "-")) {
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

/// Whether a command with these words has another one stop or remove something, as `sudo rm`,
/// `xargs rm`, `find -delete` and `git worktree remove` do.
fn cleans_up_through(name: Option<&str>, words: &[Token]) -> bool {
    !prints(name)
        && words.iter().skip(1).any(|word| {
            matches!(
                get_literal_string(word).as_deref(),
                Some("rm" | "rmdir" | "kill" | "remove" | "-delete")
            )
        })
}

fn prints(name: Option<&str>) -> bool {
    matches!(name, Some("echo" | "printf"))
}

fn parse_handler(action: &str) -> Option<Token> {
    crate::parser::parse_script_with("-", action, true, Some(crate::interface::Shell::Bash)).root
}

/// Whether a command in the handler `action` itself stops or removes something.
fn is_cleanup(action: &str) -> bool {
    let mut cleanup = false;
    if let Some(root) = parse_handler(action) {
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner {
                cleanup |= cleans_up(get_command_name(t).as_deref(), words);
            }
        });
    }
    cleanup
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
/// Stands for the unknown variables of a `cleanup` that the script doesn't define. A shell that
/// takes a value from a command, such as `mktemp`, may have set one.
const ANY: &str = "*";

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

/// Something that a handler names.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Named {
    text: String,
    /// The variables that it depends on. One that the handler sets counts as what it is made from.
    variables: BTreeSet<String>,
}

/// The arguments of the functions that a handler calls.
const ARGUMENTS: &str = "()";

/// The variables that a handler has set so far, and what to.
type Values = HashMap<String, BTreeSet<Named>>;

/// What `word` of a handler names. In a function `$1` is an argument.
fn named_by(word: &Token, in_function: bool, values: &Values) -> BTreeSet<Named> {
    let text = text_of(word);
    if let Some(values) = only_variable(&text).and_then(|name| values.get(name)) {
        return values.clone();
    }
    let mut variables = BTreeSet::new();
    for name in variables_in(word) {
        if let Some(values) = values.get(&name) {
            variables.extend(values.iter().flat_map(|value| value.variables.clone()));
        } else if in_function && name == POSITIONAL {
            variables.insert(ARGUMENTS.into());
        } else {
            variables.insert(name);
        }
    }
    // A job number.
    if text.starts_with('%') {
        variables.insert(JOBS.into());
    }
    BTreeSet::from([Named { text, variables }])
}

/// What a command in a handler sets variables to. An empty value resets a variable, so it says
/// nothing about what the handler names. Of a name that `read` sets, only the name is known.
fn set_by(token: &Token, in_function: bool, values: &Values) -> Vec<(String, BTreeSet<Named>)> {
    // `${tmp:=text}` is the value of `tmp`.
    if matches!(&*token.inner, InnerToken::T_DollarBraced { .. }) {
        return Vec::new();
    }
    let mut set = Vec::new();
    for (_, _, variable, data) in get_modified_variables(token) {
        let (DataType::DataString(source) | DataType::DataArray(source)) = data;
        let named: BTreeSet<_> = match source {
            DataSource::SourceDeclaration | DataSource::SourceChecked => continue,
            DataSource::SourceFrom(words) => words
                .iter()
                .filter(|word| !is_empty(word))
                .flat_map(|word| named_by(word, in_function, values))
                .collect(),
            DataSource::SourceExternal | DataSource::SourceInteger => BTreeSet::from([Named {
                text: format!("${{{variable}}}"),
                variables: BTreeSet::new(),
            }]),
        };
        if !named.is_empty() {
            set.push((variable, named));
        }
    }
    set
}

fn runs_a_command(value: &Token) -> bool {
    let mut runs = false;
    value.visit_preorder(&mut |part| {
        runs |= matches!(
            &*part.inner,
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_)
        );
    });
    runs
}

fn is_empty(value: &Token) -> bool {
    match &*value.inner {
        InnerToken::T_Array(elements) => elements.is_empty(),
        _ => get_literal_string(value).is_some_and(|text| text.is_empty()),
    }
}

/// Something that a handler stops or removes.
struct Target {
    named: Named,
    /// The variables that the values of its variables are made from.
    origins: HashSet<String>,
}

/// What a handler does, also in the functions of the script that it calls.
struct Cleanup {
    targets: Vec<Target>,
    /// All that it names: the texts, the variables and what the values of these are made from.
    texts: HashSet<String>,
    variables: HashSet<String>,
    origins: HashSet<String>,
    /// Whether it stops or removes something.
    cleans_up: bool,
    /// Whether it does not tell what: it calls a function `cleanup` that the script doesn't define.
    unknown: bool,
}

impl Cleanup {
    /// Whether this EXIT trap of a shell around cleans up `target`. `own` holds the variables that
    /// the shells between them have set.
    ///
    /// Two names that share a variable count as the same thing. That is right for a file in a
    /// directory and for a list of files, and silent where only the names are alike.
    fn covers(&self, target: &Target, own: &HashSet<&str>) -> bool {
        let Target { named, origins } = target;
        let is_same = |name: &&String| !own.contains(name.as_str());
        if named.variables.is_empty() {
            return self.unknown || self.names(&named.text);
        }
        (self.unknown && named.variables.iter().all(|name| is_same(&name)))
            || named
                .variables
                .iter()
                .filter(is_same)
                .any(|name| self.variables.contains(name) || self.origins.contains(name))
            || origins
                .iter()
                .filter(is_same)
                .any(|name| self.variables.contains(name))
    }

    /// Whether these EXIT traps of a shell around clean up all that this handler does. The same
    /// function `cleanup` does the same in both shells.
    fn is_covered_by(&self, exits: &[&Rc<Self>], own: &HashSet<&str>) -> bool {
        let is_covered = |target| exits.iter().any(|exit| exit.covers(target, own));
        self.targets.iter().all(is_covered)
            && (!self.unknown || (!own.contains(ANY) && exits.iter().any(|exit| exit.unknown)))
    }

    /// Whether it names a text without variables, a directory around it or a pattern for it.
    fn names(&self, target: &str) -> bool {
        self.texts.contains(target)
            || self.texts.iter().any(|text| {
                let start = text.split(['*', '?', '[', '{', '$']).next().unwrap_or("");
                let start = start.trim_end_matches('/');
                !start.is_empty() && target.starts_with(start)
            })
    }
}

/// What a command that is no `cleanup` stops or removes.
fn targets_of<'w>(name: Option<&str>, words: &'w [Token]) -> Vec<&'w Token> {
    let removes_files = matches!(name, Some("rm" | "rmdir"));
    let operands = words.iter().skip(match name {
        Some("rm" | "rmdir" | "kill") => 1,
        _ => 2,
    });
    let (variable, literal): (Vec<_>, Vec<_>) = operands.partition(|word| has_expansion(word));
    let mut literal = literal
        .into_iter()
        .filter(|word| !text_of(word).starts_with('-'));
    if removes_files {
        variable.into_iter().chain(literal).collect()
    } else if variable.is_empty() {
        // The words before it may be a signal or a timeout.
        literal.next_back().into_iter().collect()
    } else {
        variable
    }
}

fn has_expansion(word: &Token) -> bool {
    get_literal_string(word).is_none()
}

/// The part of a script that one shell runs, or the body of a function.
struct TrapScope<'a> {
    token: &'a Token,
    /// The scope around it.
    parent: Option<usize>,
    /// The tokens in it, without those of the scopes in it.
    tokens: Vec<&'a Token>,
    /// The handlers of its EXIT traps.
    exits: Vec<String>,
    /// The traps that clean up at a signal, and not without one, with their handlers.
    signal_traps: Vec<(&'a Token, String)>,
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
        // Bash and dash also read the name in lower case.
        let is_exit = |s: &String| s == "0" || s.eq_ignore_ascii_case("EXIT");
        if signals.iter().any(is_exit) {
            self.exits.push(text_of(action));
            return;
        }
        // RETURN and ERR are no signals: the trap also runs when a function returns or a command
        // fails. Outside a function a RETURN trap only runs in a sourced file, and a subshell of a
        // function does not run it.
        let no_signal = |s: &String| s == "ERR" || (self.is_function() && s == "RETURN");
        if !signals.iter().any(no_signal)
            && signals.iter().any(|s| ends_the_shell(s))
            && let Some(action) = trap_action(action)
            && is_cleanup(&action)
        {
            self.signal_traps.push((token, action));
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
    /// The scopes that call a function. One that no shell calls by name has the scope around it
    /// here: it is taken to run in the shell that defines it.
    callers: Vec<usize>,
    /// What its EXIT traps clean up.
    exits: Vec<Rc<Cleanup>>,
    /// The scope and the functions that its shell calls.
    run: OnceCell<Vec<usize>>,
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
        this.call_the_rest();
        this.read_exit_traps();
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
        let mut from_commands = Vec::new();
        for token in &scope.tokens {
            let name = get_command_name(token);
            let declares_local = is_function
                && matches!(name.as_deref(), Some("local" | "declare" | "typeset"))
                && !has_flag(token, "g");
            for (_, _, variable, data) in get_modified_variables(token) {
                let (DataType::DataString(source) | DataType::DataArray(source)) = data;
                if let DataSource::SourceFrom(values) = &source {
                    // `local tmp=$tmp` keeps the value.
                    if declares_local && values.iter().any(|v| variables_in(v).contains(&variable))
                    {
                        continue;
                    }
                    let origins = self.origins.entry(variable.clone()).or_default();
                    origins.extend(values.iter().flat_map(variables_in));
                    if values.iter().any(runs_a_command) {
                        from_commands.push(variable.clone());
                    }
                    // `tmp=` names nothing.
                    if !declares_local && values.iter().all(is_empty) {
                        continue;
                    }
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
            let functions = name.and_then(|name| self.functions.get(name.as_str()));
            if functions.is_some()
                && let InnerToken::T_SimpleCommand { words, .. } = &*token.inner
            {
                let origins = self.origins.entry(POSITIONAL.into()).or_default();
                origins.extend(words.iter().skip(1).flat_map(variables_in));
            }
            for &callee in functions.into_iter().flatten() {
                // A function that calls itself has another caller, or none.
                if callee != index && called.insert(callee) {
                    self.facts[index].callees.push(callee);
                    self.facts[callee].callers.push(index);
                }
            }
        }
        let ScopeFacts { sets, locals, .. } = &mut self.facts[index];
        for variable in from_commands {
            let is_local = locals.contains(&variable);
            if is_local { &mut *locals } else { &mut *sets }.insert(ANY.into());
        }
    }

    /// Has the scope around it call each function that no shell reaches through the calls by name.
    fn call_the_rest(&mut self) {
        let is_start = |&index: &usize| {
            !self.scopes[index].is_function() || self.facts[index].callers.is_empty()
        };
        let starts = (0..self.scopes.len()).filter(is_start).collect();
        let reached: HashSet<usize> = self.with_callees(starts).into_iter().collect();
        for (index, scope) in self.scopes.iter().enumerate() {
            if let Some(parent) = scope.parent
                && (self.facts[index].callers.is_empty() || !reached.contains(&index))
            {
                self.facts[index].callers.push(parent);
            }
        }
    }

    fn read_exit_traps(&mut self) {
        let mut read: HashMap<&str, Option<Rc<Cleanup>>> = HashMap::new();
        for (index, scope) in self.scopes.iter().enumerate() {
            for action in &scope.exits {
                let cleanup = read.entry(action).or_insert_with(|| {
                    let cleanup = self.cleanup(action)?;
                    cleanup.cleans_up.then(|| Rc::new(cleanup))
                });
                let cleanup = cleanup.clone();
                self.facts[index].exits.extend(cleanup);
            }
        }
    }

    /// These scopes and the functions that their shells call.
    fn with_callees(&self, mut found: Vec<usize>) -> Vec<usize> {
        let mut seen: HashSet<usize> = found.iter().copied().collect();
        let mut next = 0;
        while let Some(&index) = found.get(next) {
            next += 1;
            let callees = self.facts[index].callees.iter().copied();
            found.extend(callees.filter(|&callee| seen.insert(callee)));
        }
        found
    }

    /// The variables that the values of `names` are made from.
    fn origins_of<'n>(&self, names: impl IntoIterator<Item = &'n String>) -> HashSet<String> {
        let mut found = HashSet::new();
        let mut pending: Vec<&str> = names.into_iter().map(String::as_str).collect();
        while let Some(name) = pending.pop() {
            for origin in self.origins.get(name).into_iter().flatten() {
                if found.insert(origin.clone()) {
                    pending.push(origin);
                }
            }
        }
        found
    }

    /// Reads what the handler `action` does, also in the functions of the script that it calls.
    fn cleanup(&self, action: &str) -> Option<Cleanup> {
        let handler = parse_handler(action)?;
        let mut values = Values::new();
        let mut arguments = BTreeSet::new();
        let mut targets = BTreeSet::new();
        let mut named = BTreeSet::new();
        let mut cleans = false;
        let mut unknown = false;
        let mut seen = HashSet::new();
        // The tokens still to read, with the next one last.
        let mut pending = vec![(&handler, false)];
        while let Some((token, in_function)) = pending.pop() {
            for (variable, value) in set_by(token, in_function, &values) {
                named.extend(value.iter().cloned());
                values.entry(variable).or_default().extend(value);
            }
            let first = pending.len();
            token
                .inner
                .for_each_child(|c| pending.push((c, in_function)));
            if let InnerToken::T_SimpleCommand { words, .. } = &*token.inner {
                let name = get_command_name(token);
                let name = name.as_deref();
                let read = |word| named_by(word, in_function, &values);
                cleans |= cleans_up(name, words) || cleans_up_through(name, words);
                if let Some(functions) = name.and_then(|name| self.functions.get(name)) {
                    arguments.extend(words.iter().skip(1).flat_map(read));
                    for &function in functions {
                        if seen.insert(function) {
                            let body = &self.scopes[function].token.inner;
                            body.for_each_child(|c| pending.push((c, true)));
                        }
                    }
                } else if name == Some("cleanup") {
                    unknown = true;
                } else if cleans_up(name, words) {
                    targets.extend(targets_of(name, words).into_iter().flat_map(read));
                }
                if !prints(name) {
                    named.extend(words.iter().skip(1).flat_map(read));
                }
            }
            pending[first..].reverse();
        }
        let targets = with_arguments(targets, &arguments);
        let named = with_arguments(named, &arguments);
        let variables: HashSet<String> = named.iter().flat_map(|n| n.variables.clone()).collect();
        let mut targets: Vec<_> = targets
            .into_iter()
            .map(|named| Target {
                origins: self.origins_of(&named.variables),
                named,
            })
            .collect();
        if targets.is_empty() && !unknown {
            // Only the name of a function `cleanup` tells that it cleans up. One of the things that
            // it names has to be known at EXIT.
            unknown = variables.is_empty();
            if !unknown {
                targets.push(Target {
                    origins: self.origins_of(&variables),
                    named: Named {
                        text: String::new(),
                        variables: variables.iter().cloned().collect(),
                    },
                });
            }
        }
        Some(Cleanup {
            targets,
            texts: named.into_iter().map(|named| named.text).collect(),
            origins: self.origins_of(&variables),
            variables,
            cleans_up: cleans,
            unknown,
        })
    }

    fn callees(&self, scope: usize) -> &[usize] {
        self.facts[scope]
            .run
            .get_or_init(|| self.with_callees(vec![scope]))
    }

    /// Whether every shell that runs the trap `handler` of `scope` cleans up at its normal end, or
    /// a shell around it does.
    ///
    /// An EXIT trap of the same shell counts whatever it cleans up. One of a shell around it has to
    /// name the same things, and the shells between them must not have changed the variables.
    fn is_covered(&self, scope: usize, handler: &Cleanup) -> bool {
        let depends_on: HashSet<&str> = handler
            .targets
            .iter()
            .flat_map(|target| target.named.variables.iter().chain(&target.origins))
            .map(String::as_str)
            .chain(handler.unknown.then_some(ANY))
            .collect();
        // The scopes to look at, each with whether a subshell led to it, and which of the variables
        // the scopes that led to it have set. Another way to a scope adds its variables.
        let mut owned = HashMap::from([((scope, false), HashSet::new())]);
        let mut pending = vec![(scope, false)];
        while let Some(at @ (index, in_subshell)) = pending.pop() {
            let mut own: HashSet<&str> = owned[&at].clone();
            let run = self.callees(index).iter();
            let exits: Vec<_> = run.flat_map(|&s| &self.facts[s].exits).collect();
            if !exits.is_empty() && (!in_subshell || handler.is_covered_by(&exits, &own)) {
                continue;
            }
            let scope = &self.scopes[index];
            let Some(parent) = scope.parent else {
                return false;
            };
            let facts = &self.facts[index];
            let (next, in_subshell) = if scope.is_function() {
                let is_own = |name: &&str| *name == POSITIONAL || facts.locals.contains(*name);
                own.extend(depends_on.iter().copied().filter(is_own));
                (facts.callers.as_slice(), in_subshell)
            } else {
                let changes = self.changes(index);
                let is_own = |name: &&str| *name == "BASHPID" || changes.contains(*name);
                own.extend(depends_on.iter().copied().filter(is_own));
                (std::slice::from_ref(&parent), true)
            };
            for &next in next {
                let entry = owned.entry((next, in_subshell));
                let is_new = matches!(entry, Entry::Vacant(_));
                let known = entry.or_default();
                let before = known.len();
                known.extend(&own);
                if is_new || known.len() > before {
                    pending.push((next, in_subshell));
                }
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

/// The words with the arguments of the functions in the place of `$1`.
fn with_arguments(words: BTreeSet<Named>, arguments: &BTreeSet<Named>) -> BTreeSet<Named> {
    let mut passed: BTreeSet<_> = arguments.iter().flat_map(|a| a.variables.clone()).collect();
    passed.remove(ARGUMENTS);
    let mut replaced = BTreeSet::new();
    for mut word in words {
        if word.variables.remove(ARGUMENTS) {
            if passed.is_empty() && only_variable(&word.text).is_some() {
                replaced.extend(arguments.iter().cloned());
                continue;
            }
            word.variables.extend(passed.iter().cloned());
        }
        replaced.insert(word);
    }
    replaced
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    let scopes = trap_scopes(params, root);
    if scopes.iter().all(|scope| scope.signal_traps.is_empty()) {
        return;
    }
    let scopes = TrapScopes::new(scopes);
    let has_exits = scopes.facts.iter().any(|facts| !facts.exits.is_empty());
    let mut handlers: HashMap<&str, Option<Cleanup>> = HashMap::new();
    for (index, scope) in scopes.scopes.iter().enumerate() {
        for (token, action) in &scope.signal_traps {
            let covered = has_exits
                && handlers
                    .entry(action)
                    .or_insert_with(|| scopes.cleanup(action))
                    .as_ref()
                    .is_some_and(|handler| scopes.is_covered(index, handler));
            if !covered {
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
            "(tmp=$(mktemp); trap 'cleanup' INT); trap 'cleanup' EXIT",
            "f() { (tmp=$(mktemp); trap 'cleanup' INT); }; trap 'cleanup' EXIT",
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
            "(f() { trap 'cleanup' INT; }; tmp=$(mktemp)); trap 'cleanup' EXIT",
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
    /// `cleanup` does that the script doesn't define is not known, so it warns there, where the EXIT
    /// trap doesn't call it.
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
            &["f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT; { tmp=$(mktemp); f; } | cat"],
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
                "trap 'rm -f \"$tmp\"' EXIT; { trap 'rm -f \"$tmp\" ./lock' INT; work; } | cat",
                "trap 'echo \"$tmp\"; rm -f ./o' EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                "a=$dir/a b=$dir/b; trap 'rm -rf \"$a\"' EXIT; (trap 'rm -f \"$b\"' INT; work)",
                "trap 'rm -rf ./w*' EXIT; { trap 'rm -f ./v1' INT; work; } | cat",
            ],
            &[
                "trap 'docker rm -f app' EXIT; { trap 'docker stop -t 5 app' INT; work; } | cat",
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

    /// Bash and dash leave the file in the first list, where the subshell names it itself. They
    /// remove it in the second list. What the handler sets the variable to after the removal says
    /// nothing about what it removes.
    #[test]
    fn a_handler_that_resets_its_variable_still_names_it() {
        for (remove, name) in [
            ("[ -n \"$tmp\" ] && rm -rf \"$tmp\"; tmp=\"\"", "tmp"),
            ("rm -f \"$tmp\"; tmp=", "tmp"),
            ("rm -f \"$tmp\"; tmp=./none", "tmp"),
            ("rm -f \"${tmp[@]}\"; tmp=()", "tmp"),
            ("kill \"$pid\"; pid=", "pid"),
            ("kill \"$pid\" 2>/dev/null; pid=0", "pid"),
            ("for p in $pid; do kill \"$p\"; done; pid=", "pid"),
        ] {
            let around = format!("cleanup() {{ {remove}; }}; trap cleanup EXIT; ");
            let verb = if name == "pid" { "kill" } else { "rm -f" };
            assert_9002(
                &[
                    &format!(
                        "{around}({name}=$(new); trap 'cleanup; exit 1' INT TERM; work) & wait"
                    ),
                    &format!("{around}({name}=$(new); trap '{verb} \"${name}\"' INT; work)"),
                    &format!(
                        "trap '{verb} \"${name}\"' EXIT; ({name}=$(new); trap '{remove}' INT; work)"
                    ),
                ],
                &[
                    &format!("{around}(trap 'cleanup; exit 1' INT TERM; work) & wait"),
                    &format!("{around}(trap '{verb} \"${name}\"; exit 1' INT TERM; work)"),
                    &format!("trap '{verb} \"${name}\"' EXIT; (trap '{remove}' INT; work)"),
                ],
            );
        }
        // Set before the removal, the value tells what goes.
        assert_9002(
            &[
                "cleanup() { tmp=./lock; rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' EXIT; (trap cleanup INT; work)",
            ],
            &[
                "cleanup() { f=$tmp; rm -f \"$f\"; f=; }; trap 'rm -f \"$tmp\"' EXIT; (f=1; trap cleanup INT; work)",
            ],
        );
    }

    /// Bash and dash remove the file at a normal exit in the second list, where a function that the
    /// EXIT trap calls does it. They leave it in the first list.
    #[test]
    fn an_exit_trap_may_clean_up_in_a_function_with_any_name() {
        assert_9002(
            &[
                "finish() { echo done; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { log; }; log() { echo \"rm $tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { kill -INT $$; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT; (tmp=$(mktemp); trap 'rm -f \"$tmp\"' INT; work)",
            ],
            &[
                "finish() { rm -rf \"$work\"; }; main() { work=$(mktemp -d); trap finish EXIT; trap 'rm -rf \"$work\"; exit 130' INT TERM; build; }; main",
                "release_lock() { rm -f \"$lock\"; }; trap release_lock EXIT; trap 'rm -f \"$lock\"; exit 1' INT TERM",
                "on_exit() { cleanup; }; trap on_exit EXIT; trap 'cleanup; exit 130' INT",
                "on_exit() { status=$?; drop; exit $status; }; drop() { rm -f \"$tmp\"; }; trap on_exit EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT; (trap 'rm -f \"$tmp\"' INT; work)",
                // No signal trap that the check knows as a cleanup.
                "finish() { rm -f \"$tmp\"; }; trap finish INT",
            ],
        );
    }

    /// Bash and dash run each EXIT trap of the second list at a normal exit.
    #[test]
    fn an_exit_trap_counts_in_each_way_to_write_it() {
        assert_9002(
            &[
                "trap \"echo $(date)\" EXIT; trap 'rm -f \"$tmp\"' INT",
                "trap 'echo rm \"$tmp\"' EXIT; trap 'rm -f \"$tmp\"' INT",
                // No signal of this name in bash and dash.
                "trap cleanup SIGEXIT; trap cleanup INT",
            ],
            &[
                "trap \"rm -f $tmp $(pwd)/x\" EXIT; trap 'rm -f \"$tmp\"; exit 1' INT",
                "trap \"rm -rf ${tmp%/}\" EXIT; trap 'rm -rf \"$tmp\"; exit 1' INT",
                "trap \"rm -f $1\" EXIT; trap 'rm -f \"$tmp\"; exit 1' INT",
                "trap cleanup exit; trap cleanup INT",
                "trap cleanup exit INT",
                "trap 'sudo rm -rf \"$tmp\"' EXIT; trap 'rm -rf \"$tmp\"' INT",
                "trap 'git worktree remove \"$tmp\"' EXIT; trap 'rm -rf \"$tmp\"' INT",
                "trap 'xargs rm < list' EXIT; trap 'rm -rf \"$tmp\"' INT",
                "trap 'find \"$tmp\" -delete' EXIT; trap 'rm -rf \"$tmp\"' INT",
            ],
        );
    }

    /// Bash and dash remove the file at a normal exit. A subshell that runs the function itself only
    /// resets its own copy of the variable.
    #[test]
    fn a_subshell_that_resets_a_variable_names_nothing_new() {
        let around = "cleanup() { rm -f \"$tmp\"; tmp=; }; trap cleanup EXIT; ";
        assert_9002(
            &[&format!(
                "{around}{{ tmp=$(mktemp); trap cleanup INT; work; cleanup; }} | cat"
            )],
            &[&format!(
                "{around}{{ trap cleanup INT; work; cleanup; }} | cat"
            )],
        );
    }

    /// The function `cleanup` comes from another file here. The same function does the same in both
    /// shells when the one below has taken no value from a command, so bash and dash remove the file at a normal
    /// exit in the second list. In the first list the subshell names the file, and they leave it.
    #[test]
    fn a_cleanup_function_from_elsewhere_does_the_same_in_a_subshell() {
        for below in [
            "(BODY)",
            "{ BODY } 2>&1 | tee log",
            "{ BODY } & wait",
            "x=$(BODY)",
            "cat < <(BODY)",
            "f() { { BODY } & wait; }; f",
            "f() { (BODY); }; f",
            "f() { trap cleanup INT; }; { BODY f; } | cat",
            "(f() { trap cleanup INT; }; BODY f)",
        ] {
            let script = |own: &str| {
                let below = if below.contains("trap") {
                    below.replace("BODY", own)
                } else {
                    below.replace("BODY", &format!("{own} trap cleanup INT; work;"))
                };
                format!(". ./lib.sh; trap cleanup EXIT; {below}")
            };
            assert_9002(&[&script("tmp=$(mktemp);")], &[&script("")]);
        }
        assert_9002(
            &["trap 'rm -f \"$tmp\"' EXIT; { trap cleanup INT; work; } | tee log"],
            &[
                ". ./lib.sh; trap cleanup EXIT; find . | while read -r f; do trap cleanup INT; work; done",
            ],
        );
        let job = |local: &str| {
            format!(
                ". ./lib.sh; trap cleanup EXIT; job() {{ {local}; trap cleanup INT; work; }}; job \"$url\" & wait"
            )
        };
        assert_9002(
            &[
                &job("local tmp=$(mktemp)"),
                &job("local tmp; tmp=$(mktemp)"),
            ],
            &[
                &job("local url=$1"),
                &format!(
                    "say() {{ local now=$(date); echo \"$now $1\"; }}; {}",
                    job("say start")
                ),
            ],
        );
    }

    /// Bash removes the file at a normal exit: the function reads the names from a list, whatever
    /// the loop around the subshell calls them. Dash does so too for `read`.
    #[test]
    fn a_name_that_the_handler_reads_is_its_own() {
        for read in [
            "while read -r f; do rm -f \"$f\"; done < \"$list\"",
            "mapfile -t f < \"$list\"; rm -f \"${f[@]}\"",
        ] {
            assert_9002(
                &[],
                &[&format!(
                    "cleanup() {{ {read}; }}; trap cleanup EXIT; find . | while read -r f; do trap cleanup INT; echo \"$f\" >> \"$list\"; done"
                )],
            );
        }
    }

    /// Bash leaves the file when `f` runs through the name in `$1`, also when `f` and `g` call each
    /// other. The EXIT trap belongs to another shell.
    #[test]
    fn functions_that_only_call_each_other_run_where_they_are_defined() {
        let script = |main: &str| {
            format!(
                "f() {{ trap 'rm -f \"$tmp\"' INT; [ \"$1\" ] && g; }}; g() {{ f 1; }}; \"$1\"; {main}"
            )
        };
        assert_9002(
            &[&script("(trap 'rm -f x' EXIT; work)")],
            &[&script("trap 'rm -f x' EXIT; work")],
        );
    }

    /// Bash and dash remove the file or the directory around it at a normal exit.
    #[test]
    fn a_name_made_from_one_of_the_exit_trap_is_covered() {
        assert_9002(
            &[
                "trap 'rm -rf \"$d\"' EXIT; w() { local out=$1/x; trap 'rm -f \"$out\"' INT; }; w ./e & wait",
            ],
            &[
                "trap 'rm -rf \"$d\"' EXIT; w() { local out=$1/x; trap 'rm -f \"$out\"' INT; }; w \"$d\" & wait",
                "trap 'rm -f \"$tmp\"' EXIT; { t2=$tmp; trap 'rm -f \"$t2\"' INT; work; } | cat",
                "trap 'rm -f \"$tmp\"' EXIT; f() { local tmp=$tmp; { trap 'rm -f \"$tmp\"' INT; work; } | cat; }; f",
                // Bash leaves this one. The check does not tell the two names apart.
                "trap 'rm -f \"$tmp\"' EXIT; (trap 'rm -f \"$tmp.part\"; exit 1' INT; work)",
            ],
        );
    }

    /// The paths through these functions double with each pair, and so did the time.
    #[test]
    fn many_paths_to_a_handler_are_read_once() {
        let names = (0..40).map(|i| format!("\"$v{i}\"")).collect::<Vec<_>>();
        let names = names.join(" ");
        let first = format!("a0() {{ trap 'rm -f {names}' INT; }}; b0() {{ a0; }}");
        let functions = (1..40).map(|i| {
            let p = i - 1;
            format!("a{i}() {{ local v{i}; a{p}; b{p}; }}; b{i}() {{ a{p}; b{p}; }}")
        });
        let script = std::iter::once(first).chain(functions).collect::<Vec<_>>();
        let script = script.join("\n");
        assert_9002(
            &[&format!("{script}\n(trap 'rm -f x' EXIT); a39; b39")],
            &[&format!("{script}\ntrap 'rm -f x' EXIT; a39; b39")],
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
