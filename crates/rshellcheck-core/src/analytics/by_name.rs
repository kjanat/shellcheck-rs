//! The variables that a script reads or sets through their names.
use super::extensions::always_runs_in;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Placed;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::arguments;
use crate::analyzer_lib::effective_arguments;
use crate::analyzer_lib::get_all_flags;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_set_params;
use crate::analyzer_lib::make_parameters_as;
use crate::analyzer_lib::makes_local;
use crate::analyzer_lib::path_iter;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_modifier;
use crate::cfg::get_braced_reference;
use crate::cfg::get_bsd_opts;
use crate::cfg::get_gnu_opts;
use crate::cfg::is_variable_char;
use crate::cfg::is_variable_name;
use crate::cfg::may_become_multiple_args;
use crate::dialect::Dialect;
use crate::interface::ExtendedAnalysisMode;
use crate::parser::ParseSpec;
use crate::parser::parse_script_as;
use std::cell::LazyCell;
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

/// The function that a token stands in.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Scope<'a> {
    /// None.
    Script,
    Function(&'a str),
    /// `() { ..; } a b` of zsh, which runs where it stands.
    Unnamed(Id),
}

/// The function that a token stands in, and the subshell.
type Place<'a> = (Scope<'a>, Option<Id>);

/// A part of a text that the script puts together.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Piece<'a> {
    Text(String),
    /// What a variable or a parameter holds in a function, with what the expansion does to that. `@`
    /// is any of the parameters.
    Value(String, Scope<'a>, Vec<Change>),
    /// A number, as `$#` gives.
    Number,
    /// Any text at all.
    Unknown,
    /// A text that nothing in the script shows. Alone, it is no name of a variable in the script.
    Hidden,
}

impl Piece<'_> {
    const fn is_shown(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

/// What an expansion does to the text of a variable.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Change {
    /// `${name#text}`.
    WithoutStart(String),
    /// `${name%text}`.
    WithoutEnd(String),
    /// `${name^^}`.
    Upper,
    /// `${name,,}`.
    Lower,
}

impl Change {
    /// What the modifier of a `${..}` does, or `None` where the text stays as it is. An error where
    /// that depends on more, as in `${name#$x}` and `${name/a*/b}`.
    fn of(modifier: &str, is_literal: bool) -> Result<Option<Self>, ()> {
        // `${a[0]#b}`.
        let modifier = modifier.strip_prefix('[').map_or(modifier, |index| {
            index.split_once(']').map_or("", |(_, behind)| behind)
        });
        if modifier.is_empty()
            || modifier
                .trim_start_matches(':')
                .starts_with(['-', '=', '+', '?'])
        {
            return Ok(None);
        }
        let without = |sign: char, change: fn(String) -> Self| {
            let text = modifier.strip_prefix(sign)?;
            let text = text.strip_prefix(sign).unwrap_or(text);
            let is_a_pattern = text.contains(['*', '?', '[', '(', '\\']);
            (is_literal && !is_a_pattern).then(|| change(text.to_string()))
        };
        let change = match modifier {
            "^^" => Some(Self::Upper),
            ",," => Some(Self::Lower),
            _ => without('#', Self::WithoutStart).or_else(|| without('%', Self::WithoutEnd)),
        };
        change.map(Some).ok_or(())
    }

    /// What it makes of a text.
    fn make<'a>(&self, pieces: Vec<Piece<'a>>) -> Vec<Piece<'a>> {
        let mut pieces = in_one_text(pieces);
        let (at, text) = match self {
            Self::Upper | Self::Lower => {
                for piece in &mut pieces {
                    match piece {
                        Piece::Text(text) if *self == Self::Upper => *text = text.to_uppercase(),
                        Piece::Text(text) => *text = text.to_lowercase(),
                        Piece::Value(.., changes) => changes.push(self.clone()),
                        Piece::Number | Piece::Unknown | Piece::Hidden => {}
                    }
                }
                return pieces;
            }
            Self::WithoutStart(text) => (0, text),
            Self::WithoutEnd(text) => (pieces.len().saturating_sub(1), text),
        };
        let is_all = pieces.len() == 1;
        let is_at_the_start = matches!(self, Self::WithoutStart(_));
        match pieces.get_mut(at) {
            None => {}
            Some(Piece::Text(shown)) => {
                let (rest, can_go_on) = if is_at_the_start {
                    (shown.strip_prefix(&**text), text.starts_with(&**shown))
                } else {
                    (shown.strip_suffix(&**text), text.ends_with(&**shown))
                };
                if let Some(rest) = rest {
                    *shown = rest.to_string();
                } else if can_go_on && !is_all {
                    pieces[at] = Piece::Hidden;
                }
            }
            Some(Piece::Value(.., changes)) if is_all => changes.push(self.clone()),
            Some(piece) => *piece = Piece::Hidden,
        }
        pieces
    }
}

/// The same text, where no two shown parts stand behind each other.
fn in_one_text(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut joined: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match (joined.last_mut(), piece) {
            (Some(Piece::Text(before)), Piece::Text(text)) => before.push_str(&text),
            (_, piece) => joined.push(piece),
        }
    }
    joined
}

