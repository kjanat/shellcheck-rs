//! `for` over lines, which it splits into words.
//!
//! SC2013

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::script::commands::is_command;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_for_in_cat(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_ForIn { items, .. } = &*t.inner
        && items.len() == 1
        && let InnerToken::T_NormalWord(w) = &*items[0].inner
    {
        for part in w {
            check_for_in_cat_part(part, out);
        }
    }
}

fn check_for_in_cat_part(part: &Token, out: &mut Out) {
    // T_DollarExpansion id [T_Pipeline _ _ r]   (and T_Backticked treated the same)
    let list = match &*part.inner {
        InnerToken::T_DollarExpansion(list) => Some(list),
        InnerToken::T_Backticked(cmds) => Some(cmds),
        _ => None,
    };
    if let Some(list) = list
        && list.len() == 1
        && let InnerToken::T_Pipeline { commands, .. } = &*list[0].inner
        && commands.iter().all(is_line_based)
    {
        info(
            out,
            part.id(),
            2013,
            "To read lines rather than words, pipe/redirect to a 'while read' loop.",
        );
    }
}

fn is_line_based(cmd: &Token) -> bool {
    ["grep", "fgrep", "egrep", "sed", "cat", "awk", "cut", "sort"]
        .iter()
        .any(|c| is_command(cmd, c))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_for_in_cat;
    use crate::test_support::emits;

    #[test]
    fn prop_checkForInCat1() {
        assert!(emits(
            check_for_in_cat,
            "for f in $(cat foo); do stuff; done"
        ));
    }

    #[test]
    fn prop_checkForInCat1a() {
        assert!(emits(
            check_for_in_cat,
            "for f in `cat foo`; do stuff; done"
        ));
    }

    #[test]
    fn prop_checkForInCat2() {
        assert!(emits(
            check_for_in_cat,
            "for f in $(cat foo | grep lol); do stuff; done"
        ));
    }

    #[test]
    fn prop_checkForInCat2a() {
        assert!(emits(
            check_for_in_cat,
            "for f in `cat foo | grep lol`; do stuff; done"
        ));
    }

    #[test]
    fn prop_checkForInCat3() {
        assert!(!emits(
            check_for_in_cat,
            "for f in $(cat foo | grep bar | wc -l); do stuff; done"
        ));
    }
}
