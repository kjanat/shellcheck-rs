//! What can be the name of a variable.
use crate::shells::dialect::Dialect;

// ASTLib helpers ported locally (CFG.hs relies on these)

/// `isVariableStartChar`, and each letter outside ASCII that the parser takes in a name for the
/// dialect.
pub(crate) fn is_variable_start_char(dialect: Dialect, c: char) -> bool {
    c == '_'
        || c.is_ascii_alphabetic()
        || !c.is_ascii()
            && dialect.takes_letters_outside_ascii_in_names()
            && dialect.is_letter_outside_ascii(c)
}

pub(crate) fn is_variable_char(dialect: Dialect, c: char) -> bool {
    is_variable_start_char(dialect, c) || c.is_ascii_digit()
}

pub(crate) fn is_special_variable_char(c: char) -> bool {
    "*@#?-$!".contains(c)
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
