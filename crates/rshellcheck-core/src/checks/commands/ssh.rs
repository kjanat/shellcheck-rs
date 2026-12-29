//! `ssh`: text that expands on this side and not on the other.
//!
//! SC2029, SC2087

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_constant;
use crate::script::commands::arguments;
use crate::script::commands::is_command;
use crate::script::literals::e4m;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Quoted;
use crate::script::tree::Token;

pub fn check_ssh_here_doc(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Redirecting { redirs, cmd: _ } = &*t.inner
        && is_command(t, "ssh")
    {
        for r in redirs {
            sshd_check_here_doc(r, out);
        }
    }
}

fn sshd_check_here_doc(r: &Token, out: &mut Out) {
    if let InnerToken::T_FdRedirect { target, .. } = &*r.inner
        && let InnerToken::T_HereDoc {
            quoted,
            delim,
            body,
            ..
        } = &*target.inner
        && *quoted == Quoted::Unquoted
        && !body.iter().all(is_constant)
    {
        warn(
            out,
            target.id(),
            2087,
            &format!(
                "Quote '{}' to make here document expansions happen on the server side rather than on the client.",
                e4m(delim)
            ),
        );
    }
}

pub fn check_ssh_command_string() -> CommandCheck {
    CommandCheck::new(Basename("ssh"), |_params, te, out| {
        let args = arguments(te);
        if args.iter().any(ssh_is_option) {
            return;
        }
        // ([], hostport:r@(_:_))
        let [_hostport, .., last] = args else {
            return;
        };
        // checkArg (T_NormalWord _ [T_DoubleQuoted id parts])
        if let InnerToken::T_NormalWord(l) = &*last.inner
            && l.len() == 1
            && let InnerToken::T_DoubleQuoted(parts) = &*l[0].inner
            && let Some(x) = parts.iter().find(|p| !is_constant(p))
        {
            info(
                out,
                x.id(),
                2029,
                "Note that, unescaped, this expands on the client side.",
            );
        }
    })
}

fn ssh_is_option(x: &Token) -> bool {
    oversimplify_concat(x).starts_with('-')
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_ssh_command_string;
    use super::check_ssh_here_doc;
    use crate::test_support::emits;
    use crate::test_support::message_of;

    /// `e4m` escapes the delimiter that SC2087 quotes.
    #[test]
    fn sc2087_escapes_its_delimiter() {
        assert_eq!(
            message_of("ssh host <<E\u{b7}F\necho $x\nE\u{b7}F\n", 2087),
            "Quote 'E\\xB7F' to make here document expansions happen on the server side rather than on the client."
        );
    }

    #[test]
    fn prop_checkSshHereDoc1() {
        assert!(emits(
            check_ssh_here_doc,
            "ssh host << foo\necho $PATH\nfoo"
        ));
    }

    #[test]
    fn prop_checkSshHereDoc2() {
        assert!(!emits(
            check_ssh_here_doc,
            "ssh host << 'foo'\necho $PATH\nfoo"
        ));
    }

    #[test]
    fn prop_checkSshCmdStr1() {
        assert!(emits(check_ssh_command_string(), "ssh host \"echo $PS1\""));
    }

    #[test]
    fn prop_checkSshCmdStr2() {
        assert!(!emits(check_ssh_command_string(), "ssh host \"ls foo\""));
    }

    #[test]
    fn prop_checkSshCmdStr3() {
        assert!(!emits(check_ssh_command_string(), "ssh \"$host\""));
    }

    #[test]
    fn prop_checkSshCmdStr4() {
        assert!(!emits(check_ssh_command_string(), "ssh -i key \"$host\""));
    }
}
