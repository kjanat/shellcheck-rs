//! `2>&1 > file`, in the wrong order.
//!
//! SC2069

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_stderr_redirect(params: &Parameters, redir: &Token, out: &mut Out) {
    let InnerToken::T_Redirecting { redirs, .. } = &*redir.inner else {
        return;
    };
    if redirs.len() != 2 {
        return;
    }
    // First: T_FdRedirect id "2" (T_IoDuplicate _ (T_GREATAND _) "1")
    let first_id = match &*redirs[0].inner {
        InnerToken::T_FdRedirect { fd, target } if fd == "2" => {
            match &*target.inner {
                InnerToken::T_IoDuplicate { op, num } if num == "1" => {
                    if !matches!(&*op.inner, InnerToken::T_GREATAND) {
                        return;
                    }
                }
                _ => return,
            }
            redirs[0].id()
        }
        _ => return,
    };
    // Second: T_FdRedirect _ _ (T_IoFile _ op _) where op is > or >>
    match &*redirs[1].inner {
        InnerToken::T_FdRedirect { target, .. } => match &*target.inner {
            InnerToken::T_IoFile { op, .. } => {
                if !matches!(&*op.inner, InnerToken::T_Greater | InnerToken::T_DGREAT) {
                    return;
                }
            }
            _ => return,
        },
        _ => return,
    }

    if !is_captured(params, redir) {
        warn(
            out,
            first_id,
            2069,
            "To redirect stdout+stderr, 2>&1 must be last (or use '{ cmd > file; } 2>&1' to clarify).",
        );
    }
}

/// `isParentOf parentMap ancestor child`: is `ancestor` on the path from `child`
/// to the root?
fn is_parent_of(params: &Parameters, ancestor: &Token, child: &Token) -> bool {
    let mut cur = Some(child);
    while let Some(node) = cur {
        if node.id() == ancestor.id() {
            return true;
        }
        cur = params.parent(node);
    }
    false
}

/// `isCaptured`: any `usesOutput` on the path from `redir` to root.
fn is_captured(params: &Parameters, redir: &Token) -> bool {
    let mut cur = Some(redir);
    while let Some(node) = cur {
        let uses = match &*node.inner {
            InnerToken::T_Pipeline { commands, .. } => {
                commands.len() > 1
                    && !commands
                        .last()
                        .is_some_and(|last| is_parent_of(params, last, redir))
            }
            InnerToken::T_ProcSub { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_) => true,
            _ => false,
        };
        if uses {
            return true;
        }
        cur = params.parent(node);
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_stderr_redirect;
    use crate::test_support::emits;

    #[test]
    fn prop_checkStderrRedirect() {
        assert!(emits(check_stderr_redirect, "test 2>&1 > cow"));
    }

    #[test]
    fn prop_checkStderrRedirect2() {
        assert!(!emits(check_stderr_redirect, "test > cow 2>&1"));
    }

    #[test]
    fn prop_checkStderrRedirect3() {
        assert!(!emits(
            check_stderr_redirect,
            "test 2>&1 > file | grep stderr"
        ));
    }

    #[test]
    fn prop_checkStderrRedirect4() {
        assert!(!emits(check_stderr_redirect, "errors=$(test 2>&1 > file)"));
    }

    #[test]
    fn prop_checkStderrRedirect5() {
        assert!(!emits(check_stderr_redirect, "read < <(test 2>&1 > file)"));
    }

    #[test]
    fn prop_checkStderrRedirect6() {
        assert!(emits(check_stderr_redirect, "foo | bar 2>&1 > /dev/null"));
    }

    #[test]
    fn prop_checkStderrRedirect7() {
        assert!(!emits(check_stderr_redirect, "{ cmd > file; } 2>&1"));
    }
}
