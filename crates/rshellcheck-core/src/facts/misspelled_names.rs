//! Which name a script means where it reads a variable that nothing sets.
//!
//! `GIT_AUTHOR_NAME` and `GIT_AUTHOR_DATE` differ in two letters, and are two variables. `VERSOIN` and
//! `VERSION` differ in as many. What tells them apart: a typo makes a word that the script has nowhere
//! else.

use crate::facts::context::Parameters;
use crate::facts::one_sided_variables::names_that_are_set;
use crate::facts::variables::StackData;
use crate::script::literals::get_literal_string;
use crate::script::names::is_variable_name;
use crate::script::tree::InnerToken;
use std::cell::OnceCell;
use std::collections::HashMap;

/// A shorter word is one typo away from too many others, as `LS` from `LF`.
const SHORTEST_WORD: usize = 4;

/// Two names of this length that differ in one letter are hardly two variables.
const LONG_NAME: usize = 12;

/// A name that stands in the script this often is no slip.
const OFTEN: usize = 3;

/// The names in a script, to find the one that a misspelled name means.
pub struct KnownNames<'a> {
    params: &'a Parameters,
    /// The variables that the script sets.
    pub set: Vec<&'a str>,
    /// Each name in the script, with how often it stands there.
    written: OnceCell<HashMap<String, usize>>,
}

impl<'a> KnownNames<'a> {
    /// The names in the script of `params`.
    #[must_use]
    pub fn of(params: &'a Parameters) -> Self {
        let set = names_that_are_set(params).into_iter();
        Self {
            params,
            set: set
                .filter(|name| is_variable_name(params.dialect, name))
                .collect(),
            written: OnceCell::new(),
        }
    }

    /// The variable that the script sets and `name`, which is in capitals, is a misspelling of. Often
    /// `$ROOT` comes from outside and `root` is the script's own.
    #[must_use]
    pub fn meant_by(&self, name: &str) -> Option<&'a str> {
        let find = |is_meant: &dyn Fn(&str) -> bool| {
            let mut candidates = self.set.iter().copied();
            candidates.find(|other| {
                *other != name
                    && !other.contains(char::is_lowercase)
                    && digits(name).eq(digits(other))
                    && is_meant(other)
            })
        };
        find(&|other| has_the_same_letters(name, other))
            .or_else(|| find(&|other| self.has_a_typo_in_a_word(name, other)))
            .or_else(|| find(&|other| self.is_a_rare_form(name, other)))
    }

    /// Whether one word of the name has a typo, and the script has that word nowhere else.
    fn has_a_typo_in_a_word(&self, name: &str, other: &str) -> bool {
        the_word_with_a_typo(name, other).is_some_and(|(word, other)| {
            other.chars().count() >= SHORTEST_WORD
                && self.times_written(name) < OFTEN
                && !self.is_written_elsewhere(&word, name)
        })
    }

    /// Whether the name is long, one typo away from the other, and stands there once where the other
    /// does often.
    fn is_a_rare_form(&self, name: &str, other: &str) -> bool {
        other.chars().count() >= LONG_NAME
            && the_word_with_a_typo(name, other).is_some()
            && self.times_written(name) == 1
            && self.times_written(other) >= OFTEN
    }

    fn times_written(&self, name: &str) -> usize {
        self.written().get(name).copied().unwrap_or(0)
    }

    fn is_written_elsewhere(&self, word: &str, name: &str) -> bool {
        let mut others = self.written().keys().filter(|other| *other != name);
        others.any(|other| words_of(other).iter().any(|other| other == word))
    }

    fn written(&self) -> &HashMap<String, usize> {
        self.written.get_or_init(|| self.names_in_the_script())
    }

    fn names_in_the_script(&self) -> HashMap<String, usize> {
        let mut written = HashMap::new();
        for entry in &self.params.variable_flow {
            if let StackData::Assignment(_, _, name, _) | StackData::Reference(_, _, name) = entry {
                written.entry(name.clone()).or_default();
            }
        }
        self.params.root.visit_preorder(&mut |token| {
            let coproc_name;
            let text = match &*token.inner {
                InnerToken::T_Literal(text)
                | InnerToken::T_SingleQuoted(text)
                | InnerToken::T_DollarSingleQuoted(text)
                | InnerToken::T_Function { name: text, .. }
                | InnerToken::T_Assignment { var: text, .. }
                | InnerToken::T_ForIn { var: text, .. }
                | InnerToken::T_SelectIn { var: text, .. }
                | InnerToken::T_FdRedirect { fd: text, .. }
                | InnerToken::TA_Variable { name: text, .. } => text,
                InnerToken::T_CoProc {
                    name: Some(name), ..
                } => {
                    coproc_name = get_literal_string(name).unwrap_or_default();
                    &coproc_name
                }
                _ => return,
            };
            let names = text.split(|c: char| !c.is_alphanumeric() && c != '_');
            for name in names.filter(|name| !name.is_empty()) {
                *written.entry(name.to_string()).or_default() += 1;
            }
        });
        written
    }
}

