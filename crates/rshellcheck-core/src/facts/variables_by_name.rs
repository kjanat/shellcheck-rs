//! The variables that a script reads or sets through their names.
use super::changed_text::Change;
use super::changed_text::before_the_new_text;
use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::context::make_parameters_as;
use crate::facts::context::path_iter;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::places::always_runs_in;
use crate::facts::set_and_shopt::get_set_params;
use crate::facts::variables::StackData;
use crate::facts::words::may_become_multiple_args;
use crate::interface::ExtendedAnalysisMode;
use crate::script::commands::arguments;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_bsd_opts;
use crate::script::commands::get_command_name;
use crate::script::commands::get_gnu_opts;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::parser::ParseSpec;
use crate::script::parser::parse_script_as;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;

/// What can happen to a variable through its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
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
    /// What a variable or a parameter holds in a function. `@` is any of the parameters.
    Value(String, Scope<'a>),
    /// What an expansion does to a text, where that has a value in it, or the new text in it has one.
    Changed {
        text: Vec<Self>,
        change: Change,
        new: Vec<Self>,
    },
    /// A number, as `$#` gives.
    Number,
    /// Any text at all.
    Unknown,
    /// A text that nothing in the script shows. Alone, it is no name of a variable in the script.
    Hidden,
}

impl<'a> Piece<'a> {
    const fn is_shown(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    /// The first value in it that `is_it` holds for.
    fn value(&self, is_it: &impl Fn(&str) -> bool) -> Option<(&String, &Scope<'a>)> {
        match self {
            Self::Value(value, scope) => is_it(value).then_some((value, scope)),
            Self::Changed { text, new, .. } => {
                let mut pieces = text.iter().chain(new);
                pieces.find_map(|piece| piece.value(is_it))
            }
            Self::Text(_) | Self::Number | Self::Unknown | Self::Hidden => None,
        }
    }
}

/// What `change` makes of the text, with `new` in the place of what it takes out. A value in them has to
/// be filled in first.
fn changed<'a>(text: Vec<Piece<'a>>, change: &Change, new: Vec<Piece<'a>>) -> Vec<Piece<'a>> {
    let is_a_value = |piece: &Piece| matches!(piece, Piece::Value(..) | Piece::Changed { .. });
    if text.iter().chain(&new).any(is_a_value) {
        let change = change.clone();
        return vec![Piece::Changed { text, change, new }];
    }
    if change.counts() && !text.iter().all(Piece::is_shown) {
        return vec![Piece::Hidden];
    }
    // Each piece that is no text gets a character that no name has.
    let mut others = HashMap::new();
    let mut signs = '\u{F0000}'..='\u{FFFFD}';
    let mut with_signs = |pieces: Vec<Piece<'a>>| {
        let mut text = String::new();
        for piece in pieces {
            match piece {
                Piece::Text(shown) => text.push_str(&shown),
                piece => {
                    let sign = signs.next()?;
                    others.insert(sign, piece);
                    text.push(sign);
                }
            }
        }
        Some(text)
    };
    let made = with_signs(text)
        .zip(with_signs(new))
        .and_then(|(text, new)| change.make(&text, &new));
    let Some(made) = made else {
        return vec![Piece::Hidden];
    };
    let mut pieces = Vec::new();
    for part in made.split_inclusive(|c| others.contains_key(&c)) {
        let sign = part.chars().next_back().filter(|c| others.contains_key(c));
        let shown = sign.map_or(part, |sign| &part[..part.len() - sign.len_utf8()]);
        if !shown.is_empty() {
            pieces.push(Piece::Text(shown.to_string()));
        }
        pieces.extend(sign.and_then(|sign| others.get(&sign)).cloned());
    }
    pieces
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
                        self.own.extend(words.filter_map(declared_name));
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
}

/// The shells that do something with a variable through its name.
#[derive(Default)]
pub struct Shells {
    /// The shell that runs the script.
    has_the_outer_one: bool,
    subshells: HashSet<Id>,
}

impl Shells {
    /// Whether one of them can come to `t`: it stands in there, or in a function that the shell can
    /// call.
    pub fn can_come_to(&self, params: &Parameters, t: &Token) -> bool {
        if self.has_the_outer_one {
            return true;
        }
        let around: Vec<_> = path_iter(params, t).collect();
        let is_function = |t: &&&Token| matches!(&*t.inner, InnerToken::T_Function { .. });
        let function = around.iter().find(is_function);
        self.subshells.iter().any(|subshell| {
            around.iter().any(|t| t.id() == *subshell)
                || function.is_some_and(|function| {
                    let subshell = params.id_map.get(subshell);
                    let mut around = subshell.into_iter().flat_map(|t| path_iter(params, t));
                    !around.any(|t| t.id() == function.id())
                })
        })
    }
}

