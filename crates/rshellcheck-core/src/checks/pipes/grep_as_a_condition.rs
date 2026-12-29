//! `[ "$(.. | grep ..)" ]`, where `grep -q` is enough.
//!
//! SC2143

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::commands::get_command_basename;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_should_use_grep_q(_params: &Parameters, t: &Token, out: &mut Out) {
    let (id, bool_, token) = match &*t.inner {
        InnerToken::TC_Nullary { token, .. } => (t.id(), true, token),
        InnerToken::TC_Unary { op, token, .. } if op == "-n" => (t.id(), true, token),
        InnerToken::TC_Unary { op, token, .. } if op == "-z" => (t.id(), false, token),
        _ => return,
    };
    if let Some(name) = get_final_grep(token) {
        let op = if bool_ { "-n" } else { "-z" };
        let flip = if bool_ { "" } else { "! " };
        style(
            out,
            id,
            2143,
            &format!("Use {flip}{name} -q instead of comparing output with [ {op} .. ]."),
        );
    }
}

const GREP_NAMES: &[&str] = &[
    "grep", "egrep", "fgrep", "bz3grep", "bzgrep", "xzgrep", "zgrep", "zipgrep", "zstdgrep",
];

fn get_pipeline(mut t: &Token) -> Option<Vec<Token>> {
    loop {
        t = match &*t.inner {
            InnerToken::T_NormalWord(l)
            | InnerToken::T_DoubleQuoted(l)
            | InnerToken::T_DollarExpansion(l)
                if l.len() == 1 =>
            {
                &l[0]
            }
            InnerToken::T_Pipeline { commands, .. } => return Some(commands.clone()),
            _ => return None,
        };
    }
}

fn get_final_grep(t: &Token) -> Option<String> {
    let cmds = get_pipeline(t)?;
    let name = get_command_basename(cmds.last()?)?;
    if GREP_NAMES.contains(&name.as_str()) {
        Some(name)
    } else {
        None
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_should_use_grep_q;
    use crate::test_support::emits;

    #[test]
    fn prop_checkGrepQ1() {
        assert!(emits(check_should_use_grep_q, "[[ $(foo | grep bar) ]]"));
    }

    #[test]
    fn prop_checkGrepQ2() {
        assert!(emits(check_should_use_grep_q, "[ -z $(fgrep lol) ]"));
    }

    #[test]
    fn prop_checkGrepQ3() {
        assert!(emits(
            check_should_use_grep_q,
            "[ -n \"$(foo | zgrep lol)\" ]"
        ));
    }

    #[test]
    fn prop_checkGrepQ4() {
        assert!(!emits(check_should_use_grep_q, "[ -z $(grep bar | cmd) ]"));
    }

    #[test]
    fn prop_checkGrepQ5() {
        assert!(!emits(check_should_use_grep_q, "rm $(ls | grep file)"));
    }

    #[test]
    fn prop_checkGrepQ6() {
        assert!(!emits(check_should_use_grep_q, "[[ -n $(pgrep foo) ]]"));
    }
}
