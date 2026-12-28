//! `grep`: patterns that look like wildcards, `egrep`, `fgrep`, and `-q` in a pipeline.
//!
//! SC2022, SC2062, SC2063, SC2196, SC2197, SC2337

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::places::in_condition;
use crate::facts::words::is_confused_glob_regex;
use crate::facts::words::is_glob;
use crate::regex_lib::mk_regex;
use crate::script::commands::arguments;
use crate::script::commands::get_opts;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::commands::word_flags;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::sync::LazyLock;

/// checkGrepRe's `f`: walk args to find the regex argument.
pub fn find_grep_regex(args: &[Token]) -> Option<&Token> {
    let mut rest = args;
    loop {
        let (x, tail) = rest.split_first()?;
        let s = get_literal_string_def("_", x);
        if s == "--" || s == "-e" || s == "--regex" {
            return tail.first(); // Regex is *after* this
        }
        // skippable: not "--regex=" prefix and starts with "-"
        if !s.starts_with("--regex=") && s.starts_with('-') {
            rest = tail; // Regex is elsewhere
        } else {
            return Some(x); // Regex is this
        }
    }
}

pub fn check_grep_re() -> CommandCheck {
    CommandCheck::new(Basename("grep"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let Some(re) = find_grep_regex(word_args(words)) else {
            return;
        };

        if is_glob(re) {
            warn(
                out,
                re.id(),
                2062,
                "Quote the grep pattern so the shell won't interpret it.",
            );
        }

        let flags: Vec<String> = word_flags(words).into_iter().map(|(_, f)| f).collect();
        if !GREP_GLOB_FLAGS.iter().any(|g| flags.iter().any(|f| f == g)) {
            let string = oversimplify_concat(re);
            if is_confused_glob_regex(&string) {
                warn(
                    out,
                    re.id(),
                    2063,
                    "Grep uses regex, but this looks like a glob.",
                );
            } else if let Some(c) = get_suspicious_regex_wildcard(&string) {
                info(
                    out,
                    re.id(),
                    2022,
                    &format!(
                        "Note that unlike globs, {0}* here matches '{0}{0}{0}' but not '{1}'.",
                        c,
                        word_starting_with(c)
                    ),
                );
            }
        }
    })
}

pub fn check_deprecated_egrep() -> CommandCheck {
    CommandCheck::new(Basename("egrep"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        info(
            out,
            words[0].id(),
            2196,
            "egrep is non-standard and deprecated. Use grep -E instead.",
        );
    })
}

pub fn check_deprecated_fgrep() -> CommandCheck {
    CommandCheck::new(Basename("fgrep"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        info(
            out,
            words[0].id(),
            2197,
            "fgrep is non-standard and deprecated. Use grep -F instead.",
        );
    })
}

pub fn check_grep_sends_pipefail() -> CommandCheck {
    CommandCheck::new(Basename("grep"), check_grep_sends_pipefail_impl)
}

pub fn check_egrep_sends_pipefail() -> CommandCheck {
    CommandCheck::new(Basename("egrep"), check_grep_sends_pipefail_impl)
}

pub fn check_fgrep_sends_pipefail() -> CommandCheck {
    CommandCheck::new(Basename("fgrep"), check_grep_sends_pipefail_impl)
}