fn digits(name: &str) -> impl Iterator<Item = char> {
    name.chars().filter(char::is_ascii_digit)
}

/// `ISO_PATH` and `ISOPATH`.
fn has_the_same_letters(name: &str, other: &str) -> bool {
    other.chars().count() >= SHORTEST_WORD && words_of(name).concat() == words_of(other).concat()
}

/// The only word that differs between the names, and the word it is a typo of.
fn the_word_with_a_typo(name: &str, other: &str) -> Option<(String, String)> {
    let (words, others) = (words_of(name), words_of(other));
    if words.len() != others.len() {
        return None;
    }
    let mut different = words
        .into_iter()
        .zip(others)
        .filter(|(word, other)| word != other);
    let pair = different.next()?;
    (different.next().is_none() && is_one_typo(&pair.0, &pair.1)).then_some(pair)
}

/// The words of a name in capitals: `MY`, `FILE` and `NAME` for `MY_fileName`.
fn words_of(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = '_';
    for c in name.chars() {
        if c == '_' || (before.is_lowercase() && c.is_uppercase()) {
            words.push(String::new());
        }
        if c != '_'
            && let Some(word) = words.last_mut()
        {
            word.extend(c.to_uppercase());
        }
        before = c;
    }
    words.retain(|word| !word.is_empty());
    words
}

