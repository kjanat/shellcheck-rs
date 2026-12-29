//! The variables that a script reads or sets through their names.
use crate::facts::command_effects::declared_name;
use crate::facts::command_effects::declares_no_variable;
use crate::facts::command_effects::declares_references;
use crate::facts::command_effects::filled_variables;
use crate::facts::command_effects::makes_local;
use crate::facts::command_effects::passes_values_on;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::context::make_parameters_as;
use crate::facts::context::path_iter;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::references::can_be_a_function;
use crate::facts::references::gives_the_name_of_the_target;
use crate::facts::references::references_in_use;
use crate::facts::shown_texts::MOST_TEXTS;
use crate::facts::shown_texts::Piece;
use crate::facts::shown_texts::Scope;
use crate::facts::shown_texts::Text;
use crate::facts::shown_texts::Value;
use crate::facts::shown_texts::filled_in;
use crate::facts::shown_texts::fits;
use crate::facts::shown_texts::is_one_argument;
use crate::facts::shown_texts::joined;
use crate::facts::shown_texts::texts;
use crate::facts::variable_texts::VariableTexts;
use crate::facts::variable_texts::declared_names;
use crate::facts::variable_texts::runs;
use crate::facts::variable_texts::words_run;
use crate::facts::variables::StackData;
use crate::interface::ExtendedAnalysisMode;
use crate::script::commands::arguments;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_command_name;
use crate::script::commands::has_flag;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_char;
use crate::script::parser::ParseSpec;
use crate::script::parser::parse_script_as;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;

/// What can happen to a variable through its name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// `${!name}` reads it.
    Read,
    /// `printf -v "$name"` sets it.
    Write,
}

/// The function that a token stands in, and the subshell.
type Place = (Scope, Option<Id>);

/// What the shell makes of a text that has the name of a variable in it.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Use {
    /// A name, with an index or without: `x` and `x[0]` for `printf -v`.
    Name,
    /// A word of `declare` and its like, which can also have a value: `x=1`.
    Declaration,
    /// The same, where the value that the variable has only counts for `x+=1`.
    Addition,
    /// Code, with this code before it and behind it.
    Code { before: String, behind: String },
}

/// A text that names a variable, or that is code for the shell.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Name {
    pieces: Text,
    of: Use,
    /// Where the shell uses the name.
    place: Place,
}

/// What a script does with names, and the names that this comes down to.
struct Names<'a> {
    params: &'a Parameters,
    access: Access,
    /// The variables that it is about. No other names are followed.
    variables: &'a HashSet<&'a str>,
    /// Those of them that something can still be found out about.
    open: Vec<&'a str>,
    texts: VariableTexts<'a>,
    /// The calls of each function, with the place that they stand in.
    calls: Calls<'a>,
    /// The shells that run each place, as far as they were asked for.
    shells: HashMap<Place, Shells>,
}

type Calls<'a> = HashMap<Scope, Vec<(Place, &'a Token)>>;

/// The shells that do something with a variable through its name.
#[derive(Default)]
pub struct Shells {
    /// The shell that runs the script.
    has_the_outer_one: bool,
    subshells: HashSet<Id>,
}

impl Shells {
    /// Those that run `place`. A function runs in the shell that calls it.
    fn of(place: Place, calls: &Calls) -> Self {
        let mut shells = Self::default();
        let mut done = HashSet::new();
        let mut pending = vec![place];
        while let Some((scope, subshell)) = pending.pop() {
            if subshell.is_some() {
                shells.subshells.extend(subshell);
            } else if done.insert(scope) {
                let calls = calls.get(&scope).filter(|_| scope != Scope::Script);
                shells.has_the_outer_one |= calls.is_none();
                pending.extend(calls.into_iter().flatten().map(|(place, _)| *place));
            }
        }
        shells
    }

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
    fn of(params: &'a Parameters, access: Access, variables: &'a HashSet<&'a str>) -> Self {
        let mut calls = Calls::new();
        for of in params.placed() {
            if let Some(function) = runs(params, of) {
                let call = (place_of(params, of, access), &of.token);
                calls.entry(function).or_default().push(call);
            }
        }
        Self {
            params,
            access,
            variables,
            open: variables.iter().copied().collect(),
            texts: VariableTexts::of(params),
            calls,
            shells: HashMap::new(),
        }
    }

