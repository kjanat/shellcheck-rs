//! The variables that a script reads or sets through their names.
use crate::analyzer_lib::arguments;
use crate::analyzer_lib::get_all_flags;
use crate::analyzer_lib::get_command_name;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_modifier;
use crate::cfg::get_braced_reference;
use crate::cfg::get_bsd_opts;
use crate::cfg::get_gnu_opts;
use crate::cfg::is_variable_name;
use crate::cfg::may_become_multiple_args;
use crate::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;

/// What can happen to a variable through its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// `${!name}` reads it.
    Read,
    /// `printf -v "$name"` sets it.
    Write,
}

/// What a function does with its arguments. A parameter is `1`, or `@` for all of them.
#[derive(Default)]
struct Function<'a> {
    /// The variables whose text is a name that the function uses.
    names: HashSet<String>,
    /// Each variable that gets words, as in `n=$1` and `for n in "$@"`.
    assignments: Vec<(&'a str, &'a [Token])>,
    /// The variables that a command such as `read` gives a text that the script doesn't show.
    filled: HashSet<String>,
    /// Whether `$1` can be another argument than the first one.
    shifts: bool,
}

impl<'a> Function<'a> {
    fn add(&mut self, dialect: Dialect, t: &'a Token, access: Access) {
        self.names.extend(names_used(dialect, t, access));
        match &*t.inner {
            InnerToken::T_Assignment { var, value, .. } => {
                self.assignments.push((var, std::slice::from_ref(value)));
            }
            InnerToken::T_ForIn { var, items, .. } => self.assignments.push((var, items)),
            InnerToken::T_SimpleCommand { .. } => match get_command_name(t).as_deref() {
                Some("shift" | "set") => self.shifts = true,
                Some("read" | "mapfile" | "readarray" | "printf" | "getopts") => {
                    let texts = arguments(t).iter().filter_map(get_literal_string);
                    self.filled.extend(texts);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// The parameters that can give `variables` their text.
    fn parameters_in(&self, dialect: Dialect, variables: HashSet<String>) -> HashSet<String> {
        let mut parameters = HashSet::new();
        let mut seen = HashSet::new();
        let mut pending: Vec<_> = variables.into_iter().collect();
        while let Some(variable) = pending.pop() {
            if seen.contains(&variable) {
                continue;
            }
            let assigned = self.assignments.iter().filter(|(var, _)| *var == variable);
            let words = assigned.flat_map(|(_, words)| *words);
            let sources: HashSet<_> = words.flat_map(|word| expansions(dialect, word)).collect();
            if !sources.is_empty() && !self.filled.contains(&variable) {
                pending.extend(sources);
            } else if !self.shifts && variable.parse::<usize>().is_ok() {
                parameters.insert(variable.clone());
            } else {
                parameters.insert("@".to_string());
            }
            seen.insert(variable);
        }
        parameters
    }
}

/// The variables and parameters that a word expands.
fn expansions(dialect: Dialect, word: &Token) -> HashSet<String> {
    let mut found = HashSet::new();
    word.visit_preorder(&mut |t| {
        if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
            found.insert(get_braced_reference(dialect, &oversimplify_concat(op)));
        }
    });
    found
}

/// The arguments of `call` that a function gets as one of `parameters`.
fn given<'a>(call: &'a Token, parameters: &HashSet<String>) -> impl Iterator<Item = &'a Token> {
    let is_one_word = |word: &Token| {
        // get_word_parts would also give what stands in quotes.
        let InnerToken::T_NormalWord(parts) = &*word.inner else {
            return false;
        };
        let is_split = |part: &Token| {
            matches!(
                &*part.inner,
                InnerToken::T_DollarBraced { .. }
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_Backticked(_)
            )
        };
        !may_become_multiple_args(word) && !parts.iter().any(is_split)
    };
    let args = arguments(call);
    // Behind `$x` or `"$@"`, an argument can have any number.
    let numbered = args.iter().take_while(|word| is_one_word(word)).count();
    args.iter().enumerate().filter_map(move |(index, word)| {
        let is_given = parameters.contains("@")
            || parameters.contains(&(index + 1).to_string())
            || index >= numbered && !parameters.is_empty();
        is_given.then_some(word)
    })
}

/// The variables that something else than their own name can read, or can set: `x` in
/// `declare -n r=x`, and in `f x` where `f` is `f() { local -n r=$1; }`. A name that isn't in the
/// script itself is not in here.
pub(super) fn reached_by_name(dialect: Dialect, root: &Token, access: Access) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut functions: HashMap<&str, Function> = HashMap::new();
    // By the name of the command, with the function around it.
    let mut calls: HashMap<String, Vec<(Option<&str>, &Token)>> = HashMap::new();
    let mut pending = vec![(root, None)];
    while let Some((t, mut function)) = pending.pop() {
        if let InnerToken::T_Function { name, .. } = &*t.inner {
            function = Some(name.as_str());
        }
        if let Some(function) = function {
            functions
                .entry(function)
                .or_default()
                .add(dialect, t, access);
        }
        if matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
            && let Some(name) = get_command_name(t)
        {
            if is_reference(t, &name) {
                found.extend(targets(t).filter_map(get_literal_string));
            }
            calls.entry(name).or_default().push((function, t));
        }
        t.inner
            .for_each_child(|child| pending.push((child, function)));
    }
    // The parameters of each function that it uses as a name, or gives to a function that does.
    let mut by_name: HashMap<&str, HashSet<String>> = HashMap::new();
    let with_names = functions.iter().filter(|(_, of)| !of.names.is_empty());
    let mut pending: Vec<_> = with_names
        .map(|(name, function)| (*name, function, function.names.clone()))
        .collect();
    while let Some((name, function, variables)) = pending.pop() {
        let parameters = by_name.entry(name).or_default();
        let before = parameters.len();
        parameters.extend(function.parameters_in(dialect, variables));
        if parameters.len() == before {
            continue;
        }
        for (caller, call) in calls.get(name).into_iter().flatten() {
            for word in given(call, parameters) {
                if let Some(text) = get_literal_string(word) {
                    found.insert(text);
                } else if let Some((caller, function)) =
                    caller.and_then(|caller| functions.get_key_value(caller))
                {
                    pending.push((caller, function, expansions(dialect, word)));
                }
            }
        }
    }
    found.retain(|name| is_variable_name(dialect, name));
    found
}

