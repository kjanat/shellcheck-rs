//! A part of a word that falls outside its quotes.
//!
//! SC2026, SC2027, SC2140

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// The full checkInexplicablyUnquoted (emits 2026, 2027, 2140).
pub fn check_inexplicably_unquoted(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(tokens) = &*t.inner {
        for start in 0..tokens.len() {
            iu_check(params, &tokens[start..], out);
        }
    }
}

fn iu_quotes_single_thing(parts: &[Token]) -> bool {
    parts.len() == 1
        && matches!(
            &*parts[0].inner,
            InnerToken::T_DollarExpansion(_)
                | InnerToken::T_DollarBraced { .. }
                | InnerToken::T_Backticked(_)
        )
}

/// `isSpecial` over a getPath-list (path[0] is the trapped token).
fn iu_is_special(mut path: &[Token]) -> bool {
    while let Some(first) = path.first() {
        match &*first.inner {
            InnerToken::T_Redirecting { .. } => return false,
            InnerToken::T_DollarBraced { .. } => return true,
            _ => {
                // (a:(TC_Binary _ _ "=~" lhs rhs):rest) -> getId a == getId rhs
                if path.len() >= 2
                    && let InnerToken::TC_Binary { op, rhs, .. } = &*path[1].inner
                    && op == "=~"
                {
                    return first.id() == rhs.id();
                }
                path = &path[1..];
            }
        }
    }
    false
}

fn iu_check(params: &Parameters, window: &[Token], out: &mut Out) {
    // check (T_SingleQuoted _ _ : T_Literal id str : _)
    if window.len() >= 2
        && let InnerToken::T_SingleQuoted(_) = &*window[0].inner
        && let InnerToken::T_Literal(str) = &*window[1].inner
    {
        if !str.is_empty() && str.chars().all(char::is_alphanumeric) {
            info(
                out,
                window[1].id(),
                2026,
                "This word is outside of quotes. Did you intend to 'nest '\"'single quotes'\"' instead'? ",
            );
        }
        return;
    }
    // check (T_DoubleQuoted _ a : trapped : T_DoubleQuoted _ b : _)
    if window.len() >= 3 {
        let (a, trapped, b) = (&window[0], &window[1], &window[2]);
        if let (InnerToken::T_DoubleQuoted(a_parts), InnerToken::T_DoubleQuoted(b_parts)) =
            (&*a.inner, &*b.inner)
        {
            match &*trapped.inner {
                InnerToken::T_DollarExpansion(_) | InnerToken::T_DollarBraced { .. } => {
                    warn(
                        out,
                        trapped.id(),
                        2027,
                        "The surrounding quotes actually unquote this. Remove or escape them.",
                    );
                }
                InnerToken::T_Literal(s) => {
                    let single = iu_quotes_single_thing(a_parts) && iu_quotes_single_thing(b_parts);
                    let is_sep = s == "=" || s == ":" || s == "/";
                    let path = get_path(params, trapped);
                    if !(single || is_sep || iu_is_special(&path)) {
                        warn(
                            out,
                            trapped.id(),
                            2140,
                            "Word is of the form \"A\"B\"C\" (B indicated). Did you mean \"ABC\" or \"A\\\"B\\\"C\"?",
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_inexplicably_unquoted;
    use crate::test_support::emits;

    #[test]
    fn prop_checkInexplicablyUnquoted1() {
        assert!(emits(check_inexplicably_unquoted, "echo 'var='value';'"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted2() {
        assert!(!emits(check_inexplicably_unquoted, "'foo'*"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted3() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "wget --user-agent='something'"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted4() {
        assert!(emits(
            check_inexplicably_unquoted,
            "echo \"VALUES (\"id\")\""
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted5() {
        assert!(!emits(check_inexplicably_unquoted, "\"$dir\"/\"$file\""));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted6() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "\"$dir\"some_stuff\"$file\""
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted7() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "${dir/\"foo\"/\"bar\"}"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted8() {
        assert!(!emits(check_inexplicably_unquoted, "  'foo'\\\n  'bar'"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted9() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "[[ $x =~ \"foo\"(\"bar\"|\"baz\") ]]"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted10() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "cmd ${x+--name=\"$x\" --output=\"$x.out\"}"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted11() {
        assert!(!emits(check_inexplicably_unquoted, "echo \"foo\"/\"bar\""));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted12() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "declare \"foo\"=\"bar\""
        ));
    }
}
