//! A variable that changes inside a redirection, where the change can get lost.
//!
//! SC2257

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::get_word_parts;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_modified_arithmetic_in_redirection(params: &Parameters, t: &Token, out: &mut Out) {
    if !params.dialect.has(Feature::RedirectionsExpandInTheChild) {
        return;
    }
    if let InnerToken::T_Redirecting { redirs, cmd } = &*t.inner {
        // T_SimpleCommand _ _ (_:_)
        let is_nonempty_simple = matches!(
            &*cmd.inner,
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty()
        );
        if is_nonempty_simple {
            for r in redirs {
                check_redir(r, out);
            }
        }
    }
}

fn check_redir(t: &Token, out: &mut Out) {
    if let InnerToken::T_FdRedirect { target, .. } = &*t.inner {
        match &*target.inner {
            InnerToken::T_IoFile { file, .. } => {
                for p in get_word_parts(file) {
                    check_arithmetic(p, out);
                }
            }
            InnerToken::T_HereString(word) => {
                for p in get_word_parts(word) {
                    check_arithmetic(p, out);
                }
            }
            InnerToken::T_HereDoc { body, .. } => {
                for p in body {
                    check_arithmetic(p, out);
                }
            }
            _ => {}
        }
    }
}

fn check_arithmetic(t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarArithmetic(x) = &*t.inner {
        check_modifying(x, out);
    }
}

fn check_modifying(t: &Token, out: &mut Out) {
    // The walk visits sequences, operands and branches from left to right.
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::TA_Sequence(list) => pending.extend(list.iter().rev()),
            InnerToken::TA_Unary { op, .. }
                if op == "|++" || op == "++|" || op == "|--" || op == "--|" =>
            {
                warn_2257(t.id(), out);
            }
            InnerToken::TA_Assignment { .. } => warn_2257(t.id(), out),
            InnerToken::TA_Binary { lhs, rhs, .. } => pending.extend([rhs, lhs]),
            InnerToken::TA_Trinary { cond, then, els } => pending.extend([els, then, cond]),
            _ => {}
        }
    }
}

fn warn_2257(id: Id, out: &mut Out) {
    warn(
        out,
        id,
        2257,
        "Arithmetic modifications in command redirections may be discarded. Do them separately.",
    );
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_modified_arithmetic_in_redirection;
    use crate::test_support::emits;

    #[test]
    fn prop_checkModifiedArithmeticInRedirection1() {
        assert!(emits(
            check_modified_arithmetic_in_redirection,
            "ls > $((i++))"
        ));
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection2() {
        assert!(emits(
            check_modified_arithmetic_in_redirection,
            "cat < \"foo$((i++)).txt\""
        ));
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection3() {
        assert!(
            !(emits(
                check_modified_arithmetic_in_redirection,
                "while true; do true; done > $((i++))"
            ))
        );
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection4() {
        assert!(emits(
            check_modified_arithmetic_in_redirection,
            "cat <<< $((i++))"
        ));
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection5() {
        assert!(emits(
            check_modified_arithmetic_in_redirection,
            "cat << foo\n$((i++))\nfoo\n"
        ));
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection6() {
        assert!(
            !(emits(
                check_modified_arithmetic_in_redirection,
                "#!/bin/dash\nls > $((i=i+1))"
            ))
        );
    }

    #[test]
    fn prop_checkModifiedArithmeticInRedirection7() {
        assert!(
            !(emits(
                check_modified_arithmetic_in_redirection,
                "#!/bin/busybox sh\ncat << foo\n$((i++))\nfoo\n"
            ))
        );
    }
}
