//! What an expansion such as `${name#text}` makes of the text of a variable.
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use regex::Regex;
use std::cmp::Ordering;
use std::hash::Hash;
use std::hash::Hasher;
use std::rc::Rc;

/// A regular expression. Two with the same text are equal. A copy shares the memory that it works in.
#[derive(Clone, Debug)]
pub struct Pattern(Rc<Regex>);

impl Ord for Pattern {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.as_str().cmp(other.0.as_str())
    }
}

impl PartialOrd for Pattern {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Pattern {}

impl Hash for Pattern {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

/// What an expansion does to the text of a variable.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Change {
    /// `${name/pattern/text}`, and `${name#pattern}` and its like, which put no text in its place.
    Replace { pattern: Pattern, all: bool },
    /// `${name^}` and `${name,,}`.
    Case { is_upper: bool, all: bool },
    /// `${name:1:2}`.
    Part { from: usize, length: Option<usize> },
}

/// `pattern` as a regular expression between two parts of one. Its stars take as much as they can, or
/// as little. `None` for a pattern that needs more than this to read.
fn regular_expression(
    before: &str,
    pattern: &str,
    behind: &str,
    is_greedy: bool,
) -> Option<Pattern> {
    let mut regex = format!("(?s){before}");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if is_greedy => regex.push_str(".*"),
            '*' => regex.push_str(".*?"),
            '?' => regex.push('.'),
            '[' => {
                let is_not = chars.next_if(|c| matches!(c, '!' | '^')).is_some();
                regex.push_str(if is_not { "[^" } else { "[" });
                let mut is_first = true;
                loop {
                    match chars.next()? {
                        ']' if !is_first => break,
                        '[' if chars.peek() == Some(&':') => {
                            regex.push('[');
                            regex.extend(chars.by_ref().take_while(|&c| c != ']'));
                            regex.push(']');
                        }
                        '-' if !is_first && chars.peek() != Some(&']') => regex.push('-'),
                        c => regex.push_str(&escaped(c)),
                    }
                    is_first = false;
                }
                regex.push(']');
            }
            // The parentheses of `@(a|b)`, and a quote.
            '(' | ')' | '\\' => return None,
            c => regex.push_str(&escaped(c)),
        }
    }
    regex.push_str(behind);
    Regex::new(&regex).ok().map(Rc::new).map(Pattern)
}

/// `c` as itself in a regular expression, also between brackets.
fn escaped(c: char) -> String {
    if c.is_ascii_punctuation() {
        format!("\\{c}")
    } else {
        c.to_string()
    }
}

/// The place in `modifier` of the `/` before the new text of `${name/pattern/text}`.
fn end_of_the_pattern(modifier: &str) -> Option<usize> {
    let pattern = after_an_index(modifier).strip_prefix('/')?;
    // The first one is the second `/` of `${name//pattern/text}`.
    let first = pattern.chars().next()?.len_utf8();
    let end = pattern[first..].find('/')? + first;
    Some(modifier.len() - pattern.len() + end)
}

/// The modifier of the `${..}` with the parts `op` up to the new text of `${name/pattern/text}`, and the
/// parts of that text. `None` where a value stands in the pattern.
pub fn before_the_new_text(dialect: Dialect, op: &Token) -> Option<(String, String, &[Token])> {
    let parts = match &*op.inner {
        InnerToken::T_NormalWord(parts) => &parts[..],
        _ => std::slice::from_ref(op),
    };
    let mut text = String::new();
    for (index, part) in parts.iter().enumerate() {
        if !is_as_written(part) {
            return None;
        }
        text.push_str(&oversimplify_concat(part));
        let mut modifier = get_braced_modifier(dialect, &text);
        if let Some(end) = end_of_the_pattern(&modifier) {
            let new = modifier.split_off(end + 1);
            modifier.pop();
            return Some((modifier, new, &parts[index + 1..]));
        }
    }
    Some((get_braced_modifier(dialect, &text), String::new(), &[]))
}

