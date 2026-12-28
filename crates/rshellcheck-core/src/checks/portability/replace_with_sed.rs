//! `echo | sed`, where the shell can replace the text itself.
//!
//! SC2001, SC3060

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// The shells with `${variable//search/replace}`. For `sh` there is nothing to suggest.
pub fn check_echo_sed() -> ForShell {
    ForShell::new(|shell| shell != Dialect::Sh && !shell.lacks(3060), echo_sed)
}

fn echo_sed(_params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Redirecting { redirs, cmd } => {
            if redirs.iter().any(redirect_here_string) {
                let rcmd = crate::facts::words::oversimplify(cmd);
                check_sed(t.id(), &rcmd, out);
            }
        }
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 2 => {
            let acmd = crate::facts::words::oversimplify(&commands[0]);
            if acmd == ["echo", "${VAR}"] {
                let bcmd = crate::facts::words::oversimplify(&commands[1]);
                check_sed(t.id(), &bcmd, out);
            }
        }
        _ => {}
    }
}

fn redirect_here_string(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_FdRedirect { target, .. } if matches!(&*target.inner, InnerToken::T_HereString(_)))
}

fn check_sed(id: Id, cmd: &[String], out: &mut Out) {
    let v = match cmd {
        [a, v] if a == "sed" => Some(v),
        [a, b, v] if a == "sed" && b == "-e" => Some(v),
        _ => None,
    };
    if let Some(v) = v
        && is_simple_sed(v)
    {
        style(
            out,
            id,
            2001,
            "See if you can use ${variable//search/replace} instead.",
        );
    }
}

/// Port of `isSimpleSed`: matches `^s(.)([^\n]*)g?$` and requires exactly two
/// occurrences of the delimiter in the tail. A script over several lines is a simple one with one
/// command, among empty lines and comments.
fn is_simple_sed(s: &str) -> bool {
    let lines = s.split('\n').map(str::trim_start);
    let mut commands = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    let (Some(command), None) = (commands.next(), commands.next()) else {
        return false;
    };
    let chars: Vec<char> = command.chars().collect();
    if chars.len() < 2 || chars[0] != 's' {
        return false;
    }
    let delim = chars[1];
    chars[2..].iter().filter(|&&c| c == delim).count() == 2
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::echo_sed;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkEchoSed1() {
        assert!(emits_code(
            echo_sed,
            "FOO=$(echo \"$cow\" | sed 's/foo/bar/g')",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed1b() {
        assert!(emits_code(
            echo_sed,
            "FOO=$(sed 's/foo/bar/g' <<< \"$cow\")",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed2() {
        assert!(emits_code(
            echo_sed,
            "rm $(echo $cow | sed -e 's,foo,bar,')",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed2b() {
        assert!(emits_code(
            echo_sed,
            "rm $(sed -e 's,foo,bar,' <<< $cow)",
            2001
        ));
    }
}