/// `checkGrepSendsPipefailImpl`: catches occurrences of "grep -q" and
/// variants, such as "-m" or "-L", inside of pipes under pipefail.
fn check_grep_sends_pipefail_impl(params: &Parameters, cmd: &Token, out: &mut Out) {
    // Contains "L", even though BSD grep does not exit early with this flag,
    // but GNU grep does. This is consistent with the linter practice of
    // warning about potential problems, while also allowing users to disable
    // specific linter checks locally.
    // `--silent` never matches upstream either.
    const QUIET_FLAGS: &[&str] = &["q", "quiet", "--silent"];
    const EARLY_EXIT_FLAGS: &[&str] = &["m", "max-count", "L"];
    const LONG_OPTIONS_CONSUMING_PARAMETER: &[&str] = &[
        "regexp",
        "file",
        "max-count",
        "after-context",
        "before-context",
        "context",
        "directories",
        "devices",
    ];
    if !params.has_pipefail() {
        return;
    }
    let long_options: Vec<(String, bool)> = LONG_OPTIONS_CONSUMING_PARAMETER
        .iter()
        .map(|name| (name.to_string(), true))
        .collect();
    let Some(opts) = get_opts(
        true,
        true,
        "cilLnoqsvwxhHrRbaEFGPe:f:m:A:B:C:d:D:",
        &long_options,
        arguments(cmd),
    ) else {
        return;
    };
    let is_quiet = opts
        .iter()
        .any(|(name, _)| QUIET_FLAGS.contains(&name.as_str()));
    let is_early_exit = is_quiet
        || opts
            .iter()
            .any(|(name, _)| EARLY_EXIT_FLAGS.contains(&name.as_str()));
    if !is_early_exit {
        return;
    }
    let mut ancestors = path_iter(params, cmd).skip(1);
    let (Some(redirecting), Some(parent)) = (ancestors.next(), ancestors.next()) else {
        return;
    };
    let InnerToken::T_Pipeline { commands, .. } = &*parent.inner else {
        return;
    };
    if commands.iter().skip(1).any(|c| c.id() == redirecting.id())
        && (is_quiet || params.has_set_e() || in_condition(params, redirecting))
    {
        warn(
            out,
            cmd.id(),
            2337,
            "In pipefail mode, the exit code of grep -q/-m/-L is subject to a race. Use a non-pipe input like '< <(cmd)' or '<<<' instead.",
        );
    }
}

const GREP_GLOB_FLAGS: &[&str] = &[
    "fixed-strings",
    "F",
    "include",
    "exclude",
    "exclude-dir",
    "o",
    "only-matching",
];

/// `getSuspiciousRegexWildcard`: first `[A-Za-z1-9]` immediately followed by
/// `*`, unless the string matches the "contra" pattern.
fn get_suspicious_regex_wildcard(s: &str) -> Option<char> {
    let cs: Vec<char> = s.chars().collect();
    let mut found = None;
    for i in 0..cs.len().saturating_sub(1) {
        let c = cs[i];
        if (c.is_ascii_alphabetic() || ('1'..='9').contains(&c)) && cs[i + 1] == '*' {
            found = Some(c);
            break;
        }
    }
    let c = found?;
    if grep_matches_contra(s) {
        None
    } else {
        Some(c)
    }
}

/// `contra`: a sign that the string is a regex.
fn grep_matches_contra(s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex(r"[^a-zA-Z1-9]\*|[][^$+\\]"));
    RE.is_match(s)
}

fn word_starting_with(c: char) -> String {
    let mut candidates: Vec<String> = SAMPLE_WORDS
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    for w in SAMPLE_WORDS {
        let mut chs = w.chars();
        let up: String = chs.next().map_or_else(String::new, |first| {
            first.to_ascii_uppercase().to_string() + chs.as_str()
        });
        candidates.push(up);
    }
    let prefix = c.to_string();
    candidates
        .iter()
        .find(|w| w.starts_with(&prefix))
        .map_or_else(|| format!("{c}test"), Clone::clone)
}

