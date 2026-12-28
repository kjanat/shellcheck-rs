//! The texts that a word can give, as far as the script shows them.
use crate::facts::changed_text::Change;
use crate::facts::changed_text::NO_OPTION;
use crate::facts::changed_text::before_the_new_text;
use crate::facts::context::Parameters;
use crate::facts::context::Placed;
use crate::facts::data_flow::Sources;
use crate::facts::expansions::OtherText;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::is_positional;
use crate::facts::references::stands_for;
use crate::facts::words::may_become_multiple_args;
use crate::facts::words::will_become_multiple_args;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_command;
use crate::script::commands::get_command_name;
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

/// The function that a token stands in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope<'a> {
    /// None.
    Script,
    Function(&'a str),
    /// `() { ..; } a b` of zsh, which runs where it stands.
    Unnamed(Id),
}

impl<'a> Scope<'a> {
    pub fn of(of: &'a Placed) -> Self {
        of.function
            .as_ref()
            .map_or(Self::Script, |t| match &*t.inner {
                InnerToken::T_Function { name, .. } => Self::Function(name),
                _ => Self::Unnamed(t.id()),
            })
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
pub struct Value<'a> {
    /// `@` is any of the parameters.
    pub name: String,
    element: Element,
    pub scope: Scope<'a>,
    /// What gave the variable its value. `None` where the data flow doesn't say.
    sources: Option<Sources>,
}

impl<'a> Value<'a> {
    /// Any of the arguments of a function.
    pub fn any_parameter(scope: Scope<'a>) -> Self {
        Self::parameter("@", scope)
    }

    fn parameter(name: &str, scope: Scope<'a>) -> Self {
        Self {
            name: name.to_string(),
            element: Element::Any,
            scope,
            sources: None,
        }
    }

    /// The name of the variable that the reference `name` stands for where `t` uses it.
    pub fn target(params: &Parameters, name: &str, scope: Scope<'a>, t: &Token) -> Self {
        let state = params.state_before(t);
        Self {
            name: name.to_string(),
            element: Element::first(params.dialect),
            scope,
            sources: state.map(|state| state.sources(name)),
        }
    }

    fn before(
        params: &Parameters,
        name: &str,
        element: Element,
        scope: Scope<'a>,
        t: &Token,
    ) -> Self {
        // `r=x` also gives a reference a text.
        let state = params.state_before(t);
        let state = state.filter(|state| !state.may_be_a_reference(name));
        Self {
            name: name.to_string(),
            element,
            scope,
            sources: state.map(|state| state.sources(name)),
        }
    }

