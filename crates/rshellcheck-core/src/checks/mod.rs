//! What can be wrong with a script. Each folder has the problems of one subject, and each file one
//! problem. [`registry`] has the list of all checks, in the order in which they run.
#![allow(
    clippy::module_name_repetitions,
    reason = "a check has the name that it has in ShellCheck, and its file that of the problem"
)]

pub(crate) mod arithmetic;
pub mod commands;
pub(crate) mod conditions;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod finding;
pub(crate) mod functions;
pub(crate) mod loops;
pub mod optional;
pub(crate) mod pipes;
pub(crate) mod portability;
pub(crate) mod quoting;
pub mod registry;
pub(crate) mod variables;
