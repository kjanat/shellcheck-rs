//! Wildcards and regular expressions in the wrong place or badly quoted.
//!
//! SC2049, SC2053, SC2076, SC2081, SC2101, SC2102, SC2254, SC2330

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::places::get_closest_command;
use crate::facts::words::is_confused_glob_regex;
use crate::facts::words::is_glob;
use crate::facts::words::is_quoteable_expansion;
use crate::script::commands::is_command_match;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// SC2053 / SC2081 / SC2330 — `checkComparisonAgainstGlob`.
pub fn check_comparison_against_glob(params: &Parameters, t: &Token, out: &mut Out) {
    use ConditionType::DoubleBracket;
    use ConditionType::SingleBracket;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_NormalWord;
    use InnerToken::TC_Binary;
    if let TC_Binary { typ, op, rhs, .. } = &*t.inner {
        let op_is_eq = matches!(op.as_str(), "=" | "==" | "!=");
        // Clause 1: [[ x == $unquoted ]] where rhs is a lone T_DollarBraced word.
        if *typ == DoubleBracket
            && op_is_eq
            && let T_NormalWord(parts) = &*rhs.inner
            && parts.len() == 1
            && matches!(&*parts[0].inner, T_DollarBraced { .. })
        {
            warn(
                out,
                rhs.id(),
                2053,
                &format!("Quote the right-hand side of {op} in [[ ]] to prevent glob matching."),
            );
            return;
        }
        // Clause 2: [ x = glob ]
        if *typ == SingleBracket && op_is_eq && is_glob(rhs) {
            let msg = if params.dialect.has(Feature::PatternsInDoubleBrackets) {
                "[ .. ] can't match globs. Use [[ .. ]] or case statement."
            } else {
                "[ .. ] can't match globs. Use a case statement."
            };
            err(out, rhs.id(), 2081, msg);
            return;
        }
        // Clause 3: BusyBox [[ x == glob ]]
        if *typ == DoubleBracket
            && params.dialect.has(Feature::DoubleBrackets)
            && !params.dialect.has(Feature::PatternsInDoubleBrackets)
            && op_is_eq
            && is_glob(rhs)
        {
            err(
                out,
                rhs.id(),
                2330,
                "BusyBox [[ .. ]] does not support glob matching. Use a case statement.",
            );
        }
    }
}

/// SC2254 — `checkCaseAgainstGlob`.
pub fn check_case_against_glob(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_CaseExpression { cases, .. } = &*t.inner {
        for (_, patterns, _) in cases {
            for expr in patterns {
                if let InnerToken::T_NormalWord(list) = &*expr.inner
                    && !is_glob(expr)
                    && list.iter().any(is_quoteable_expansion)
                {
                    warn(
                        out,
                        expr.id(),
                        2254,
                        "Quote expansions in case patterns to match literally rather than as a glob.",
                    );
                }
            }
        }
    }
}

pub fn check_quoted_cond_regex(_params: &Parameters, t: &Token, out: &mut Out) {
    let rhs = match &*t.inner {
        InnerToken::TC_Binary { op, rhs, .. } if op == "=~" => rhs,
        _ => return,
    };
    let is_quoted = match &*rhs.inner {
        InnerToken::T_NormalWord(parts) if parts.len() == 1 => matches!(
            &*parts[0].inner,
            InnerToken::T_DoubleQuoted(_) | InnerToken::T_SingleQuoted(_)
        ),
        _ => false,
    };
    if is_quoted && !is_constant_non_re(rhs) {
        warn(
            out,
            rhs.id(),
            2076,
            "Remove quotes from right-hand side of =~ to match as a regex rather than literally.",
        );
    }
}

/// SC2049 — `checkGlobbedRegex`.
pub fn check_globbed_regex(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Binary {
        typ: ConditionType::DoubleBracket,
        op,
        rhs,
        ..
    } = &*t.inner
        && op == "=~"
    {
        let s = oversimplify(rhs).concat();
        if is_confused_glob_regex(&s) {
            warn(
                out,
                rhs.id(),
                2049,
                "=~ is for regex, but this looks like a glob. Use = instead.",
            );
        }
    }
}

/// SC2101 / SC2102 — `checkCharRangeGlob`.
pub fn check_char_range_glob(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Glob(str) = &*t.inner {
        if !(str.starts_with('[') && str.ends_with(']')) {
            return;
        }
        if is_ignored_command(params, t) || is_dereferenced(params, t) {
            return;
        }
        // contents = dropNegation . drop 1 . take (len-1)
        let chars: Vec<char> = str.chars().collect();
        let inner: String = chars[1..chars.len() - 1].iter().collect();
        let contents = drop_negation(&inner);

        if contents.starts_with(':') && contents.ends_with(':') && contents != ":" {
            warn(
                out,
                t.id(),
                2101,
                "Named class needs outer [], e.g. [[:digit:]].",
            );
        } else if !contents.contains('[') && has_dupes(&contents) {
            info(
                out,
                t.id(),
                2102,
                "Ranges can only match single chars (mentioned due to duplicates).",
            );
        }
    }
}

fn has_metachars(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '[' | ']' | '*' | '.' | '+' | '(' | ')' | '|'))
}

/// `isConstantNonRe`: a literal with no regex metacharacters.
fn is_constant_non_re(t: &Token) -> bool {
    get_literal_string(t).is_some_and(|s| !has_metachars(&s))
}

fn drop_negation(s: &str) -> String {
    match s.chars().next() {
        Some('!' | '^') => s.chars().skip(1).collect(),
        _ => s.to_string(),
    }
}

