//! The variables that a script reads or sets through their names.
use super::extensions::always_runs_in;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as ShellScope;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::arguments;
use crate::analyzer_lib::effective_arguments;
use crate::analyzer_lib::get_all_flags;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_set_params;
use crate::analyzer_lib::lead_type;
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
use std::ops::Range;

/// What can happen to a variable through its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// `${!name}` reads it.
    Read,
    /// `printf -v "$name"` sets it.
    Write,
}

/// The function that a token stands in, or none.
type Scope<'a> = Option<&'a str>;

/// The function that a token stands in, and the subshell.
type Place<'a> = (Scope<'a>, Option<Id>);

/// A part of a text that the script puts together.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Piece<'a> {
    Text(String),
    /// What a variable or a parameter holds in a function. `@` is any of the parameters.
    Value(String, Scope<'a>),
    /// A number, as `$#` gives.
    Number,
    /// Any text at all.
    Unknown,
}

impl Piece<'_> {
    const fn is_shown(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

/// What the shell does with a text.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Use {
    /// It names one variable, and can have its index or its value behind that.
    Name,
    /// It is a part of code that has such names, as `$n` in `eval "read $n"`.
    Names,
    /// It is code.
    Code,
}

/// A text that names a variable, or that has such names in it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Name<'a> {
    pieces: Vec<Piece<'a>>,
    used_as: Use,
    /// The subshell that sets the variable, or none.
    shell: Option<Id>,
}

/// A script can give a name more texts than there is time for. The rest then counts as any text.
const MOST_NAMES: usize = 10_000;

/// What a function, or the script outside its functions, does with names.
#[derive(Default)]
struct Function<'a> {
    names: Vec<Name<'a>>,
    /// Each variable that gets words, as in `n=$1` and `for n in "$@"`.
    assignments: Vec<(&'a str, &'a [Token])>,
    /// The variables that a command such as `read` gives a text that the script doesn't show.
    filled: HashSet<String>,
    /// The variables that the function makes its own.
    own: HashSet<String>,
    /// The commands that it runs, some of which are functions.
    commands: Vec<String>,
    /// Each word that a reference can get while it stands for nothing yet: `r=x` after
    /// `declare -n r`. A later `r=y` sets `x`.
    targets: Vec<(&'a str, &'a Token, Option<Id>)>,
    /// The references that stand for a variable, and other variables with such a name.
    settled: HashSet<String>,
    /// Whether `$1` can be another argument than the first one.
    shifts: bool,
}

