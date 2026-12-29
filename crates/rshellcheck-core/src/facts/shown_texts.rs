//! The texts that a word can give, as far as the script shows them.
use crate::facts::changed_text::Change;
use crate::facts::changed_text::before_the_new_text;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::data_flow::Sources;
use crate::facts::expansions::OtherText;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::is_positional;
use crate::facts::printed::Printers;
use crate::facts::references::stands_for;
use crate::facts::words::may_become_multiple_args;
use crate::script::literals::decode_escapes;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::tree::AssignmentMode;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::rc::Rc;

/// The function that a token stands in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// None.
    Script,
    /// The first one with this name.
    Function(Id),
    /// `() { ..; } a b` of zsh, which runs where it stands.
    Unnamed(Id),
}

impl Scope {
    pub fn of(params: &Parameters, of: &Placed) -> Self {
        of.function
            .as_ref()
            .map_or(Self::Script, |t| match &*t.inner {
                InnerToken::T_Function { name, .. } => {
                    Self::named(params, name).unwrap_or_else(|| Self::Unnamed(t.id()))
                }
                _ => Self::Unnamed(t.id()),
            })
    }

    /// The function with this name, if the script has one.
    pub fn named(params: &Parameters, name: &str) -> Option<Self> {
        params.functions().get(name).copied().map(Self::Function)
    }
}

/// An element of an array. A variable that is no array has only the first one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Element {
    /// The one with this number or key.
    At(String),
    /// Any of them, as the script doesn't show which, or all of them.
    Any,
}

impl Element {
    /// The one that `$a` and `a=x` are about.
    fn first(dialect: Dialect) -> Self {
        Self::numbered(dialect, 0)
    }

    fn numbered(dialect: Dialect, number: usize) -> Self {
        if dialect.has(Feature::ArrayIsItsFirstElement) {
            Self::At(number.to_string())
        } else {
            Self::Any
        }
    }

    /// The one with this text between the brackets, in a variable that is an associative array or not.
    fn with_index(dialect: Dialect, index: &str, is_associative: bool) -> Self {
        if is_associative {
            let is_shown = !index.is_empty() && index.chars().all(|c| is_variable_char(dialect, c));
            return if is_shown {
                Self::At(index.to_string())
            } else {
                Self::Any
            };
        }
        let is_a_number = index.chars().all(|c| c.is_ascii_digit());
        // `010` is 8.
        let is_decimal = is_a_number && (index == "0" || !index.starts_with('0'));
        let number = index.parse().ok().filter(|_| is_decimal);
        number.map_or(Self::Any, |number| Self::numbered(dialect, number))
    }

    fn can_be(&self, other: &Self) -> bool {
        self == other || *self == Self::Any || *other == Self::Any
    }

    fn is_surely(&self, other: &Self) -> bool {
        self == other && *self != Self::Any
    }
}

/// What a variable or a parameter holds at a place in a function.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Value {
    /// `@` is any of the parameters.
    pub name: String,
    element: Element,
    pub scope: Scope,
    /// What gave the variable its value. `None` where the data flow doesn't say.
    sources: Option<Rc<Sources>>,
}

impl Value {
    /// Any of the arguments of a function.
    pub fn any_parameter(scope: Scope) -> Self {
        Self::parameter("@", scope)
    }

    /// Any of the arguments of a function, or nothing.
    pub fn any_parameter_or_none(scope: Scope) -> Self {
        Self::parameter("@?", scope)
    }

    /// Whether it is there in a call without arguments too, and then empty.
    pub fn can_be_none(&self) -> bool {
        self.name == "@?"
    }

    fn parameter(name: &str, scope: Scope) -> Self {
        Self {
            name: name.to_string(),
            element: Element::Any,
            scope,
            sources: None,
        }
    }

    /// The name of the variable that the reference `name` stands for where `t` uses it.
    pub fn target(params: &Parameters, name: &str, scope: Scope, t: &Token) -> Self {
        let state = params.state_before(t);
        Self {
            name: name.to_string(),
            element: Element::first(params.dialect),
            scope,
            sources: state.map(|state| Rc::new(state.sources(name))),
        }
    }