fn has_dupes(contents: &str) -> bool {
    let mut counts = std::collections::HashMap::new();
    for c in contents.chars().filter(|c| *c != '-') {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    counts.values().any(|&v| v > 1)
}

fn is_ignored_command(params: &Parameters, t: &Token) -> bool {
    get_closest_command(params, t)
        .is_some_and(|cmd| is_command_match(cmd, |s| s == "tr" || s == "read"))
}

fn is_dereferenced(params: &Parameters, t: &Token) -> bool {
    use InnerToken::T_SimpleCommand;
    use InnerToken::TC_Binary;
    use InnerToken::TC_Unary;
    for node in get_path(params, t) {
        match &*node.inner {
            TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                ..
            } => {
                return ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str());
            }
            TC_Unary { op, .. } => return op == "-v",
            T_SimpleCommand { .. } => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_case_against_glob;
    use super::check_char_range_glob;
    use super::check_comparison_against_glob;
    use super::check_globbed_regex;
    use super::check_quoted_cond_regex;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkQuotedCondRegex1() {
        assert!(emits(check_quoted_cond_regex, "[[ $foo =~ \"bar.*\" ]]"));
    }

    #[test]
    fn prop_checkQuotedCondRegex2() {
        assert!(emits(check_quoted_cond_regex, "[[ $foo =~ '(cow|bar)' ]]"));
    }

    #[test]
    fn prop_checkQuotedCondRegex3() {
        assert!(!emits(check_quoted_cond_regex, "[[ $foo =~ $foo ]]"));
    }

    #[test]
    fn prop_checkQuotedCondRegex4() {
        assert!(!emits(check_quoted_cond_regex, "[[ $foo =~ \"bar\" ]]"));
    }

    #[test]
    fn prop_checkQuotedCondRegex5() {
        assert!(!emits(check_quoted_cond_regex, "[[ $foo =~ 'cow bar' ]]"));
    }

    #[test]
    fn prop_checkQuotedCondRegex6() {
        assert!(emits(check_quoted_cond_regex, "[[ $foo =~ 'cow|bar' ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex1() {
        assert!(emits(check_globbed_regex, "[[ $foo =~ *foo* ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex2() {
        assert!(emits(check_globbed_regex, "[[ $foo =~ f* ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex3() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ $foo ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex4() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ ^c.* ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex5() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ \\* ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex6() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ (o*) ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex7() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ \\*foo ]]"));
    }

    #[test]
    fn prop_checkGlobbedRegex8() {
        assert!(!emits(check_globbed_regex, "[[ $foo =~ x\\* ]]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob() {
        assert!(emits(check_comparison_against_glob, "[[ $cow == $bar ]]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob2() {
        assert!(!emits(
            check_comparison_against_glob,
            "[[ $cow == \"$bar\" ]]"
        ));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob3() {
        assert!(emits(check_comparison_against_glob, "[ $cow = *foo* ]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob4() {
        assert!(!emits(check_comparison_against_glob, "[ $cow = foo ]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob5() {
        assert!(emits(check_comparison_against_glob, "[[ $cow != $bar ]]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob6() {
        assert!(emits(check_comparison_against_glob, "[ $f != /* ]"));
    }

    #[test]
    fn prop_checkComparisonAgainstGlob7() {
        assert!(emits_code(
            check_comparison_against_glob,
            "#!/bin/busybox sh\n[[ $f == *foo* ]]",
            2330
        ));
    }

    #[test]
    fn prop_checkCaseAgainstGlob1() {
        assert!(emits(
            check_case_against_glob,
            "case foo in lol$n) foo;; esac"
        ));
    }

    #[test]
    fn prop_checkCaseAgainstGlob2() {
        assert!(emits(
            check_case_against_glob,
            "case foo in $(foo)) foo;; esac"
        ));
    }

    #[test]
    fn prop_checkCaseAgainstGlob3() {
        assert!(!emits(
            check_case_against_glob,
            "case foo in *$bar*) foo;; esac"
        ));
    }

    /// Bash takes the space into the set: with a file `a`, both words give `a`.
    #[test]
    fn a_set_with_an_escaped_space_is_a_set() {
        assert!(emits(check_char_range_glob, "ls [a\\ a]*"));
        assert!(!emits(check_char_range_glob, "ls [a\\ b]*"));
    }

    #[test]
    fn prop_checkCharRangeGlob1() {
        assert!(emits(check_char_range_glob, "ls *[:digit:].jpg"));
    }

    #[test]
    fn prop_checkCharRangeGlob2() {
        assert!(!emits(check_char_range_glob, "ls *[[:digit:]].jpg"));
    }

    #[test]
    fn prop_checkCharRangeGlob3() {
        assert!(emits(check_char_range_glob, "ls [10-15]"));
    }

    #[test]
    fn prop_checkCharRangeGlob4() {
        assert!(!emits(check_char_range_glob, "ls [a-zA-Z]"));
    }

    #[test]
    fn prop_checkCharRangeGlob5() {
        assert!(!emits(check_char_range_glob, "tr -d [aa]"));
    }

    #[test]
    fn prop_checkCharRangeGlob6() {
        assert!(!emits(check_char_range_glob, "[[ $x == [!!]* ]]"));
    }

    #[test]
    fn prop_checkCharRangeGlob7() {
        assert!(!emits(check_char_range_glob, "[[ -v arr[keykey] ]]"));
    }

    #[test]
    fn prop_checkCharRangeGlob8() {
        assert!(!emits(check_char_range_glob, "[[ arr[keykey] -gt 1 ]]"));
    }

    #[test]
    fn prop_checkCharRangeGlob9() {
        assert!(!emits(check_char_range_glob, "read arr[keykey]"));
    }
}
