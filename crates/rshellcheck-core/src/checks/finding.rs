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
    use super::fix_depth;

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
