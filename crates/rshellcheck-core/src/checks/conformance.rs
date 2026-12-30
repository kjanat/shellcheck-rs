//! Checks and parts of them that `crates/conformance` runs one by one, to compare them with ShellCheck.

pub use crate::checks::arithmetic::appended_number::check_plus_equals_number;
pub use crate::checks::commands::cd::check_unchecked_cd_pushd_popd;
pub use crate::checks::commands::cd::directory_changes_unless;
pub use crate::checks::commands::trap::check_cleanup_traps;
pub use crate::checks::commands::trap::variables_in_traps;
pub use crate::checks::conditions::contradiction::two_constants;
pub use crate::checks::portability::brace_expansion::brace_expansion_vars_where;
pub use crate::checks::portability::brace_expansion::has_range_with_an_expansion;
pub use crate::checks::quoting::unquoted_variable::check_spacefulness_cfg;
pub use crate::checks::variables::array_without_an_index::arrays_by_order;
pub use crate::checks::variables::array_without_an_index::check_array_without_index;
pub use crate::checks::variables::indices_in_an_array::check_array_assignment_indices;
pub use crate::checks::variables::indices_in_an_array::indices_in_arrays_where;
pub use crate::checks::variables::unassigned::closest_name;
pub use crate::checks::variables::unassigned::unassigned_references_where;
pub use crate::checks::variables::unused::unused_assignments_except;
