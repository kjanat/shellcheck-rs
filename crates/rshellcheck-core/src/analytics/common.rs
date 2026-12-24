//! Helpers shared by more than one `analytics` module.
use crate::analyzer_lib::{Parameters, fix_with, replace_end, replace_start};
use crate::ast::Id;
use crate::interface::Fix;

/// `surroundWith`.
pub(super) fn surround_with(params: &Parameters, id: Id, s: &str) -> Fix {
    fix_with(vec![
        replace_start(params, id, 0, s),
        replace_end(params, id, 0, s),
    ])
}
