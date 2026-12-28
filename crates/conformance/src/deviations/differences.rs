//! What the checks of the port give and ShellCheck does not, and the other way around.
//!
//! The port and ShellCheck read the same facts here. Each function names what the port knows more.

use rshellcheck_core::checks::arrays_by_order;
use rshellcheck_core::checks::brace_expansion_vars_where;
use rshellcheck_core::checks::check_array_without_index;
use rshellcheck_core::checks::check_cleanup_traps;
use rshellcheck_core::checks::check_unchecked_cd_pushd_popd;
use rshellcheck_core::checks::directory_changes_unless;
use rshellcheck_core::checks::ends_with;
use rshellcheck_core::checks::finding::Out;
use rshellcheck_core::checks::has_range_with_an_expansion;
use rshellcheck_core::checks::is_body_of_a_function;
use rshellcheck_core::checks::is_followed_by_status_passthrough;
use rshellcheck_core::checks::two_constants;
use rshellcheck_core::checks::unassigned_references_except;
use rshellcheck_core::checks::unused_assignments_except;
use rshellcheck_core::checks::variables_in_traps;
use rshellcheck_core::facts::context::Parameters;
use rshellcheck_core::facts::variables::ALL_HIDDEN;
use rshellcheck_core::facts::variables::Hidden;
use rshellcheck_core::interface::PositionedComment;
use rshellcheck_core::report::places::findings_of;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;

/// Where a check of the port and the one of ShellCheck that it follows differ.
pub(super) struct Difference {
    /// What only ShellCheck gives.
    pub(super) withheld: Vec<PositionedComment>,
    /// What only the port gives.
    pub(super) added: Vec<PositionedComment>,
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
pub(super) fn cleanup_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        check_cleanup_traps(params, &params.root, out);
    })
}

/// The SC2034, SC2153 and SC2154 that the port withholds because `/etc/rc.common` of `OpenWrt` reads or
/// sets the variable.
pub(super) fn withheld_rc_common_warnings(params: &Parameters) -> Vec<PositionedComment> {
    variables_without(
        params,
        Hidden {
            by_rc_common: false,
            by_name: true,
        },
    )
    .withheld
}

/// SC2034, SC2153 and SC2154 where the script reads or sets the variable through its name, as
/// `eval "$1=x"` does. Where only a subshell does, the port gives them for the first other place.
pub(super) fn variables_by_name(params: &Parameters) -> Difference {
    variables_without(
        params,
        Hidden {
            by_rc_common: true,
            by_name: false,
        },
    )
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
pub(super) fn withheld_equal_constant_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        params.root.visit_preorder(&mut |t| {
            let found = two_constants(params, t, true)
                .or_else(|| two_constants(params, t, false))
                .filter(|found| found.can_equal_both);
            out.extend(found.map(|found| found.warning));
        });
    })
}

/// SC2164 for a directory change whose status a function returns. The port follows the status, and
/// ShellCheck goes by the place of the command.
pub(super) fn returned_directory_changes(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| {
            params
                .root
                .visit_preorder(&mut |t| check_unchecked_cd_pushd_popd(params, t, out));
        },
        |out| {
            params.root.visit_preorder(&mut |t| {
                directory_changes_unless(is_last_command_by_place, params, t, out);
            });
        },
    )
}

/// SC2128, SC2178 and SC2179. The port follows the data flow, and ShellCheck the order of the lines.
pub(super) fn arrays_by_flow(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| check_array_without_index(params, &params.root, out),
        |out| arrays_by_order(params, params.dialect.array_variables(), false, out),
    )
}

/// The SC2034, SC2153 and SC2154 of a script, where the port knows of `hidden`.
fn check_variables_with(params: &Parameters, hidden: Hidden, out: &mut Out) {
    unused_assignments_except(params, &params.root, hidden, out);
    unassigned_references_except(params, &params.root, hidden, out, false);
}

/// `isLastCommandInFunction`: whether the last command of a function in braces holds `t`, whatever
/// becomes of its status.
fn is_last_command_by_place(params: &Parameters, t: &Token) -> bool {
    let mut child = t;
    while let Some(parent) = params.parent(child) {
        if let InnerToken::T_BraceGroup(commands) = &*parent.inner
            && is_body_of_a_function(params, parent)
        {
            return ends_with(commands, child)
                || is_followed_by_status_passthrough(commands, child);
        }
        child = parent;
    }
    false
}
/// The SC2064 warnings the port withholds for trap actions whose plain variables its analysis judges
/// stable.
pub(super) fn withheld_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        variables_in_traps(params, true, out);
    })
}

/// The SC2051 and SC2175 of ShellCheck that the port withholds, for a `$` that is only text in one of
/// several elements, as in `{a,'$..2'}`. The shell takes no range for one of those.
pub(super) fn withheld_brace_expansion_warnings(p: &Parameters) -> Vec<PositionedComment> {
    findings_of(p, |out| {
        p.root.visit_preorder(&mut |t| {
            brace_expansion_vars_where(p, t, out, |list, element| {
                list.len() > 1 && !has_range_with_an_expansion(element)
            });
        });
    })
}
