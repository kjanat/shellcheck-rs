//! # rshellcheck-core
//!
//! A structural Rust port of [ShellCheck](https://www.shellcheck.net).
//! This crate is the reusable, IO-free analysis core: it parses a shell script into an AST,
//! runs the analyzer/checks, and returns structured diagnostics with source spans and autofixes.
//! It is intended to be embedded directly (e.g. by a language server);
//! the CLI and text formatters live in a separate crate.
//!
//! Pipeline (see [`checker`]):
//! 1. [`parser`] : source -> AST + id/position map + SC1xxx parse comments
//! 2. [`analyzer_lib`] + [`analytics`] / [`checks`] : AST -> `TokenComment`s
//!    (SC2xxx from `Analytics`, per-command checks from `Checks.Commands`, dialect checks from `Checks.ShellSupport`)
//! 3. [`checker`] : resolve ids to positions, filter, dedup, sort
//!
//! The three check shapes are [`analyzer_lib::Check`] (a plain function or closure),
//! [`checks::commands::CommandCheck`] (Haskell's `CommandCheck name f`)
//! and [`checks::shell_support::ForShell`] (`ForShell shells f`).

#![doc(
    html_logo_url = "https://cdn.jsdelivr.net/gh/kjanat/shellcheck-rs@f666e756494d37a132ae6a37c44dc6b3fe01a57e/doc/shellcheck_logo.svg",
    html_favicon_url = "https://cdn.jsdelivr.net/gh/kjanat/shellcheck-rs@f666e756494d37a132ae6a37c44dc6b3fe01a57e/doc/shellcheck_logo.svg"
)]
// The parser's futures nest one production inside the next until a recursion
// point, and computing their layout goes deeper than the default 128 queries.
#![recursion_limit = "256"]

pub mod facts;
pub mod interface;
pub mod script;
pub mod shells;

pub mod analytics;
pub mod analyzer_lib;
pub mod ast_lib;
pub mod checker;
pub mod checks;
pub mod data;
pub mod editor_config;
pub mod idhash;
pub mod regex_lib;
pub mod tdfa;
#[cfg(test)]
mod test_support;

// Compiles the README examples as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub use analytics::optional_checks::OptionalCheck;
pub use analytics::optional_checks::optional_checks;
pub use checker::ParsedScript;
pub use checker::check_script;
pub use script::syntax_error::SyntaxError;
pub use shells::dialect::Dialect;

// The paths that these modules had before.
pub use facts::control_flow as cfg;
pub use facts::data_flow as cfg_analysis;
pub use facts::last_commands;
pub use script::parser;
pub use script::syntax_error;
pub use script::tree as ast;
pub use shells::dialect;
pub use shells::kept_codes as dialect_policy;

pub use interface::CheckResult;
pub use interface::CheckSpec;
pub use interface::Code;
pub use interface::ColorOption;
pub use interface::Comment;
pub use interface::ErrorMessage;
pub use interface::ExecutionMode;
pub use interface::Fix;
pub use interface::InsertionPoint;
pub use interface::Position;
pub use interface::PositionedComment;
pub use interface::Replacement;
pub use interface::Severity;
pub use interface::Shell;
pub use interface::TokenComment;
