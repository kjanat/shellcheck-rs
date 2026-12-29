//! What each shell can do. Every shell has a file of its own, and [`dialect::Dialect`] leads to it.
#![allow(
    clippy::too_many_lines,
    reason = "a shell answers for every feature in one match"
)]
mod any_sh;
mod bash;
mod bosh;
mod brush;
mod bsd_sh;
pub(crate) mod builtins;
mod busybox;
mod dash;
pub mod dialect;
pub mod feature;
pub mod known_commands;
pub mod known_variables;
mod ksh;
mod mksh;
mod oksh;
mod osh;
mod posh;
pub(crate) mod recorded_outcomes;
pub(crate) mod shell;
pub mod validity;
mod yash;
mod zsh;
