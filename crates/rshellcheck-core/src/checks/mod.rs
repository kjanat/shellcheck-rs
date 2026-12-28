//! What can be wrong with a script. Each folder has the problems of one subject, and each file one
//! problem. [`registry`] has the list of all checks, in the order in which they run.
#![allow(
    clippy::module_name_repetitions,
    reason = "a check has the name that it has in ShellCheck, and its file that of the problem"
)]

pub(crate) mod arithmetic;
pub mod commands;
pub(crate) mod conditions;
pub mod finding;
pub(crate) mod functions;
pub(crate) mod loops;
pub mod optional;
pub(crate) mod pipes;
pub(crate) mod portability;
pub(crate) mod quoting;
pub mod registry;
pub(crate) mod variables;

// Checks and parts of them for a caller that runs one by itself.
pub use self::arithmetic::appended_number::check_plus_equals_number;
pub use self::commands::cd::check_unchecked_cd_pushd_popd;
pub use self::commands::cd::directory_changes_unless;
pub use self::commands::cd::ends_with;
pub use self::commands::cd::is_body_of_a_function;
pub use self::commands::cd::is_followed_by_status_passthrough;
pub use self::commands::trap::check_cleanup_traps;
pub use self::commands::trap::variables_in_traps;
pub use self::conditions::contradiction::two_constants;
pub use self::portability::brace_expansion::brace_expansion_vars_where;
pub use self::portability::brace_expansion::has_range_with_an_expansion;
pub use self::quoting::unquoted_variable::check_spacefulness_cfg;
pub use self::variables::array_without_an_index::arrays_by_order;
pub use self::variables::array_without_an_index::check_array_without_index;
pub use self::variables::indices_in_an_array::check_array_assignment_indices;
pub use self::variables::indices_in_an_array::indices_in_arrays_where;
pub use self::variables::unassigned::unassigned_references_except;
pub use self::variables::unused::unused_assignments_except;
