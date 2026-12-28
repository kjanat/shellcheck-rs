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
use crate::shells::feature::Feature;

pub fn check_unsupported(params: &Parameters, t: &Token, out: &mut Out) {
    let Some((name, feature)) = shell_support(t) else {
        return;
    };
    if params.dialect.has(feature) {
        return;
    }
    let shells: Vec<&str> = Dialect::ALL
        .into_iter()
        .filter(|shell| !shell.is_added() && shell.has(feature))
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

/// `shellSupport t`: the name of a construct, and the feature that a shell needs for it.
fn shell_support(t: &Token) -> Option<(&'static str, Feature)> {
    match &*t.inner {
        InnerToken::T_CaseExpression { cases, .. } => {
            let seps: Vec<CaseType> = cases.iter().map(|(a, _, _)| *a).collect();
            if seps.contains(&CaseType::CaseContinue) {
                Some(("cases with ;;&", Feature::CaseGoesOnMatching))
            } else if seps.contains(&CaseType::CaseFallThrough) {
                Some(("cases with ;&", Feature::CaseFallsThrough))
            } else {
                None
            }
        }
        InnerToken::T_DollarBraceCommandExpansion { .. } => Some((
            "${ ..; } command expansion",
            Feature::CommandSubstitutionInBraces,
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
