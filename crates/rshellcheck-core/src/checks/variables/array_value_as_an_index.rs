//! A value of an array that is used as an index.
//!
//! SC2302, SC2303

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::arrays::values_used_as_indices;
use crate::facts::context::Parameters;
use crate::script::literals::e4m;
use crate::script::tree::Token;

pub fn check_array_value_used_as_index(params: &Parameters, _root: &Token, out: &mut Out) {
    for found in values_used_as_indices(params) {
        warn(
            out,
            found.values.id(),
            2302,
            "This loops over values. To loop over keys, use \"${!array[@]}\".",
        );
        warn(
            out,
            found.used_in.id(),
            2303,
            &format!(
                "{} is an array value, not a key. Use directly or loop over keys instead.",
                e4m(&found.name)
            ),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_array_value_used_as_index;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkArrayValueUsedAsIndex1() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex2() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex3() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo $((arr[i])); done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex4() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr1[@]} ${arr2[@]}; do echo ${arr1[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex5() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr1[@]} ${arr2[@]}; do echo ${arr2[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex7() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[K]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex8() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do i=42; echo ${arr[i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex9() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr2[i]}; done"
        ));
    }
}
