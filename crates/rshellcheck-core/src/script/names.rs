//! What can be the name of a variable.
use crate::script::parser::is_cased_letter_outside_ascii;
use crate::script::parser::is_unicode_quote;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use regex::Regex;
use std::sync::LazyLock;

// ASTLib helpers ported locally (CFG.hs relies on these)

/// `isVariableStartChar`, and each letter outside ASCII that the parser takes in a name for the
/// dialect.
pub(crate) fn is_variable_start_char(dialect: Dialect, c: char) -> bool {
    c == '_'
        || c.is_ascii_alphabetic()
        || !c.is_ascii()
            && dialect.has(Feature::LettersOutsideAsciiInNames)
            && is_letter_outside_ascii(dialect, c)
}

/// Whether this character outside ASCII is a letter of a name to the shells that take one there: a
/// letter or a digit of any script, or a mark that has a width in some of them.
#[must_use]
pub fn is_letter_outside_ascii(dialect: Dialect, c: char) -> bool {
    static LETTER: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}\p{Nl}]$").ok());
    static MARK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{Mc}$").ok());
    let is_a = |class: &LazyLock<Option<Regex>>| {
        let class = class.as_ref();
        class.is_some_and(|class| class.is_match(c.encode_utf8(&mut [0; 4])))
    };
    !c.is_ascii() && (is_a(&LETTER) || dialect.has(Feature::MarksInNames) && is_a(&MARK))
}

/// Whether this character outside ASCII can be in the name of a function. The port leaves blanks and
/// quotes to the checks that say so. dash, busybox and posh take none, but `sh` can be a shell that
/// does, so that a letter with a case stays one for all of them.
pub(crate) fn is_in_a_function_name_outside_ascii(dialect: Dialect, c: char) -> bool {
    if dialect.has(Feature::AnyCharacterInAFunctionName) {
        !c.is_ascii() && !c.is_whitespace() && !is_unicode_quote(c)
    } else if dialect.has(Feature::LettersOutsideAsciiInNames) {
        is_letter_outside_ascii(dialect, c)
    } else {
        is_cased_letter_outside_ascii(c)
    }
}

pub(crate) fn is_variable_char(dialect: Dialect, c: char) -> bool {
    is_variable_start_char(dialect, c) || c.is_ascii_digit()
}

pub(crate) fn is_special_variable_char(c: char) -> bool {
    "*@#?-$!".contains(c)
}

/// `isVariableName`, with the names of POSIX only: `[a-zA-Z_][a-zA-Z0-9_]*`.
pub(crate) fn is_posix_name(s: &str) -> bool {
    s.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
        && s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// `isVariableName`.
pub(crate) fn is_variable_name(dialect: Dialect, s: &str) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(|x| {
        is_variable_start_char(dialect, x) && it.all(|c| is_variable_char(dialect, c))
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::is_variable_name;
    use crate::shells::dialect::Dialect;

    #[test]
    fn prop_isVariableName1() {
        assert!(is_variable_name(Dialect::Bash, "_fo123"));
    }

    #[test]
    fn prop_isVariableName2() {
        assert!(!is_variable_name(Dialect::Bash, "4"));
    }

    #[test]
    fn prop_isVariableName3() {
        assert!(!is_variable_name(Dialect::Bash, "test: "));
    }
}
