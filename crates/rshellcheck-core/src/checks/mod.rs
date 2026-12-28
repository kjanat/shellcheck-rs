//! The non-Analytics checkers: `ShellCheck.Checks.Commands` and `ShellCheck.Checks.ShellSupport`
//! (`ShellCheck.Checks.ControlFlow` is an empty scaffold in Haskell and has no counterpart here).
use crate::checks::registry::Checker;
pub mod commands;
pub mod finding;
pub mod registry;
pub mod shell_support;

/// Adds the `ShellCheck.Checks.Commands` and `ShellCheck.Checks.ShellSupport` checkers to `c`.
pub fn register_all(c: &mut Checker) {
    commands::register(c);
    shell_support::register(c);
}