/// Whether the text of a `${..}` is all that the shell reads there. It expands nothing in it, and has
/// no quotes around a sign of a pattern.
pub fn is_as_written(op: &Token) -> bool {
    let mut is_it = true;
    op.visit_preorder(&mut |t| {
        is_it &= match &*t.inner {
            InnerToken::T_NormalWord(_)
            | InnerToken::T_DoubleQuoted(_)
            | InnerToken::T_Literal(_)
            | InnerToken::T_Glob(_) => true,
            InnerToken::T_SingleQuoted(text) => !text.contains(['*', '?', '[', '/', '&']),
            _ => false,
        };
        if let InnerToken::T_DoubleQuoted(parts) = &*t.inner {
            is_it &= parts.iter().all(|part| {
                matches!(&*part.inner, InnerToken::T_Literal(text)
                    if !text.contains(['*', '?', '[', '/', '&']))
            });
        }
    });
    is_it
}

/// What takes a pattern off the start or the end of a text. Each with what stands around the pattern in
/// the regular expression, and whether it takes the longest one.
const AT_THE_ENDS: [(&str, &str, &str, bool); 4] = [
    ("##", "\\A", "", true),
    ("#", "\\A", "", false),
    ("%%", "", "\\z", true),
    ("%", "\\A(?<kept>.*)", "\\z", true),
];

impl Change {
    /// What the modifier of a `${..}` does, or `None` where the text stays as it is. An error where
    /// the script doesn't show that, as in `${name#$x}`.
    pub fn of(dialect: Dialect, modifier: &str, is_shown: bool) -> Result<Option<Self>, ()> {
        let modifier = after_an_index(modifier);
        let keeps_the_text = modifier
            .trim_start_matches(':')
            .starts_with(['-', '=', '+', '?']);
        if modifier.is_empty() || keeps_the_text {
            return Ok(None);
        }
        if !is_shown {
            return Err(());
        }
        if let Some(pattern) = modifier.strip_prefix('/') {
            // `${name/}` and `${name//}`. The shells differ about `${name///x}`.
            return match pattern {
                "" | "/" => Ok(None),
                _ => Self::replacement(dialect, pattern),
            };
        }
        let is_an_end = |(sign, before, behind, is_greedy): (&str, _, _, _)| {
            let pattern = modifier.strip_prefix(sign)?;
            Some((before, pattern, behind, is_greedy))
        };
        let end = AT_THE_ENDS.into_iter().find_map(is_an_end);
        let change = match (modifier, end) {
            (_, Some((before, pattern, behind, is_greedy))) => {
                let pattern = regular_expression(before, pattern, behind, is_greedy);
                pattern.map(|pattern| Self::Replace {
                    pattern,
                    all: false,
                })
            }
            ("^" | "^^" | "," | ",,", _) => Some(Self::Case {
                is_upper: modifier.starts_with('^'),
                all: modifier.len() > 1,
            }),
            _ => modifier.strip_prefix(':').and_then(Self::part),
        };
        change.map(Some).ok_or(())
    }

    /// `1:2` in `${name:1:2}`.
    fn part(place: &str) -> Option<Self> {
        let (from, length) = match place.split_once(':') {
            Some((from, length)) => (from, Some(length.parse().ok()?)),
            None => (place, None),
        };
        let from = if from.is_empty() {
            0
        } else {
            from.parse().ok()?
        };
        Some(Self::Part { from, length })
    }

    /// `/pattern` in `${name//pattern/text}`.
    fn replacement(dialect: Dialect, pattern: &str) -> Result<Option<Self>, ()> {
        let (all, pattern) = pattern
            .strip_prefix('/')
            .map_or((false, pattern), |rest| (true, rest));
        let is_at_an_end = !all && pattern.starts_with(['#', '%']);
        if is_at_an_end && !dialect.has(Feature::ReplacementAtTheEnds) {
            return Err(());
        }
        let (before, pattern, behind) = match pattern.chars().next().filter(|_| is_at_an_end) {
            Some('#') => ("\\A", &pattern[1..], ""),
            Some('%') => ("", &pattern[1..], "\\z"),
            _ => ("", pattern, ""),
        };
        let pattern = regular_expression(before, pattern, behind, true);
        let change = pattern.map(|pattern| Self::Replace { pattern, all });
        change.map(Some).ok_or(())
    }

