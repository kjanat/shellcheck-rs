//! What is inside `${..}`: the name, the index and what follows them.
use crate::regex_lib::mk_regex;
use crate::script::literals::get_word_parts;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_special_variable_char;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_start_char;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use regex::Regex;

/// `getUnmodifiedParameterExpansion`.
pub(crate) fn get_unmodified_parameter_expansion(dialect: Dialect, t: &Token) -> Option<String> {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
        let str = oversimplify_concat(op);
        if get_braced_reference(dialect, &str) == str {
            Some(str)
        } else {
            None
        }
    } else {
        None
    }
}

/// `getSingleUnmodifiedBracedString`.
pub(crate) fn get_single_unmodified_braced_string(
    dialect: Dialect,
    word: &Token,
) -> Option<String> {
    let parts = get_word_parts(word);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        let contents = oversimplify_concat(op);
        let name = get_braced_reference(dialect, &contents);
        if contents == name {
            return Some(contents);
        }
    }
    None
}

// predicates for SC2086

/// `isCountingReference` — `${#var}`.
pub(crate) fn is_counting_reference(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => oversimplify_concat(op).starts_with('#'),
        _ => false,
    }
}

/// `isQuotedAlternativeReference` — `${x:+..}` / `${x[i]:+..}`.
pub(crate) fn is_quoted_alternative_reference(dialect: Dialect, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let m = get_braced_modifier(dialect, &oversimplify_concat(op));
            // (^|\]):?\+
            if m.starts_with('+') || m.starts_with(":+") {
                return true;
            }
            let b: Vec<char> = m.chars().collect();
            for i in 0..b.len() {
                if b[i] == ']' {
                    let mut j = i + 1;
                    if j < b.len() && b[j] == ':' {
                        j += 1;
                    }
                    if j < b.len() && b[j] == '+' {
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// `getBracedReference`.
#[must_use]
pub fn get_braced_reference(dialect: Dialect, s: &str) -> String {
    let no_prefix = s.strip_prefix(['!', '#']).unwrap_or(s);
    let take_name = |cs: &str| -> Option<String> {
        let end = cs
            .find(|c| !is_variable_char(dialect, c))
            .unwrap_or(cs.len());
        (end > 0).then(|| cs[..end].to_string())
    };
    let get_special = |cs: &str| -> Option<String> {
        cs.chars()
            .next()
            .filter(|&c| is_special_variable_char(c))
            .map(String::from)
    };
    // nameExpansion ('!':next:rest): e.g. ${!foo*}
    let name_expansion = || -> Option<String> {
        let mut rest = s.strip_prefix('!')?.chars();
        let next = rest.next()?;
        if !is_variable_char(dialect, next) {
            return None;
        }
        let first = rest.find(|c| !is_variable_char(dialect, *c))?;
        "*?@".contains(first).then(String::new)
    };

    name_expansion()
        .or_else(|| take_name(no_prefix))
        .or_else(|| get_special(no_prefix))
        .or_else(|| get_special(s))
        .unwrap_or_else(|| s.to_string())
}

/// `getBracedModifier`.
#[must_use]
pub fn get_braced_modifier(dialect: Dialect, s: &str) -> String {
    let var = get_braced_reference(dialect, s);
    // dropModifier: candidates in list-monad order.
    s.strip_prefix(['#', '!'])
        .into_iter()
        .chain(std::iter::once(s))
        .find_map(|a| a.strip_prefix(var.as_str()))
        .unwrap_or_default()
        .to_string()
}

/// What follows the index in `text`, where it starts with one. An index can hold brackets in pairs.
#[must_use]
pub fn after_an_index(text: &str) -> &str {
    let mut depth = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            '\\' => {
                chars.next();
            }
            _ => {}
        }
        if depth == 0 {
            return if c == ']' { &text[at + 1..] } else { text };
        }
    }
    text
}

/// The matches of `[_a-zA-Z][_a-zA-Z0-9]*`, with the letters of the dialect.
fn variable_names_in(dialect: Dialect, mut text: &str) -> Vec<String> {
    let mut names = Vec::new();
    while let Some(start) = text.find(|c| is_variable_start_char(dialect, c)) {
        text = &text[start..];
        let end = text
            .find(|c| !is_variable_char(dialect, c))
            .unwrap_or(text.len());
        names.push(text[..end].to_string());
        text = &text[end..];
    }
    names
}

/// `getIndexReferences`.
pub(crate) fn get_index_references(dialect: Dialect, s: &str) -> Vec<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| mk_regex(r"(\[.*\])"));
    re.captures(s)
        .and_then(|c| c.get(1))
        .map_or_else(Vec::new, |m| variable_names_in(dialect, m.as_str()))
}

