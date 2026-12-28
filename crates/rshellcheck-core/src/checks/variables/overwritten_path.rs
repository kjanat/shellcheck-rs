//! A value for `PATH` that is no list of directories.
//!
//! SC2123

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::command_effects::values_of_variables;
use crate::facts::context::Parameters;
use crate::script::literals::is_literal;
use crate::script::literals::oversimplify;
use crate::script::tree::Token;

pub fn check_overriding_path(_params: &Parameters, t: &Token, out: &mut Out) {
    for (var, name, value) in values_of_variables(t) {
        if name != "PATH" {
            continue;
        }
        let string = oversimplify(value).concat();
        if ["/bin", "/sbin"].iter().any(|s| string.contains(s)) {
            continue;
        }
        let notify = |out: &mut Out| {
            warn(
                out,
                var.id(),
                2123,
                "PATH is the shell search path. Use another name.",
            );
        };
        if string.contains('/') && !string.contains(':') {
            notify(out);
        }
        if is_literal(value) && !string.contains(':') && !string.contains('/') {
            notify(out);
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_overriding_path;
    use crate::test_support::emits;

    #[test]
    fn prop_checkOverridingPath1() {
        assert!(emits(check_overriding_path, "PATH=\"$var/$foo\""));
    }

    #[test]
    fn prop_checkOverridingPath2() {
        assert!(emits(check_overriding_path, "PATH=\"mydir\""));
    }

    #[test]
    fn prop_checkOverridingPath3() {
        assert!(emits(check_overriding_path, "PATH=/cow/foo"));
    }

    #[test]
    fn prop_checkOverridingPath4() {
        assert!(!emits(check_overriding_path, "PATH=/cow/foo/bin"));
    }

    #[test]
    fn prop_checkOverridingPath5() {
        assert!(!emits(check_overriding_path, "PATH='/bin:/sbin'"));
    }

    #[test]
    fn prop_checkOverridingPath6() {
        assert!(!emits(check_overriding_path, "PATH=\"$var/$foo\" cmd"));
    }

    #[test]
    fn prop_checkOverridingPath7() {
        assert!(!emits(check_overriding_path, "PATH=$OLDPATH"));
    }

    #[test]
    fn prop_checkOverridingPath8() {
        assert!(!emits(check_overriding_path, "PATH=$PATH:/stuff"));
    }
}
