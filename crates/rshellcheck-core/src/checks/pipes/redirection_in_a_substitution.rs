//! `$(command > file)`, which gives no text.
//!
//! SC2327, SC2328

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::redirections::redirection_of_the_output;
use crate::script::literals::get_literal_string;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_expansion_with_redirection(_params: &Parameters, t: &Token, out: &mut Out) {
    let (InnerToken::T_DollarExpansion(list)
    | InnerToken::T_Backticked(list)
    | InnerToken::T_DollarBraceCommandExpansion { list, .. }) = &*t.inner
    else {
        return;
    };
    if list.len() == 1 {
        ewr_check(t.id(), &list[0], out);
    }
}

fn ewr_check(capture_id: Id, pipe: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*pipe.inner else {
        return;
    };
    let Some(redirection) = commands.last().and_then(redirection_of_the_output) else {
        return;
    };
    warn(
        out,
        capture_id,
        2327,
        "This command substitution will be empty because the command's output gets redirected away.",
    );
    let msg = if discards_the_output(redirection) {
        "This redirection takes output away from the command substitution."
    } else {
        "This redirection takes output away from the command substitution (use tee to duplicate)."
    };
    err(out, redirection.id(), 2328, msg);
}

fn discards_the_output(redirection: &Token) -> bool {
    matches!(&*redirection.inner, InnerToken::T_FdRedirect { target, .. }
        if matches!(&*target.inner, InnerToken::T_IoFile { file, .. }
            if get_literal_string(file).as_deref() == Some("/dev/null")))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_expansion_with_redirection;
    use crate::test_support::emits;

    #[test]
    fn prop_checkExpansionWithRedirection1() {
        assert!(emits(check_expansion_with_redirection, "var=$(foo > bar)"));
    }

    #[test]
    fn prop_checkExpansionWithRedirection2() {
        assert!(emits(check_expansion_with_redirection, "var=`foo 1> bar`"));
    }

    #[test]
    fn prop_checkExpansionWithRedirection3() {
        assert!(emits(
            check_expansion_with_redirection,
            "var=${ foo >> bar; }"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection4() {
        assert!(emits(
            check_expansion_with_redirection,
            "var=$(foo | bar > baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection5() {
        assert!(!emits(
            check_expansion_with_redirection,
            "stderr=$(foo 2>&1 > /dev/null)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection6() {
        assert!(!emits(
            check_expansion_with_redirection,
            "var=$(foo; bar > baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection7() {
        assert!(!emits(
            check_expansion_with_redirection,
            "var=$(foo > bar; baz)"
        ));
    }

    #[test]
    fn prop_checkExpansionWithRedirection8() {
        assert!(!emits(check_expansion_with_redirection, "var=$(cat <&3)"));
    }
}