/// `sampleWords`.
pub const SAMPLE_WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliett",
    "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
    "uniform", "victor", "whiskey", "xray", "yankee", "zulu",
];

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_deprecated_egrep;
    use super::check_deprecated_fgrep;
    use super::check_egrep_sends_pipefail;
    use super::check_fgrep_sends_pipefail;
    use super::check_grep_re;
    use super::check_grep_sends_pipefail;
    use crate::test_support::emits;

    #[test]
    fn prop_checkGrepRe1() {
        assert!(emits(check_grep_re(), "cat foo | grep *.mp3"));
    }

    #[test]
    fn prop_checkGrepRe2() {
        assert!(emits(check_grep_re(), "grep -Ev cow*test *.mp3"));
    }

    #[test]
    fn prop_checkGrepRe3() {
        assert!(emits(check_grep_re(), "grep --regex=*.mp3 file"));
    }

    #[test]
    fn prop_checkGrepRe4() {
        assert!(!emits(check_grep_re(), "grep foo *.mp3"));
    }

    #[test]
    fn prop_checkGrepRe5() {
        assert!(!emits(check_grep_re(), "grep-v  --regex=moo *"));
    }

    #[test]
    fn prop_checkGrepRe6() {
        assert!(!emits(check_grep_re(), "grep foo \\*.mp3"));
    }

    #[test]
    fn prop_checkGrepRe7() {
        assert!(emits(check_grep_re(), "grep *foo* file"));
    }

    #[test]
    fn prop_checkGrepRe8() {
        assert!(emits(check_grep_re(), "ls | grep foo*.jpg"));
    }

    #[test]
    fn prop_checkGrepRe9() {
        assert!(!emits(check_grep_re(), "grep '[0-9]*' file"));
    }

    #[test]
    fn prop_checkGrepRe10() {
        assert!(!emits(check_grep_re(), "grep '^aa*' file"));
    }

    #[test]
    fn prop_checkGrepRe11() {
        assert!(!emits(check_grep_re(), "grep --include=*.png foo"));
    }

    #[test]
    fn prop_checkGrepRe12() {
        assert!(!emits(check_grep_re(), "grep -F 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe13() {
        assert!(!emits(check_grep_re(), "grep -- -foo bar*"));
    }

    #[test]
    fn prop_checkGrepRe14() {
        assert!(!emits(check_grep_re(), "grep -e -foo bar*"));
    }

    #[test]
    fn prop_checkGrepRe15() {
        assert!(!emits(check_grep_re(), "grep --regex -foo bar*"));
    }

    #[test]
    fn prop_checkGrepRe16() {
        assert!(!emits(check_grep_re(), "grep --include 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe17() {
        assert!(!emits(check_grep_re(), "grep --exclude 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe18() {
        assert!(!emits(check_grep_re(), "grep --exclude-dir 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe19() {
        assert!(emits(check_grep_re(), "grep -- 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe20() {
        assert!(!emits(check_grep_re(), "grep --fixed-strings 'Foo*' file"));
    }

    #[test]
    fn prop_checkGrepRe21() {
        assert!(!emits(check_grep_re(), "grep -o 'x*' file"));
    }

    #[test]
    fn prop_checkGrepRe22() {
        assert!(!emits(check_grep_re(), "grep --only-matching 'x*' file"));
    }

    #[test]
    fn prop_checkGrepRe23() {
        assert!(!emits(check_grep_re(), "grep '.*' file"));
    }

    #[test]
    fn prop_checkDeprecatedEgrep() {
        assert!(emits(check_deprecated_egrep(), "egrep '.+'"));
    }

    #[test]
    fn prop_checkGrepSendsPipefail1() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cat file | grep -q pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail2() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cat file | grep --quiet pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail3() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cat file | grep -iq pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail4() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | cmd2 | grep -q pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail5() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -euo pipefail; cmd | grep -q foo"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail6() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; if cmd | grep -m 2 foo | cmd2; then true; fi"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefail7() {
        assert!(emits(
            check_grep_sends_pipefail(),
            "set -e -o pipefail; cmd | grep -L foo | cmd2"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN1() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "cat file | grep -q pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN2() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; grep -q pattern file"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN3() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cat file | grep pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN4() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; grep -q pattern | cat"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN5() {
        assert!(!emits(check_grep_sends_pipefail(), "grep -q pattern file"));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN6() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | bash -c 'grep -q pattern file'"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN7() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | grep -e -q"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN8() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | grep -eq pattern"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN9() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | grep --regexp -q"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN10() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd1 | grep -- -q"
        ));
    }

    #[test]
    fn prop_checkGrepSendsPipefailN11() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cmd | grep -m 2 foo | cmd2"
        ));
    }

    #[test]
    fn prop_checkEgrepSendsPipefail1() {
        assert!(emits(
            check_egrep_sends_pipefail(),
            "set -o pipefail; cat file | egrep -q pattern"
        ));
    }

    #[test]
    fn prop_checkFgrepSendsPipefail1() {
        assert!(emits(
            check_fgrep_sends_pipefail(),
            "set -o pipefail; cat file | fgrep -q pattern"
        ));
    }

    #[test]
    fn grep_silent_does_not_count_as_early_exit() {
        assert!(!emits(
            check_grep_sends_pipefail(),
            "set -o pipefail; cat file | grep --silent pattern"
        ));
    }

    #[test]
    fn prop_checkDeprecatedFgrep() {
        assert!(emits(check_deprecated_fgrep(), "fgrep '*' files"));
    }
}
