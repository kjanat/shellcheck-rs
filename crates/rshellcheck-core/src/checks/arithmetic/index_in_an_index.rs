//! An index in an index next to an expansion, where some versions of bash stop.
//!
//! SC9006

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::nested_indices::indices_with_backslashes;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// SC9006: `$((a[b[0]] + $i))`. Bash 5.2 to 5.3.2 can't read `b\[0\]`.
pub fn check_index_in_an_index(params: &Parameters, t: &Token, out: &mut Out) {
    if !(params.dialect)
        .support(Feature::BreaksOnAnIndexInAnIndex)
        .was_ever_there()
    {
        return;
    }
    for place in indices_with_backslashes(params, t) {
        warn(
            out,
            place.id(),
            9006,
            "Bash 5.2 to 5.3.2 can't read an index in an index here. Use $((..)) around the inner array.",
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::codes_in_bash;

    /// Each was run in bash 4.0 to 5.3. The first ones stop 5.2 and 5.3.0 and no other version.
    #[test]
    fn an_index_in_an_index_next_to_an_expansion_is_reported() {
        for script in [
            "echo $(( a[b[0]] + ${1:-0} ))",
            "echo $(( a[b[0]] + \"$i\" ))",
            "echo $(( a[b[0]] + ${#b[@]} ))",
            "echo $(( a[b[0]] + $(echo 0) ))",
            "echo $(( a[b[0]] + $((i)) ))",
            "echo $(( a[b[$i]] ))",
            "declare -A m; echo $(( a[m[k]] + $i ))",
            "echo $(( a[$i ? b[0] : 1] ))",
            "echo $(( ${n}[b[0]] ))",
            "echo $[ a[b[0]] + $i ]",
            "echo ${a[$(( b[b[0]] + $i ))]}",
            "(( a[b[0]] = $i ))",
            "for ((j=a[b[0]]+$i; j<44; j++)); do :; done",
            "[[ a[b[0]] -gt 1 ]]",
            "[[ 1 -lt a[b[0]] ]]",
            "[[ a[b[$i]] -gt 1 ]]",
            "[[ \"a[b[0]]\" -gt 1 ]]",
            "[[ a[b[0]]+1 -gt 1 ]]",
            "[[ $n[b[0]] -gt 1 ]]",
            "declare -A m; [[ a[m[k]] -gt 1 ]]",
            "declare -A m; echo $(( a[b[0]] + m[$i] ))",
            "[[ a['b[0]'] -gt 1 ]]",
            "[[ a[$'b[0]'] -gt 1 ]]",
            "[[ 'a'[b[0]] -gt 1 ]]",
        ] {
            assert!(codes_in_bash(script).contains(&9006), "{script}");
        }
        for script in [
            "echo $(( a[b[0]] + 0 ))",
            "echo $(( a[b[0]] + i ))",
            "echo $(( a[b[0]] ))$i",
            "echo $(( a[${b[0]}] + $i ))",
            "echo $(( ${n}[${b[0]}] ))",
            "echo $(( a[$((b[0]))] + $i ))",
            "echo $(( $(( a[b[0]] )) + $i ))",
            "echo $(( ${a[b[0]]} + $i ))",
            "echo $(( b[0] + a[1] + $i ))",
            "let \"x = a[b[0]] + $i\"",
            "for ((j=a[b[0]]; j<43+$i; j++)); do :; done",
            "declare -A m; echo $(( m[k[0]] + $i ))",
            "[[ a[${b[0]}] -gt 1 ]]",
            "[[ a[$((b[0]))] -gt 1 ]]",
            "[[ a[b]+a[b] -gt 1 ]]",
            "[[ ${a[b[0]]} -gt 1 ]]",
            "[[ 'a[b[0]]' -gt 1 ]]",
            "[[ a[b[0]] = x ]]",
            "declare -A m; [[ m[k[0]] -eq 0 ]]",
            "declare -A m; [[ m[a[b[0]]] -eq 0 ]]",
            "declare -A m; echo $(( m[a[b[0]]] + $i ))",
            "[[ 0+'a[b[0]]' -gt 1 ]]",
            "[[ 'a[b'[0]] -gt 1 ]]",
        ] {
            assert!(!codes_in_bash(script).contains(&9006), "{script}");
        }
        assert!(!codes_in_bash("#!/bin/ksh\necho $(( a[b[0]] + $i ))").contains(&9006));
    }
}
