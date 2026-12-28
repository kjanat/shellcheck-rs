//! `;&`, `;;&` and `${ ..; }` in a shell without them.
//!
//! SC2127

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::context::Parameters;
use crate::script::tree::CaseType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_unsupported(params: &Parameters, t: &Token, out: &mut Out) {
    let Some((name, has_it)) = shell_support(t) else {
        return;
    };
    if has_it(params.dialect) {
        return;
    }
    let shells: Vec<&str> = [Dialect::Bash, Dialect::Ksh]
        .into_iter()
        .filter(|shell| has_it(*shell))
        .map(Dialect::name)
        .collect();
    let shells = shells.join(" or ");
    err(
        out,
        t.id(),
        2127,
        &format!("To use {name}, specify #!/usr/bin/env {shells}"),
    );
}

/// A construct by its name, and whether a shell has it.
type Construct = (&'static str, fn(Dialect) -> bool);

/// `shellSupport t`.
fn shell_support(t: &Token) -> Option<Construct> {
    match &*t.inner {
        InnerToken::T_CaseExpression { cases, .. } => {
            let seps: Vec<CaseType> = cases.iter().map(|(a, _, _)| *a).collect();
            if seps.contains(&CaseType::CaseContinue) {
                Some(("cases with ;;&", Dialect::goes_on_matching_in_a_case))
            } else if seps.contains(&CaseType::CaseFallThrough) {
                Some(("cases with ;&", Dialect::falls_through_in_a_case))
            } else {
                None
            }
        }
        InnerToken::T_DollarBraceCommandExpansion { .. } => Some((
            "${ ..; } command expansion",
            Dialect::has_command_substitution_in_braces,
        )),
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unsupported;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnsupported3() {
        assert!(emits(
            check_unsupported,
            "#!/bin/sh\ncase foo in bar) baz ;& esac"
        ));
    }

    #[test]
    fn prop_checkUnsupported4() {
        assert!(emits(
            check_unsupported,
            "#!/bin/ksh\ncase foo in bar) baz ;;& esac"
        ));
    }

    #[test]
    fn prop_checkUnsupported5() {
        assert!(!emits(check_unsupported, "#!/bin/bash\necho \"${ ls; }\""));
    }

    #[test]
    fn prop_checkUnsupported6() {
        assert!(emits(check_unsupported, "#!/bin/ash\necho \"${ ls; }\""));
    }
}
