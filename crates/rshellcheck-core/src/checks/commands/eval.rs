//! `eval` with an array.
//!
//! SC2293, SC2294

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::facts::expansions::get_braced_modifier;
use crate::script::commands::arguments;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_array_expansion;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_eval_array() -> CommandCheck {
    CommandCheck::new(Exactly("eval"), |params, te, out| {
        for arg in arguments(te) {
            for part in get_word_parts(arg) {
                if is_array_expansion(part) {
                    if eval_is_escaped(params.dialect, part) {
                        style(
                            out,
                            part.id(),
                            2293,
                            "When eval'ing @Q-quoted words, use * rather than @ as the index.",
                        );
                    } else {
                        warn(
                            out,
                            part.id(),
                            2294,
                            "eval negates the benefit of arrays. Drop eval to preserve whitespace/symbols (or eval as string).",
                        );
                    }
                }
            }
        }
    })
}

fn eval_is_escaped(dialect: Dialect, q: &Token) -> bool {
    match &*q.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            get_braced_modifier(dialect, &oversimplify_concat(op)).contains('Q')
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_eval_array;
    use crate::test_support::emits;

    #[test]
    fn prop_checkEvalArray1() {
        assert!(emits(check_eval_array(), "eval $@"));
    }

    #[test]
    fn prop_checkEvalArray2() {
        assert!(emits(check_eval_array(), "eval \"${args[@]}\""));
    }

    #[test]
    fn prop_checkEvalArray3() {
        assert!(emits(check_eval_array(), "eval \"${args[@]@Q}\""));
    }

    #[test]
    fn prop_checkEvalArray4() {
        assert!(!emits(check_eval_array(), "eval \"${args[*]@Q}\""));
    }

    #[test]
    fn prop_checkEvalArray5() {
        assert!(!emits(check_eval_array(), "eval \"$*\""));
    }
}
