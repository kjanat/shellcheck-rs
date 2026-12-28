//! A redirection between two pipes without a command.
//!
//! SC2188, SC2189

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_redirected_nowhere(params: &Parameters, token: &Token, out: &mut Out) {
    if let InnerToken::T_Pipeline { commands, .. } = &*token.inner {
        if commands.len() == 1 {
            if let Some(redir) = rn_get_dangling_redirect(&commands[0])
                && !rn_is_in_expansion(params, token)
            {
                warn(
                    out,
                    redir.id(),
                    2188,
                    "This redirection doesn't have a command. Move to its command (or use 'true' as no-op).",
                );
            }
        } else {
            for x in commands {
                if let Some(redir) = rn_get_dangling_redirect(x) {
                    err(
                        out,
                        redir.id(),
                        2189,
                        "You can't have | between this redirection and the command it should apply to.",
                    );
                }
            }
        }
    }
}

fn rn_get_dangling_redirect(token: &Token) -> Option<&Token> {
    if let InnerToken::T_Redirecting { redirs, cmd } = &*token.inner
        && let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner
        && assignments.is_empty()
        && words.is_empty()
    {
        return redirs.first();
    }
    None
}

fn rn_is_in_expansion(params: &Parameters, t: &Token) -> bool {
    let mut t = t.clone();
    loop {
        let path = get_path(params, &t);
        // NE.tail: ancestors only.
        let Some(parent) = path.get(1) else {
            return false;
        };
        match &*parent.inner {
            InnerToken::T_DollarExpansion(l) | InnerToken::T_Backticked(l) if l.len() == 1 => {
                return true;
            }
            InnerToken::T_Annotation { .. } => t = parent.clone(),
            _ => return false,
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_redirected_nowhere;
    use crate::test_support::emits;

    #[test]
    fn prop_checkRedirectedNowhere1() {
        assert!(emits(check_redirected_nowhere, "> file"));
    }

    #[test]
    fn prop_checkRedirectedNowhere2() {
        assert!(emits(check_redirected_nowhere, "> file | grep foo"));
    }

    #[test]
    fn prop_checkRedirectedNowhere3() {
        assert!(emits(check_redirected_nowhere, "grep foo | > bar"));
    }

    #[test]
    fn prop_checkRedirectedNowhere4() {
        assert!(!emits(check_redirected_nowhere, "grep foo > bar"));
    }

    #[test]
    fn prop_checkRedirectedNowhere5() {
        assert!(!emits(check_redirected_nowhere, "foo | grep bar > baz"));
    }

    #[test]
    fn prop_checkRedirectedNowhere6() {
        assert!(!emits(
            check_redirected_nowhere,
            "var=$(value) 2> /dev/null"
        ));
    }

    #[test]
    fn prop_checkRedirectedNowhere7() {
        assert!(!emits(check_redirected_nowhere, "var=$(< file)"));
    }

    #[test]
    fn prop_checkRedirectedNowhere8() {
        assert!(!emits(check_redirected_nowhere, "var=`< file`"));
    }
}
