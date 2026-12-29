//! `tr`: words, brackets and ranges in its sets.
//!
//! SC2018, SC2019, SC2020, SC2021, SC2060

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::words::is_glob;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::literals::get_literal_string;
use crate::script::tree::Token;

pub fn check_tr() -> CommandCheck {
    CommandCheck::new(Basename("tr"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        for w in word_args(words) {
            tr_arg(w, out);
        }
    })
}

fn tr_arg(word: &Token, out: &mut Out) {
    if is_glob(word) {
        // The user will go [ab] -> '[ab]' -> 'ab'. Fixme?
        warn(
            out,
            word.id(),
            2060,
            "Quote parameters to tr to prevent glob expansion.",
        );
        return;
    }
    match get_literal_string(word) {
        Some(ref s) if s == "a-z" => {
            info(
                out,
                word.id(),
                2018,
                "Use '[:lower:]' to support accents and foreign alphabets.",
            );
        }
        Some(ref s) if s == "A-Z" => {
            info(
                out,
                word.id(),
                2019,
                "Use '[:upper:]' to support accents and foreign alphabets.",
            );
        }
        Some(s) => {
            if !(s.starts_with('-') || s.contains("[:")) && tr_duplicated(&s) {
                info(
                    out,
                    word.id(),
                    2020,
                    "tr replaces sets of chars, not words (mentioned due to duplicates).",
                );
            }
            if !(s.starts_with("[:") || s.starts_with("[="))
                && s.starts_with('[')
                && s.ends_with(']')
                && s.chars().count() > 2
                && !s.contains('*')
            {
                info(
                    out,
                    word.id(),
                    2021,
                    "Don't use [] around classes in tr, it replaces literal square brackets.",
                );
            }
        }
        None => {}
    }
}

fn tr_duplicated(s: &str) -> bool {
    let relevant: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
    let mut seen = std::collections::HashSet::new();
    for c in &relevant {
        if !seen.insert(*c) {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_tr;
    use crate::test_support::emits;

    // SC2194 — constant case word

    #[test]
    fn prop_checkTr1() {
        assert!(emits(check_tr(), "tr [a-f] [A-F]"));
    }

    #[test]
    fn prop_checkTr2() {
        assert!(emits(check_tr(), "tr 'a-z' 'A-Z'"));
    }

    #[test]
    fn prop_checkTr2a() {
        assert!(emits(check_tr(), "tr '[a-z]' '[A-Z]'"));
    }

    #[test]
    fn prop_checkTr3() {
        assert!(!emits(check_tr(), "tr -d '[:lower:]'"));
    }

    #[test]
    fn prop_checkTr3a() {
        assert!(!emits(check_tr(), "tr -d '[:upper:]'"));
    }

    #[test]
    fn prop_checkTr3b() {
        assert!(!emits(check_tr(), "tr -d '|/_[:upper:]'"));
    }

    #[test]
    fn prop_checkTr4() {
        assert!(!emits(check_tr(), "ls [a-z]"));
    }

    #[test]
    fn prop_checkTr5() {
        assert!(emits(check_tr(), "tr foo bar"));
    }

    #[test]
    fn prop_checkTr6() {
        assert!(emits(check_tr(), "tr 'hello' 'world'"));
    }

    #[test]
    fn prop_checkTr8() {
        assert!(!emits(check_tr(), "tr aeiou _____"));
    }

    #[test]
    fn prop_checkTr9() {
        assert!(!emits(check_tr(), "a-z n-za-m"));
    }

    #[test]
    fn prop_checkTr10() {
        assert!(!emits(check_tr(), "tr --squeeze-repeats rl lr"));
    }

    #[test]
    fn prop_checkTr11() {
        assert!(!emits(check_tr(), "tr abc '[d*]'"));
    }

    #[test]
    fn prop_checkTr12() {
        assert!(!emits(check_tr(), "tr '[=e=]' 'e'"));
    }
}
