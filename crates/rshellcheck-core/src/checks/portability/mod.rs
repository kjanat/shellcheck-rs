//! What the shell of the script does not have, or does differently (`ShellCheck.Checks.ShellSupport`).

pub mod bashisms;
pub mod brace_expansion;
pub mod decimals;
pub mod interpreter_path;
pub mod missing_in_the_shell;
pub mod multi_dimensional_array;
pub mod negation;
pub mod replace_with_sed;
pub mod shebang;

use crate::checks::portability::bashisms::check_bashisms;
use crate::checks::portability::bashisms::check_case_modification_in_ksh;
use crate::checks::portability::brace_expansion::check_brace_expansion_vars;
use crate::checks::portability::decimals::check_for_decimals;
use crate::checks::portability::multi_dimensional_array::check_multi_dimensional_arrays;
use crate::checks::portability::negation::check_bang_after_pipe;
use crate::checks::portability::negation::check_multiple_bangs;
use crate::checks::portability::negation::check_negated_unary_ops;
use crate::checks::portability::replace_with_sed::check_echo_sed;
use crate::checks::registry::Checker;

/// `checker`: adds the `ForShell` checks to `c` in the order of the Haskell `checks` list.
pub fn register(c: &mut Checker) {
    c.node(check_for_decimals());
    c.node(check_bashisms());
    c.node(check_case_modification_in_ksh());
    c.node(check_echo_sed());
    c.node(check_brace_expansion_vars());
    c.node(check_multi_dimensional_arrays());
    c.node(check_multiple_bangs());
    c.node(check_bang_after_pipe());
    c.node(check_negated_unary_ops());
    // checkPS1Assignments: the Analytics.hs copy (registered there) covers it.
}