    /// The variables that `names` can be, where the script shows their names.
    fn reached(&mut self, names: Vec<Name>) -> HashMap<&'a str, Shells> {
        let params = self.params;
        let mut found: HashMap<&str, Shells> = HashMap::new();
        let mut done = HashSet::new();
        let mut codes = HashMap::new();
        let mut tried = 0;
        // Each with the functions whose arguments are filled in, which can't be filled in again.
        let mut pending: Vec<(Name, Vec<Scope>)> =
            names.into_iter().map(|name| (name, Vec::new())).collect();
        while let Some((name, seen)) = pending.pop() {
            for name in name.tidied(self, &mut codes) {
                let mut variables = self.open.iter();
                if !variables.any(|variable| name.can_start(variable)) || !done.insert(name.clone())
                {
                    continue;
                }
                let mut pieces = name.pieces.iter();
                // A call gives all its arguments at once, so the variables come first.
                let is_variable = |value: &Value| value.is_a_variable(params.dialect);
                let next = pieces.clone().find_map(|piece| piece.value(&is_variable));
                let next = next.cloned().or_else(|| {
                    let value = pieces.find_map(|piece| piece.value(&|_| true))?;
                    Some(Value::any_parameter(value.scope))
                });
                let Some(value) = next.filter(|_| tried < MOST_TEXTS) else {
                    // What the script makes of a text that it doesn't show can still show something.
                    let is_made = |piece: &Piece| matches!(piece, Piece::Made { .. });
                    let names = if name.pieces.iter().any(is_made) {
                        let names = name
                            .with(|_| Some(Rc::new([vec![Piece::Unknown]])))
                            .into_iter();
                        let names = names.flat_map(|name| name.tidied(self, &mut codes));
                        names.collect()
                    } else {
                        vec![name]
                    };
                    for name in names.iter().filter(|name| name.of != Use::Addition) {
                        self.add_reached(name, &mut found);
                    }
                    continue;
                };
                let mut seen = seen.clone();
                let filled_in = if is_variable(&value) {
                    let texts = self.texts.of_variable(&value);
                    name.with(|other| (*other == value).then(|| Rc::clone(&texts)))
                } else if seen.contains(&value.scope) || !self.calls.contains_key(&value.scope) {
                    name.without_arguments(params.dialect, value.scope)
                } else {
                    seen.push(value.scope);
                    self.with_arguments(&name, value.scope)
                };
                tried += filled_in.len();
                pending.extend(filled_in.into_iter().map(|name| (name, seen.clone())));
            }
        }
        found
    }

    fn add_reached(&mut self, name: &Name, found: &mut HashMap<&'a str, Shells>) {
        let calls = &self.calls;
        let of_the_place = self.shells.entry(name.place);
        let of_the_place = of_the_place.or_insert_with(|| Shells::of(name.place, calls));
        // Nothing more can be found out about a variable that the outer shell uses.
        self.open.retain(|variable| {
            let known = found.get(variable);
            let is_known = !of_the_place.has_the_outer_one
                && known.is_some_and(|known| of_the_place.subshells.is_subset(&known.subshells));
            if is_known || !fits(&name.pieces, variable) {
                return true;
            }
            let shells = found.entry(variable).or_default();
            shells.has_the_outer_one |= of_the_place.has_the_outer_one;
            shells.subshells.extend(&of_the_place.subshells);
            !shells.has_the_outer_one
        });
    }

    /// `name` with the arguments of each call of the function `scope`.
    fn with_arguments(&self, name: &Name, scope: Scope) -> Vec<Name> {
        let shifts = self.texts.shifts(scope);
        let calls = self.calls.get(&scope);
        let with_call = |(place, call): &(Place, &'a Token)| {
            let mut name = name.clone();
            // The name is one for this call only.
            if name.place == (scope, None) {
                name.place = *place;
            }
            name.with(|value| {
                let is_one = value.scope == scope && !value.is_a_variable(self.params.dialect);
                let parameter = if shifts { "@" } else { &value.name };
                let words = is_one.then(|| given(call, parameter))?;
                let mut given: Vec<_> = words
                    .flat_map(|word| texts(self.params, word, place.0))
                    .collect();
                if given.is_empty() || value.can_be_none() {
                    given.push(Vec::new());
                }
                Some(given.into())
            })
        };
        calls.into_iter().flatten().flat_map(with_call).collect()
    }
}