/// A text that names a variable, or that is code for the shell.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Name<'a> {
    pieces: Vec<Piece<'a>>,
    /// The code before it and behind it, if it is code.
    code: Option<(String, String)>,
    /// The subshell that sets the variable, or none.
    shell: Option<Id>,
}

/// A script can give a name more texts than there is time for. The rest then counts as any text.
const MOST_NAMES: usize = 10_000;

/// What a function, or the script outside its functions, does with names.
#[derive(Default)]
struct Function<'a> {
    /// Each variable that gets words, as in `n=$1` and `for n in "$@"`.
    assignments: Vec<(&'a str, &'a [Token])>,
    /// The variables that a command such as `read` gives a text that the script doesn't show.
    filled: HashSet<String>,
    /// The variables that the function makes its own.
    own: HashSet<String>,
    /// The commands that it runs, as if each is a function.
    commands: Vec<Scope<'a>>,
    /// Each word that a reference can get while it stands for nothing yet: `r=x` after
    /// `declare -n r`. A later `r=y` sets `x`.
    targets: Vec<(&'a str, &'a Token, Option<Id>)>,
    /// The references that stand for a variable, and other variables with such a name. Each with
    /// whether it has a text, which `declare -n r` then takes for the name of a variable.
    settled: HashMap<String, bool>,
    /// Whether `$1` can be another argument than the first one.
    shifts: bool,
}

impl<'a> Function<'a> {
    fn add(&mut self, params: &Parameters, of: &'a Placed) {
        let t = &of.token;
        match &*t.inner {
            InnerToken::T_Assignment { var, value, .. } => {
                self.assignments.push((var, std::slice::from_ref(value)));
            }
            InnerToken::T_ForIn { var, items, .. } => self.assignments.push((var, items)),
            InnerToken::T_SimpleCommand { .. } => {
                let Some(name) = &of.command else {
                    return;
                };
                let words = arguments(t).iter();
                match name.as_str() {
                    "shift" => self.shifts = true,
                    "set" => {
                        self.shifts |=
                            get_set_params(params.dialect, effective_arguments(t)).is_some();
                    }
                    "read" | "mapfile" | "readarray" | "printf" | "getopts" => {
                        self.filled.extend(words.filter_map(get_literal_string));
                    }
                    _ if makes_local(params, t) => {
                        self.own.extend(words.filter_map(|word| match &*word.inner {
                            InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                            _ => get_literal_string(word),
                        }));
                    }
                    _ => {}
                }
                self.commands.push(Scope::Function(name));
            }
            InnerToken::T_AnonymousFunction { .. } => self.commands.push(Scope::Unnamed(t.id())),
            _ => {}
        }
    }

    /// Finds the `targets`, if it gets the commands of the function `around` in their order.
    fn follow(&mut self, params: &Parameters, of: &'a Placed, shell: Option<Id>) {
        let t = &of.token;
        let settled: Vec<(String, bool)> = match &*t.inner {
            InnerToken::T_ForIn { var, .. } => vec![(var.clone(), true)],
            InnerToken::T_SimpleCommand { assignments, words } if words.is_empty() => {
                let targets = assignments.iter().filter_map(|word| match &*word.inner {
                    InnerToken::T_Assignment { var, value, .. } => Some((var.as_str(), value)),
                    _ => None,
                });
                let is_open = |(var, _): &(&str, _)| !self.settled.contains_key(*var);
                let targets: Vec<_> = targets.filter(is_open).collect();
                let with_shell = targets.iter().map(|(var, value)| (*var, *value, shell));
                self.targets.extend(with_shell);
                let names = targets.iter().map(|(var, _)| ((*var).to_string(), true));
                names.collect()
            }
            InnerToken::T_SimpleCommand { .. } => {
                for name in open_references(of) {
                    if self.settled.get(&name) == Some(&false) {
                        self.settled.remove(&name);
                    }
                }
                let words = arguments(t).iter();
                if of.command.as_deref() == Some("unset") {
                    for name in words.filter_map(get_literal_string) {
                        self.settled
                            .entry(name)
                            .and_modify(|has_text| *has_text = false);
                    }
                    return;
                }
                let names = words.filter_map(|word| match &*word.inner {
                    InnerToken::T_Assignment { var, .. } => Some((var.clone(), true)),
                    _ if !is_declaration(of) && makes_local(params, t) => {
                        get_literal_string(word).map(|name| (name, false))
                    }
                    _ => None,
                });
                names.collect()
            }
            _ => return,
        };
        let around = of.function.as_ref().unwrap_or(&params.root);
        if !settled.is_empty() && always_runs_in(params, around, t) {
            self.settled.extend(settled);
        }
    }

    /// Whether it gives `variable` a text.
    fn sets(&self, variable: &str) -> bool {
        self.filled.contains(variable) || self.assignments.iter().any(|(var, _)| *var == variable)
    }
}

/// What a script does with names, and the names that this comes down to.
struct Names<'a> {
    params: &'a Parameters,
    access: Access,
    /// The variables that it is about. No other names are followed.
    variables: &'a HashSet<&'a str>,
    functions: HashMap<Scope<'a>, Function<'a>>,
    /// The calls of each function, with the place that they stand in.
    calls: HashMap<Scope<'a>, Vec<(Place<'a>, &'a Token)>>,
    /// The subshells of the script.
    shells: HashMap<Id, &'a Token>,
}

