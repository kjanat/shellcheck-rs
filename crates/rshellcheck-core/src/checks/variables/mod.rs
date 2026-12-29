//! Where variables get their value, and where they lose it.
pub mod array_value_as_an_index;
pub mod array_without_an_index;
pub mod assigned_a_command_name;
pub mod assigned_before_the_command;
pub mod assigned_in_a_subshell;
pub mod assigned_to_itself;
pub mod commas_in_an_array;
pub mod escapes_in_the_prompt;
pub mod indices_in_an_array;
pub mod overwritten_exit_status;
pub mod overwritten_path;
pub mod suspicious_ifs;
pub mod text_after_a_name;
pub mod tilde_in_path;
pub mod unassigned;
pub mod unused;
pub mod wrong_expansion;
