//! `expr`: a better way to write it, and arguments that need quotes.
//!
//! SC2003, SC2304, SC2305, SC2306, SC2307, SC2308

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::facts::words::is_glob;
use crate::facts::words::will_split;
use crate::script::commands::arguments;
use crate::script::commands::get_command_token_or_this;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::literals::only_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_expr() -> CommandCheck {
    CommandCheck::new(Basename("expr"), |_params, te, out| {
        let args = arguments(te);

        let literal_args: Vec<String> = args.iter().filter_map(get_literal_string).collect();
        if literal_args
            .iter()
            .all(|x| !EXPR_EXCEPTIONS.contains(&x.as_str()))
        {
            style(
                out,
                get_command_token_or_this(te).id(),
                2003,
                "expr is antiquated. Consider rewriting this using $((..)), ${} or [[ ]].",
            );
        }

        match args {
            [lhs, op, rhs] => {
                expr_check_op(lhs, out);
                let wp = get_word_parts(op);
                if wp.len() == 1 {
                    match &*wp[0].inner {
                        InnerToken::T_Glob(g) if g == "*" => err(
                            out,
                            op.id(),
                            2304,
                            "* must be escaped to multiply: \\*. Modern $((x * y)) avoids this issue.",
                        ),
                        InnerToken::T_Literal(s) if s == ":" && is_glob(rhs) => {
                            warn(
                                out,
                                rhs.id(),
                                2305,
                                "Quote regex argument to expr to avoid it expanding as a glob.",
                            );
                        }
                        _ => {}
                    }
                }
            }
            [single] if !will_split(single) => {
                warn(
                    out,
                    single.id(),
                    2307,
                    "'expr' expects 3+ arguments but sees 1. Make sure each operator/operand is a separate argument, and escape <>&|.",
                );
            }
            [first, second]
                if only_literal_string(first) != "length"
                    && !(will_split(first) || will_split(second)) =>
            {
                expr_check_op(first, out);
                warn(
                    out,
                    te.id(),
                    2307,
                    "'expr' expects 3+ arguments, but sees 2. Make sure each operator/operand is a separate argument, and escape <>&|.",
                );
            }
            _ => {
                if let Some((first, rest)) = args.split_first() {
                    expr_check_op(first, out);
                    for r in rest {
                        if is_glob(r) {
                            warn(
                                out,
                                r.id(),
                                2306,
                                "Escape glob characters in arguments to expr to avoid pathname expansion.",
                            );
                        }
                    }
                }
            }
        }
    })
}

const EXPR_EXCEPTIONS: [&str; 9] = [
    ":", "<", ">", "<=", ">=", "match", "length", "substr", "index",
];

fn expr_check_op(side: &Token, out: &mut Out) {
    if let Some(s) = get_literal_string(side) {
        let msg = match s.as_str() {
            "match" => "'expr match' has unspecified results. Prefer 'expr str : regex'.",
            "length" => "'expr length' has unspecified results. Prefer ${#var}.",
            "substr" => "'expr substr' has unspecified results. Prefer 'cut' or ${var#???}.",
            "index" => {
                "'expr index' has unspecified results. Prefer x=${var%%[chars]*}; $((${#x}+1))."
            }
            _ => return,
        };
        info(out, side.id(), 2308, msg);
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_expr;
    use crate::test_support::emits;

    #[test]
    fn prop_checkExpr() {
        assert!(emits(check_expr(), "foo=$(expr 3 + 2)"));
    }

    #[test]
    fn prop_checkExpr2() {
        assert!(emits(check_expr(), "foo=`echo \\`expr 3 + 2\\``"));
    }

    #[test]
    fn prop_checkExpr3() {
        assert!(!emits(check_expr(), "foo=$(expr foo : regex)"));
    }

    #[test]
    fn prop_checkExpr4() {
        assert!(!emits(check_expr(), "foo=$(expr foo \\< regex)"));
    }

    #[test]
    fn prop_checkExpr5() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr match foo bar"
        ));
    }

    #[test]
    fn prop_checkExpr6() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr foo : fo*"
        ));
    }

    #[test]
    fn prop_checkExpr7() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr 5 -3"
        ));
    }

    #[test]
    fn prop_checkExpr8() {
        assert!(!emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr \"$@\""
        ));
    }

    #[test]
    fn prop_checkExpr9() {
        assert!(!emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr 5 $rest"
        ));
    }

    #[test]
    fn prop_checkExpr10() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr length \"$var\""
        ));
    }

    #[test]
    fn prop_checkExpr11() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr foo > bar"
        ));
    }

    #[test]
    fn prop_checkExpr12() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr 1 | 2"
        ));
    }

    #[test]
    fn prop_checkExpr13() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr 1 * 2"
        ));
    }

    #[test]
    fn prop_checkExpr14() {
        assert!(emits(
            check_expr(),
            "# shellcheck disable=SC2003\nexpr \"$x\" >=  \"$y\""
        ));
    }
}
