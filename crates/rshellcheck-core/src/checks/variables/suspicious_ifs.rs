//! A backslash in `IFS`, which stays a backslash.
//!
//! SC2141

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_suspicious_ifs(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Assignment {
        var,
        indices,
        value,
        ..
    } = &*t.inner
    else {
        return;
    };
    if var != "IFS" || !indices.is_empty() {
        return;
    }
    let Some(v) = get_literal_string(value) else {
        return;
    };
    let has_dollar_single = params.dialect.has(Feature::AnsiCQuotes);
    let n = if has_dollar_single {
        "$'\\n'"
    } else {
        "'<literal linefeed here>'"
    };
    let tab = if has_dollar_single {
        "$'\\t'"
    } else {
        "\"$(printf '\\t')\""
    };
    let suggest = |out: &mut Out, r: &str| {
        warn(
            out,
            value.id(),
            2141,
            &format!("This backslash is literal. Did you mean IFS={r} ?"),
        );
    };
    let suggest2 = |out: &mut Out, desc: &str| {
        warn(
            out,
            value.id(),
            2141,
            &format!(
                "This IFS value contains {desc}. For tabs/linefeeds/escapes, use $'..', literal, or printf."
            ),
        );
    };
    match v.as_str() {
        "\\n" => suggest(out, n),
        "\\t" => suggest(out, tab),
        x if x.contains('\\') => suggest2(out, "a literal backslash"),
        x if x.contains('n') => suggest2(out, "the literal letter 'n'"),
        x if x.contains('t') => suggest2(out, "the literal letter 't'"),
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_suspicious_ifs;
    use crate::test_support::collect;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSuspiciousIFS1() {
        assert!(emits(check_suspicious_ifs, "IFS=\"\\n\""));
    }

    #[test]
    fn prop_checkSuspiciousIFS2() {
        assert!(!emits(check_suspicious_ifs, "IFS=$'\\t'"));
    }

    #[test]
    fn prop_checkSuspiciousIFS3() {
        assert!(emits(check_suspicious_ifs, "IFS=' \\t\\n'"));
    }

    #[test]
    fn an_escape_in_ifs_ends_before_the_first_character_that_is_no_digit() {
        for script in ["IFS=$'\\1n'", "IFS=$'\\x5n'"] {
            let comments = collect(check_suspicious_ifs, script);
            assert!(
                comments[0]
                    .comment
                    .message
                    .contains("the literal letter 'n'"),
                "{script}: {}",
                comments[0].comment.message
            );
        }
    }
}
