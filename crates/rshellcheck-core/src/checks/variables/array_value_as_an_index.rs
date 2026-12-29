//! A value of an array that is used as an index.
//!
//! SC2302, SC2303

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::arrays::array_with_the_index;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::StackData;
use crate::facts::words::word_parts;
use crate::script::literals::e4m;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::collections::HashMap;

pub fn check_array_value_used_as_index(params: &Parameters, _root: &Token, out: &mut Out) {
    // State: name -> (loop token, Vec<(loopWord, arrayName)>).
    let mut var_map: HashMap<String, (Token, Vec<(Token, String)>)> = HashMap::new();
    for sd in &params.variable_flow {
        match sd {
            StackData::Assignment(base, _token, name, dt) => {
                let is_for_from = matches!(&*base.inner, InnerToken::T_ForIn { .. })
                    && matches!(dt, DataType::DataString(DataSource::SourceFrom(_)));
                if is_for_from {
                    if let DataType::DataString(DataSource::SourceFrom(words)) = dt {
                        let arrays: Vec<(Token, String)> = words
                            .iter()
                            .filter_map(|x| {
                                avi_get_array_name(params.dialect, x).map(|n| (x.clone(), n))
                            })
                            .collect();
                        var_map.insert(name.clone(), (base.clone(), arrays));
                    }
                } else {
                    var_map.remove(name);
                }
            }
            StackData::Reference(_base, token, name) => {
                if let Some((loop_tok, arrays)) = var_map.get(name)
                    && let Some((array_ref, array_name)) = array_with_the_index(params, name, token)
                    && let Some((loop_word, _)) = arrays.iter().find(|(_, n)| *n == array_name)
                {
                    let loop_id = loop_tok.id();
                    let in_loop = get_path(params, token).iter().any(|x| x.id() == loop_id);
                    if in_loop {
                        warn(
                            out,
                            loop_word.id(),
                            2302,
                            "This loops over values. To loop over keys, use \"${!array[@]}\".",
                        );
                        warn(
                            out,
                            array_ref.id(),
                            2303,
                            &format!(
                                "{} is an array value, not a key. Use directly or loop over keys instead.",
                                e4m(name)
                            ),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn avi_get_array_name(dialect: Dialect, t: &Token) -> Option<String> {
    let parts = word_parts(t);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        let str = oversimplify_concat(op);
        if get_braced_modifier(dialect, &str) == "[@]" && !str.starts_with('!') {
            return Some(get_braced_reference(dialect, &str));
        }
    }
    None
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
