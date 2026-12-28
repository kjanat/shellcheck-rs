//! What is true about a script. The checks ask here.
mod changed_text;
pub mod command_effects;
pub mod commands;
pub mod context;
pub mod control_flow;
pub mod data_flow;
pub mod expansions;
pub mod last_commands;
pub mod places;
pub(crate) mod pseudo_glob;
pub mod set_and_shopt;
pub mod variables;
pub(crate) mod variables_by_name;
pub mod words;