    /// What the variable or parameter `name` can hold where `t` expands it. That is also what another
    /// variable holds, if this one stands for it.
    pub fn all_of(params: &Parameters, name: &str, scope: Scope<'a>, t: &Token) -> Vec<Self> {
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

/// A part of a text that the script puts together.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Piece<'a> {
    Text(String),
    Value(Value<'a>),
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
    pub const fn is_shown(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    pub fn for_each_value(&self, f: &mut impl FnMut(&Value<'a>)) {
        match self {
            Self::Value(value) => f(value),
            Self::Changed { text, new, .. } => {
                for piece in text.iter().chain(new) {
                    piece.for_each_value(f);
                }
            }
            Self::Text(_) | Self::Number | Self::Unknown | Self::Hidden => {}
        }
    }

    /// The first value in it that `is_it` holds for.
    pub fn value(&self, is_it: &impl Fn(&Value<'a>) -> bool) -> Option<&Value<'a>> {
        match self {
            Self::Value(value) => is_it(value).then_some(value),
            Self::Changed { text, new, .. } => {
                let mut pieces = text.iter().chain(new);
                pieces.find_map(|piece| piece.value(is_it))
            }
            Self::Text(_) | Self::Number | Self::Unknown | Self::Hidden => None,
        }
    }
}

/// The pieces of a text, in their order.
pub type Text<'a> = Vec<Piece<'a>>;

/// A script can give a word more texts than there is time for. The rest then counts as any text.
pub const MOST_TEXTS: usize = 10_000;

/// What `change` makes of the text, with `new` in the place of what it takes out. A value in them has to
/// be filled in first.
fn changed<'a>(text: Text<'a>, change: &Change, new: Text<'a>) -> Text<'a> {
    let is_a_value = |piece: &Piece| matches!(piece, Piece::Value(_) | Piece::Changed { .. });
    if text.iter().chain(&new).any(is_a_value) {
        let change = change.clone();
        return vec![Piece::Changed { text, change, new }];
    }
    if change.needs_all_of_the_text() && !text.iter().all(Piece::is_shown) {
        return vec![Piece::Hidden];
    }
    // Each piece that is no text gets a character that no name has.
    let mut others = HashMap::new();
    let mut signs = '\u{F0000}'..='\u{FFFFD}';
    let mut with_signs = |pieces: Text<'a>| {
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

/// Whether `pieces` can be `text`, where a value can be anything.
pub fn fits(pieces: &[Piece], text: &str) -> bool {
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
            Piece::Value(_) | Piece::Changed { .. } | Piece::Unknown | Piece::Hidden => {
                let is_end = |at: &usize| text.is_char_boundary(*at);
                (first..=text.len()).filter(is_end).collect()
            }
        };
    }
    ends.last() == Some(&text.len())
}

/// `pieces` with each text that `texts` gives in the place of a value.
pub fn filled_in<'a>(
    pieces: &[Piece<'a>],
    texts: &impl Fn(&Value<'a>) -> Option<Vec<Text<'a>>>,
) -> Vec<Text<'a>> {
    joined(pieces.iter().map(|piece| match piece {
        Piece::Value(value) => texts(value).unwrap_or_else(|| vec![vec![piece.clone()]]),
        Piece::Changed { text, change, new } => {
            all_changed(&filled_in(text, texts), change, &filled_in(new, texts))
        }
        Piece::Text(_) | Piece::Number | Piece::Unknown | Piece::Hidden => {
            vec![vec![piece.clone()]]
        }
    }))
}

/// What `change` makes of each of the texts, with each of the new ones.
fn all_changed<'a>(texts: &[Text<'a>], change: &Change, new: &[Text<'a>]) -> Vec<Text<'a>> {
    if texts.len() * new.len() > MOST_TEXTS {
        return vec![vec![Piece::Unknown]];
    }
    let with_each = |text: &Text<'a>| {
        let text = text.clone();
        new.iter()
            .map(move |new| changed(text.clone(), change, new.clone()))
            .collect::<Vec<_>>()
    };
    texts.iter().flat_map(with_each).collect()
}

/// A longer text counts as any text.
const LONGEST: usize = 100_000;

fn behind_each_other<'a>(mut before: Text<'a>, text: &[Piece<'a>]) -> Text<'a> {
    for piece in text {
        match (before.last_mut(), piece) {
            (Some(Piece::Text(before)), Piece::Text(text)) => before.push_str(text),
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
pub fn joined<'a>(parts: impl Iterator<Item = Vec<Text<'a>>>) -> Vec<Text<'a>> {
    parts.fold(vec![Vec::new()], |before, mut texts| {
        if before.len() * texts.len() > MOST_TEXTS {
            texts = vec![vec![Piece::Unknown]];
        }
        let with_each = |before: Text<'a>| {
            texts
                .iter()
                .map(move |text| behind_each_other(before.clone(), text))
                .collect::<Vec<_>>()
        };
        before.into_iter().flat_map(with_each).collect()
    })
}

/// The texts that `word` can give in the function `scope`.
pub fn texts<'a>(params: &Parameters, word: &Token, scope: Scope<'a>) -> Vec<Text<'a>> {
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
            let printed = printed.unwrap_or_else(|| values_inside(params, word, scope));
            printed
                .into_iter()
                .map(without_line_feeds_at_the_end)
                .collect()
        }
        _ => values_inside(params, word, scope),
    }
}

/// Each value that `word` uses, for a word that can give any of them.
fn values_inside<'a>(params: &Parameters, word: &Token, scope: Scope<'a>) -> Vec<Text<'a>> {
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

/// What `$(..)` makes of a text that its commands print.
fn without_line_feeds_at_the_end(mut text: Text) -> Text {
    let can_be_line_feeds = |piece: &Piece| match piece {
        Piece::Text(shown) => shown.chars().all(|c| c == '\n'),
        Piece::Number => false,
        Piece::Value(_) | Piece::Changed { .. } | Piece::Unknown | Piece::Hidden => true,
    };
    let last = text.iter().rposition(|piece| !can_be_line_feeds(piece));
    let mut end = text.split_off(last.map_or(0, |last| last + 1));
    if let Some(Piece::Text(shown)) = text.last_mut() {
        let line_feeds = shown.split_off(shown.trim_end_matches('\n').len());
        end.insert(0, Piece::Text(line_feeds));
    }
    text.extend(changed(end, &Change::NoLineFeedsAtTheEnd, Vec::new()));
    text
}

/// What these commands print, if each is an `echo` or `printf` without flags whose output follows from
/// its words, or a `:`.
fn printed_by<'a>(
    params: &Parameters,
    commands: &[Token],
    scope: Scope<'a>,
) -> Option<Vec<Text<'a>>> {
    let parts: Option<Vec<_>> = commands
        .iter()
        .map(|command| printed_by_one(params, command, scope))
        .collect();
    Some(joined(parts?.into_iter().flatten()))
}