/// Where the script reads its variables.
#[derive(Default)]
struct Reads<'a> {
    shells: HashSet<(Id, &'a str)>,
    functions: HashMap<&'a str, HashSet<Id>>,
}

impl Reads<'_> {
    /// Whether the subshell can read the variable: in itself, or in a function that it can call.
    fn can_be_in(&self, params: &Parameters, shell: &Token, variable: &str) -> bool {
        let is_around = |function: &Id| path_iter(params, shell).any(|t| t.id() == *function);
        self.shells.contains(&(shell.id(), variable))
            || self
                .functions
                .get(variable)
                .is_some_and(|functions| !functions.iter().all(is_around))
    }
}

impl<'a> Names<'a> {
    /// The variables that `names` can be, where the script shows their names.
    fn reached(&self, names: Vec<Name<'a>>) -> HashSet<&'a str> {
        let params = self.params;
        let mut found = HashSet::new();
        let reads = LazyCell::new(|| self.reads());
        let mut done = HashSet::new();
        let mut codes = HashMap::new();
        let mut tried = 0;
        // Each with the values that are filled in, which can't be filled in again.
        let mut pending: Vec<(Name, Vec<(String, Scope)>)> =
            names.into_iter().map(|name| (name, Vec::new())).collect();
        while let Some((name, seen)) = pending.pop() {
            for name in name.tidied(self, &mut codes) {
                if !self
                    .variables
                    .iter()
                    .any(|variable| name.can_start(variable))
                    || !done.insert(name.clone())
                {
                    continue;
                }
                let is_variable = |name: &str| is_variable_name(params.dialect, name);
                let values = || {
                    name.pieces.iter().filter_map(|piece| match piece {
                        Piece::Value(value, scope, _) => Some((value, *scope)),
                        Piece::Text(_) | Piece::Number | Piece::Unknown | Piece::Hidden => None,
                    })
                };
                // A call gives all its arguments at once, so the variables come first.
                let next = values()
                    .find(|(value, _)| is_variable(value))
                    .map(|(value, scope)| (value.clone(), scope))
                    .or_else(|| values().next().map(|(_, scope)| ("@".to_string(), scope)));
                let Some((value, scope)) = next.filter(|_| tried < MOST_NAMES) else {
                    let shell = name.shell.and_then(|shell| self.shells.get(&shell));
                    let is_name = |variable: &&&str| {
                        fits(&name.pieces, variable)
                            && shell.is_none_or(|shell| reads.can_be_in(params, shell, variable))
                    };
                    found.extend(self.variables.iter().filter(is_name));
                    continue;
                };
                if seen.contains(&(value.clone(), scope)) {
                    continue;
                }
                let filled_in = if is_variable(&value) {
                    let texts = self.texts_of(&value, scope);
                    name.with(|name, function| {
                        (*name == value && function == scope).then(|| texts.clone())
                    })
                } else {
                    self.with_arguments(&name, scope)
                };
                tried += filled_in.len();
                let mut seen = seen.clone();
                seen.push((value, scope));
                pending.extend(filled_in.into_iter().map(|name| (name, seen.clone())));
            }
        }
        found
    }

    /// The subshells and the functions that read each of the variables.
    fn reads(&self) -> Reads<'a> {
        let params = self.params;
        let mut reads = Reads::default();
        for data in &params.variable_flow {
            let StackData::Reference(_, t, name) = data else {
                continue;
            };
            let Some(variable) = self.variables.get(name.as_str()) else {
                continue;
            };
            let mut function = None;
            for parent in path_iter(params, t) {
                if self.shells.contains_key(&parent.id()) {
                    reads.shells.insert((parent.id(), variable));
                }
                if matches!(&*parent.inner, InnerToken::T_Function { .. }) {
                    function = function.or_else(|| Some(parent.id()));
                }
            }
            if let Some(function) = function {
                reads
                    .functions
                    .entry(variable)
                    .or_default()
                    .insert(function);
            }
        }
        reads
    }

