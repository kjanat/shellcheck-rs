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

pub mod ast;
pub mod interface;

pub mod analytics;
pub mod analyzer_lib;
pub mod ast_lib;
mod builtins_by_shell;
pub mod cfg;
pub mod cfg_analysis;
pub mod checker;
pub mod checks;
pub mod data;
pub mod dialect;
pub mod dialect_policy;
mod dialect_rules;
pub mod editor_config;
mod env_split;
pub mod idhash;
pub mod last_commands;
pub mod parser;
mod pseudo_glob;
pub mod regex_lib;
mod shell_differences;
pub mod syntax_error;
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
pub use dialect::Dialect;
pub use syntax_error::SyntaxError;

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