impl<'a> Names<'a> {
    /// The variables that `names` can be, where the script shows their names.
    fn reached(&self, names: Vec<Name<'a>>) -> HashMap<&'a str, Shells> {
        let params = self.params;
        let mut found: HashMap<&str, Shells> = HashMap::new();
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
                let mut pieces = name.pieces.iter();
                // A call gives all its arguments at once, so the variables come first.
                let next = pieces
                    .clone()
                    .find_map(|piece| piece.value(&is_variable))
                    .map(|(value, scope)| (value.clone(), *scope))
                    .or_else(|| {
                        let (_, scope) = pieces.find_map(|piece| piece.value(&|_| true))?;
                        Some(("@".to_string(), *scope))
                    });
                let Some((value, scope)) = next.filter(|_| tried < MOST_NAMES) else {
                    let is_name = |variable: &&&str| fits(&name.pieces, variable);
                    for variable in self.variables.iter().filter(is_name) {
                        let shells = found.entry(variable).or_default();
                        shells.has_the_outer_one |= name.shell.is_none();
                        shells.subshells.extend(name.shell);
                    }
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
        filled_in(&self.pieces, &texts)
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
            let is_one = place.start == 0
                && (after.is_empty() || after.starts_with(['[', '=', '+']) || !is_shown(&pieces));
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
        let by_name = reached_by_name(&params, access, variables).into_iter();
        let by_name = by_name.filter(|(_, shells)| shells.has_the_outer_one);
        let mut names: HashSet<_> = by_name.map(|(name, _)| name.to_string()).collect();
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
            Piece::Value(..) | Piece::Changed { .. } | Piece::Unknown | Piece::Hidden => {
                let is_end = |at: &usize| text.is_char_boundary(*at);
                (first..=text.len()).filter(is_end).collect()
            }
        };
    }
    ends.last() == Some(&text.len())
}

/// `pieces` with each text that `texts` gives in the place of a value.
fn filled_in<'a>(
    pieces: &[Piece<'a>],
    texts: &impl Fn(&str, Scope<'a>) -> Option<Vec<Vec<Piece<'a>>>>,
) -> Vec<Vec<Piece<'a>>> {
    joined(pieces.iter().map(|piece| match piece {
        Piece::Value(value, scope) => {
            texts(value, *scope).unwrap_or_else(|| vec![vec![piece.clone()]])
        }
        Piece::Changed { text, change, new } => {
            all_changed(&filled_in(text, texts), change, &filled_in(new, texts))
        }
        Piece::Text(_) | Piece::Number | Piece::Unknown | Piece::Hidden => {
            vec![vec![piece.clone()]]
        }
    }))
}

/// What `change` makes of each of the texts, with each of the new ones.
fn all_changed<'a>(
    texts: &[Vec<Piece<'a>>],
    change: &Change,
    new: &[Vec<Piece<'a>>],
) -> Vec<Vec<Piece<'a>>> {
    if texts.len() * new.len() > MOST_NAMES {
        return vec![vec![Piece::Unknown]];
    }
    let with_each = |text: &Vec<Piece<'a>>| {
        let text = text.clone();
        new.iter()
            .map(move |new| changed(text.clone(), change, new.clone()))
            .collect::<Vec<_>>()
    };
    texts.iter().flat_map(with_each).collect()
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
            let mut texts = other_texts(dialect, op, &name, scope);
            // `${n:+text}` never gives what the variable holds.
            if !modifier.trim_start_matches(':').starts_with('+') {
                texts.extend(changed_value(
                    dialect,
                    op,
                    &modifier,
                    Piece::Value(name, scope),
                ));
            }
            texts
        }
        InnerToken::T_DollarArithmetic(_) => vec![vec![Piece::Number]],
        _ => {
            let inside = expansions(dialect, word);
            if inside.is_empty() {
                return vec![vec![any_parameter(scope)]];
            }
            let value = |name| vec![Piece::Value(name, scope)];
            inside.into_iter().map(value).collect()
        }
    }
}