    /// What `variable` can hold in the function `scope`.
    fn texts_of(&self, variable: &str, scope: Scope<'a>) -> Vec<Vec<Piece<'a>>> {
        let has_its_own = |scope: Scope<'a>| {
            let function = self.functions.get(&scope);
            function.is_some_and(|of| of.own.contains(variable))
        };
        let assigned_in = |scope: Scope<'a>| {
            let assignments = self.functions.get(&scope).map(|of| &of.assignments);
            assignments
                .into_iter()
                .flatten()
                .filter(|(var, _)| *var == variable)
                .flat_map(|(_, words)| words.iter().flat_map(elements))
                .flat_map(|word| texts(self.params.dialect, word, scope))
                .collect::<Vec<_>>()
        };
        let is_empty = |piece: &Piece| matches!(piece, Piece::Text(text) if text.is_empty());
        let is_shown =
            |found: &[Vec<Piece>]| found.iter().any(|pieces| !pieces.iter().all(is_empty));
        let functions = self.functions.iter();
        let (mut setters, mut others): (Vec<_>, Vec<_>) = functions
            .filter(|(function, of)| **function == scope || of.sets(variable))
            .map(|(function, _)| *function)
            .partition(|function| *function == scope);
        if !others.is_empty() {
            // What it calls sets the same variable, unless that has one of its own.
            let called = self.called_by(scope);
            let is_the_same =
                |function: &Scope<'a>| called.contains(function) && !has_its_own(*function);
            setters.extend(others.extract_if(.., |function| is_the_same(function)));
        }
        let mut found: Vec<_> = setters.iter().copied().flat_map(assigned_in).collect();
        let is_known = if has_its_own(scope) {
            !found.is_empty()
        } else {
            if !is_shown(&found) {
                // The variable of the script, or of a function that calls this one.
                found.extend(others.iter().copied().flat_map(assigned_in));
                setters.append(&mut others);
            }
            is_shown(&found)
        };
        let is_filled = setters.iter().any(|function| {
            let function = self.functions.get(function);
            function.is_some_and(|of| of.filled.contains(variable))
        });
        if is_filled || !is_known {
            found.push(vec![any_parameter(scope)]);
        }
        found
    }

    /// The functions that `scope` calls, also through another one.
    fn called_by(&self, scope: Scope<'a>) -> HashSet<Scope<'a>> {
        let mut called = HashSet::new();
        let mut pending = vec![scope];
        while let Some(of) = pending.pop().and_then(|scope| self.functions.get(&scope)) {
            for function in &of.commands {
                if self.functions.contains_key(function) && called.insert(*function) {
                    pending.push(*function);
                }
            }
        }
        called
    }

    /// `name` with the arguments of each call of the function `scope`.
    fn with_arguments(&self, name: &Name<'a>, scope: Scope<'a>) -> Vec<Name<'a>> {
        let shifts = self.functions.get(&scope).is_some_and(|of| of.shifts);
        let calls = self.calls.get(&scope);
        let with_call = |((caller, shell), call): &(Place<'a>, &'a Token)| {
            let name = Name {
                shell: name.shell.or(*shell),
                ..name.clone()
            };
            name.with(|parameter, function| {
                let parameter = if shifts { "@" } else { parameter };
                let words = (function == scope).then(|| given(call, parameter))?;
                let dialect = self.params.dialect;
                let mut given: Vec<_> = words
                    .flat_map(|word| texts(dialect, word, *caller))
                    .collect();
                if given.is_empty() {
                    given.push(Vec::new());
                }
                Some(given)
            })
        };
        calls.into_iter().flatten().flat_map(with_call).collect()
    }
}

impl<'a> Name<'a> {
    /// The name with each text that `texts` gives in the place of a value.
    fn with(&self, texts: impl Fn(&str, Scope<'a>) -> Option<Vec<Vec<Piece<'a>>>>) -> Vec<Self> {
        let filled_in = |piece: &Piece<'a>| {
            let Piece::Value(value, scope, changes) = piece else {
                return None;
            };
            let apply = |text| changes.iter().fold(text, |text, change| change.make(text));
            Some(texts(value, *scope)?.into_iter().map(apply).collect())
        };
        let parts = self
            .pieces
            .iter()
            .map(|piece| filled_in(piece).unwrap_or_else(|| vec![vec![piece.clone()]]));
        let joined = joined(parts);
        joined
            .into_iter()
            .map(|pieces| Self {
                pieces,
                code: self.code.clone(),
                shell: self.shell,
            })
            .collect()
    }

