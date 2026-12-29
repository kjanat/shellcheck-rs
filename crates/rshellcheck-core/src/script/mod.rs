//! What a script says: its text as a tree.
pub mod commands;
pub mod editor_config;
pub(crate) mod env_split;
pub mod ignored_codes;
pub mod keywords;
pub mod literals;
pub mod names;
pub mod parser;
pub mod syntax_error;
pub mod tree;
pub mod which_shell;