impl Name {
    /// The name with each text that `texts` gives in the place of a value.
    fn with(&self, texts: impl Fn(&Value) -> Option<Rc<[Text]>>) -> Vec<Self> {
        let names = filled_in(&self.pieces, &texts).into_iter();
        names
            .map(|pieces| Self {
                pieces,
                ..self.clone()
            })
            .collect()
    }

    /// The name where nothing calls the function `scope`. There is none if it needs an argument of it.
    fn without_arguments(&self, dialect: Dialect, scope: Scope) -> Vec<Self> {
        self.with(|value| {
            let is_one = value.scope == scope && !value.is_a_variable(dialect);
            let texts = if value.can_be_none() {
                vec![Vec::new()]
            } else {
                Vec::new()
            };
            is_one.then_some(texts.into())
        })
    }

    /// The names in it that `access` is about, each without its index or value: `x` for `x[0]` and
    /// for `x=1`. A text that can't be a name has none. `codes` has what was read before.
    fn tidied(self, names_of: &Names, codes: &mut HashMap<String, Option<Code>>) -> Vec<Self> {
        match self.of {
            Use::Code { before, behind } => {
                names_in_code(self.pieces, before, &behind, self.place, names_of, codes)
            }
            Use::Name | Use::Declaration | Use::Addition => {
                self.without_index_or_value(names_of).into_iter().collect()
            }
        }
    }

