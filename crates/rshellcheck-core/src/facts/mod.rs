//! What is true about a script. The checks ask here.
mod changed_text;
pub mod command_effects;
pub mod context;
pub mod control_flow;
pub mod data_flow;
pub mod expansions;
pub mod last_commands;
pub(crate) mod nested_indices;
pub mod places;
mod printed;
pub(crate) mod pseudo_glob;
pub(crate) mod references;
pub mod set_and_shopt;
pub(crate) mod shown_texts;
pub(crate) mod variable_texts;
pub mod variables;
pub(crate) mod variables_by_name;
pub mod words;
