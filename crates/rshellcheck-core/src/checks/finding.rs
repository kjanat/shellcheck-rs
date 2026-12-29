//! A finding of a check, and the change that solves it.
use crate::facts::context::Parameters;
use crate::interface::Code;
use crate::interface::Comment;
use crate::interface::Fix;
use crate::interface::InsertionPoint;
use crate::interface::Position;
use crate::interface::Replacement;
use crate::interface::Severity;
use crate::interface::TokenComment;
use crate::script::tree::Id;

/// The end of a message that names the line of a token.
pub(crate) fn on_which_line(params: &Parameters, id: Id) -> String {
    params.token_positions.get(&id).map_or_else(
        || ".".to_string(),
        |(start, _)| format!(" on line {}.", start.line),
    )
}

/// `surroundWith`.
pub(crate) fn surround_with(params: &Parameters, id: Id, s: &str) -> Fix {
    fix_with(vec![
        replace_start(params, id, 0, s),
        replace_end(params, id, 0, s),
    ])
}

/// A check pushes `TokenComment`s into this sink via the emit helpers.
pub type Out = Vec<TokenComment>;

/// `makeComment`.
#[must_use]
pub fn make_comment(severity: Severity, id: Id, code: Code, note: &str) -> TokenComment {
    TokenComment {
        id,
        comment: Comment {
            severity,
            code,
            message: note.to_string(),
        },
        fix: None,
    }
}

/// `makeCommentWithFix`.
#[must_use]
pub fn make_comment_with_fix(
    severity: Severity,
    id: Id,
    code: Code,
    note: &str,
    fix: Fix,
) -> TokenComment {
    TokenComment {
        id,
        comment: Comment {
            severity,
            code,
            message: note.to_string(),
        },
        // "If fix is empty, pretend it wasn't there" -- a check that decides it
        // cannot suggest a rewrite passes `fixWith []`, and that must read as no
        // fix at all, not as a fix with nothing in it.
        fix: if fix.replacements.is_empty() {
            None
        } else {
            Some(fix)
        },
    }
}

/// `err`: emit a `ErrorC` comment.
pub fn err(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::ErrorC, id, code, note));
}

/// `warn`: emit a `WarningC` comment.
pub fn warn(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::WarningC, id, code, note));
}

/// `info`: emit a `InfoC` comment.
pub fn info(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::InfoC, id, code, note));
}

/// `style`: emit a `StyleC` comment.
pub fn style(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::StyleC, id, code, note));
}

/// `errWithFix`: emit a `ErrorC` comment with a fix.
pub fn err_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::ErrorC, id, code, note, fix));
}

/// `warnWithFix`: emit a `WarningC` comment with a fix.
pub fn warn_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(
        Severity::WarningC,
        id,
        code,
        note,
        fix,
    ));
}

/// `infoWithFix`: emit a `InfoC` comment with a fix.
pub fn info_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::InfoC, id, code, note, fix));
}

/// `styleWithFix`: emit a `StyleC` comment with a fix.
pub fn style_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::StyleC, id, code, note, fix));
}

/// Precedence = length of the parent path (getPath) from the token to the root,
/// counting the token itself. Higher precedence is applied first.
///
/// Each call climbs to the first ancestor with a known depth and records the
/// depth of every token it passed.
fn fix_depth(params: &Parameters, id: Id) -> i32 {
    let mut depths = params.fix_depths.borrow_mut();
    let mut chain = Vec::new();
    let mut cur = id;
    // A token without a parent entry has a path of length one, like the root.
    let mut depth = loop {
        if let Some(&known) = depths.get(&cur) {
            break known;
        }
        chain.push(cur);
        match params.parent_map.get(&cur) {
            Some(&up) => cur = up,
            None => break 0,
        }
    };
    while let Some(id) = chain.pop() {
        depth += 1;
        depths.insert(id, depth);
    }
    depth
}

/// `replaceStart id params n r`: replace `n` columns at the token's start.
#[must_use]
pub fn replace_start(params: &Parameters, id: Id, n: i64, r: &str) -> Replacement {
    let (start, _) = params.token_positions.get(&id).cloned().unwrap_or_default();
    let new_end = Position {
        column: start.column + n,
        ..start.clone()
    };
    Replacement {
        start,
        end: new_end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertAfter,
    }
}