    /// `None` if it can't be a name, whatever the values in it are.
    fn without_index_or_value(mut self, names_of: &Names) -> Option<Self> {
        let is_in_a_name = |c: char| is_variable_char(names_of.params.dialect, c);
        let first_end = self.pieces.iter().enumerate().find_map(|(index, piece)| {
            let Piece::Text(text) = piece else {
                return None;
            };
            Some((index, text.find(|c| !is_in_a_name(c))?))
        });
        let Some((index, at)) = first_end else {
            return Some(self);
        };
        let mut behind = String::new();
        for piece in &self.pieces[index..] {
            match piece {
                Piece::Text(text) => behind.push_str(text),
                _ => behind.push_str(VALUE),
            }
        }
        let behind = &behind[at..];
        let after = after_an_index(behind);
        let is_declared = self.of != Use::Name;
        let adds = after.starts_with("+=");
        let is_its_end = after.is_empty() || is_declared && (after.starts_with('=') || adds);
        let has_a_value = !self.pieces[..index].iter().all(Piece::is_shown);
        // A value can also be `x=1`, and what is behind it then belongs to that.
        let can_end_before = is_declared && has_a_value;
        if !is_its_end && !can_end_before {
            return None;
        }
        if is_its_end && self.of == Use::Addition {
            if !adds {
                return None;
            }
            self.of = Use::Declaration;
        }
        self.pieces.truncate(index + 1);
        if let Some(Piece::Text(text)) = self.pieces.last_mut() {
            let sign = text[at..].chars().next().map_or(0, char::len_utf8);
            text.truncate(if is_its_end { at } else { at + sign });
            if text.is_empty() {
                self.pieces.pop();
            }
        }
        (!self.pieces.is_empty()).then_some(self)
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

/// The names that `access` is about in the code of `pieces` between `before` and `behind`.
fn names_in_code(
    pieces: Text,
    before: String,
    behind: &str,
    place: Place,
    names_of: &Names,
    codes: &mut HashMap<String, Option<Code>>,
) -> Vec<Name> {
    let is_in_a_name = |c: char| is_variable_char(names_of.params.dialect, c);
    let mut text = before;
    // Each with its place in the text, where a value has a name of its own.
    let mut names = Vec::new();
    let mut name = Vec::new();
    let mut start = text.len();
    for (index, piece) in pieces.into_iter().enumerate() {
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
    text.push_str(behind);
    names.retain(|(_, pieces)| !pieces.iter().all(Piece::is_shown));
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
        .filter(|(at, _)| is_used(&text[at.clone()]))
        .map(|(at, pieces)| Name {
            pieces,
            of: Use::Code {
                before: around(&text[..at.start]),
                behind: around(&text[at.end..]),
            },
            place,
        });
    let shown = shown.into_iter().map(|name| Name {
        pieces: vec![Piece::Text(name.to_string())],
        of: Use::Name,
        place,
    });
    shown.chain(values).collect()
}

/// The start of the name that a value gets in code for the parser.
const VALUE: &str = "_value_in_code_";

/// That of a value in the code around another one. The first one isn't in it, as this one would get a
/// longer name for each value that is filled in.
const OTHER_VALUE: &str = "_value_around_code_";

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
        let ends_with_a_subshell =
            |t: &Token| path_iter(&params, t).any(|t| params.runs_in_a_subshell(t));
        let by_name = reached_by_name(&params, access, variables).into_iter();
        let by_name = by_name.filter(|(_, shells)| shells.has_the_outer_one);
        let mut names: HashSet<_> = by_name.map(|(name, _)| name.to_string()).collect();
        let own = own_variables(&params);
        let ends_with_a_function = |t: &Token, name: &str| {
            path_iter(&params, t).any(|t| own.contains(&(t.id(), name.to_string())))
        };
        for data in &params.variable_flow {
            match data {
                StackData::Assignment(_, t, name, _)
                    if access == Access::Write
                        && !ends_with_a_subshell(t)
                        && !ends_with_a_function(t, name) =>
                {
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
                && !ends_with_a_subshell(t)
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

/// The variables that each function makes its own, with the function.
fn own_variables(params: &Parameters) -> HashSet<(Id, String)> {
    let mut own = HashSet::new();
    for of in params.placed() {
        if let Some(function) = &of.function
            && of.command.is_some()
            && makes_local(params, &of.token)
        {
            let names = declared_names(params, &of.token).into_iter();
            own.extend(names.map(|name| (function.id(), name)));
        }
    }
    own
}

/// The arguments of `call` that a function can get as `parameter`.
fn given<'a>(call: &'a Token, parameter: &str) -> impl Iterator<Item = &'a Token> {
    let args = arguments(call);
    // Behind `$x` or `"$@"`, an argument can have any number.
    let numbered = args.iter().take_while(|word| is_one_argument(word)).count();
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
    let mut names: Vec<_> = params
        .placed()
        .iter()
        .flat_map(|of| names_used(params, of, access))
        .collect();
    let references = references_in_use(params, access);
    // Most scripts have no such name.
    if names.is_empty() && references.is_empty() {
        return HashMap::new();
    }
    let mut found = Names::of(params, access, variables);
    for (name, t) in references {
        let place = path_iter(params, t).find_map(|t| found.texts.placed(t));
        let place = place.map_or((Scope::Script, None), |of| place_of(params, of, access));
        names.push(Name {
            pieces: vec![Piece::Value(Value::target(params, &name, place.0, t))],
            of: Use::Name,
            place,
        });
    }
    found.reached(names)
}

fn place_of(params: &Parameters, of: &Placed, access: Access) -> Place {
    // What a subshell reads can come from the shell around it.
    let subshell = of.subshell.as_ref().filter(|_| access == Access::Write);
    (Scope::of(params, of), subshell.map(Token::id))
}

/// The names that `t` finds in the value of a variable, as `${!name}` does. `${!prefix*}` and
/// `${!array[@]}` list names and keys.
fn names_in_a_variable(
    params: &Parameters,
    t: &Token,
    op: &Token,
    access: Access,
    place: Place,
) -> Vec<Name> {
    let dialect = params.dialect;
    let text = oversimplify_concat(op);
    // `${!name:=value}` sets the variable if it is empty.
    let has_access = access == Access::Read
        || get_braced_modifier(dialect, &text)
            .trim_start_matches(':')
            .starts_with('=');
    let is_indirect =
        text.len() > 1 && text.starts_with('!') && !text.ends_with(['*', '@', ']']) && has_access;
    if !is_indirect {
        return Vec::new();
    }
    let name = get_braced_reference(dialect, &text);
    let is_a_reference = || {
        let state = params.state_before(t);
        state.is_some_and(|state| state.is_a_reference(&name))
    };
    if gives_the_name_of_the_target(dialect, t) && is_a_reference() {
        return Vec::new();
    }
    let values = Value::all_of(params, &name, place.0, t).into_iter();
    values
        .map(|value| Name {
            pieces: vec![Piece::Value(value)],
            of: Use::Name,
            place,
        })
        .collect()
}

/// The names of the variables that `of` can read, or can set, other than those it simply names itself.
fn names_used(params: &Parameters, of: &Placed, access: Access) -> Vec<Name> {
    let dialect = params.dialect;
    let place = place_of(params, of, access);
    let in_words = |words: &mut dyn Iterator<Item = &Token>, of: &Use| -> Vec<Name> {
        // The variable flow has the other names.
        let has_a_value = |word: &&Token| {
            get_literal_string(word).is_none() && declared_name(dialect, word).is_none()
        };
        let texts = words
            .filter(has_a_value)
            .flat_map(|word| texts(params, word, place.0));
        let name = |pieces| Name {
            pieces,
            of: of.clone(),
            place,
        };
        texts.map(name).collect()
    };
    let t = &of.token;
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => names_in_a_variable(params, t, op, access, place),
        InnerToken::T_SimpleCommand { .. } => {
            let args = effective_arguments(t);
            let Some(name) = &of.command else {
                return Vec::new();
            };
            match name.as_str() {
                // It runs its arguments as one text, with a space between them.
                "eval" => {
                    let is_an_end =
                        |word: &Token| get_literal_string(word).as_deref() == Some("--");
                    let args = &args[usize::from(args.first().is_some_and(is_an_end))..];
                    let mut parts = Vec::new();
                    for word in args {
                        if !parts.is_empty() {
                            parts.push(vec![vec![Piece::Text(" ".to_string())]]);
                        }
                        parts.push(texts(params, word, place.0));
                    }
                    let name = |pieces| Name {
                        pieces,
                        of: Use::Code {
                            before: String::new(),
                            behind: String::new(),
                        },
                        place,
                    };
                    joined(parts.into_iter()).into_iter().map(name).collect()
                }
                "declare" | "typeset" | "local" | "export" | "readonly" | "nameref" => {
                    if declares_references(name, has_flag(t, "n")) {
                        return Vec::new();
                    }
                    let is_a_word =
                        |word: &&Token| matches!(&*word.inner, InnerToken::T_NormalWord(_));
                    let has = |flag: &str| has_flag(t, flag);
                    if access == Access::Write && declares_no_variable(name, &has) {
                        return Vec::new();
                    }
                    let counts = access == Access::Write || passes_values_on(name, &has);
                    let of = if counts {
                        Use::Declaration
                    } else {
                        Use::Addition
                    };
                    in_words(&mut args.iter().filter(is_a_word), &of)
                }
                _ if access == Access::Write => {
                    let filled = filled_variables(dialect, words_run(t)).into_iter();
                    let words: Vec<_> = filled.filter_map(|filled| filled.word).collect();
                    in_words(&mut words.iter(), &Use::Name)
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}
