//! Many `>> file` in a row.
//!
//! SC2129

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::commands::get_command_sequences;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_multiple_appends(_params: &Parameters, t: &Token, out: &mut Out) {
    for list in get_command_sequences(t) {
        let targets: Vec<Option<(&Token, Id)>> = list.iter().map(get_target).collect();
        // groupWith (fmap fst): group consecutive entries by their file token
        // (structural equality, None never equal to Some).
        let mut i = 0;
        while i < targets.len() {
            let key = targets[i].map(|(f, _)| f);
            let mut end = i + 1;
            while end < targets.len() {
                let k2 = targets[end].map(|(f, _)| f);
                let same = match (key, k2) {
                    (Some(lhs), Some(rhs)) => lhs == rhs,
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    break;
                }
                end += 1;
            }
            // group is targets[i..end]; checkGroup fires when first is Just and len>=3
            if let Some((_, id)) = targets[i]
                && end - i >= 3
            {
                style(
                    out,
                    id,
                    2129,
                    "Consider using { cmd1; cmd2; } >> file instead of individual redirects.",
                );
            }
            i = end;
        }
    }
}

/// `getTarget`: (append-file, redirecting-id) for a command that appends (`>>`).
fn get_target(mut t: &Token) -> Option<(&Token, Id)> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Pipeline { commands, .. } => commands.last()?,
            _ => break,
        };
    }
    match &*t.inner {
        InnerToken::T_Redirecting { redirs, .. } => {
            // file <- mapMaybe getAppend list !!! 0
            for r in redirs {
                if let InnerToken::T_FdRedirect { target, .. } = &*r.inner
                    && let InnerToken::T_IoFile { op, file } = &*target.inner
                    && matches!(&*op.inner, InnerToken::T_DGREAT)
                {
                    return Some((file, t.id()));
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_multiple_appends;
    use crate::test_support::emits;

    #[test]
    fn prop_checkMultipleAppends1() {
        assert!(emits(
            check_multiple_appends,
            "foo >> file; bar >> file; baz >> file;"
        ));
    }

    #[test]
    fn prop_checkMultipleAppends2() {
        assert!(emits(
            check_multiple_appends,
            "foo >> file; bar | grep f >> file; baz >> file;"
        ));
    }

    #[test]
    fn prop_checkMultipleAppends3() {
        assert!(!emits(
            check_multiple_appends,
            "foo < file; bar < file; baz < file;"
        ));
    }
}