/// `getOffsetReferences`.
pub(crate) fn get_offset_references(dialect: Dialect, mods: &str) -> Vec<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| mk_regex(r"^(\[.+\])? *:([^-=?+].*)"));
    re.captures(mods)
        .and_then(|c| c.get(2))
        .map_or_else(Vec::new, |m| variable_names_in(dialect, m.as_str()))
}

/// The text behind the sign of `${name-text}`, `${name=text}` or `${name+text}`, also with a `:`.
pub(crate) struct OtherText<'a> {
    pub(crate) sign: char,
    /// The literal text that it starts with, and what stands behind that.
    pub(crate) start: &'a str,
    pub(crate) parts: &'a [Token],
}

impl<'a> OtherText<'a> {
    /// The one in the `${..}` of the variable `name` that holds `op`.
    pub(crate) fn of(op: &'a Token, name: &str) -> Option<Self> {
        let parts = match &*op.inner {
            InnerToken::T_NormalWord(parts) => &parts[..],
            _ => std::slice::from_ref(op),
        };
        let (first, parts) = parts.split_first()?;
        let InnerToken::T_Literal(text) = &*first.inner else {
            return None;
        };
        let modifier = text.strip_prefix(name)?;
        let modifier = modifier.strip_prefix(':').unwrap_or(modifier);
        let sign = modifier.chars().next().filter(|c| "-=+".contains(*c))?;
        Some(Self {
            sign,
            start: &modifier[1..],
            parts,
        })
    }
}

/// `isUnmodifiedParameterExpansion`.
pub(crate) fn is_unmodified_parameter_expansion(dialect: Dialect, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { braced: false, .. } => true,
        InnerToken::T_DollarBraced { op, .. } => {
            let str = oversimplify_concat(op);
            get_braced_reference(dialect, &str) == str
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::get_braced_modifier;
    use super::get_braced_reference;
    use super::get_index_references;
    use super::get_offset_references;
    use crate::shells::dialect::Dialect;

    #[test]
    fn prop_getBracedReference1() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo"), "foo");
    }

    #[test]
    fn prop_getBracedReference2() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#foo"), "foo");
    }

    #[test]
    fn prop_getBracedReference3() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#"), "#");
    }

    #[test]
    fn prop_getBracedReference4() {
        assert_eq!(get_braced_reference(Dialect::Bash, "##"), "#");
    }

    #[test]
    fn prop_getBracedReference5() {
        assert_eq!(get_braced_reference(Dialect::Bash, "#!"), "!");
    }

    #[test]
    fn prop_getBracedReference6() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!#"), "#");
    }

    #[test]
    fn prop_getBracedReference7() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!foo#?"), "foo");
    }

    #[test]
    fn prop_getBracedReference8() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo-bar"), "foo");
    }

    #[test]
    fn prop_getBracedReference9() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo:-bar"), "foo");
    }

    #[test]
    fn prop_getBracedReference10() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo: -1"), "foo");
    }

    #[test]
    fn prop_getBracedReference11() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os*"), "");
    }

    #[test]
    fn prop_getBracedReference11b() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os@"), "");
    }

    #[test]
    fn prop_getBracedReference12() {
        assert_eq!(get_braced_reference(Dialect::Bash, "!os?bar**"), "");
    }

    #[test]
    fn prop_getBracedReference13() {
        assert_eq!(get_braced_reference(Dialect::Bash, "foo[bar]"), "foo");
    }

    #[test]
    fn prop_getBracedModifier1() {
        assert_eq!(
            get_braced_modifier(Dialect::Bash, "foo:bar:baz"),
            ":bar:baz"
        );
    }

    #[test]
    fn prop_getBracedModifier2() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "!var:-foo"), ":-foo");
    }

    #[test]
    fn prop_getBracedModifier3() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "foo[bar]"), "[bar]");
    }

    #[test]
    fn prop_getBracedModifier4() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "foo[@]@Q"), "[@]@Q");
    }

    #[test]
    fn prop_getBracedModifier5() {
        assert_eq!(get_braced_modifier(Dialect::Bash, "@@Q"), "@Q");
    }

    #[test]
    fn prop_getIndexReferences1() {
        assert_eq!(
            get_index_references(Dialect::Bash, "var[x+y+1]"),
            ["x", "y"]
        );
    }

    #[test]
    fn prop_getOffsetReferences1() {
        assert_eq!(get_offset_references(Dialect::Bash, ":bar"), ["bar"]);
    }

    #[test]
    fn prop_getOffsetReferences2() {
        assert_eq!(
            get_offset_references(Dialect::Bash, ":bar:baz"),
            ["bar", "baz"]
        );
    }

    #[test]
    fn prop_getOffsetReferences3() {
        assert_eq!(get_offset_references(Dialect::Bash, "[foo]:bar"), ["bar"]);
    }

    #[test]
    fn prop_getOffsetReferences4() {
        assert_eq!(
            get_offset_references(Dialect::Bash, "[foo]:bar:baz"),
            ["bar", "baz"]
        );
    }
}
