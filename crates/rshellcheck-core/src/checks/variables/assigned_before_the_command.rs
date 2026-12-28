//! `x=1 command $x`, where `$x` still has the old value.
//!
//! SC2097, SC2098

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_reference;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkPrefixAssignmentReference`, as one walk over the whole tree. A
/// stack holds the open commands with words, and its top is the nearest one
/// around each `${..}`. Upstream climbs the parent map from every expansion
/// instead.
pub fn check_prefix_assignment_reference(params: &Parameters, root: &Token, out: &mut Out) {
    // `path` holds the open tokens from the root down. `commands` holds the
    // positions in `path` of the commands with words.
    let open = std::cell::RefCell::new((Vec::<&Token>::new(), Vec::<usize>::new()));
    root.visit_stack(
        &mut |t| {
            let (path, commands) = &mut *open.borrow_mut();
            // Stop at the nearest command with words, even if it has no prefix
            // assignments.
            if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
                && let Some(&at) = commands.last()
                && let InnerToken::T_SimpleCommand { assignments, .. } = &*path[at].inner
                && !assignments.is_empty()
            {
                let name = get_braced_reference(params.dialect, &oversimplify_concat(op));
                // Upstream asks whether an assignment lies on the path from the
                // expansion to the root. Only the child of the command that the
                // walk came down through can lie on that path.
                let under = path.get(at + 1).map_or_else(|| t.id(), |c| c.id());
                for v in assignments {
                    par_check_var(v, &name, under, t.id(), out);
                }
            }
            if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
                && !words.is_empty()
            {
                commands.push(path.len());
            }
            path.push(t);
        },
        &mut |_| {
            let (path, commands) = &mut *open.borrow_mut();
            path.pop();
            if commands.last() == Some(&path.len()) {
                commands.pop();
            }
        },
    );
}

/// `checkVar`, for an expansion under the command's child `under`.
fn par_check_var(v: &Token, name: &str, under: Id, expansion_id: Id, out: &mut Out) {
    if let InnerToken::T_Assignment { var, indices, .. } = &*v.inner
        && indices.is_empty()
        && var == name
        && v.id() != under
    {
        warn(
            out,
            v.id(),
            2097,
            "This assignment is only seen by the forked process.",
        );
        warn(
            out,
            expansion_id,
            2098,
            "This expansion will not see the mentioned assignment.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_prefix_assignment_reference;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkPrefixAssign1() {
        assert!(tree_emits(
            check_prefix_assignment_reference,
            "var=foo echo $var"
        ));
    }

    #[test]
    fn prop_checkPrefixAssign2() {
        assert!(!tree_emits(
            check_prefix_assignment_reference,
            "var=$(echo $var) cmd"
        ));
    }
}
