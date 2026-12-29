//! `for` over the output of `ls` or `find`.
//!
//! SC2044, SC2045

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_for_in_ls(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_ForIn { items, .. } = &*t.inner {
        if items.len() != 1 {
            return;
        }
        if let InnerToken::T_NormalWord(parts) = &*items[0].inner {
            if parts.len() != 1 {
                return;
            }
            match &*parts[0].inner {
                InnerToken::T_DollarExpansion(cmds) | InnerToken::T_Backticked(cmds)
                    if cmds.len() == 1 =>
                {
                    check_flls(out, parts[0].id(), &cmds[0]);
                }
                _ => {}
            }
        }
    }
}

fn check_flls(out: &mut Out, id: Id, x: &Token) {
    let words = oversimplify(x);
    let head = match words.first() {
        Some(h) => h.as_str(),
        None => return,
    };
    match head {
        "ls" => {
            let rest = &words[1..];
            if rest.iter().any(|w| w.starts_with('-')) {
                warn(
                    out,
                    id,
                    2045,
                    "Iterating over ls output is fragile. Use globs.",
                );
            } else {
                err(
                    out,
                    id,
                    2045,
                    "Iterating over ls output is fragile. Use globs.",
                );
            }
        }
        "find" => {
            warn(
                out,
                id,
                2044,
                "For loops over find output are fragile. Use find -exec or a while read loop.",
            );
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_for_in_ls;
    use crate::test_support::emits;

    #[test]
    fn prop_checkForInLs() {
        assert!(emits(
            check_for_in_ls,
            "for f in $(ls *.mp3); do mplayer \"$f\"; done"
        ));
    }

    #[test]
    fn prop_checkForInLs2() {
        assert!(emits(
            check_for_in_ls,
            "for f in `ls *.mp3`; do mplayer \"$f\"; done"
        ));
    }

    #[test]
    fn prop_checkForInLs3() {
        assert!(emits(
            check_for_in_ls,
            "for f in `find / -name '*.mp3'`; do mplayer \"$f\"; done"
        ));
    }
}