    /// The names in it that `access` is about, each without its index or value: `x` for `x[0]` and
    /// for `x=1`. A text that can't be a name has none. `codes` has what was read before.
    fn tidied(self, names_of: &Names, codes: &mut HashMap<String, Option<Code>>) -> Vec<Self> {
        let is_in_a_name = |c: char| is_variable_char(names_of.params.dialect, c);
        let is_code = self.code.is_some();
        let (mut text, after) = self.code.unwrap_or_default();
        // Each with its place in the text, where a value has a name of its own.
        let mut names = Vec::new();
        let mut name = Vec::new();
        let mut start = text.len();
        for (index, piece) in self.pieces.into_iter().enumerate() {
            let Piece::Text(shown) = piece else {
                if name.is_empty() {
                    start = text.len();
                }
                name.push(piece);
                text.push_str(VALUE);
                text.push_str(&index.to_string());
                continue;
            };
            for part in shown.split_inclusive(|c| !is_in_a_name(c)) {
                let shown = part.trim_end_matches(|c| !is_in_a_name(c));
                if !shown.is_empty() {
                    if name.is_empty() {
                        start = text.len();
                    }
                    name.push(Piece::Text(shown.to_string()));
                }
                let end = text.len() + shown.len();
                text.push_str(part);
                if shown.len() < part.len() && !name.is_empty() {
                    names.push((start..end, std::mem::take(&mut name)));
                }
            }
        }
        names.push((start..text.len(), name));
        let is_shown = |pieces: &[Piece]| pieces.iter().all(Piece::is_shown);
        let shell = self.shell;
        if !is_code {
            let (place, pieces) = names.swap_remove(0);
            let after = &text[place.end..];
            // The name can also end in the value before it.
            let is_one =
                after.is_empty() || after.starts_with(['[', '=', '+']) || !is_shown(&pieces);
            let code = None;
            let name = is_one.then_some(Self {
                pieces,
                code,
                shell,
            });
            return name.into_iter().collect();
        }
        text.push_str(&after);
        names.retain(|(_, pieces)| !is_shown(pieces));
        let read = &*codes.entry(text.clone()).or_insert_with(|| {
            let mut variables = names_of.variables.clone();
            variables.extend(names.iter().map(|(place, _)| &text[place.clone()]));
            Code::read(names_of.params, names_of.access, &variables, &text)
        });
        let mut shown: HashSet<&str> = match read {
            Some(read) => read.names.iter().map(String::as_str).collect(),
            // A value can be what the code lacks for the parser.
            None if text.contains(VALUE) || text.contains(OTHER_VALUE) => {
                text.split(|c| !is_in_a_name(c)).collect()
            }
            None => HashSet::new(),
        };
        shown.retain(|name| names_of.variables.contains(name));
        let is_used = |name: &str| {
            // A value can have a `$x` in it, wherever it stands.
            names_of.access == Access::Read
                || read
                    .as_ref()
                    .is_none_or(|read| read.names.contains(name) || read.commands.contains(name))
        };
        // The other values keep their names while this one is filled in.
        let around = |text: &str| text.replace(VALUE, OTHER_VALUE);
        let values = names
            .into_iter()
            .filter(|(place, _)| is_used(&text[place.clone()]))
            .map(|(place, pieces)| Self {
                pieces,
                code: Some((around(&text[..place.start]), around(&text[place.end..]))),
                shell,
            });
        let shown = shown.into_iter().map(|name| Self {
            pieces: vec![Piece::Text(name.to_string())],
            code: None,
            shell,
        });
        shown.chain(values).collect()
    }

    /// Whether the text up to the first value is the start of `variable`.
    fn can_start(&self, variable: &str) -> bool {
        if self.pieces.iter().all(|piece| *piece == Piece::Hidden) {
            return false;
        }
        let is_value = |piece: &Piece| !matches!(piece, Piece::Text(_) | Piece::Number);
        let shown = self.pieces.iter().position(is_value);
        // A value can also end the name, as `x=1` does.
        shown.map_or_else(
            || fits(&self.pieces, variable),
            |end| fits(&self.pieces[..=end], variable),
        )
    }
}

/// The start of the name that a value gets in code for the parser.
const VALUE: &str = "_value_in_code_";

/// That of a value in the code around another one.
const OTHER_VALUE: &str = "_other_value_in_code_";

/// What code for `eval` does in the shell that runs it, and not in a subshell of that.
struct Code {
    /// The variables that it reads, or those that it sets.
    names: HashSet<String>,
    /// The commands that it runs. The code for an `eval` in it is also one.
    commands: HashSet<String>,
}

impl Code {
    /// `None` where the shell can't read the code. Of the names that it uses through a value or
    /// through another `eval`, only `variables` are in there.
    fn read(
        script: &Parameters,
        access: Access,
        variables: &HashSet<&str>,
        code: &str,
    ) -> Option<Self> {
        let spec = ParseSpec {
            script: code.to_string(),
            ..ParseSpec::default()
        };
        let dialect = script.dialect;
        let parsed = parse_script_as(&spec, Some(dialect)).output;
        let without_flow = Some(ExtendedAnalysisMode::None);
        let params = make_parameters_as(
            parsed.root?,
            parsed.positions,
            Some(dialect),
            None,
            without_flow,
        );
        let is_kept = |t: &Token| path_iter(&params, t).any(|t| params.runs_in_a_subshell(t));
        let by_name = reached_by_name(&params, access, variables);
        let mut names: HashSet<_> = by_name.into_iter().map(str::to_string).collect();
        for data in &params.variable_flow {
            match data {
                StackData::Assignment(_, t, name, _) if access == Access::Write && !is_kept(t) => {
                    names.insert(name.clone());
                }
                StackData::Reference(_, _, name) if access == Access::Read => {
                    names.insert(name.clone());
                }
                _ => {}
            }
        }
        let mut commands = HashSet::new();
        params.root.visit_preorder(&mut |t| {
            if matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
                && let Some(name) = get_command_name(t)
                && !is_kept(t)
            {
                let words = effective_arguments(t).iter().filter_map(get_literal_string);
                if name == "eval" {
                    commands.extend(words);
                } else if can_be_a_function(script, &name) {
                    names.extend(words);
                }
                commands.insert(name);
            }
        });
        Some(Self { names, commands })
    }
}

/// Whether `name` can be a function of the script, or of a file that it reads. That can do anything
/// with a variable whose name it gets.
fn can_be_a_function(params: &Parameters, name: &str) -> bool {
    params.function_names().contains(name) || !Dialect::is_a_known_command(name)
}