/// The parts of what the command prints.
fn printed_by_one<'a>(
    params: &Parameters,
    command: &Token,
    scope: Scope<'a>,
) -> Option<Vec<Vec<Text<'a>>>> {
    let command = match &*command.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
        _ => command,
    };
    if matches!(&*command.inner, InnerToken::T_Redirecting { redirs, .. } if !redirs.is_empty()) {
        return None;
    }
    let command = get_command(command)?;
    let name = get_command_name(command)?;
    let words = effective_arguments(command);
    // The other shells read an escape in the words of `echo`, and an array gives any number of words.
    let is_plain = |word: &Token| {
        !will_become_multiple_args(word) && !oversimplify_concat(word).contains('\\')
    };
    if params.function_names().contains(&name) {
        return None;
    }
    let mut parts = Vec::new();
    match (name.as_str(), words) {
        (":", _) => {}
        ("echo", words) if words.iter().all(is_plain) => {
            let words = words.iter().map(|word| texts(params, word, scope));
            parts.push(echoed(&words.collect::<Vec<_>>()));
        }
        ("printf", [format, words @ ..]) if words.iter().all(is_plain) => {
            let format = get_literal_string(format)?;
            if format.starts_with('-') {
                return None;
            }
            let mut words = words.iter();
            loop {
                let left = words.len();
                parts.extend(formatted(params, &format, &mut words, scope)?);
                // The format starts again for the words that are left.
                if words.len() == 0 || words.len() == left {
                    break;
                }
            }
        }
        _ => return None,
    }
    Some(parts)
}

/// What `echo` prints for words with these texts. A word at the start can be an option such as `-n`, also
/// one from a variable, and is then not printed.
fn echoed<'a>(words: &[Vec<Text<'a>>]) -> Vec<Text<'a>> {
    let shown = |text: &str| vec![vec![Piece::Text(text.to_string())]];
    let mut printed = Vec::new();
    let mut options = vec![Vec::new()];
    for start in 0..=words.len() {
        let mut parts = vec![options.clone()];
        for (index, word) in words[start..].iter().enumerate() {
            if index > 0 {
                parts.push(shown(" "));
            }
            parts.push(word.clone());
        }
        // `-n` also takes the line feed at the end.
        if start > 0 {
            printed.extend(joined(parts.iter().cloned()));
        }
        parts.push(shown("\n"));
        printed.extend(joined(parts.into_iter()));
        let Some(word) = words.get(start) else {
            break;
        };
        let word = all_changed(word, &Change::NothingForAnOption, &[Vec::new()]);
        options = joined([options, word].into_iter());
        options.retain(|text| !text.contains(&Piece::Text(NO_OPTION.to_string())));
        if options.is_empty() {
            break;
        }
    }
    printed
}

/// The parts of what `printf` prints for `format`, which takes its values from `words`. `None` if it has
/// something else than `%s`, `%d`, `%i` and `%%`.
fn formatted<'a>(
    params: &Parameters,
    format: &str,
    words: &mut std::slice::Iter<Token>,
    scope: Scope<'a>,
) -> Option<Vec<Vec<Text<'a>>>> {
    // `\x25` prints a `%`, and takes no value.
    let shown = |text: &str| vec![vec![Piece::Text(decode_escapes(text))]];
    let mut parts = Vec::new();
    let mut left = format;
    while let Some((before, behind)) = left.split_once('%') {
        parts.push(shown(before));
        let sign = behind.chars().next()?;
        parts.push(match sign {
            '%' => shown("%"),
            's' => words
                .next()
                .map_or_else(|| shown(""), |word| texts(params, word, scope)),
            'd' | 'i' => {
                words.next();
                vec![vec![Piece::Number]]
            }
            _ => return None,
        });
        left = &behind[1..];
    }
    parts.push(shown(left));
    Some(parts)
}

/// The texts that `t`, a `${..}` with the parts `op`, can give.
fn texts_of_an_expansion<'a>(
    params: &Parameters,
    t: &Token,
    op: &Token,
    scope: Scope<'a>,
) -> Vec<Text<'a>> {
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
fn values<'a>(
    params: &Parameters,
    name: &str,
    element: &Element,
    scope: Scope<'a>,
    t: &Token,
) -> Vec<Value<'a>> {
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
fn changed_values<'a>(
    params: &Parameters,
    op: &Token,
    modifier: &str,
    scope: Scope<'a>,
    values: Vec<Value<'a>>,
) -> Vec<Text<'a>> {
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
        Ok(Some(change)) => all_changed(&values.collect::<Vec<_>>(), &change, &new),
        Err(()) => vec![vec![Piece::Hidden]],
    }
}

/// The texts that stand behind `:-` in `${name:-text}` and its like.
fn other_texts<'a>(params: &Parameters, op: &Token, name: &str, scope: Scope<'a>) -> Vec<Text<'a>> {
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
pub fn assigned<'a>(
    params: &Parameters,
    t: &Token,
    scope: Scope<'a>,
    value: &Value<'a>,
) -> Vec<Text<'a>> {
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