/// Whether one letter is missing, added or another one, or two next to each other are swapped. An `S`
/// at the end makes a plural, and another first letter another word: `CFLAGS` and `FFLAGS`.
fn is_one_typo(word: &str, other: &str) -> bool {
    let is_plural = |word: &str, other: &str| word.strip_suffix(['s', 'S']) == Some(other);
    if is_plural(word, other) || is_plural(other, word) {
        return false;
    }
    let (word, other): (Vec<_>, Vec<_>) = (word.chars().collect(), other.chars().collect());
    let same_start = word.iter().zip(&other).take_while(|(a, b)| a == b).count();
    let (word, other) = (&word[same_start..], &other[same_start..]);
    let same_end = word.iter().rev().zip(other.iter().rev());
    let same_end = same_end.take_while(|(a, b)| a == b).count();
    match (
        &word[..word.len() - same_end],
        &other[..other.len() - same_end],
    ) {
        ([_], [_]) => same_start > 0,
        ([_], []) | ([], [_]) => true,
        ([a, b], [c, d]) => a == d && b == c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_one_typo;
    use super::words_of;
    use crate::checks::variables::unassigned::check_unassigned_references;
    use crate::test_support::tree_emits;

    #[test]
    fn a_misspelled_name_is_reported() {
        for script in [
            "VERSION=1; echo $VERSOIN",
            "APP_VERSION=1; echo $APP_VERSOIN",
            "VERSION=1; echo $VERSIO",
            "VERSION=1; echo $VERSIION",
            "VERSION=1; echo $VERSIIN",
            "ISOPATH=1; echo $ISO_PATH",
            "DISK_SIZE=1; echo $DISKSIZE",
        ] {
            assert!(tree_emits(check_unassigned_references, script), "{script}");
        }
    }

    #[test]
    fn another_name_is_no_misspelling() {
        for script in [
            "GIT_AUTHOR_DATE=1; echo $GIT_AUTHOR_NAME",
            "SHELLSPEC_LS=1; echo $SHELLSPEC_LF",
            "MB_DB_PASS=1; echo $PG_DB_PASS",
            "DISK1=1; echo $DISK2",
            "REMOTE=1; echo $REMOTES",
            "CFLAGS=1; echo $FFLAGS",
            "root=1; echo $ROOT",
        ] {
            assert!(!tree_emits(check_unassigned_references, script), "{script}");
        }
    }

    #[test]
    fn a_word_that_the_script_has_elsewhere_is_no_typo() {
        for script in [
            "FILE=1; echo $FIRE; cat /etc/fire",
            "FILE=1; echo $FIRE $FIRE_DIR",
            "FILE=1; echo $FIRE; echo 'no fire'",
        ] {
            assert!(!tree_emits(check_unassigned_references, script), "{script}");
        }
    }

    #[test]
    fn a_name_that_stands_there_often_is_no_typo() {
        let twice = "P4PORT=1; set_port P4DPORT; echo $P4DPORT";
        assert!(tree_emits(check_unassigned_references, twice));
        let often = format!("{twice}; p4d -p $P4DPORT");
        assert!(!tree_emits(check_unassigned_references, &often));
        let in_arithmetic = format!("{twice}; echo $((P4DPORT + 1))");
        assert!(!tree_emits(check_unassigned_references, &in_arithmetic));
    }

    #[test]
    fn a_long_name_that_stands_there_once_is_a_misspelling_of_one_that_does_often() {
        let often = "BUNDLE_REPO_URI=$BASE_URL; echo $BUNDLE_REPO_URI; \
                     check 'clone $BUNDLE_REPO_URI; fetch $BUNDLE_REPO_URI'";
        let once = format!("{often}; echo $BUNDLE_REPO_URL");
        assert!(tree_emits(check_unassigned_references, &once));
        let twice = format!("{once} $BUNDLE_REPO_URL");
        assert!(!tree_emits(check_unassigned_references, &twice));
    }

    #[test]
    fn every_way_to_set_a_name_counts_as_one_place() {
        for set in [
            "BUNDLE_REPO_URI=1",
            "exec {BUNDLE_REPO_URI}>/tmp/f",
            "coproc BUNDLE_REPO_URI { cat; }",
        ] {
            let read = "echo $BUNDLE_REPO_URI $BUNDLE_REPO_URI $BUNDLE_REPO_URL";
            let script = format!("{set}; {read}");
            assert!(tree_emits(check_unassigned_references, &script), "{script}");
        }
    }

    #[test]
    fn a_long_name_with_another_word_is_no_misspelling() {
        for (set, read) in [
            ("PROJECT_CFLAGS", "PROJECT_FFLAGS"),
            ("BACKUP_USER_DIR", "BACKUP_USERS_DIR"),
        ] {
            let script = format!("{set}=1; echo ${set} ${set}; echo ${read}");
            assert!(
                !tree_emits(check_unassigned_references, &script),
                "{script}"
            );
        }
    }

    #[test]
    fn a_name_has_words_between_underscores_and_before_capitals() {
        assert_eq!(words_of("MY_fileName"), ["MY", "FILE", "NAME"]);
        assert_eq!(words_of("__VERSION"), ["VERSION"]);
    }

    #[test]
    fn two_mistakes_are_no_typo() {
        assert!(is_one_typo("VERSOIN", "VERSION"));
        assert!(!is_one_typo("VERSOI", "VERSION"));
        assert!(!is_one_typo("NAME", "DATE"));
        assert!(!is_one_typo("USERS", "USER"));
    }
}
