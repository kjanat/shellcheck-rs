//! Commas between the elements of an array.
//!
//! SC2054

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_commarrays(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Array(l) = &*t.inner
        && l.iter().any(|e| commarray_literal(e).contains(','))
    {
        warn(
            out,
            t.id(),
            2054,
            "Use spaces, not commas, to separate array elements.",
        );
    }
}

fn commarray_literal(t: &Token) -> String {
    use InnerToken::T_IndexedElement;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    let mut out = String::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_IndexedElement { value, .. } => pending.push(value),
            T_NormalWord(l) => pending.extend(l.iter().rev()),
            T_Literal(s) => out.push_str(s),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_commarrays;
    use crate::test_support::emits;

    #[test]
    fn prop_checkCommarrays1() {
        assert!(emits(check_commarrays, "a=(1, 2)"));
    }

    #[test]
    fn prop_checkCommarrays2() {
        assert!(emits(check_commarrays, "a+=(1,2,3)"));
    }

    #[test]
    fn prop_checkCommarrays3() {
        assert!(!emits(check_commarrays, "cow=(1 \"foo,bar\" 3)"));
    }

    #[test]
    fn prop_checkCommarrays4() {
        assert!(!emits(check_commarrays, "cow=('one,' 'two')"));
    }

    #[test]
    fn prop_checkCommarrays5() {
        assert!(emits(check_commarrays, "a=([a]=b, [c]=d)"));
    }

    #[test]
    fn prop_checkCommarrays6() {
        assert!(emits(check_commarrays, "a=([a]=b,[c]=d,[e]=f)"));
    }

    #[test]
    fn prop_checkCommarrays7() {
        assert!(emits(check_commarrays, "a=(1,2)"));
    }
}