/// What the expansion `op` with this modifier makes of `value`.
fn changed_value<'a>(
    dialect: Dialect,
    op: &Token,
    modifier: &str,
    value: Piece<'a>,
) -> Vec<Vec<Piece<'a>>> {
    let Piece::Value(_, scope) = value else {
        return vec![vec![value]];
    };
    let (change, new) = match before_the_new_text(dialect, op) {
        Some((modifier, start, parts)) => {
            let start = vec![vec![Piece::Text(start)]];
            let parts = parts.iter().map(|part| texts(dialect, part, scope));
            let new = joined(std::iter::once(start).chain(parts));
            (Change::of(dialect, &modifier, true), new)
        }
        None => (Change::of(dialect, modifier, false), Vec::new()),
    };
    match change {
        Ok(None) => vec![vec![value]],
        Ok(Some(change)) => all_changed(&[vec![value]], &change, &new),
        Err(()) => vec![vec![Piece::Hidden]],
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
    Piece::Value("@".to_string(), scope)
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

/// Those of `variables` that something else than their own name can read, or can set, with the shells
/// that do it: `x` in `declare -n r=x`, and in `f x` where `f` is `f() { local -n r=$1; }`. A name that
/// isn't in the script itself is not in here.
pub fn reached_by_name<'a>(
    params: &'a Parameters,
    access: Access,
    variables: &'a HashSet<&'a str>,
) -> HashMap<&'a str, Shells> {
    if variables.is_empty() {
        return HashMap::new();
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
        return HashMap::new();
    }
    let mut found = Names {
        params,
        access,
        variables,
        functions: HashMap::new(),
        calls: HashMap::new(),
    };
    let mut open = HashSet::new();
    for of in params.placed() {
        let (scope, shell) = place(of);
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

/// The functions with a variable of their own that has the name of a reference and is none:
/// `f() { local r=x; }` after `declare -n r=y`.
#[derive(Default)]
struct Hiding<'a> {
    /// The commands that make such a variable, by its name.
    commands: HashMap<String, Vec<&'a Placed>>,
    /// The names that a function declares as a reference, with the function.
    references: HashSet<(String, Id)>,
    /// The place of each token in the order of the script, where there is such a command.
    order: HashMap<Id, usize>,
}

impl<'a> Hiding<'a> {
    fn of(params: &'a Parameters, declared: &[(String, Option<String>)]) -> Self {
        let mut hiding = Self::default();
        for of in params.placed() {
            let Some(function) = of.function.as_ref().filter(|_| of.command.is_some()) else {
                continue;
            };
            let is_reference = is_declaration(of);
            if !is_reference && !makes_local(params, &of.token) {
                continue;
            }
            let names = arguments(&of.token).iter().filter_map(declared_name);
            for name in names.filter(|name| declared.iter().any(|(other, _)| other == name)) {
                if is_reference {
                    hiding.references.insert((name, function.id()));
                } else {
                    hiding.commands.entry(name).or_default().push(of);
                }
            }
        }
        if !hiding.commands.is_empty() {
            params.root.visit_preorder(&mut |t| {
                let place = hiding.order.len();
                hiding.order.insert(t.id(), place);
            });
        }
        hiding
    }

    /// Whether `name` is such a variable where `t` uses it. A command that makes the variable sets
    /// it, and what the command expands is still about the one outside.
    fn hides(&self, params: &Parameters, name: &str, t: &Token, access: Access) -> bool {
        let Some(commands) = self.commands.get(name) else {
            return false;
        };
        let around: Vec<_> = path_iter(params, t).collect();
        let is_function = |t: &&&Token| {
            matches!(
                &*t.inner,
                InnerToken::T_Function { .. } | InnerToken::T_AnonymousFunction { .. }
            )
        };
        let Some(function) = around.iter().find(is_function) else {
            return false;
        };
        let is_around = |other: &Token| around.iter().any(|t| t.id() == other.id());
        let is_a_reference = self.references.contains(&(name.to_string(), function.id()));
        commands.iter().any(|of| {
            if is_around(&of.token) {
                return of.token.id() == t.id() && access == Access::Write;
            }
            !is_a_reference
                && (of.function.as_ref()).is_some_and(|other| other.id() == function.id())
                && of.subshell.as_ref().is_none_or(is_around)
                && self.order.get(&of.token.id()) < self.order.get(&t.id())
                && always_runs_in(params, function, &of.token)
        })
    }
}

/// The variable that a word of `local` and its like is about.
fn declared_name(word: &Token) -> Option<String> {
    match &*word.inner {
        InnerToken::T_Assignment { var, .. } => Some(var.clone()),
        _ => get_literal_string(word),
    }
}

/// The names that `declare -n` and its like make another name of a variable, and that the script
/// then reads, or sets. The declaration itself does neither with the variable.
pub fn references_in_use(params: &Parameters, access: Access) -> HashSet<String> {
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
    let hiding = Hiding::of(params, &declared);
    let gets_names = |of: &&Placed| {
        let name = of.command.as_deref();
        name.is_some_and(|name| {
            // `test -v name`.
            can_be_a_function(params, name) || access == Access::Read && name == "test"
        })
    };
    for of in params.placed().iter().filter(gets_names) {
        let names = arguments(&of.token).iter().filter_map(get_literal_string);
        used.extend(names.filter(|name| !hiding.hides(params, name, &of.token, access)));
    }
    for data in &params.variable_flow {
        if let (StackData::Reference(base, _, name), Access::Read)
        | (StackData::Assignment(base, _, name, _), Access::Write) = (data, access)
            && !get_command_name(base).is_some_and(|name| is_reference(base, &name))
        {
            let name = get_braced_reference(params.dialect, name);
            if !hiding.hides(params, &name, base, access) {
                used.insert(name);
            }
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
                pieces: vec![Piece::Value(get_braced_reference(dialect, &text), scope)],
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