    /// Whether what it gives depends on every character of the text.
    pub const fn needs_all_of_the_text(&self) -> bool {
        matches!(self, Self::Part { .. })
    }

    /// What it makes of a text, with `new` where it takes something out. `None` where that depends on
    /// more: bash 5.2 puts what it finds in the place of an `&`.
    pub fn make(&self, text: &str, new: &str) -> Option<String> {
        Some(match self {
            Self::Replace { pattern, all } => {
                if new.contains(['&', '\\']) {
                    return None;
                }
                let new = format!("${{kept}}{}", new.replace('$', "$$"));
                let most = usize::from(!all);
                pattern.0.replacen(text, most, new).into_owned()
            }
            Self::Case { is_upper, all } => {
                let first = text.chars().next().map_or(0, char::len_utf8);
                let (changed, rest) = text.split_at(if *all { text.len() } else { first });
                let changed = if *is_upper {
                    changed.to_uppercase()
                } else {
                    changed.to_lowercase()
                };
                changed + rest
            }
            Self::Part { from, length } => {
                let length = length.unwrap_or(usize::MAX);
                text.chars().skip(*from).take(length).collect()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What bash 5.2 and 5.3, ksh93, zsh and mksh give.
    #[test]
    fn a_change_gives_what_the_shell_gives() {
        for (text, modifier, expected) in [
            ("missing", "/missing/output", "output"),
            ("missing", "/s/x", "mixsing"),
            ("missing", "//s/x", "mixxing"),
            ("missing", "/#mis/x", "xsing"),
            ("missing", "/%ing/x", "missx"),
            ("missing", "/#s/x", "missing"),
            ("missing", "/#/x", "xmissing"),
            ("missing", "/%/x", "missingx"),
            ("missing", "//mis*/x", "x"),
            ("missing", "//*/x", "x"),
            ("missing", "/i*n/x", "mxg"),
            ("missing", "/s?/x", "mixing"),
            ("missing", "/[a-m]/x", "xissing"),
            ("missing", "/[]s]/x", "mixsing"),
            ("missing", "/[[:alpha:]]/x", "xissing"),
            ("missing", "//s/a/b", "mia/ba/bing"),
            ("missing", "/", "missing"),
            ("missing", "/s/$x", "mi$xsing"),
            ("missing", "#?", "issing"),
            ("missing", "^", "Missing"),
            ("missing", ":0:4", "miss"),
            ("missing", ":2", "ssing"),
            ("missing", ":-x", "missing"),
            ("a-b-c", "//-/_", "a_b_c"),
            ("a-b-c", "//-", "abc"),
            ("a-b-c", "//[^a-zA-Z0-9_]/_", "a_b_c"),
            ("a.b.c", "//./_", "a_b_c"),
            ("a.b.c", "//[!a-c]/_", "a_b_c"),
            ("a.b.c", "##*.", "c"),
            ("a.b.c", "#*.", "b.c"),
            ("a.b.c", "%.*", "a.b"),
            ("a.b.c", "%%.*", "a"),
            ("née", "/é/e", "nee"),
            ("née", "//é/e", "nee"),
            ("éé", "/é/", "é"),
        ] {
            let (modifier, new) = end_of_the_pattern(modifier).map_or((modifier, ""), |end| {
                (&modifier[..end], &modifier[end + 1..])
            });
            let change = Change::of(Dialect::Bash, modifier, true).expect("a change");
            let made =
                change.map_or_else(|| Some(text.to_string()), |change| change.make(text, new));
            assert_eq!(
                made.as_deref(),
                Some(expected),
                "${{v{modifier}/{new}}} of {text}"
            );
        }
        for modifier in ["/[", "#@(a|b)", "#\\*", ":1:-2", "@Q"] {
            let change = Change::of(Dialect::Bash, modifier, true);
            assert_eq!(change, Err(()), "{modifier}");
        }
        assert_eq!(Change::of(Dialect::Bash, "#x", false), Err(()));
        assert_eq!(Change::of(Dialect::BusyboxSh, "/#x", true), Err(()));
        let change = Change::of(Dialect::Bash, "/s", true).expect("a change");
        assert_eq!(change.expect("a change").make("missing", "&&"), None);
    }
}
