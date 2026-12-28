//! Helpers shared by more than one `analytics` module.
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::facts::context::Parameters;
use crate::interface::Fix;
use crate::script::tree::Id;

/// `surroundWith`.
pub(super) fn surround_with(params: &Parameters, id: Id, s: &str) -> Fix {
    fix_with(vec![
        replace_start(params, id, 0, s),
        replace_end(params, id, 0, s),
    ])
}
