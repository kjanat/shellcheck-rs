//! A wildcard that can become an option or the name of a command.
//!
//! SC2035, SC2211

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_glob;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkGlobsAsOptions` (SC2035): a leading `*`/`?` glob argument can be
/// mistaken for options; suggest `./*` or `-- *`.
pub fn check_globs_as_options(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner {
        let base = command_basename(words);
        if matches!(base.as_deref(), Some("echo" | "printf")) || params.has_noglob() {
            return;
        }
        for w in words.iter().skip(1) {
            // stop at end-of-args markers
            if let Some(lit) = get_literal_string(w)
                && (lit == "--" || lit == ":::" || lit == "::::")
            {
                break;
            }
            if let InnerToken::T_NormalWord(parts) = &*w.inner
                && let Some(first) = parts.first()
                && let InnerToken::T_Glob(s) = &*first.inner
                && (s == "*" || s == "?")
            {
                info(
                    out,
                    first.id(),
                    2035,
                    "Use ./*glob* or -- *glob* so names with dashes won't become options.",
                );
            }
        }
    }
}

pub fn check_glob_as_command(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && let Some(first) = words.first()
        && is_glob(first)
    {
        warn(
            out,
            first.id(),
            2211,
            "This is a glob used as a command name. Was it supposed to be in ${..}, array, or is it missing quoting?",
        );
    }
}

/// Basename of a simple command's command word (first word), if literal.
fn command_basename(words: &[Token]) -> Option<String> {
    let first = words.first()?;
    let s = get_literal_string(first)?;
    Some(s.rsplit('/').next().unwrap_or(&s).to_string())
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_glob_as_command;
    use super::check_globs_as_options;
    use crate::test_support::emits;

    #[test]
    fn prop_checkGlobsAsOptions1() {
        assert!(emits(check_globs_as_options, "rm *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions2() {
        assert!(emits(check_globs_as_options, "ls ??.*"));
    }

    #[test]
    fn prop_checkGlobsAsOptions3() {
        assert!(!emits(check_globs_as_options, "rm -- *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions4() {
        assert!(!emits(check_globs_as_options, "*.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions5() {
        assert!(!emits(check_globs_as_options, "echo 'Files:' *.txt"));
    }

    #[test]
    fn prop_checkGlobsAsOptions6() {
        assert!(!emits(check_globs_as_options, "printf '%s\\n' *"));
    }

    #[test]
    fn prop_checkGlobsAsOptions7() {
        assert!(!emits(check_globs_as_options, "set -f; ls *"));
    }

    #[test]
    fn prop_checkGlobsAsOptions8() {
        assert!(!emits(check_globs_as_options, "set -o noglob\nrm *"));
    }

    #[test]
    fn prop_checkGlobAsCommand1() {
        assert!(emits(check_glob_as_command, "foo*"));
    }

    #[test]
    fn prop_checkGlobAsCommand2() {
        assert!(emits(check_glob_as_command, "$(var[i])"));
    }

    #[test]
    fn prop_checkGlobAsCommand3() {
        assert!(!emits(check_glob_as_command, "echo foo*"));
    }
}