    fn before(params: &Parameters, name: &str, element: Element, scope: Scope, t: &Token) -> Self {
        // `r=x` also gives a reference a text.
        let state = params.state_before(t);
        let state = state.filter(|state| !state.may_be_a_reference(name));
        Self {
            name: name.to_string(),
            element,
            scope,
            sources: state.map(|state| Rc::new(state.sources(name))),
        }
    }

    /// What the variable or parameter `name` can hold where `t` expands it. That is also what another
    /// variable holds, if this one stands for it.
    pub fn all_of(params: &Parameters, name: &str, scope: Scope, t: &Token) -> Vec<Self> {
        values(params, name, &Element::first(params.dialect), scope, t)
    }

    /// The tokens that can have given the variable its value, and `None` for anything else.
    pub fn sources(&self) -> impl Iterator<Item = Option<Id>> {
        let is_open = self.sources.is_none();
        let sources = self.sources.iter().flat_map(|sources| sources.iter());
        sources.copied().chain(is_open.then_some(None))
    }

    /// Whether it can be what was given to the variable that a reference stands for.
    pub const fn can_be_of_a_reference(&self) -> bool {
        self.sources.is_none()
    }

    pub fn is_a_variable(&self, dialect: Dialect) -> bool {
        is_variable_name(dialect, &self.name)
    }
}

/// What makes one text of others.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum By {
    /// The text that it changes, and the new text in it.
    Change(Change),
    /// The words of the commands.
    Printers(Printers),
}

impl By {
    /// Whether what it gives depends on every character.
    const fn needs_all_of_the_text(&self) -> bool {
        match self {
            Self::Change(change) => change.needs_all_of_the_text(),
            Self::Printers(_) => false,
        }
    }

    /// `None` where this doesn't know what it gives.
    fn make(&self, from: &[String]) -> Option<String> {
        match (self, from) {
            (Self::Change(change), [text, new]) => change.make(text, new),
            (Self::Change(_), _) => None,
            (Self::Printers(printers), words) => printers.output(words),
        }
    }
}

/// A part of a text that the script puts together.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Piece {
    Text(String),
    Value(Value),
    /// What is made of other texts, where a value in them isn't filled in yet.
    Made {
        from: Rc<[Vec<Self>]>,
        by: Rc<By>,
    },
    /// A number, as `$#` gives.
    Number,
    /// Any text at all.
    Unknown,
    /// A text that nothing in the script shows. Alone, it is no name of a variable in the script.
    Hidden,
}