/// The names that `declare -n` and its like make another name of a variable.
pub(super) fn references(root: &Token) -> HashSet<String> {
    let mut found = HashSet::new();
    root.visit_preorder(&mut |t| {
        if get_command_name(t).is_some_and(|name| is_reference(t, &name)) {
            found.extend(arguments(t).iter().filter_map(|word| match &*word.inner {
                InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                _ => get_literal_string(word),
            }));
        }
    });
    found
}

/// Whether the command `name` makes its arguments other names of variables.
fn is_reference(command: &Token, name: &str) -> bool {
    match name {
        "nameref" => true,
        "declare" | "typeset" | "local" => {
            get_all_flags(command).iter().any(|(_, flag)| flag == "n")
        }
        _ => false,
    }
}

/// The values of the assignments in a declaration.
fn targets(command: &Token) -> impl Iterator<Item = &Token> {
    arguments(command)
        .iter()
        .filter_map(|word| match &*word.inner {
            InnerToken::T_Assignment { value, .. } => Some(value),
            _ => None,
        })
}

/// The variables whose text is the name of a variable that `t` can read, or can set.
fn names_used(dialect: Dialect, t: &Token, access: Access) -> HashSet<String> {
    let in_words = |words: &mut dyn Iterator<Item = &Token>| -> HashSet<String> {
        words.flat_map(|word| expansions(dialect, word)).collect()
    };
    match &*t.inner {
        // `${!prefix*}` and `${!array[@]}` list names and keys.
        InnerToken::T_DollarBraced { op, .. } => {
            let text = oversimplify_concat(op);
            // `${!name:=value}` sets the variable if it is empty.
            let has_access = access == Access::Read
                || get_braced_modifier(dialect, &text)
                    .trim_start_matches(':')
                    .starts_with('=');
            let is_indirect = text.len() > 1
                && text.starts_with('!')
                && !text.ends_with(['*', '@', ']'])
                && has_access;
            let name = is_indirect.then(|| get_braced_reference(dialect, &text));
            name.into_iter().collect()
        }
        InnerToken::T_SimpleCommand { .. } => {
            let args = arguments(t);
            // The words that an option of the command takes, or none.
            let operands = |options: Option<Vec<(String, (Token, Token))>>, flags: &[&str]| {
                let options = options.unwrap_or_default();
                let chosen = options.iter().filter(|(flag, _)| flags.contains(&&**flag));
                in_words(&mut chosen.map(|(_, (_, value))| value))
            };
            let Some(name) = get_command_name(t) else {
                return HashSet::new();
            };
            match name.as_str() {
                "eval" => in_words(&mut args.iter()),
                "printf" | "read" | "mapfile" | "readarray" if access == Access::Read => {
                    HashSet::new()
                }
                "printf" => operands(get_bsd_opts("v:", args), &["v"]),
                "read" => operands(get_gnu_opts("sreu:n:N:i:p:a:t:d:", args), &["", "a"]),
                "mapfile" | "readarray" => operands(get_bsd_opts("d:n:O:s:tu:C:c:", args), &[""]),
                "declare" | "typeset" | "local" | "export" | "readonly" | "nameref" => {
                    let is_a_word =
                        |word: &&Token| matches!(&*word.inner, InnerToken::T_NormalWord(_));
                    let mut names = in_words(&mut args.iter().filter(is_a_word));
                    if is_reference(t, &name) {
                        names.extend(in_words(&mut targets(t)));
                    }
                    names
                }
                _ => HashSet::new(),
            }
        }
        _ => HashSet::new(),
    }
}
