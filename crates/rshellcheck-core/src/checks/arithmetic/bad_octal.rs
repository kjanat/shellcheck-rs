//! A number that starts with 0, which the shell reads as octal.
//!
//! SC2080

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::context::Parameters;
use crate::regex_lib::mk_regex;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_arithmetic_bad_octal(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Expansion(_) = &*t.inner
        && let Some(str) = get_literal_string(t)
        && octal_re_match(&str)
    {
        err(
            out,
            t.id(),
            2080,
            "Numbers with leading 0 are considered octal.",
        );
    }
}

/// `mkRegex "^0[0-7]*[8-9]"` (unanchored `matches`, i.e. `find`).
fn octal_re_match(s: &str) -> bool {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| mk_regex(r"^0[0-7]*[8-9]"));
    re.is_match(s)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_arithmetic_bad_octal;
    use crate::test_support::emits;

    #[test]
    fn prop_checkArithmeticBadOctal1() {
        assert!(emits(check_arithmetic_bad_octal, "(( 0192 ))"));
    }

    #[test]
    fn prop_checkArithmeticBadOctal2() {
        assert!(!(emits(check_arithmetic_bad_octal, "(( 0x192 ))")));
    }

    #[test]
    fn prop_checkArithmeticBadOctal3() {
        assert!(!(emits(check_arithmetic_bad_octal, "(( 1 ^ 0777 ))")));
    }
}
