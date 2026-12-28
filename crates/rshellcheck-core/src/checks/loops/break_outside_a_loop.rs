//! `break` and `continue` outside a loop.
//!
//! SC2104, SC2105, SC2106

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::places::is_function;
use crate::facts::places::lead_type;
use crate::facts::variables::Scope;
use crate::script::commands::get_command_name;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_loop_keyword_scope(params: &Parameters, t: &Token, out: &mut Out) {
    let Some(name) = get_command_name(t) else {
        return;
    };
    if name != "continue" && name != "break" {
        return;
    }
    let full_path = get_path(params, t);
    // relevant = isLoop || isFunction || subshellType isJust
    let path: Vec<&Token> = full_path
        .iter()
        .filter(|x| is_loop(x) || is_function(x) || subshell_type(params, x).is_some())
        .collect();

    if path.iter().any(|x| is_loop(x)) {
        // map subshellType (filter (not . isFunction) path); if head is Just -> 2106
        let filtered: Vec<&&Token> = path.iter().filter(|x| !is_function(x)).collect();
        if let Some(first) = filtered.first()
            && let Some(str) = subshell_type(params, first)
        {
            warn(
                out,
                t.id(),
                2106,
                &format!("This only exits the subshell caused by the {str}."),
            );
        }
    } else {
        match path.first() {
            Some(h) if is_function(h) => {
                err(
                    out,
                    t.id(),
                    2104,
                    &format!("In functions, use return instead of {name}."),
                );
            }
            _ => {
                err(
                    out,
                    t.id(),
                    2105,
                    &format!("{name} is only valid in loops."),
                );
            }
        }
    }
}

fn is_loop(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_WhileExpression { .. }
            | InnerToken::T_UntilExpression { .. }
            | InnerToken::T_ForIn { .. }
            | InnerToken::T_ForArithmetic { .. }
            | InnerToken::T_SelectIn { .. }
    )
}

/// The kind of subshell that `t` runs in.
fn subshell_type(params: &Parameters, t: &Token) -> Option<String> {
    match lead_type(|| params.parent(t), &params.last_commands, t) {
        Scope::SubshellScope(kind) => Some(kind),
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_loop_keyword_scope;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkLoopKeywordScope1() {
        assert!(emits(check_loop_keyword_scope, "continue 2"));
    }

    #[test]
    fn prop_checkLoopKeywordScope2() {
        assert!(emits(
            check_loop_keyword_scope,
            "for f; do ( break; ); done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope3() {
        assert!(emits(
            check_loop_keyword_scope,
            "if true; then continue; fi"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope4() {
        assert!(!emits(
            check_loop_keyword_scope,
            "while true; do break; done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope5() {
        assert!(emits(check_loop_keyword_scope, "if true; then break; fi"));
    }

    #[test]
    fn prop_checkLoopKeywordScope6() {
        assert!(emits(
            check_loop_keyword_scope,
            "while true; do true | { break; }; done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope7() {
        assert!(!emits(
            check_loop_keyword_scope,
            "#!/bin/ksh\nwhile true; do true | { break; }; done"
        ));
    }

    #[test]
    fn prop_lks_break_toplevel() {
        assert!(emits_code(check_loop_keyword_scope, "break", 2105));
    }

    #[test]
    fn prop_lks_continue_toplevel() {
        assert!(emits_code(check_loop_keyword_scope, "continue", 2105));
    }

    #[test]
    fn prop_lks_in_function() {
        assert!(emits_code(
            check_loop_keyword_scope,
            "foo() { break; }",
            2104
        ));
    }

    #[test]
    fn prop_lks_subshell_in_loop() {
        assert!(emits_code(
            check_loop_keyword_scope,
            "while true; do ( break ); done",
            2106
        ));
    }
}