/// Whether `pieces` can be `text`, where a value can be anything.
fn fits(pieces: &[Piece], text: &str) -> bool {
    // Where the pieces before this one can end.
    let mut ends = vec![0];
    for piece in pieces {
        let Some(&first) = ends.first() else {
            return false;
        };
        ends = match piece {
            Piece::Text(shown) => {
                let is_there = |end: &usize| text[*end..].starts_with(shown.as_str());
                ends.retain(is_there);
                ends.into_iter().map(|end| end + shown.len()).collect()
            }
            Piece::Number => {
                let mut can_go_on = false;
                let mut after = Vec::new();
                for (at, c) in text.char_indices() {
                    can_go_on =
                        (can_go_on || ends.binary_search(&at).is_ok()) && c.is_ascii_digit();
                    if can_go_on {
                        after.push(at + 1);
                    }
                }
                after
            }
            Piece::Value(..) | Piece::Unknown | Piece::Hidden => {
                let is_end = |at: &usize| text.is_char_boundary(*at);
                (first..=text.len()).filter(is_end).collect()
            }
        };
    }
    ends.last() == Some(&text.len())
}

/// Each way to put one of the texts of every part behind each other.
fn joined<'a>(parts: impl Iterator<Item = Vec<Vec<Piece<'a>>>>) -> Vec<Vec<Piece<'a>>> {
    parts.fold(vec![Vec::new()], |before, mut texts| {
        if before.len() * texts.len() > MOST_NAMES {
            texts = vec![vec![Piece::Unknown]];
        }
        let with_each = |before: Vec<Piece<'a>>| {
            texts
                .iter()
                .map(move |text| [&before[..], text].concat())
                .collect::<Vec<_>>()
        };
        before.into_iter().flat_map(with_each).collect()
    })
}

/// The texts that `word` can give in the function `scope`.
fn texts<'a>(dialect: Dialect, word: &Token, scope: Scope<'a>) -> Vec<Vec<Piece<'a>>> {
    match &*word.inner {
        InnerToken::T_NormalWord(parts)
        | InnerToken::T_DoubleQuoted(parts)
        | InnerToken::T_DollarDoubleQuoted(parts) => {
            joined(parts.iter().map(|part| texts(dialect, part, scope)))
        }
        InnerToken::T_Literal(text)
        | InnerToken::T_SingleQuoted(text)
        | InnerToken::T_DollarSingleQuoted(text) => vec![vec![Piece::Text(text.clone())]],
        // The numbers or the letters of `{1..5}`.
        InnerToken::T_BraceExpansion(words) if words.len() == 1 => {
            let is_a_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-');
            let text = get_literal_string(&words[0]);
            let has_numbers = text.is_some_and(|text| text.chars().all(is_a_number));
            let piece = if has_numbers {
                Piece::Number
            } else {
                Piece::Unknown
            };
            vec![vec![piece]]
        }
        InnerToken::T_BraceExpansion(words) => words
            .iter()
            .flat_map(|word| texts(dialect, word, scope))
            .collect(),
        InnerToken::T_DollarBraced { op, .. } => {
            let text = oversimplify_concat(op);
            let name = get_braced_reference(dialect, &text);
            // `${#n}` is a number, and so is `$#`.
            let is_number = text.len() > 1 && text.starts_with('#');
            if is_number || !is_variable_name(dialect, &name) && !is_parameter(&name) {
                return vec![vec![Piece::Number]];
            }
            // `${!n}` is what another variable holds.
            if text.len() > 1 && text.starts_with('!') {
                return vec![vec![Piece::Hidden]];
            }
            let modifier = get_braced_modifier(dialect, &text);
            let is_literal = get_literal_string(op).is_some();
            let change = Change::of(&modifier, is_literal);
            let mut texts = other_texts(dialect, op, &name, scope);
            if change.is_err() {
                texts.push(vec![Piece::Hidden]);
            }
            let changes = change.ok().flatten().into_iter().collect();
            // `${n:+text}` never gives what the variable holds.
            if !modifier.trim_start_matches(':').starts_with('+') {
                texts.push(vec![Piece::Value(name, scope, changes)]);
            }
            texts
        }
        InnerToken::T_DollarArithmetic(_) => vec![vec![Piece::Number]],
        _ => {
            let inside = expansions(dialect, word);
            if inside.is_empty() {
                return vec![vec![any_parameter(scope)]];
            }
            let value = |name| vec![Piece::Value(name, scope, Vec::new())];
            inside.into_iter().map(value).collect()
        }
    }
}

/// The texts that stand behind `:-` in `${name:-text}` and its like.
fn other_texts<'a>(
    dialect: Dialect,
    op: &Token,
    name: &str,
    scope: Scope<'a>,
) -> Vec<Vec<Piece<'a>>> {
    let parts = match &*op.inner {
        InnerToken::T_NormalWord(parts) => &parts[..],
        _ => std::slice::from_ref(op),
    };
    let Some((InnerToken::T_Literal(start), parts)) = parts
        .split_first()
        .map(|(first, parts)| (&*first.inner, parts))
    else {
        return Vec::new();
    };
    let Some(modifier) = start.strip_prefix(name) else {
        return Vec::new();
    };
    let modifier = modifier.strip_prefix(':').unwrap_or(modifier);
    let Some(start) = modifier.strip_prefix(['-', '=', '+']) else {
        return Vec::new();
    };
    let start = vec![vec![Piece::Text(start.to_string())]];
    let parts = parts.iter().map(|part| texts(dialect, part, scope));
    joined(std::iter::once(start).chain(parts))
}