impl Piece {
    pub const fn is_shown(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    pub fn for_each_value(&self, f: &mut impl FnMut(&Value)) {
        match self {
            Self::Value(value) => f(value),
            Self::Made { from, .. } => {
                for piece in from.iter().flatten() {
                    piece.for_each_value(f);
                }
            }
            Self::Text(_) | Self::Number | Self::Unknown | Self::Hidden => {}
        }
    }

    /// The first value in it that `is_it` holds for.
    pub fn value(&self, is_it: &impl Fn(&Value) -> bool) -> Option<&Value> {
        match self {
            Self::Value(value) => is_it(value).then_some(value),
            Self::Made { from, .. } => {
                let mut pieces = from.iter().flatten();
                pieces.find_map(|piece| piece.value(is_it))
            }
            Self::Text(_) | Self::Number | Self::Unknown | Self::Hidden => None,
        }
    }
}

/// The pieces of a text, in their order.
pub type Text = Vec<Piece>;

/// A script can give a word more texts than there is time for. The rest then counts as any text.
pub const MOST_TEXTS: usize = 10_000;

/// The most ways to take one text for each value in a word.
const MOST_WAYS: usize = 100;

/// What `by` makes of the texts. A value in them has to be filled in first.
fn made(from: Vec<Text>, by: &Rc<By>) -> Text {
    let is_a_value = |piece: &Piece| matches!(piece, Piece::Value(_) | Piece::Made { .. });
    if from.iter().flatten().any(is_a_value) {
        let (from, by) = (from.into(), Rc::clone(by));
        return vec![Piece::Made { from, by }];
    }
    if by.needs_all_of_the_text() && !from.iter().flatten().all(Piece::is_shown) {
        return vec![Piece::Hidden];
    }
    // Each piece that is no text gets a character that no name has.
    let mut others = HashMap::new();
    let mut signs = '\u{F0000}'..='\u{FFFFD}';
    let with_signs = |pieces: Text| {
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
    let from: Option<Vec<_>> = from.into_iter().map(with_signs).collect();
    let Some(made) = from.and_then(|from| by.make(&from)) else {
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

/// Whether `pieces` can be `text`, where a value can be anything.
pub fn fits(pieces: &[Piece], text: &str) -> bool {
    if let Some(Piece::Text(start)) = pieces.first()
        && !text.starts_with(start.as_str())
    {
        return false;
    }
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
            Piece::Value(_) | Piece::Made { .. } | Piece::Unknown | Piece::Hidden => {
                let is_end = |at: &usize| text.is_char_boundary(*at);
                (first..=text.len()).filter(is_end).collect()
            }
        };
    }
    ends.last() == Some(&text.len())
}

/// `pieces` with each text that `texts` gives in the place of a value. If that would be too many, as for
/// `$a$b$c` with fifty texts for each, only one of the values is shown at a time.
pub fn filled_in(pieces: &[Piece], texts: &impl Fn(&Value) -> Option<Rc<[Text]>>) -> Vec<Text> {
    let mut given = Vec::new();
    for piece in pieces {
        piece.for_each_value(&mut |value| given.push(texts(value)));
    }
    let number = |texts: &Option<Rc<[Text]>>| texts.as_ref().map_or(1, |texts| texts.len());
    let ways = given.iter().map(number).try_fold(1, usize::checked_mul);
    if ways.is_some_and(|ways| ways <= MOST_WAYS) {
        return with_each(pieces, &mut given.into_iter());
    }
    let hidden: Rc<[Text]> = Rc::new([vec![Piece::Hidden]]);
    let with_one = |shown: usize| {
        let texts = given.iter().enumerate().map(|(at, texts)| {
            let is_shown = at == shown || number(texts) < 2;
            if is_shown {
                texts.clone()
            } else {
                Some(Rc::clone(&hidden))
            }
        });
        with_each(pieces, &mut texts.into_iter())
    };
    let has_a_choice = |at: &usize| number(&given[*at]) > 1;
    (0..given.len())
        .filter(has_a_choice)
        .flat_map(with_one)
        .collect()
}

/// `pieces` with each text of the next one of `given` in the place of a value. The value stays where
/// that is `None`.
fn with_each(pieces: &[Piece], given: &mut dyn Iterator<Item = Option<Rc<[Text]>>>) -> Vec<Text> {
    let itself = |piece: &Piece| -> Rc<[Text]> { Rc::new([vec![piece.clone()]]) };
    joined(pieces.iter().map(|piece| match piece {
        Piece::Value(_) => given.next().flatten().unwrap_or_else(|| itself(piece)),
        Piece::Made { from, by } => {
            let mut inside = Vec::new();
            piece.for_each_value(&mut |_| inside.push(given.next().flatten()));
            if inside.iter().all(Option::is_none) {
                return itself(piece);
            }
            let mut inside = inside.into_iter();
            let from = from.iter().map(|text| with_each(text, &mut inside));
            all_made(from.collect(), by).into()
        }
        Piece::Text(_) | Piece::Number | Piece::Unknown | Piece::Hidden => itself(piece),
    }))
}

/// What `by` makes of the texts, for each way to take one of every part.
fn all_made(from: Vec<Vec<Text>>, by: &Rc<By>) -> Vec<Text> {
    let ways = from.iter().map(Vec::len).try_fold(1, usize::checked_mul);
    if ways.is_none_or(|ways| ways > MOST_TEXTS) {
        return vec![vec![Piece::Unknown]];
    }
    let mut taken = vec![Vec::new()];
    for texts in from {
        let with_each = |before: Vec<Text>| {
            let with = |text: &Text| {
                let mut taken = before.clone();
                taken.push(text.clone());
                taken
            };
            texts.iter().map(with).collect::<Vec<_>>()
        };
        taken = taken.into_iter().flat_map(with_each).collect();
    }
    taken.into_iter().map(|from| made(from, by)).collect()
}

/// A longer text counts as any text.
const LONGEST: usize = 100_000;

fn behind_each_other(mut before: Text, text: &[Piece]) -> Text {
    for piece in text {
        match (before.last_mut(), piece) {
            (_, Piece::Text(text)) if text.is_empty() => {}
            (Some(Piece::Text(before)), Piece::Text(text)) => before.push_str(text),
            // Two of which the script shows nothing say no more than one.
            (Some(Piece::Unknown), Piece::Unknown | Piece::Hidden)
            | (Some(Piece::Hidden), Piece::Hidden | Piece::Number)
            | (Some(Piece::Number), Piece::Number) => {}
            (Some(before @ (Piece::Hidden | Piece::Number)), Piece::Hidden | Piece::Unknown) => {
                *before = piece.clone();
            }
            _ => before.push(piece.clone()),
        }
    }
    if let Some(Piece::Text(last)) = before.last()
        && last.len() > LONGEST
    {
        return vec![Piece::Unknown];
    }
    before
}

/// Each way to put one of the texts of every part behind each other.
pub fn joined(parts: impl Iterator<Item = impl AsRef<[Text]>>) -> Vec<Text> {
    let any = [vec![Piece::Unknown]];
    parts.fold(vec![Vec::new()], |before, texts| {
        let texts = texts.as_ref();
        let is_too_much = before.len() * texts.len() > MOST_TEXTS;
        let texts = if is_too_much { &any[..] } else { texts };
        let with = |before: &Text, text: &Text| behind_each_other(before.clone(), text);
        let with_each = |before: Text| texts.iter().map(move |text| with(&before, text));
        before.into_iter().flat_map(with_each).collect()
    })
}

/// The texts that `word` can give in the function `scope`.
pub fn texts(params: &Parameters, word: &Token, scope: Scope) -> Vec<Text> {
    match &*word.inner {
        InnerToken::T_NormalWord(parts)
        | InnerToken::T_DoubleQuoted(parts)
        | InnerToken::T_DollarDoubleQuoted(parts) => {
            joined(parts.iter().map(|part| texts(params, part, scope)))
        }
        InnerToken::T_Literal(text) | InnerToken::T_SingleQuoted(text) => {
            vec![vec![Piece::Text(text.clone())]]
        }
        InnerToken::T_DollarSingleQuoted(text) => vec![vec![Piece::Text(decode_escapes(text))]],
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
            .flat_map(|word| texts(params, word, scope))
            .collect(),
        InnerToken::T_DollarBraced { op, .. } => texts_of_an_expansion(params, word, op, scope),
        InnerToken::T_DollarArithmetic(_) => vec![vec![Piece::Number]],
        InnerToken::T_DollarExpansion(body) | InnerToken::T_Backticked(body) => {
            let printed = printed_by(params, body, scope);
            printed.unwrap_or_else(|| {
                let inside = values_inside(params, word, scope);
                all_made(vec![inside], &Rc::new(By::Printers(Printers::of_a_word())))
            })
        }
        _ => values_inside(params, word, scope),
    }
}

/// Each value that `word` uses, for a word that can give any of them.
fn values_inside(params: &Parameters, word: &Token, scope: Scope) -> Vec<Text> {
    let mut inside = BTreeSet::new();
    word.visit_preorder(&mut |t| {
        if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
            let name = get_braced_reference(params.dialect, &oversimplify_concat(op));
            inside.extend(values(params, &name, &Element::Any, scope, t));
        }
    });
    if inside.is_empty() {
        inside.insert(Value::any_parameter(scope));
    }
    let text = |value| vec![Piece::Value(value)];
    inside.into_iter().map(text).collect()
}

/// What `$(..)` with these commands can give, if that follows from their words.
fn printed_by(params: &Parameters, commands: &[Token], scope: Scope) -> Option<Vec<Text>> {
    let (printers, words) = Printers::of(params, commands)?;
    let words = words.into_iter().map(|word| texts(params, word, scope));
    Some(all_made(words.collect(), &Rc::new(By::Printers(printers))))
}

/// The texts that `t`, a `${..}` with the parts `op`, can give.
fn texts_of_an_expansion(params: &Parameters, t: &Token, op: &Token, scope: Scope) -> Vec<Text> {
    let dialect = params.dialect;
    let text = oversimplify_concat(op);
    let name = get_braced_reference(dialect, &text);
    // `${#n}` is a number, and so is `$#`.
    let is_number = text.starts_with('#');
    if is_number || !is_variable_name(dialect, &name) && !is_positional(&name) {
        return vec![vec![Piece::Number]];
    }
    // `${!n}` is what another variable holds.
    if text.len() > 1 && text.starts_with('!') {
        return vec![vec![Piece::Hidden]];
    }
    let modifier = get_braced_modifier(dialect, &text);
    let mut texts = other_texts(params, op, &name, scope);
    // `${n:+text}` never gives what the variable holds.
    if !modifier.trim_start_matches(':').starts_with('+') {
        let after = after_an_index(&modifier).len();
        let index = modifier[..modifier.len() - after].strip_prefix('[');
        let index = index.and_then(|index| index.strip_suffix(']'));
        let with_index = |index: &str| {
            let state = params.state_before(t);
            let is_associative = state.is_none_or(|state| state.may_be_associative(&name));
            Element::with_index(dialect, index, is_associative)
        };
        let element = index.map_or_else(|| Element::first(dialect), with_index);
        let values = values(params, &name, &element, scope, t);
        texts.extend(changed_values(params, op, &modifier, scope, values));
    }
    texts
}

/// What the variable or parameter `name` can hold where `t` expands it. That is also what another
/// variable holds, if this one stands for it.
fn values(
    params: &Parameters,
    name: &str,
    element: &Element,
    scope: Scope,
    t: &Token,
) -> Vec<Value> {
    if !is_variable_name(params.dialect, name) {
        return vec![Value::parameter(name, scope)];
    }
    let others = stands_for(params, name, t);
    let names = std::iter::once(name).chain(others.iter().map(String::as_str));
    names
        .map(|name| Value::before(params, name, element.clone(), scope, t))
        .collect()
}

/// What the expansion `op` with this modifier makes of the values.
fn changed_values(
    params: &Parameters,
    op: &Token,
    modifier: &str,
    scope: Scope,
    values: Vec<Value>,
) -> Vec<Text> {
    let dialect = params.dialect;
    let values = values.into_iter().map(|value| vec![Piece::Value(value)]);
    let (change, new) = match before_the_new_text(dialect, op) {
        Some((modifier, start, parts)) => {
            let start = vec![vec![Piece::Text(start)]];
            let parts = parts.iter().map(|part| texts(params, part, scope));
            let new = joined(std::iter::once(start).chain(parts));
            (Change::of(dialect, &modifier, true), new)
        }
        None => (Change::of(dialect, modifier, false), Vec::new()),
    };
    match change {
        Ok(None) => values.collect(),
        Ok(Some(change)) => all_made(vec![values.collect(), new], &Rc::new(By::Change(change))),
        Err(()) => vec![vec![Piece::Hidden]],
    }
}

/// The texts that stand behind `:-` in `${name:-text}` and its like.
fn other_texts(params: &Parameters, op: &Token, name: &str, scope: Scope) -> Vec<Text> {
    let Some(OtherText { start, parts, .. }) = OtherText::of(op, name) else {
        return Vec::new();
    };
    let start = vec![vec![Piece::Text(start.to_string())]];
    let parts = parts.iter().map(|part| texts(params, part, scope));
    joined(std::iter::once(start).chain(parts))
}

/// Whether `word` is one argument, whatever its expansions give.
pub fn is_one_argument(word: &Token) -> bool {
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
}

/// The words in an array, each with the element that it becomes.
fn elements(dialect: Dialect, words: &[Token], is_associative: bool) -> Vec<(Element, &Token)> {
    let mut found = Vec::new();
    // The number of the next one, as long as the script shows it.
    let mut next = (!is_associative).then_some(0);
    for word in words {
        match &*word.inner {
            InnerToken::T_IndexedElement { indices, value } => {
                let index = element_of(dialect, indices, is_associative);
                if let Element::At(index) = &index {
                    next = index.parse().ok();
                } else {
                    next = None;
                }
                found.push((index, value));
            }
            // `a=((1 2) 3)` of ksh.
            InnerToken::T_Array(words) => {
                let inside = elements(dialect, words, is_associative).into_iter();
                found.extend(inside.map(|(_, word)| (Element::Any, word)));
            }
            _ => {
                next = next.filter(|_| is_one_argument(word));
                let element = next.map_or(Element::Any, |next| Element::numbered(dialect, next));
                found.push((element, word));
            }
        }
        next = next.map(|next| next + 1);
    }
    found
}

/// The element that `a[index]=x` is about.
fn element_of(dialect: Dialect, indices: &[Token], is_associative: bool) -> Element {
    let index = match indices {
        [index] => Some(oversimplify_concat(index)),
        _ => None,
    };
    index.map_or(Element::Any, |index| {
        Element::with_index(dialect, &index, is_associative)
    })
}

/// The texts that `value` can be where the assignment `t` in the function `scope` gave the variable its
/// value.
pub fn assigned(params: &Parameters, t: &Token, scope: Scope, value: &Value) -> Vec<Text> {
    let InnerToken::T_Assignment {
        mode,
        indices,
        value: word,
        ..
    } = &*t.inner
    else {
        return Vec::new();
    };
    let dialect = params.dialect;
    let state = params.state_before(t);
    // The place that uses the value knows of the `-A` in this command.
    let has_a_key =
        matches!(&value.element, Element::At(key) if !key.chars().all(|c| c.is_ascii_digit()));
    let is_associative =
        has_a_key || state.is_none_or(|state| state.may_be_associative(&value.name));
    let before = |element: &Element| {
        let value = Value::before(params, &value.name, element.clone(), scope, t);
        vec![vec![Piece::Value(value)]]
    };
    if let (InnerToken::T_Array(words), []) = (&*word.inner, &indices[..]) {
        let is_append = *mode == AssignmentMode::Append;
        let elements = elements(dialect, words, is_associative || is_append).into_iter();
        let mut found: Vec<_> = elements
            .filter(|(element, _)| element.can_be(&value.element))
            .flat_map(|(_, word)| texts(params, word, scope))
            .collect();
        if is_append {
            found.extend(before(&value.element));
        }
        return found;
    }
    let element = if indices.is_empty() {
        Element::first(dialect)
    } else {
        element_of(dialect, indices, is_associative)
    };
    let mut found = match mode {
        _ if !element.can_be(&value.element) => Vec::new(),
        AssignmentMode::Append => {
            joined([before(&element), texts(params, word, scope)].into_iter())
        }
        AssignmentMode::Assign => texts(params, word, scope),
    };
    let is_an_array = !indices.is_empty()
        || !dialect.has(Feature::StringReplacesAnArray)
            && (matches!(&value.element, Element::At(_))
                || state.is_some_and(|state| state.may_be_an_array(&value.name)));
    if is_an_array && !element.is_surely(&value.element) {
        found.extend(before(&value.element));
    }
    found
}
