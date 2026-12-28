//! `a[1][2]`, which no shell reads as two dimensions.
//!
//! SC2180, SC3030

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_modifier;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

/// Every shell with arrays but ksh93.
pub fn check_multi_dimensional_arrays() -> ForShell {
    ForShell::new(
        |shell| !shell.has(Feature::SeveralIndices) && !shell.lacks(3030),
        multi_dimensional_arrays,
    )
}

fn multi_dimensional_arrays(p: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Assignment { indices, .. } | InnerToken::T_IndexedElement { indices, .. }
            if indices.len() >= 2 =>
        {
            about(out, &indices[1]);
        }
        InnerToken::T_DollarBraced { op, .. } if is_multi_dim(p.dialect, op) => {
            about(out, t);
        }
        _ => {}
    }
}

fn about(out: &mut Out, t: &Token) {
    warn(
        out,
        t.id(),
        2180,
        "Bash does not support multidimensional arrays. Use 1D or associative arrays.",
    );
}

/// `getBracedModifier (concat $ oversimplify l) matches ^\[.*\]\[.*\]`.
fn is_multi_dim(dialect: Dialect, l: &Token) -> bool {
    let modifier = get_braced_modifier(dialect, &oversimplify_concat(l));
    matches_bracket_bracket(&modifier)
}

/// `^\[.*\]\[.*\]`: `[`, then `]`, then `[`, then `]` in order.
fn matches_bracket_bracket(s: &str) -> bool {
    let cs: Vec<char> = s.chars().collect();
    if cs.first() != Some(&'[') {
        return false;
    }
    // `\]\[` is one adjacent pair, anywhere past the opening bracket (the
    // first `.*` may be empty), with a `]` still to come after it: `[]s[]`
    // has both brackets pairs but no `][`, and is not two-dimensional.
    (1..cs.len().saturating_sub(1))
        .any(|i| cs[i] == ']' && cs[i + 1] == '[' && cs[i + 2..].contains(&']'))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::multi_dimensional_arrays;
    use crate::test_support::emits_for_sh;

    #[test]
    fn prop_checkMultiDimensionalArrays1() {
        assert!(emits_for_sh(multi_dimensional_arrays, "foo[a][b]=3"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays2() {
        assert!(!emits_for_sh(multi_dimensional_arrays, "foo[a]=3"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays3() {
        assert!(emits_for_sh(multi_dimensional_arrays, "foo=( [a][b]=c )"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays4() {
        assert!(!emits_for_sh(multi_dimensional_arrays, "foo=( [a]=c )"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays5() {
        assert!(emits_for_sh(
            multi_dimensional_arrays,
            "echo ${foo[bar][baz]}"
        ));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays6() {
        assert!(!emits_for_sh(multi_dimensional_arrays, "echo ${foo[bar]}"));
    }

    #[test]
    fn two_bracket_pairs_are_one_dimension_unless_adjacent() {
        // `^\[.*\]\[.*\]` needs a `][`; `[]s[]` has none.
        assert!(!emits_for_sh(
            multi_dimensional_arrays,
            "echo \"${a[]s[]}\""
        ));
        assert!(emits_for_sh(multi_dimensional_arrays, "echo ${a[][b]}"));
    }
}