/// Any of the arguments of a function.
fn any_parameter(scope: Scope) -> Piece {
    Piece::Value("@".to_string(), scope, Vec::new())
}

/// Whether `name` is one of the arguments, or all of them.
fn is_parameter(name: &str) -> bool {
    matches!(name, "@" | "*") || name.parse::<usize>().is_ok_and(|number| number > 0)
}

/// The words in an array, or the word itself.
fn elements(word: &Token) -> Vec<&Token> {
    match &*word.inner {
        InnerToken::T_Array(words) => words.iter().flat_map(elements).collect(),
        InnerToken::T_IndexedElement { value, .. } => elements(value),
        _ => vec![word],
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

/// The arguments of `call` that a function can get as `parameter`.
fn given<'a>(call: &'a Token, parameter: &str) -> impl Iterator<Item = &'a Token> {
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
    let number = parameter.parse::<usize>().ok();
    let is_given = move |(index, _): &(usize, &Token)| {
        number.is_none_or(|number| index + 1 == number || *index >= numbered)
    };
    args.iter()
        .enumerate()
        .filter(is_given)
        .map(|(_, word)| word)
}

/// Those of `variables` that something else than their own name can read, or can set: `x` in
/// `declare -n r=x`, and in `f x` where `f` is `f() { local -n r=$1; }`. A name that isn't in the
/// script itself is not in here.
pub(super) fn reached_by_name<'a>(
    params: &'a Parameters,
    access: Access,
    variables: &'a HashSet<&'a str>,
) -> HashSet<&'a str> {
    if variables.is_empty() {
        return HashSet::new();
    }
    let dialect = params.dialect;
    let references = references_in_use(params, access);
    // What a subshell reads can come from the shell around it.
    let place = |of: &'a Placed| {
        let subshell = of.subshell.as_ref().map(Token::id);
        (scope_of(of), subshell.filter(|_| access == Access::Write))
    };
    let mut names: Vec<_> = params
        .placed()
        .iter()
        .flat_map(|of| names_used(dialect, of, access, &references, place(of)))
        .collect();
    // Most scripts have no such name.
    if names.is_empty() && references.is_empty() {
        return HashSet::new();
    }
    let mut found = Names {
        params,
        access,
        variables,
        functions: HashMap::new(),
        calls: HashMap::new(),
        shells: HashMap::new(),
    };
    let mut open = HashSet::new();
    for of in params.placed() {
        let (scope, shell) = place(of);
        if let Some(subshell) = of.subshell.as_ref().filter(|_| shell.is_some()) {
            found.shells.insert(subshell.id(), subshell);
        }
        if matches!(&*of.token.inner, InnerToken::T_DollarBraced { .. }) {
            continue;
        }
        let function = found.functions.entry(scope).or_default();
        function.add(params, of);
        if !references.is_empty() {
            function.follow(params, of, shell);
            open.extend(open_references(of));
        }
        let called = match &*of.token.inner {
            InnerToken::T_AnonymousFunction { .. } => Some(Scope::Unnamed(of.token.id())),
            _ => of.command.as_deref().map(Scope::Function),
        };
        if let Some(function) = called {
            let calls = found.calls.entry(function).or_default();
            calls.push(((scope, shell), &of.token));
        }
    }
    open.retain(|name| references.contains(name));
    for (scope, function) in &found.functions {
        let targets = function.targets.iter();
        let targets = targets.filter(|(name, ..)| open.contains(*name));
        names
            .extend(targets.flat_map(|(_, word, shell)| names_in(dialect, word, (*scope, *shell))));
    }
    found.reached(names)
}

fn scope_of(of: &Placed) -> Scope<'_> {
    of.function
        .as_ref()
        .map_or(Scope::Script, |t| match &*t.inner {
            InnerToken::T_Function { name, .. } => Scope::Function(name),
            _ => Scope::Unnamed(t.id()),
        })
}

/// The names that `declare -n` and its like make another name of a variable, and that the script
/// then reads, or sets. The declaration itself does neither with the variable.
pub(super) fn references_in_use(params: &Parameters, access: Access) -> HashSet<String> {
    // Each with the name that it stands for, where the script shows that.
    let mut declared: Vec<(String, Option<String>)> = Vec::new();
    for of in params.placed() {
        if is_declaration(of) {
            declared.extend(
                arguments(&of.token)
                    .iter()
                    .filter_map(|word| match &*word.inner {
                        InnerToken::T_Assignment { var, value, .. } => {
                            Some((var.clone(), get_literal_string(value)))
                        }
                        _ => get_literal_string(word).map(|name| (name, None)),
                    }),
            );
        }
    }
    let mut used = HashSet::new();
    if declared.is_empty() {
        return used;
    }
    let gets_names = |of: &&Placed| {
        let name = of.command.as_deref();
        name.is_some_and(|name| {
            // `test -v name`.
            can_be_a_function(params, name) || access == Access::Read && name == "test"
        })
    };
    for of in params.placed().iter().filter(gets_names) {
        used.extend(arguments(&of.token).iter().filter_map(get_literal_string));
    }
    for data in &params.variable_flow {
        if let (StackData::Reference(base, _, name), Access::Read)
        | (StackData::Assignment(base, _, name, _), Access::Write) = (data, access)
            && !get_command_name(base).is_some_and(|name| is_reference(base, &name))
        {
            used.insert(get_braced_reference(params.dialect, name));
        }
    }
    // What is done with a reference is done with the reference that it stands for.
    let mut before = 0;
    while used.len() > before {
        before = used.len();
        for (name, target) in &declared {
            if used.contains(name) {
                used.extend(target.clone());
            }
        }
    }
    used.retain(|name| declared.iter().any(|(reference, _)| reference == name));
    used
}

