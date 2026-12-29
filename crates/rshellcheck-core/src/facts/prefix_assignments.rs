//! Assignments in front of a command, as `x=1` in `x=1 command $x`.

use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_reference;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Each of them whose variable the same command expands, with that expansion. The shell expands it
/// before it assigns.
///
/// This is one walk over the whole tree. A stack holds the open commands with words, and its top is
/// the nearest one around each `${..}`. Upstream climbs the parent map from every expansion instead.
pub fn assignments_that_come_too_late(params: &Parameters, root: &Token) -> Vec<(Id, Id)> {
    let mut found = Vec::new();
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
                let sets_it = |v: &&Token| {
                    matches!(&*v.inner, InnerToken::T_Assignment { var, indices, .. }
                        if indices.is_empty() && *var == name && v.id() != under)
                };
                found.extend(assignments.iter().filter(sets_it).map(|v| (v.id(), t.id())));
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
    found
}
