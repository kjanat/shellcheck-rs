//! The texts that a variable can hold, as far as the script shows them.
use crate::facts::command_effects::declared_name;
use crate::facts::command_effects::filled_variables;
use crate::facts::command_effects::makes_local;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::context::path_iter;
use crate::facts::references::names_a_target;
use crate::facts::set_and_shopt::get_set_params;
use crate::facts::shown_texts::MOST_TEXTS;
use crate::facts::shown_texts::Piece;
use crate::facts::shown_texts::Scope;
use crate::facts::shown_texts::Text;
use crate::facts::shown_texts::Value;
use crate::facts::shown_texts::assigned;
use crate::facts::shown_texts::filled_in;
use crate::facts::shown_texts::texts;
use crate::script::commands::arguments;
use crate::script::commands::effective_arguments;
use crate::script::commands::without_prefixes;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::rc::Rc;

/// What a function, or the script outside its functions, does with variables.
#[derive(Default)]
struct Function {
    /// The variables that the function makes its own.
    own: HashSet<String>,
    /// The commands that it runs, as if each is a function.
    commands: Vec<Scope>,
    /// Whether `$1` can be another argument than the first one.
    shifts: bool,
}

/// What gives the variables of a script their texts.
pub struct VariableTexts<'a> {
    params: &'a Parameters,
    functions: HashMap<Scope, Function>,
    /// Everything that gives a variable a value, by the name of the variable.
    setters: HashMap<String, Vec<&'a Placed>>,
    /// Each command, assignment and expansion by its token.
    placed: HashMap<Id, &'a Placed>,
}

/// A variable whose texts are being put together.
struct Open {
    value: Value,
    /// Its texts, with the values in them that they start from.
    given: Vec<Text>,
    /// The variables in those, and how many of them were looked at.
    needs: Vec<Value>,
    looked_at: usize,
    /// The first of the open variables that this one needs, also through another one.
    first: usize,
}

/// What gives one of the variables that need each other its texts.
#[derive(Default)]
struct Start {
    /// The words, by their place in [`Made`].
    words: BTreeSet<usize>,
    /// The variables that it can be a copy of.
    copied: Vec<usize>,
}

/// The texts that each word gives.
#[derive(Default)]
struct Made<'a> {
    texts: Vec<Vec<Text>>,
    places: HashMap<&'a Text, usize>,
}

impl<'a> Made<'a> {
    /// The place of what `word` gives.
    fn of(&mut self, word: &'a Text, texts: impl FnOnce() -> Vec<Text>) -> usize {
        *self.places.entry(word).or_insert_with(|| {
            self.texts.push(texts());
            self.texts.len() - 1
        })
    }

    /// For each variable the texts of its words, those of the variables that it can be a copy of, and
    /// `other`. Variables with the same ones share them.
    fn for_each(&self, starts: &[Start], other: Option<&Text>) -> Vec<Rc<[Text]>> {
        let mut known: HashMap<BTreeSet<usize>, Rc<[Text]>> = HashMap::new();
        let of_one = |at: usize| {
            let mut done = BTreeSet::new();
            let mut pending = vec![at];
            while let Some(at) = pending.pop() {
                if done.insert(at) {
                    pending.extend(&starts[at].copied);
                }
            }
            let words: BTreeSet<_> = done.iter().flat_map(|at| &starts[*at].words).collect();
            let words = words.into_iter().copied().collect();
            let texts = known.entry(words).or_insert_with_key(|words| {
                let texts = words
                    .iter()
                    .flat_map(|word| &self.texts[*word])
                    .chain(other);
                let texts: BTreeSet<_> = texts.collect();
                texts.into_iter().cloned().collect()
            });
            Rc::clone(texts)
        };
        (0..starts.len()).map(of_one).collect()
    }
}

impl<'a> VariableTexts<'a> {
    pub fn of(params: &'a Parameters) -> Self {
        let mut texts = Self {
            params,
            functions: HashMap::new(),
            setters: HashMap::new(),
            placed: HashMap::new(),
        };
        for of in params.placed() {
            texts.add(of);
        }
        texts
    }

    fn add(&mut self, of: &'a Placed) {
        let params = self.params;
        let t = &of.token;
        self.placed.insert(t.id(), of);
        let function = self.functions.entry(Scope::of(params, of)).or_default();
        function.commands.extend(runs(params, of));
        let set = match (&*t.inner, of.command.as_deref()) {
            (InnerToken::T_Assignment { var, .. } | InnerToken::T_ForIn { var, .. }, _) => {
                vec![var.clone()]
            }
            (_, Some(name)) => {
                match name {
                    "shift" => function.shifts = true,
                    "set" => {
                        let given = get_set_params(params.dialect, effective_arguments(t));
                        function.shifts |= given.is_some();
                    }
                    _ if makes_local(params, t) => function.own.extend(declared_names(params, t)),
                    _ => {}
                }
                let filled = filled_variables(params.dialect, words_run(t)).into_iter();
                filled.filter_map(|filled| filled.name).collect()
            }
            _ => Vec::new(),
        };
        for name in set {
            self.setters.entry(name).or_default().push(of);
        }
    }

