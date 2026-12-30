//! An array that is used as if it had one value.
//!
//! SC2128, SC2178, SC2179

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::arrays::ArrayUse;
use crate::facts::arrays::used_as_text;
#[cfg(feature = "conformance")]
use crate::facts::arrays::used_as_text_by_order;
use crate::facts::context::Parameters;
use crate::script::tree::AssignmentMode;
use crate::script::tree::Token;

/// Reports each array that is used without an index.
pub fn check_array_without_index(params: &Parameters, _root: &Token, out: &mut Out) {
    warn_about(used_as_text(params), out);
}

/// `checkArrayWithoutIndex`, which goes by the order of the lines.
#[cfg(feature = "conformance")]
pub fn arrays_by_order(
    params: &Parameters,
    from_the_start: impl Iterator<Item = &'static str>,
    out: &mut Out,
) {
    warn_about(used_as_text_by_order(params, from_the_start, false), out);
}

fn warn_about(uses: Vec<ArrayUse>, out: &mut Out) {
    for array_use in uses {
        let (place, code, note) = match array_use {
            ArrayUse::Expanded(place) => (
                place,
                2128,
                "Expanding an array without an index only gives the first element.",
            ),
            ArrayUse::Assigned(place, AssignmentMode::Assign) => (
                place,
                2178,
                "Variable was used as an array but is now assigned a string.",
            ),
            ArrayUse::Assigned(place, AssignmentMode::Append) => (
                place,
                2179,
                "Use array+=(\"item\") to append items to an array.",
            ),
        };
        warn(out, place.id(), code, note);
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_array_without_index;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkArrayWithoutIndex1() {
        assert!(tree_emits(
            check_array_without_index,
            "foo=(a b); echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex2() {
        assert!(!tree_emits(
            check_array_without_index,
            "foo='bar baz'; foo=($foo); echo ${foo[0]}"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex3() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc foo while true; do echo cow; done; echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex4() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc tail -f log; echo $COPROC"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex5() {
        assert!(tree_emits(check_array_without_index, "a[0]=foo; echo $a"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex6() {
        assert!(tree_emits(check_array_without_index, "echo $PIPESTATUS"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex7() {
        assert!(tree_emits(check_array_without_index, "a=(a b); a+=c"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex8() {
        assert!(tree_emits(
            check_array_without_index,
            "declare -a foo; foo=bar;"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex9() {
        assert!(tree_emits(
            check_array_without_index,
            "read -r -a arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex10() {
        assert!(tree_emits(
            check_array_without_index,
            "read -ra arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex11() {
        assert!(!tree_emits(
            check_array_without_index,
            "read -rpfoobar r; r=42"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex12() {
        assert!(!tree_emits(
            check_array_without_index,
            "#!/bin/sh\nPIPESTATUS=foo"
        ));
    }

    /// In bash, each of these scripts makes `x` an array.
    #[test]
    fn a_default_for_an_element_makes_an_array() {
        for script in [
            r#": "${x[1]:=b}"; echo "$x""#,
            r#"x=a; : "${x[1]:=b}"; echo "$x""#,
            r#"i=1; : "${x[$i]=b}"; x=new; echo "${x[@]}""#,
        ] {
            assert!(tree_emits(check_array_without_index, script), "{script}");
        }
        for script in [
            r#": "${x:=b}"; echo "$x""#,
            r#"x=a; echo "${x[1]:-b}"; echo "$x""#,
            r#": "${x[1]:=b}"; echo "${x[1]}""#,
        ] {
            assert!(!tree_emits(check_array_without_index, script), "{script}");
        }
    }
}