/// Whether it is a command that makes its arguments other names of variables.
fn is_declaration(of: &Placed) -> bool {
    let name = of.command.as_ref();
    name.is_some_and(|name| is_reference(&of.token, name))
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

/// The references that a command declares without a variable, as in `declare -n r`.
fn open_references(of: &Placed) -> Vec<String> {
    if !is_declaration(of) {
        return Vec::new();
    }
    let words = arguments(&of.token).iter();
    let words = words.filter(|word| matches!(&*word.inner, InnerToken::T_NormalWord(_)));
    words.filter_map(get_literal_string).collect()
}

/// What those of `references` stand for that a command declares.
fn targets<'a>(
    command: &'a Token,
    references: &HashSet<String>,
) -> impl Iterator<Item = &'a Token> {
    arguments(command)
        .iter()
        .filter_map(|word| match &*word.inner {
            InnerToken::T_Assignment { var, value, .. } if references.contains(var) => Some(value),
            _ => None,
        })
}

/// The names that a word can be.
fn names_in<'a>(dialect: Dialect, word: &Token, (scope, shell): Place<'a>) -> Vec<Name<'a>> {
    let texts = texts(dialect, word, scope).into_iter();
    let name = |pieces| Name {
        pieces,
        code: None,
        shell,
    };
    texts.map(name).collect()
}

/// The names of the variables that `of` can read, or can set, other than those it simply names itself.
fn names_used<'a>(
    dialect: Dialect,
    of: &Placed,
    access: Access,
    references: &HashSet<String>,
    (scope, shell): Place<'a>,
) -> Vec<Name<'a>> {
    let in_word = |word: &Token| names_in(dialect, word, (scope, shell));
    let in_words = |words: &mut dyn Iterator<Item = &Token>| -> Vec<Name<'a>> {
        // The variable flow has the other names.
        let has_a_value = |word: &&Token| get_literal_string(word).is_none();
        words.filter(has_a_value).flat_map(in_word).collect()
    };
    let t = &of.token;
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
            let name = is_indirect.then(|| Name {
                pieces: vec![Piece::Value(
                    get_braced_reference(dialect, &text),
                    scope,
                    Vec::new(),
                )],
                code: None,
                shell,
            });
            name.into_iter().collect()
        }
        // Each word is the name that the reference then stands for.
        InnerToken::T_ForIn { var, items, .. } if references.contains(var) => {
            items.iter().flat_map(in_word).collect()
        }
        InnerToken::T_SimpleCommand { .. } => {
            let args = arguments(t);
            // The words that an option of the command takes, or none.
            let operands = |options: Option<Vec<(String, (Token, Token))>>, flags: &[&str]| {
                let options = options.unwrap_or_default();
                let chosen = options.iter().filter(|(flag, _)| flags.contains(&&**flag));
                in_words(&mut chosen.map(|(_, (_, value))| value))
            };
            let Some(name) = &of.command else {
                return Vec::new();
            };
            match name.as_str() {
                // It runs its arguments as one text, with a space between them.
                "eval" => {
                    let is_an_end =
                        |word: &Token| get_literal_string(word).as_deref() == Some("--");
                    let args = effective_arguments(t);
                    let args = &args[usize::from(args.first().is_some_and(is_an_end))..];
                    let mut parts = Vec::new();
                    for word in args {
                        if !parts.is_empty() {
                            parts.push(vec![vec![Piece::Text(" ".to_string())]]);
                        }
                        parts.push(texts(dialect, word, scope));
                    }
                    let name = |pieces| Name {
                        pieces,
                        code: Some((String::new(), String::new())),
                        shell,
                    };
                    joined(parts.into_iter()).into_iter().map(name).collect()
                }
                "printf" | "read" | "mapfile" | "readarray" if access == Access::Read => Vec::new(),
                "printf" => operands(get_bsd_opts("v:", args), &["v"]),
                "read" => operands(get_gnu_opts("sreu:n:N:i:p:a:t:d:", args), &["", "a"]),
                "mapfile" | "readarray" => operands(get_bsd_opts("d:n:O:s:tu:C:c:", args), &[""]),
                "declare" | "typeset" | "local" | "export" | "readonly" | "nameref" => {
                    let is_a_word =
                        |word: &&Token| matches!(&*word.inner, InnerToken::T_NormalWord(_));
                    let mut names = in_words(&mut args.iter().filter(is_a_word));
                    if is_reference(t, name) {
                        // The script can show this name itself.
                        names.extend(targets(t, references).flat_map(in_word));
                    }
                    names
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}
