//! Helpers shared by more than one `analytics` module.
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::fix_with;
use crate::analyzer_lib::replace_end;
use crate::analyzer_lib::replace_start;
use crate::interface::Fix;
use crate::script::tree::Id;

/// `surroundWith`.
pub(super) fn surround_with(params: &Parameters, id: Id, s: &str) -> Fix {
    fix_with(vec![
        replace_start(params, id, 0, s),
        replace_end(params, id, 0, s),
    ])
}
