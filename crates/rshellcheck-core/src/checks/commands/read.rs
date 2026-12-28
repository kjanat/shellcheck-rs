//! `read` and `mapfile`: backslashes, and `$` before the name of the variable.
//!
//! SC2162, SC2229, SC2313

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_single_unmodified_braced_string;
use crate::script::commands::arguments;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command_token_or_this;
use crate::script::commands::get_gnu_opts;
use crate::script::commands::is_unqualified_command;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::names::is_variable_name;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::FLAGS_FOR_READ;

pub fn check_read_without_r(_params: &Parameters, t: &Token, out: &mut Out) {
    if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) {
        return;
    }
    if !is_unqualified_command(t, "read") {
        return;
    }
    let flags = get_all_flags(t);
    if flags.iter().any(|(_, f)| f == "r") {
        return;
    }
    // has_t0: getGnuOpts flagsForRead (arguments t) has "t" mapped to literal "0".
    let has_t0 = get_gnu_opts(FLAGS_FOR_READ, arguments(t))
        .and_then(|parsed| {
            parsed
                .iter()
                .find(|(name, _)| name == "t")
                .and_then(|(_, (_, arg))| get_literal_string(arg))
        })
        .as_deref()
        == Some("0");
    if has_t0 {
        return;
    }
    info(
        out,
        get_command_token_or_this(t).id(),
        2162,
        "read without -r will mangle backslashes.",
    );
}

pub fn check_read_expansions() -> CommandCheck {
    CommandCheck::new(Exactly("read"), |params, te, out| {
        let args = arguments(te);
        // getVars: the option values for positional arguments and `-a`.
        if let Some(opts) = get_gnu_opts(FLAGS_FOR_READ, args) {
            for (x, (_, y)) in &opts {
                if x.is_empty() || x == "a" {
                    // dollarWarning
                    if let Some(name) = get_single_unmodified_braced_string(params.dialect, y)
                        && is_variable_name(params.dialect, &name)
                    {
                        warn(
                            out,
                            y.id(),
                            2229,
                            &format!(
                                "This does not read '{name}'. Remove $/${{}} for that, or use ${{var?}} to quiet."
                            ),
                        );
                    }
                }
            }
        }
        // arrayWarning
        for word in args {
            if get_word_parts(word)
                .iter()
                .any(|p| read_is_unquoted_bracket(p))
            {
                warn(
                    out,
                    word.id(),
                    2313,
                    "Quote array indices to avoid them expanding as globs.",
                );
            }
        }
    })
}

fn read_is_unquoted_bracket(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Glob(s) if s.starts_with('['))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_read_expansions;
    use super::check_read_without_r;
    use crate::test_support::emits;

    #[test]
    fn prop_checkReadWithoutR1() {
        assert!(emits(check_read_without_r, "read -a foo"));
    }

    #[test]
    fn prop_checkReadWithoutR2() {
        assert!(!emits(check_read_without_r, "read -ar foo"));
    }

    #[test]
    fn prop_checkReadWithoutR3() {
        assert!(!emits(check_read_without_r, "read -t 0"));
    }

    #[test]
    fn prop_checkReadWithoutR4() {
        assert!(!emits(
            check_read_without_r,
            "read -t 0 && read --d '' -r bar"
        ));
    }

    #[test]
    fn prop_checkReadWithoutR5() {
        assert!(!emits(check_read_without_r, "read -t 0 foo < file.txt"));
    }

    #[test]
    fn prop_checkReadWithoutR6() {
        assert!(!emits(check_read_without_r, "read -u 3 -t 0"));
    }

    #[test]
    fn prop_checkReadExpansions1() {
        assert!(emits(check_read_expansions(), "read $var"));
    }

    #[test]
    fn prop_checkReadExpansions2() {
        assert!(emits(check_read_expansions(), "read -r $var"));
    }

    #[test]
    fn prop_checkReadExpansions3() {
        assert!(!emits(check_read_expansions(), "read -p $var"));
    }

    #[test]
    fn prop_checkReadExpansions4() {
        assert!(!emits(check_read_expansions(), "read -rd $delim name"));
    }

    #[test]
    fn prop_checkReadExpansions5() {
        assert!(emits(check_read_expansions(), "read \"$var\""));
    }

    #[test]
    fn prop_checkReadExpansions6() {
        assert!(emits(check_read_expansions(), "read -a $var"));
    }

    #[test]
    fn prop_checkReadExpansions7() {
        assert!(!emits(check_read_expansions(), "read $1"));
    }

    #[test]
    fn prop_checkReadExpansions8() {
        assert!(!emits(check_read_expansions(), "read ${var?}"));
    }

    #[test]
    fn prop_checkReadExpansions9() {
        assert!(emits(check_read_expansions(), "read arr[val]"));
    }
}