impl<'a> Function<'a> {
    fn add(&mut self, params: &Parameters, t: &'a Token) {
        match &*t.inner {
            InnerToken::T_Assignment { var, value, .. } => {
                self.assignments.push((var, std::slice::from_ref(value)));
            }
            InnerToken::T_ForIn { var, items, .. } => self.assignments.push((var, items)),
            InnerToken::T_SimpleCommand { .. } => {
                let Some(name) = get_command_name(t) else {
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
                self.commands.push(name);
            }
            _ => {}
        }
    }

    /// Finds the `targets`, if it gets the commands of the function `around` in their order.
    fn follow(&mut self, params: &Parameters, t: &'a Token, around: &Token, shell: Option<Id>) {
        let settled: Vec<String> = match &*t.inner {
            InnerToken::T_ForIn { var, .. } => vec![var.clone()],
            InnerToken::T_SimpleCommand { assignments, words } if words.is_empty() => {
                let targets = assignments.iter().filter_map(|word| match &*word.inner {
                    InnerToken::T_Assignment { var, value, .. } => Some((var.as_str(), value)),
                    _ => None,
                });
                let is_open = |(var, _): &(&str, _)| !self.settled.contains(*var);
                let targets: Vec<_> = targets.filter(is_open).collect();
                let with_shell = targets.iter().map(|(var, value)| (*var, *value, shell));
                self.targets.extend(with_shell);
                targets.iter().map(|(var, _)| (*var).to_string()).collect()
            }
            InnerToken::T_SimpleCommand { .. } => {
                for name in open_references(t) {
                    self.settled.remove(&name);
                }
                let is_reference = get_command_name(t).is_some_and(|name| is_reference(t, &name));
                let words = arguments(t).iter();
                let names = words.filter_map(|word| match &*word.inner {
                    InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                    _ if !is_reference && makes_local(params, t) => get_literal_string(word),
                    _ => None,
                });
                names.collect()
            }
            _ => return,
        };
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
    dialect: Dialect,
    access: Access,
    /// The variables that it is about. No other names are followed.
    variables: &'a HashSet<&'a str>,
    functions: HashMap<Scope<'a>, Function<'a>>,
    /// By the name of the command, with the place that it stands in.
    calls: HashMap<String, Vec<(Place<'a>, &'a Token)>>,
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
    fn reached(&self, params: &Parameters, names: Vec<Name<'a>>) -> HashSet<&'a str> {
        let mut found = HashSet::new();
        let reads = LazyCell::new(|| self.reads(params));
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
                let is_variable = |name: &str| is_variable_name(self.dialect, name);
                let values = || {
                    name.pieces.iter().filter_map(|piece| match piece {
                        Piece::Value(value, scope) => Some((value, *scope)),
                        Piece::Text(_) | Piece::Number | Piece::Unknown => None,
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
                    name.with(|piece| {
                        (*piece == Piece::Value(value.clone(), scope)).then(|| texts.clone())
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
    fn reads(&self, params: &Parameters) -> Reads<'a> {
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
                .flat_map(|word| texts(self.dialect, word, scope))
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
            found.push(vec![Piece::Value("@".to_string(), scope)]);
        }
        found
    }

    /// The functions that `scope` calls, also through another one.
    fn called_by(&self, scope: Scope<'a>) -> HashSet<Scope<'_>> {
        let mut called = HashSet::new();
        let mut pending = vec![scope];
        while let Some(of) = pending.pop().and_then(|scope| self.functions.get(&scope)) {
            for command in &of.commands {
                let function = self.functions.get_key_value(&Some(command.as_str()));
                if let Some((function, _)) = function
                    && called.insert(*function)
                {
                    pending.push(*function);
                }
            }
        }
        called
    }

    /// `name` with the arguments of each call of the function `scope`.
    fn with_arguments(&self, name: &Name<'a>, scope: Scope<'a>) -> Vec<Name<'a>> {
        let shifts = self.functions.get(&scope).is_some_and(|of| of.shifts);
        let calls = scope.and_then(|function| self.calls.get(function));
        let with_call = |((caller, shell), call): &(Place<'a>, &'a Token)| {
            let name = Name {
                shell: name.shell.or(*shell),
                ..name.clone()
            };
            name.with(|piece| match piece {
                Piece::Value(parameter, function) if *function == scope => {
                    let parameter = if shifts { "@" } else { parameter };
                    let words = given(call, parameter);
                    Some(
                        words
                            .flat_map(|word| texts(self.dialect, word, *caller))
                            .collect(),
                    )
                }
                _ => None,
            })
        };
        calls.into_iter().flatten().flat_map(with_call).collect()
    }
}

impl<'a> Name<'a> {
    /// The name with each text that `texts` gives in the place of a piece.
    fn with(&self, texts: impl Fn(&Piece<'a>) -> Option<Vec<Vec<Piece<'a>>>>) -> Vec<Self> {
        let parts = self
            .pieces
            .iter()
            .map(|piece| texts(piece).unwrap_or_else(|| vec![vec![piece.clone()]]));
        let joined = joined(parts);
        let (used_as, shell) = (self.used_as, self.shell);
        joined
            .into_iter()
            .map(|pieces| Self {
                pieces,
                used_as,
                shell,
            })
            .collect()
    }

    /// The names in it that `access` is about, each without its index or value: `x` for `x[0]` and
    /// for `x=1`. A text that can't be a name has none. `codes` has what was read before.
    fn tidied(self, names_of: &Names, codes: &mut HashMap<String, Option<Code>>) -> Vec<Self> {
        let (dialect, access) = (names_of.dialect, names_of.access);
        let is_in_a_name = |c: char| is_variable_char(dialect, c);
        // `export` sets and reads each name that it gets.
        let mut code = match self.used_as {
            Use::Names => "export ".to_string(),
            Use::Name | Use::Code => String::new(),
        };
        // Each with its place in the code, where a value has a name of its own.
        let mut names = Vec::new();
        let mut name = Vec::new();
        let mut start = code.len();
        for (index, piece) in self.pieces.into_iter().enumerate() {
            let Piece::Text(text) = piece else {
                if name.is_empty() {
                    start = code.len();
                }
                name.push(piece);
                code.push_str("_value_in_code_");
                code.push_str(&index.to_string());
                continue;
            };
            for part in text.split_inclusive(|c| !is_in_a_name(c)) {
                let shown = part.trim_end_matches(|c| !is_in_a_name(c));
                if !shown.is_empty() {
                    if name.is_empty() {
                        start = code.len();
                    }
                    name.push(Piece::Text(shown.to_string()));
                }
                let end = code.len() + shown.len();
                code.push_str(part);
                if shown.len() < part.len() && !name.is_empty() {
                    names.push((start..end, std::mem::take(&mut name)));
                }
            }
        }
        names.push((start..code.len(), name));
        let is_shown = |pieces: &[Piece]| pieces.iter().all(Piece::is_shown);
        let with = |pieces, used_as| Self {
            pieces,
            used_as,
            shell: self.shell,
        };
        if self.used_as == Use::Name {
            let (place, pieces) = names.swap_remove(0);
            let after = &code[place.end..];
            // The name can also end in the value before it.
            let is_one =
                after.is_empty() || after.starts_with(['[', '=', '+']) || !is_shown(&pieces);
            return is_one
                .then(|| with(pieces, Use::Name))
                .into_iter()
                .collect();
        }
        names.retain(|(place, pieces)| {
            !is_shown(pieces) || names_of.variables.contains(&code[place.clone()])
        });
        if names.is_empty() {
            return Vec::new();
        }
        let has_a_value = names.iter().any(|(_, pieces)| !is_shown(pieces));
        let read = &*codes.entry(code.clone()).or_insert_with(|| {
            let mut variables = names_of.variables.clone();
            variables.extend(names.iter().map(|(place, _)| &code[place.clone()]));
            Code::read(dialect, access, &variables, &code)
        });
        let used_as = |place: Range<usize>, pieces: &[Piece]| {
            let Some(read) = read else {
                // One of the values can be what the code lacks for the parser.
                return has_a_value.then_some(Use::Names);
            };
            let name = &code[place.clone()];
            let ends = !code[place.end..].starts_with(['=', '[', '+']);
            if read.names.contains(name) {
                Some(if ends { Use::Names } else { Use::Name })
            } else if is_shown(pieces) {
                None
            } else if access == Access::Read {
                // The value can have a `$x` in it.
                Some(Use::Names)
            } else {
                read.commands.contains(name).then_some(Use::Code)
            }
        };
        names
            .into_iter()
            .filter_map(|(place, pieces)| {
                let used_as = used_as(place, &pieces)?;
                let used_as = if is_shown(&pieces) {
                    Use::Name
                } else {
                    used_as
                };
                Some(with(pieces, used_as))
            })
            .collect()
    }

    /// Whether the text up to the first value is the start of `variable`.
    fn can_start(&self, variable: &str) -> bool {
        let is_value = |piece: &Piece| matches!(piece, Piece::Value(..) | Piece::Unknown);
        let shown = self.pieces.iter().position(is_value);
        // A value can also end the name, as `x=1` does.
        shown.map_or_else(
            || fits(&self.pieces, variable),
            |end| fits(&self.pieces[..=end], variable),
        )
    }
}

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
        dialect: Dialect,
        access: Access,
        variables: &HashSet<&str>,
        code: &str,
    ) -> Option<Self> {
        let spec = ParseSpec {
            script: code.to_string(),
            ..ParseSpec::default()
        };
        let parsed = parse_script_as(&spec, Some(dialect)).output;
        let without_flow = Some(ExtendedAnalysisMode::None);
        let params = make_parameters_as(
            parsed.root?,
            parsed.positions,
            Some(dialect),
            None,
            without_flow,
        );
        let is_kept = |t: &Token| path_iter(&params, t).any(|t| runs_in_a_subshell(&params, t));
        let by_name = reached_by_name(&params, &params.root, access, variables);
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
            if let Some(name) = get_command_name(t)
                && !is_kept(t)
            {
                if name == "eval" {
                    commands.extend(effective_arguments(t).iter().filter_map(get_literal_string));
                }
                commands.insert(name);
            }
        });
        Some(Self { names, commands })
    }
}

/// Whether `pieces` can be `text`, where a value can be anything.
fn fits(pieces: &[Piece], text: &str) -> bool {
    let Some((piece, rest)) = pieces.split_first() else {
        return text.is_empty();
    };
    let mut ends = text
        .char_indices()
        .map(|(start, c)| (start + c.len_utf8(), c));
    match piece {
        Piece::Text(start) => {
            let after = text.strip_prefix(start.as_str());
            after.is_some_and(|after| fits(rest, after))
        }
        Piece::Number => ends
            .take_while(|(_, c)| c.is_ascii_digit())
            .any(|(end, _)| fits(rest, &text[end..])),
        Piece::Value(..) | Piece::Unknown => {
            rest.is_empty() || fits(rest, text) || ends.any(|(end, _)| fits(rest, &text[end..]))
        }
    }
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
    let value = |name: String| vec![Piece::Value(name, scope)];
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
            let mut names = HashSet::from([get_braced_reference(dialect, &text)]);
            // The other text in `${n:-$1}`, but not the index in `${n[$1]}`.
            if !get_braced_modifier(dialect, &text).starts_with('[') {
                names.extend(expansions(dialect, op));
            }
            // `${#n}` is a number, and so is `$#`.
            let is_number = text.len() > 1 && text.starts_with('#');
            names.retain(|name| {
                !is_number && (is_variable_name(dialect, name) || is_parameter(name))
            });
            if names.is_empty() {
                return vec![vec![Piece::Number]];
            }
            names.into_iter().map(value).collect()
        }
        InnerToken::T_DollarArithmetic(_) => vec![vec![Piece::Number]],
        _ => {
            let inside = expansions(dialect, word);
            if inside.is_empty() {
                return vec![value("@".to_string())];
            }
            inside.into_iter().map(value).collect()
        }
    }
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
    params: &Parameters,
    root: &'a Token,
    access: Access,
    variables: &'a HashSet<&'a str>,
) -> HashSet<&'a str> {
    if variables.is_empty() {
        return HashSet::new();
    }
    let dialect = params.dialect;
    let references = references_in_use(params, root, access);
    let mut found = Names {
        dialect,
        access,
        variables,
        functions: HashMap::new(),
        calls: HashMap::new(),
        shells: HashMap::new(),
    };
    let mut open = HashSet::new();
    let mut pending = vec![(root, None, root, None)];
    while let Some((t, mut scope, mut around, mut shell)) = pending.pop() {
        if let InnerToken::T_Function { name, .. } = &*t.inner {
            scope = Some(name.as_str());
            around = t;
        }
        // What a subshell reads can come from the shell around it.
        if access == Access::Write && runs_in_a_subshell(params, t) {
            shell = Some(t.id());
            found.shells.insert(t.id(), t);
        }
        let function = found.functions.entry(scope).or_default();
        function.add(params, t);
        if !references.is_empty() {
            function.follow(params, t, around, shell);
            open.extend(open_references(t));
        }
        function
            .names
            .extend(names_used(dialect, t, access, &references, (scope, shell)));
        if matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
            && let Some(name) = get_command_name(t)
        {
            found
                .calls
                .entry(name)
                .or_default()
                .push(((scope, shell), t));
        }
        let next = pending.len();
        t.inner
            .for_each_child(|child| pending.push((child, scope, around, shell)));
        pending[next..].reverse();
    }
    open.retain(|name| references.contains(name));
    let mut names = Vec::new();
    for (scope, function) in &mut found.functions {
        names.append(&mut function.names);
        let targets = function.targets.iter();
        let targets = targets.filter(|(name, ..)| open.contains(*name));
        names
            .extend(targets.flat_map(|(_, word, shell)| names_in(dialect, word, (*scope, *shell))));
    }
    found.reached(params, names)
}

/// The names that `declare -n` and its like make another name of a variable, and that the script
/// then reads, or sets. The declaration itself does neither with the variable.
pub(super) fn references_in_use(
    params: &Parameters,
    root: &Token,
    access: Access,
) -> HashSet<String> {
    let is_declaration = |t: &Token| get_command_name(t).is_some_and(|name| is_reference(t, &name));
    // Each with the name that it stands for, where the script shows that.
    let mut declared: Vec<(String, Option<String>)> = Vec::new();
    // A command can do anything with a variable whose name it gets.
    let mut used = HashSet::new();
    root.visit_preorder(&mut |t| {
        if is_declaration(t) {
            declared.extend(arguments(t).iter().filter_map(|word| match &*word.inner {
                InnerToken::T_Assignment { var, value, .. } => {
                    Some((var.clone(), get_literal_string(value)))
                }
                _ => get_literal_string(word).map(|name| (name, None)),
            }));
        } else {
            used.extend(arguments(t).iter().filter_map(get_literal_string));
        }
    });
    for data in &params.variable_flow {
        if let (StackData::Reference(base, _, name), Access::Read)
        | (StackData::Assignment(base, _, name, _), Access::Write) = (data, access)
            && !is_declaration(base)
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

/// Whether the shell runs `t` in a shell of its own, which keeps what it assigns.
pub(super) fn runs_in_a_subshell(params: &Parameters, t: &Token) -> bool {
    let scope = lead_type(|| params.parent(t), &params.last_commands, t);
    matches!(scope, ShellScope::SubshellScope(_))
}

/// The references that a command declares without a variable, as in `declare -n r`.
fn open_references(command: &Token) -> Vec<String> {
    if !get_command_name(command).is_some_and(|name| is_reference(command, &name)) {
        return Vec::new();
    }
    let words = arguments(command).iter();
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
        used_as: Use::Name,
        shell,
    };
    texts.map(name).collect()
}

/// The names of the variables that `t` can read, or can set, other than those it simply names itself.
fn names_used<'a>(
    dialect: Dialect,
    t: &Token,
    access: Access,
    references: &HashSet<String>,
    (scope, shell): Place<'a>,
) -> Vec<Name<'a>> {
    let in_word = |word: &Token| names_in(dialect, word, (scope, shell));
    let in_words = |words: &mut dyn Iterator<Item = &Token>| -> Vec<Name<'a>> {
        let has_a_value = |name: &Name| !name.pieces.iter().all(Piece::is_shown);
        words.flat_map(in_word).filter(has_a_value).collect()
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
            let name = is_indirect.then(|| Name {
                pieces: vec![Piece::Value(get_braced_reference(dialect, &text), scope)],
                used_as: Use::Name,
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
            let Some(name) = get_command_name(t) else {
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
                        used_as: Use::Code,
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
                    if is_reference(t, &name) {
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
