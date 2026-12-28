//! What the comparison with ShellCheck needs to know about the checks. The checks don't use it.

use crate::checker::findings_of;
use crate::checks::commands::cd::check_unchecked_cd_pushd_popd;
use crate::checks::commands::cd::directory_changes_by_place;
use crate::checks::commands::trap::check_cleanup_traps;
use crate::checks::conditions::contradiction::withheld_equal_constants;
use crate::checks::finding::Out;
pub use crate::checks::portability::brace_expansion::withheld_brace_expansion_warnings;
use crate::checks::variables::array_without_an_index::arrays_by_order;
use crate::checks::variables::array_without_an_index::check_array_without_index;
use crate::checks::variables::unassigned::unassigned_references_except;
use crate::checks::variables::unused::unused_assignments_except;
use crate::facts::context::Parameters;
use crate::facts::variables::ALL_HIDDEN;
use crate::facts::variables::HIDDEN_BY_NAME;
use crate::facts::variables::HIDDEN_BY_RC_COMMON;
use crate::facts::variables::Hidden;
use crate::interface::PositionedComment;

/// Where a check of the port and the one of ShellCheck that it follows differ.
pub struct Difference {
    /// What only ShellCheck gives.
    pub withheld: Vec<PositionedComment>,
    /// What only the port gives.
    pub added: Vec<PositionedComment>,
}

impl Difference {
    fn between(
        params: &Parameters,
        own: impl FnOnce(&mut Out),
        upstream: impl FnOnce(&mut Out),
    ) -> Self {
        let (own, upstream) = (findings_of(params, own), findings_of(params, upstream));
        let without = |all: &[PositionedComment], others: &[PositionedComment]| {
            all.iter()
                .filter(|finding| !others.contains(finding))
                .cloned()
                .collect()
        };
        Self {
            withheld: without(&upstream, &own),
            added: without(&own, &upstream),
        }
    }
}

/// The SC9002 warnings the port reports for signal-only cleanup traps.
#[must_use]
pub fn cleanup_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        check_cleanup_traps(params, &params.root, out);
    })
}

/// The SC2034, SC2153 and SC2154 that the port withholds because `/etc/rc.common` of `OpenWrt` reads or
/// sets the variable.
#[must_use]
pub fn withheld_rc_common_warnings(params: &Parameters) -> Vec<PositionedComment> {
    variables_without(params, HIDDEN_BY_NAME).withheld
}

/// SC2034, SC2153 and SC2154 where the script reads or sets the variable through its name, as
/// `eval "$1=x"` does. Where only a subshell does, the port gives them for the first other place.
#[must_use]
pub fn variables_by_name(params: &Parameters) -> Difference {
    variables_without(params, HIDDEN_BY_RC_COMMON)
}

/// Where SC2034, SC2153 and SC2154 differ from those of a port that only knows of `hidden`.
fn variables_without(params: &Parameters, hidden: Hidden) -> Difference {
    Difference::between(
        params,
        |out| check_variables_with(params, ALL_HIDDEN, out),
        |out| check_variables_with(params, hidden, out),
    )
}

/// The warnings "always true" and "always false" that the port withholds because both constants are
/// the same value.
#[must_use]
pub fn withheld_equal_constant_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        params
            .root
            .visit_preorder(&mut |t| withheld_equal_constants(params, t, out));
    })
}

/// SC2164 for a directory change whose status a function returns. The port follows the status, and
/// ShellCheck goes by the place of the command.
#[must_use]
pub fn returned_directory_changes(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| {
            params
                .root
                .visit_preorder(&mut |t| check_unchecked_cd_pushd_popd(params, t, out));
        },
        |out| {
            params
                .root
                .visit_preorder(&mut |t| directory_changes_by_place(params, t, out));
        },
    )
}

/// SC2128, SC2178 and SC2179. The port follows the data flow, and ShellCheck the order of the lines.
#[must_use]
pub fn arrays_by_flow(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| check_array_without_index(params, &params.root, out),
        |out| arrays_by_order(params, params.dialect.array_variables(), false, out),
    )
}

/// The SC2034, SC2153 and SC2154 of a script, where the port knows of `hidden`.
pub(crate) fn check_variables_with(params: &Parameters, hidden: Hidden, out: &mut Out) {
    unused_assignments_except(params, &params.root, hidden, out);
    unassigned_references_except(params, &params.root, hidden, out, false);
}