/// `replaceEnd id params n r`: replace `n` columns at the token's end.
#[must_use]
pub fn replace_end(params: &Parameters, id: Id, n: i64, r: &str) -> Replacement {
    let (_, end) = params.token_positions.get(&id).cloned().unwrap_or_default();
    let new_start = Position {
        column: end.column - n,
        ..end.clone()
    };
    Replacement {
        start: new_start,
        end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertBefore,
    }
}

/// `replaceToken id params r`: replace the whole token span.
#[must_use]
pub fn replace_token(params: &Parameters, id: Id, r: &str) -> Replacement {
    let (start, end) = params.token_positions.get(&id).cloned().unwrap_or_default();
    Replacement {
        start,
        end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertBefore,
    }
}

/// `fixWith`.
#[must_use]
pub const fn fix_with(replacements: Vec<Replacement>) -> Fix {
    Fix { replacements }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::Out;
    use super::fix_depth;
    use crate::Dialect;
    use crate::checks::conditions::test_in_a_subshell::check_subshelled_tests;
    use crate::checks::quoting::unquoted_variable::check_spacefulness_cfg_impl;
    use crate::checks::variables::assigned_before_the_command::check_prefix_assignment_reference;
    use crate::checks::variables::assigned_in_a_subshell::check_subshell_assignment;
    use crate::checks::variables::unassigned::check_unassigned_references_impl;
    use crate::facts::context::Parameters;
    use crate::facts::context::get_path;
    use crate::facts::places::is_function;
    use crate::facts::subshells_with_tests::adds_nothing;
    use crate::facts::subshells_with_tests::holds_one_test;
    use crate::facts::subshells_with_tests::is_one_test;
    use crate::facts::subshells_with_tests::sets_something;
    use crate::script::tree::Id;
    use crate::script::tree::InnerToken;
    use crate::script::tree::Token;
    use crate::test_support::emits;
    use crate::test_support::params_for;
    use crate::test_support::tree_emits;

    // SC2216/2217/2259/2260/2261 checkPipeToNowhere

    // SC2233/2234/2235 checkSubshelledTests

    /// The per-subshell form of `checkSubshelledTests`, as upstream asks it.
    fn subshelled_tests_per_node(params: &Parameters) -> Vec<(Id, i64)> {
        fn is_test_structure(t: &Token) -> bool {
            match &*t.inner {
                InnerToken::T_Banged(w) => is_test_structure(w),
                InnerToken::T_AndIf { lhs, rhs } | InnerToken::T_OrIf { lhs, rhs } => {
                    is_test_structure(lhs) && is_test_structure(rhs)
                }
                InnerToken::T_Pipeline {
                    separators,
                    commands,
                } if separators.is_empty() && commands.len() == 1 => match &*commands[0].inner {
                    InnerToken::T_Redirecting { cmd, .. } => match &*cmd.inner {
                        InnerToken::T_BraceGroup(ts) | InnerToken::T_Subshell(ts) => {
                            ts.iter().all(is_test_structure)
                        }
                        _ => is_one_test(t),
                    },
                    _ => is_one_test(t),
                },
                _ => is_one_test(t),
            }
        }
        let mut found = Vec::new();
        params.root.visit_preorder(&mut |t| {
            let InnerToken::T_Subshell(list) = &*t.inner else {
                return;
            };
            let mut assigns = false;
            t.visit_preorder(&mut |n| assigns |= sets_something(Dialect::Bash, n));
            if !list.iter().all(is_test_structure) || assigns {
                return;
            }
            let path = get_path(params, t);
            let decider = path[1..].iter().find(|a| !adds_nothing(a));
            let compound = decider.is_some_and(|a| {
                matches!(
                    &*a.inner,
                    InnerToken::T_IfExpression { .. }
                        | InnerToken::T_WhileExpression { .. }
                        | InnerToken::T_UntilExpression { .. }
                )
            });
            let code = if compound {
                2233
            } else if holds_one_test(list) && !path.get(1).is_some_and(is_function) {
                2234
            } else {
                2235
            };
            found.push((t.id(), code));
        });
        found
    }

    #[test]
    fn subshelled_tests_walk_equals_the_per_subshell_check() {
        let scripts = [
            "( [ a ] )",
            "a && ( [ b ] || ! [ c ] )",
            "( [ a ] && { [ b ] && ( [ c ] ); } )",
            "( ( ( [ a ] ) ) )",
            "( ( ( true ) ) )",
            "if ( [ a ] ); then ( ( [ b ] ) ); fi",
            "while ( ( [ a ] ) ); do :; done",
            "until ( [ a ] ) > /dev/null; do :; done",
            "f() ( [[ x ]] )\ng() ( ( [ y ] ) )",
            "( [[ ${v:=x} = y ]] && ( [ a ] ) )",
            "( ( [ a ] ) && [[ $((i++)) = 1 ]] )",
            "( [ a ] ) | ( [ b ] )",
            "# shellcheck disable=SC2234\n( ( [ a ] ) )",
        ];
        let mut codes = std::collections::HashSet::new();
        for script in scripts {
            let params = params_for(script);
            let mut out = Out::new();
            check_subshelled_tests(&params, &params.root, &mut out);
            let walked: Vec<(Id, i64)> = out.iter().map(|c| (c.id, c.comment.code)).collect();
            assert_eq!(walked, subshelled_tests_per_node(&params), "{script}");
            codes.extend(walked.iter().map(|w| w.1));
        }
        assert_eq!(codes.len(), 3);
    }

    fn unassigned_globals(p: &Parameters, root: &Token, out: &mut Out) {
        check_unassigned_references_impl(p, root, out, true);
    }

    fn spaceful_verbose(p: &Parameters, t: &Token, out: &mut Out) {
        check_spacefulness_cfg_impl(false, p, t, out);
    }

    #[test]
    fn prop_checkSpacefulnessCfg37v() {
        assert!(emits(
            spaceful_verbose,
            "@test 'status' {\n [ $status -eq 0 ]\n}"
        ));
    }

    #[test]
    fn prop_checkUnassignedReferences38() {
        assert!(tree_emits(unassigned_globals, "echo $VAR"));
    }

    #[test]
    fn subshell_assignment_names_the_first_assignment_in_the_scope() {
        // `for((i=0;;i++))` assigns twice; the scope is built by prepending
        // and folded from its head, so SC2030 points at the `i=0`.
        let params = crate::test_support::params_for("(for((i=0;;i++)); do :; done); echo $i");
        let mut out = Out::new();
        check_subshell_assignment(&params, &params.root, &mut out);
        let sc2030 = out
            .iter()
            .find(|c| c.comment.code == 2030)
            .expect("SC2030 fires");
        let (start, end) = &params.token_positions[&sc2030.id];
        assert_eq!((start.column, end.column), (8, 9));
    }

    #[test]
    fn prefix_assignment_reference_finds_the_nearest_command_with_words() {
        let codes = |s: &str| {
            let params = params_for(s);
            let mut out = Out::new();
            check_prefix_assignment_reference(&params, &params.root, &mut out);
            let mut codes: Vec<i64> = out.iter().map(|c| c.comment.code).collect();
            codes.sort_unstable();
            codes
        };
        // The expansion inside its own assignment sees the old value on purpose.
        assert_eq!(codes("var=${var}x cmd"), Vec::<i64>::new());
        // An assignment elsewhere in the same command still reaches only the
        // forked process.
        assert_eq!(codes("a=1 b=${a} cmd"), vec![2097, 2098]);
        // An inner command with words stops the search.
        assert_eq!(codes("var=x echo $(echo ${var})"), Vec::<i64>::new());
        // An inner command without words does not.
        assert_eq!(codes("var=x echo $(y=${var})"), vec![2097, 2098]);
        // Leaving a command closes it for later siblings.
        assert_eq!(codes("var=x echo 1; echo ${var}"), Vec::<i64>::new());
        assert_eq!(codes("var=x echo ${a:-${b:-${var}}}"), vec![2097, 2098]);
    }

    #[test]
    fn fix_depth_is_the_parent_path_length() {
        let params = crate::test_support::params_for(
            "f() { a=$(( (1 + (2)) )) cmd \"${x:-${y:-$(echo $z)}}\"; }\nf | g && h",
        );
        let climb = |id| {
            let mut depth = 1;
            let mut cur = id;
            while let Some(&up) = params.parent_map.get(&cur) {
                depth += 1;
                cur = up;
            }
            depth
        };
        assert!(params.id_map.len() > 30);
        for &id in params.id_map.keys() {
            assert_eq!(fix_depth(&params, id), climb(id));
        }
        assert_eq!(fix_depth(&params, crate::script::tree::Id(i32::MAX)), 1);
    }
}
