//! A pipeline that reads the file that it writes.
//!
//! SC2094

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::places::get_closest_command;
use crate::facts::words::is_assignment;
use crate::script::commands::get_command_basename;
use crate::script::literals::oversimplify;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_redirect_to_same(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands: list, .. } = &*t.inner else {
        return;
    };
    // getAllRedirs: files targeted by > < >> across all pipeline stages.
    let mut all_redirs: Vec<&Token> = vec![];
    for cmd in list {
        if let InnerToken::T_Redirecting { redirs, .. } = &*cmd.inner {
            for r in redirs {
                if let InnerToken::T_FdRedirect { target, .. } = &*r.inner
                    && let InnerToken::T_IoFile { op, file } = &*target.inner
                    && matches!(
                        &*op.inner,
                        InnerToken::T_Greater | InnerToken::T_Less | InnerToken::T_DGREAT
                    )
                {
                    all_redirs.push(file);
                }
            }
        }
    }
    if all_redirs.is_empty() {
        return;
    }
    for stage in list {
        let mut nodes: Vec<&Token> = vec![];
        all_nodes(stage, &mut nodes);
        for redir_file in &all_redirs {
            for node in &nodes {
                check_occurrences(params, redir_file, node, out);
            }
        }
    }
}

/// Pre-order traversal of every node in `t`'s subtree (`doAnalysis` order).
fn all_nodes<'a>(t: &'a Token, out: &mut Vec<&'a Token>) {
    let mut pending = vec![t];
    let mut children = Vec::new();
    while let Some(t) = pending.pop() {
        out.push(t);
        t.inner.for_each_child(|c| children.push(c));
        pending.extend(children.iter().rev());
        children.clear();
    }
}

fn check_occurrences(params: &Parameters, x: &Token, u: &Token, out: &mut Out) {
    // Both must be T_NormalWord.
    if !matches!(&*x.inner, InnerToken::T_NormalWord(_))
        || !matches!(&*u.inner, InnerToken::T_NormalWord(_))
    {
        return;
    }
    if x.id() == u.id() {
        return;
    }
    if x != u {
        return;
    }
    if is_input(params, x) && is_input(params, u) {
        return;
    }
    if is_output(params, x) && is_output(params, u) {
        return;
    }
    if special(x) {
        return;
    }
    if can_have_the_file_twice(params, x) || can_have_the_file_twice(params, u) {
        return;
    }
    if contains_assignment(params, u) {
        return;
    }
    // addComment (note newId=u), addComment (note exceptId=x)
    info(
        out,
        u.id(),
        2094,
        "Make sure not to read and write the same file in the same pipeline.",
    );
    info(
        out,
        x.id(),
        2094,
        "Make sure not to read and write the same file in the same pipeline.",
    );
}

fn parent_io_op<'a>(params: &'a Parameters, t: &'a Token) -> Option<&'a Token> {
    let parent = params.parent(t)?;
    if let InnerToken::T_IoFile { op, .. } = &*parent.inner {
        Some(op)
    } else {
        None
    }
}

fn is_input(params: &Parameters, t: &Token) -> bool {
    parent_io_op(params, t).is_some_and(|op| matches!(&*op.inner, InnerToken::T_Less))
}

fn is_output(params: &Parameters, t: &Token) -> bool {
    parent_io_op(params, t)
        .is_some_and(|op| matches!(&*op.inner, InnerToken::T_Greater | InnerToken::T_DGREAT))
}

fn special(t: &Token) -> bool {
    oversimplify(t).concat().starts_with("/dev/")
}

fn can_have_the_file_twice(params: &Parameters, arg: &Token) -> bool {
    get_closest_command(params, arg)
        .and_then(get_command_basename)
        .is_some_and(|name| matches!(name.as_str(), "echo" | "mapfile" | "printf" | "sponge"))
}

fn contains_assignment(params: &Parameters, arg: &Token) -> bool {
    get_closest_command(params, arg).is_some_and(is_assignment)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_redirect_to_same;
    use crate::test_support::emits;

    #[test]
    fn prop_checkRedirectToSame() {
        assert!(emits(check_redirect_to_same, "cat foo > foo"));
    }

    #[test]
    fn prop_checkRedirectToSame2() {
        assert!(emits(
            check_redirect_to_same,
            "cat lol | sed -e 's/a/b/g' > lol"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame3() {
        assert!(!emits(
            check_redirect_to_same,
            "cat lol | sed -e 's/a/b/g' > foo.bar && mv foo.bar lol"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame4() {
        assert!(!emits(check_redirect_to_same, "foo /dev/null > /dev/null"));
    }

    #[test]
    fn prop_checkRedirectToSame5() {
        assert!(!emits(check_redirect_to_same, "foo > bar 2> bar"));
    }

    #[test]
    fn prop_checkRedirectToSame6() {
        assert!(!emits(check_redirect_to_same, "echo foo > foo"));
    }

    #[test]
    fn prop_checkRedirectToSame7() {
        assert!(!emits(
            check_redirect_to_same,
            "sed 's/foo/bar/g' file | sponge file"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame8() {
        assert!(!emits(
            check_redirect_to_same,
            "while read -r line; do _=\"$fname\"; done <\"$fname\""
        ));
    }

    #[test]
    fn prop_checkRedirectToSame9() {
        assert!(!emits(
            check_redirect_to_same,
            "while read -r line; do cat < \"$fname\"; done <\"$fname\""
        ));
    }

    #[test]
    fn prop_checkRedirectToSame10() {
        assert!(!emits(check_redirect_to_same, "mapfile -t foo <foo"));
    }
}