    /// Whether `$1` can be another argument of the function than the first one.
    pub fn shifts(&self, scope: Scope) -> bool {
        self.functions.get(&scope).is_some_and(|of| of.shifts)
    }

    pub fn placed(&self, t: &Token) -> Option<&'a Placed> {
        self.placed.get(&t.id()).copied()
    }

    /// What was found before.
    fn known(&self, value: &Value) -> Option<Rc<[Text]>> {
        self.params.variable_texts.borrow().get(value).cloned()
    }

    /// What a variable can hold, with no other values in it than those of parameters.
    pub fn of_variable(&self, value: &Value) -> Rc<[Text]> {
        if self.known(value).is_none() {
            self.find(value.clone());
        }
        self.known(value).unwrap_or_default()
    }

    /// Finds the texts of `value`, after those of the variables that they start from. Variables that
    /// need each other, as in a loop, come together. This is Tarjan's algorithm for such groups.
    fn find(&self, value: Value) {
        let mut places = HashMap::from([(value.clone(), 0)]);
        let mut open = vec![self.opened(value, 0)];
        // The variables from the first one to the one to look at.
        let mut path = vec![0];
        while let Some(&at) = path.last() {
            let of = &mut open[at];
            if let Some(next) = of.needs.get(of.looked_at) {
                of.looked_at += 1;
                if self.known(next).is_some() {
                    continue;
                }
                if let Some(&place) = places.get(next) {
                    of.first = of.first.min(place);
                    continue;
                }
                let next = next.clone();
                let place = open.len();
                places.insert(next.clone(), place);
                open.push(self.opened(next, place));
                path.push(place);
                continue;
            }
            let first = of.first;
            path.pop();
            if first == at {
                let group = open.split_off(at);
                for of in &group {
                    places.remove(&of.value);
                }
                self.close(&group);
            } else if let Some(&before) = path.last() {
                open[before].first = open[before].first.min(first);
            }
        }
    }

    fn opened(&self, value: Value, place: usize) -> Open {
        let given = self.given_to(&value);
        let mut needs = Vec::new();
        for piece in given.iter().flatten() {
            piece.for_each_value(&mut |value| {
                if value.is_a_variable(self.params.dialect) {
                    needs.push(value.clone());
                }
            });
        }
        Open {
            value,
            given,
            needs,
            looked_at: 0,
            first: place,
        }
    }

    /// Puts the texts together for variables that need each other. The others that they need are known.
    fn close(&self, group: &[Open]) {
        let place = |value: &Value| group.iter().position(|of| of.value == *value);
        let needs_the_group = |text: &Text| {
            let mut needs = false;
            for piece in text {
                piece.for_each_value(&mut |value| needs |= place(value).is_some());
            }
            needs
        };
        let filled = |text: &Text, of_the_group: &[Rc<[Text]>]| {
            filled_in(text, &|value| {
                place(value).map_or_else(
                    || self.known(value),
                    |place| Some(Rc::clone(&of_the_group[place])),
                )
            })
        };
        // The texts that each one starts with, and the ones that it can be a copy of. Variables that need
        // each other are often given the same words.
        let mut made = Made::default();
        let mut starts = Vec::new();
        for of in group {
            let mut start = Start::default();
            for text in &of.given {
                match &text[..] {
                    [Piece::Value(value)] if place(value).is_some() => {
                        start.copied.extend(place(value));
                    }
                    _ if needs_the_group(text) => {}
                    _ => start.words.extend([made.of(text, || filled(text, &[]))]),
                }
            }
            starts.push(start);
        }
        let is_a_loop = group.iter().flat_map(|of| &of.given).any(needs_the_group);
        if is_a_loop {
            // `n=${n}x` in a loop gives any number of texts. The first one shows what is in each of them.
            let first = made.for_each(&starts, Some(&vec![Piece::Hidden]));
            for (of, start) in group.iter().zip(&mut starts) {
                let is_a_copy = |text: &&Text| matches!(text[..], [Piece::Value(_)]);
                for text in of.given.iter().filter(|text| !is_a_copy(text)) {
                    if needs_the_group(text) {
                        start.words.insert(made.of(text, || filled(text, &first)));
                    }
                }
            }
        }
        for (of, texts) in group.iter().zip(made.for_each(&starts, None)) {
            let texts = if texts.len() > MOST_TEXTS {
                Rc::new([vec![Piece::Unknown]])
            } else {
                texts
            };
            let mut known = self.params.variable_texts.borrow_mut();
            known.insert(of.value.clone(), texts);
        }
    }

    /// What the script gives a variable, where that can be the value of another one.
    fn given_to(&self, value: &Value) -> Vec<Text> {
        // The data flow doesn't follow a function into itself.
        let called = self.called_by(value.scope);
        let is_open =
            called.contains(&value.scope) || value.sources().any(|source| source.is_none());
        let is_one = |setter: &&&Placed| {
            if is_open {
                let is_a_target = || names_a_target(self.params, &setter.token);
                self.can_have_set(setter, value, &called)
                    && !(value.can_be_of_a_reference() && is_a_target())
            } else {
                self.params.state_before(&setter.token).is_none()
            }
        };
        let setters = self.setters.get(&value.name).into_iter().flatten();
        let mut sources: BTreeSet<Id> = setters.filter(is_one).map(|of| of.token.id()).collect();
        sources.extend(value.sources().flatten());
        let mut found = Vec::new();
        let mut is_known = true;
        for source in sources {
            if let Some(texts) = self.given_by(source, value) {
                found.extend(texts);
            } else {
                is_known = false;
            }
        }
        // Something that isn't shown, such as an `eval`, can give a local variable an argument.
        let is_empty = |piece: &Piece| matches!(piece, Piece::Text(text) if text.is_empty());
        let has_a_text = !found.iter().flatten().all(is_empty);
        is_known &= has_a_text || !found.is_empty() && !self.is_own(value.scope, &value.name);
        match (has_a_text, is_known) {
            (true, true) => {}
            (true, false) => {
                found.push(vec![Piece::Value(Value::any_parameter(value.scope))]);
            }
            (false, true) => found = vec![Vec::new()],
            // One piece for both. With two texts for each variable, a word with ten of them has a
            // thousand.
            (false, false) => {
                let either = Value::any_parameter_or_none(value.scope);
                found = vec![vec![Piece::Value(either)]];
            }
        }
        found
    }

    /// Whether the function makes the variable its own.
    fn is_own(&self, scope: Scope, name: &str) -> bool {
        let function = self.functions.get(&scope);
        function.is_some_and(|of| of.own.contains(name))
    }

    /// Whether `setter` can have given a variable this value, as far as the names of the local
    /// variables show. `called` are the functions that the one with the value calls.
    fn can_have_set(&self, setter: &'a Placed, value: &Value, called: &HashSet<Scope>) -> bool {
        let scope = Scope::of(self.params, setter);
        scope == value.scope
            || !self.is_own(scope, &value.name)
                && (!self.is_own(value.scope, &value.name) || called.contains(&scope))
    }

    /// The texts that `value` can be where the token `source` gave it to the variable. `None` where the
    /// script doesn't show it, as for `read`.
    fn given_by(&self, source: Id, value: &Value) -> Option<Vec<Text>> {
        let params = self.params;
        let Some(of) = self.placed.get(&source) else {
            // `declare "x=1"`.
            let word = params.id_map.get(&source)?;
            let of = path_iter(params, word).find_map(|t| self.placed.get(&t.id()))?;
            let behind_the_name = |mut text: Text| {
                let Some(Piece::Text(start)) = text.first_mut() else {
                    return None;
                };
                let given = start.strip_prefix(&value.name)?.strip_prefix('=')?;
                *start = given.to_string();
                Some(text)
            };
            let texts = texts(params, word, Scope::of(params, of)).into_iter();
            return texts.map(behind_the_name).collect();
        };
        let scope = Scope::of(params, of);
        match &*of.token.inner {
            InnerToken::T_Assignment { .. } => Some(assigned(params, &of.token, scope, value)),
            InnerToken::T_ForIn { items, .. } if !items.is_empty() => {
                let texts = items.iter().flat_map(|word| texts(params, word, scope));
                Some(texts.collect())
            }
            // `${x:=1}`.
            InnerToken::T_DollarBraced { .. } => Some(texts(params, &of.token, scope)),
            _ => None,
        }
    }

    /// The functions that `scope` calls, also through another one.
    fn called_by(&self, scope: Scope) -> HashSet<Scope> {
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
}

/// The function that a command runs, if there is one with its name.
pub fn runs(params: &Parameters, of: &Placed) -> Option<Scope> {
    match &*of.token.inner {
        InnerToken::T_AnonymousFunction { .. } => Some(Scope::Unnamed(of.token.id())),
        _ => Scope::named(params, of.command.as_deref()?),
    }
}

/// The variables that a command names which makes them its own, or gives them properties.
pub fn declared_names(params: &Parameters, command: &Token) -> Vec<String> {
    let words = arguments(command).iter();
    words
        .filter_map(|word| declared_name(params.dialect, word))
        .collect()
}

/// The words of the command that `t` runs.
pub fn words_run(t: &Token) -> &[Token] {
    match &*t.inner {
        InnerToken::T_SimpleCommand { words, .. } => without_prefixes(words),
        _ => &[],
    }
}
