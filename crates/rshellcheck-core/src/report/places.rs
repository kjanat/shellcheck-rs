//! Where in the script a finding is.
use crate::checks::finding::Out;
use crate::facts::context::Parameters;
use crate::interface::Comment;
use crate::interface::Position;
use crate::interface::PositionedComment;
use crate::interface::TokenComment;
use crate::script::parser::ParseNote;
use crate::script::tree::Id;
use std::collections::BTreeMap;

/// A finding of the parser, which has its place already.
pub(crate) fn note_to_positioned(n: &ParseNote) -> PositionedComment {
    PositionedComment {
        start: n.start.clone(),
        end: n.end.clone(),
        comment: Comment {
            severity: n.severity,
            code: n.code,
            message: n.message.clone(),
        },
        fix: None,
    }
}
/// The findings of `check`, with their places in the script.
pub fn findings_of(params: &Parameters, check: impl FnOnce(&mut Out)) -> Vec<PositionedComment> {
    let mut out = Vec::new();
    check(&mut out);
    out.iter()
        .map(|tc| token_to_position(tc, &params.token_positions))
        .collect()
}
/// A finding of a check, which has the token it is about.
pub(crate) fn token_to_position(
    tc: &TokenComment,
    positions: &BTreeMap<Id, (Position, Position)>,
) -> PositionedComment {
    let (start, end) = positions.get(&tc.id).cloned().unwrap_or_default();
    PositionedComment {
        start,
        end,
        comment: tc.comment.clone(),
        fix: tc.fix.clone(),
    }
}
