//! Letters outside ASCII, which the oracle takes for letters of a name in other places than a shell.

use super::agree_or_explain;
use super::classes::Deviation;
use super::codes;
use super::dialects::UNKNOWN_INTERPRETER_CODES;
use super::dialects::named_dialect_includes;
use super::dialects::port_dialect;
use super::dialects::port_parameters;
use super::dialects::shell_hint;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;
use rshellcheck_core::shells::feature::Feature;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::hash_map::Entry;

/// Whether a character can stand in the name of a function, for the port and for upstream.
fn is_in_a_function_name(dialect: Dialect, character: char) -> bool {
    character.is_ascii_alphanumeric()
        || "_#:+?-./^@,".contains(character)
        || is_a_letter(dialect, character)
}

/// Whether one of the tools takes this character outside ASCII in a name: a letter with a case for
/// upstream, and for the port in a shell such as ksh each letter.
fn is_a_letter(dialect: Dialect, character: char) -> bool {
    rshellcheck_core::script::parser::is_cased_letter_outside_ascii(character)
        || dialect.has(Feature::LettersOutsideAsciiInNames)
            && rshellcheck_core::script::names::is_letter_outside_ascii(dialect, character)
}

/// The text without the blanks and the line continuations at its start, which `spacing` skips.
fn after_spacing(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        match rest.strip_prefix("\\\n") {
            Some(next_line) => rest = next_line,
            None => return rest,
        }
    }
}

/// The words that name a function and hold a letter outside ASCII that has a case: each one
/// before a `(` or after `function`. Both tools take the letter there, as bash does, and look
/// for parameters after any `(` (SC1065).
fn function_names_with_a_case(dialect: Dialect, script: &str) -> HashSet<&str> {
    let mut names = HashSet::new();
    let mut follows_function = false;
    let mut rest = script;
    loop {
        let end = rest
            .find(|c| !is_in_a_function_name(dialect, c))
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        // Only after such a word, so that no spacing is read more than once.
        if word.chars().any(|c| is_a_letter(dialect, c))
            && (follows_function || after_spacing(tail).starts_with('('))
        {
            names.insert(word);
        }
        let Some(separator) = tail.chars().next() else {
            return names;
        };
        follows_function = word == "function" && [' ', '\t'].contains(&separator);
        rest = if follows_function {
            after_spacing(tail)
        } else {
            &tail[separator.len_utf8()..]
        };
    }
}

/// `text` with another letter for each letter outside ASCII that has a case, except in a word
/// that is one of `names`. Such a word still names a variable after `$`, `${`, `for` or
/// `select`, and before `=` or `[`. A letter right after one of `kept_after` stays too. With
/// `only_after`, only a word right after that character changes.
fn with_other_letters(
    dialect: Dialect,
    text: &str,
    names: &HashSet<&str>,
    kept_after: &[char],
    only_after: Option<char>,
    other: impl Fn(char) -> char,
) -> String {
    let mut changed = String::with_capacity(text.len());
    let mut rest = text;
    let mut follows_loop = false;
    loop {
        let end = rest
            .find(|c| !is_in_a_function_name(dialect, c))
            .unwrap_or(rest.len());
        let (word, tail) = rest.split_at(end);
        let names_a_variable =
            follows_loop || changed.ends_with(['$', '{', '!']) || tail.starts_with(['=', '[']);
        let is_elsewhere = only_after.is_some_and(|c| !changed.ends_with(c));
        if is_elsewhere || names.contains(word) && !names_a_variable {
            changed.push_str(word);
        } else {
            let mut is_kept = changed.ends_with(kept_after);
            changed.extend(word.chars().map(|c| {
                let stays = std::mem::take(&mut is_kept) || !is_a_letter(dialect, c);
                if stays { c } else { other(c) }
            }));
        }
        let Some(separator) = tail.chars().next() else {
            return changed;
        };
        follows_loop = ["for", "select"].contains(&word) && [' ', '\t'].contains(&separator);
        rest = if follows_loop {
            after_spacing(tail)
        } else {
            &tail[separator.len_utf8()..]
        };
        changed.push_str(&tail[..tail.len() - rest.len()]);
    }
}

/// What both tools say about the letter after a `&` (SC1132), a quote (SC1011, SC1078 and SC1079)
/// or a `$"` (SC1135) where it has a case, and don't say about one without. It is no name there.
const CODES_BEFORE_A_LETTER: [i64; 5] = [1132, 1011, 1078, 1079, 1135];

/// `aé references arguments, but none are ever passed` and the finding at its call.
const CODES_WITH_THE_NAME_OF_A_FUNCTION: [i64; 2] = [2119, 2120];

/// The letters outside ASCII with a case that a twin of a script changes.
struct ChangedLetters<'script> {
    dialect: Dialect,
    script: &'script str,
    /// The words that name a function.
    names: HashSet<&'script str>,
    /// The characters with a letter after them that stays.
    kept_after: &'static [char],
    /// The codes that both tools must give at the same places for the script itself, because the
    /// twin has another letter there.
    apart: &'static [i64],
    /// The letters of the twin where the shell takes these letters in names: ASCII letters, so
    /// that both tools take the names. Empty where the shell takes none, and the twin has letters
    /// without a case.
    ascii: HashMap<char, char>,
    /// Whether the shell takes the letters in names, but not in `$é`.
    needs_braces: bool,
}

impl<'script> ChangedLetters<'script> {
    /// A letter after a `\` is part of no name of a variable: both tools read an escape there, or
    /// the name of a command that is no alias.
    const AFTER_A_BACKSLASH: &'static [char] = &['\\'];

    /// All letters that can be part of a name. Where the shell takes them, the twin has another
    /// name in ASCII, also for a function, except in yash: SC3033 is about that name. `None` where
    /// the script leaves no ASCII letter for one of them.
    fn all(script: &'script str, dialect: Dialect) -> Option<Self> {
        let takes_names = dialect.has(Feature::LettersOutsideAsciiInNames);
        let needs_braces = takes_names && !dialect.has(Feature::LettersOutsideAsciiWithoutBraces);
        Some(Self {
            dialect,
            script,
            names: if takes_names && !needs_braces {
                HashSet::new()
            } else {
                function_names_with_a_case(dialect, script)
            },
            kept_after: Self::AFTER_A_BACKSLASH,
            apart: if takes_names {
                &[]
            } else {
                &CODES_BEFORE_A_LETTER
            },
            ascii: if takes_names {
                unused_ascii_letters(dialect, script)?
            } else {
                HashMap::new()
            },
            needs_braces,
        })
    }

    /// All but the letters that the [`CODES_BEFORE_A_LETTER`] are about, so that the comparison
    /// covers these codes too, also behind a loop that ends the port's reading of the script.
    fn in_names(self) -> Self {
        Self {
            kept_after: &['\\', '\'', '"', '`', '&'],
            apart: &[],
            ..self
        }
    }

    /// The text with the letters of the twin, except in the names.
    fn with_twins(&self, text: &str, names: &HashSet<&str>, kept_after: &[char]) -> String {
        let change = |text: &str, only_after, other: &dyn Fn(char) -> char| {
            with_other_letters(self.dialect, text, names, kept_after, only_after, other)
        };
        let twin_of = |letter: char| {
            let ascii = self.ascii.get(&letter).copied();
            ascii.unwrap_or_else(|| without_case(letter))
        };
        if self.needs_braces {
            // `$é` is text, as `$日` is.
            let text = change(text, Some('$'), &without_case);
            change(&text, None, &twin_of)
        } else {
            change(text, None, &twin_of)
        }
    }

    /// The text with the neighbour of each of the letters.
    fn with_neighbours(&self, text: &str, kept_after: &[char]) -> String {
        with_other_letters(
            self.dialect,
            text,
            &self.names,
            kept_after,
            None,
            |letter| neighbour_with_the_same_case(self.dialect, letter),
        )
    }

    /// The script with the letters of the twin.
    fn twin(&self) -> String {
        self.with_twins(self.script, &self.names, self.kept_after)
    }

    /// The script with the neighbour of each of the letters.
    fn neighbour(&self) -> String {
        self.with_neighbours(self.script, self.kept_after)
    }

    /// The findings with the letters of the twin in their messages. Where the shell takes the
    /// letters, a word in a message is the name of a variable, also where a function has the same
    /// name, but for the codes about a function.
    fn for_the_twin(&self, keys: &[CommentKey]) -> Vec<CommentKey> {
        let takes_names = !self.ascii.is_empty();
        let none = HashSet::new();
        Self::renamed(keys, |code, message| {
            let names = if takes_names && !CODES_WITH_THE_NAME_OF_A_FUNCTION.contains(&code) {
                &none
            } else {
                &self.names
            };
            self.with_twins(message, names, Self::AFTER_A_BACKSLASH)
        })
    }

    /// The findings with the neighbour of each of the letters in their messages.
    fn for_the_neighbour(&self, keys: &[CommentKey]) -> Vec<CommentKey> {
        Self::renamed(keys, |_, message| {
            self.with_neighbours(message, Self::AFTER_A_BACKSLASH)
        })
    }

    /// The findings with their messages changed. SC1001 names the letter after a `\`. A message
    /// about a letter of the script that stays changes too, so the script stays a difference.
    fn renamed(keys: &[CommentKey], change: impl Fn(i64, &str) -> String) -> Vec<CommentKey> {
        keys.iter()
            .map(|k| CommentKey {
                message: if k.code == 1001 {
                    k.message.clone()
                } else {
                    change(k.code, &k.message)
                },
                ..k.clone()
            })
            .collect()
    }
}

/// An ASCII letter that a script does not have, for each letter outside ASCII with a case in it.
/// The pairs of a small and a capital letter stay pairs. `None` where too few are left, or where
/// two letters would get the same one.
fn unused_ascii_letters(dialect: Dialect, script: &str) -> Option<HashMap<char, char>> {
    let mut unused = ('a'..='z')
        .rev()
        .filter(|c| !script.contains([*c, c.to_ascii_uppercase()]));
    let mut pairs: HashMap<String, char> = HashMap::new();
    let mut letters = HashMap::new();
    for letter in script.chars() {
        if letters.contains_key(&letter) || !is_a_letter(dialect, letter) {
            continue;
        }
        let small = match pairs.entry(letter.to_lowercase().collect()) {
            Entry::Occupied(pair) => *pair.get(),
            Entry::Vacant(pair) => *pair.insert(unused.next()?),
        };
        let ascii = if letter.is_lowercase() {
            small
        } else {
            small.to_ascii_uppercase()
        };
        if letters.values().any(|other| *other == ascii) {
            return None;
        }
        letters.insert(letter, ascii);
    }
    Some(letters)
}

/// A letter that has no case, for each letter.
const fn without_case(_: char) -> char {
    '日'
}

/// The letter next to this one that has the same case, or the letter itself where none is.
fn neighbour_with_the_same_case(dialect: Dialect, letter: char) -> char {
    let code = u32::from(letter);
    [code + 1, code.saturating_sub(1)]
        .into_iter()
        .filter_map(char::from_u32)
        .find(|other| is_a_letter(dialect, *other) && other.is_lowercase() == letter.is_lowercase())
        .unwrap_or(letter)
}

/// Whether a finding is an SC3049 on a text with a letter outside ASCII that has a case.
fn is_a_signal_with_a_case(script: &str, k: &CommentKey) -> bool {
    let lines = Lines::of(script);
    k.code == 3049
        && lines
            .byte_at(k.line, k.column)
            .zip(lines.byte_at(k.end_line, k.end_column))
            .and_then(|(start, end)| script.get(start..end))
            .is_some_and(|text| {
                text.contains(rshellcheck_core::script::parser::is_cased_letter_outside_ascii)
            })
}

/// The places of each `$` that starts an expansion for the oracle alone, in the words of the
/// commands that can be a `trap`. The port reads the letter outside ASCII after it as text.
fn dollars_in_traps(script: &str, filename: &str, shell: Option<&str>) -> BTreeSet<usize> {
    use rshellcheck_core::script::tree::InnerToken;
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let lines = Lines::of(script);
    let mut dollars = BTreeSet::new();
    let Some(root) = &parsed.root else {
        return dollars;
    };
    root.visit_preorder(&mut |token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
            return;
        };
        let is_trap = |word| {
            rshellcheck_core::script::literals::get_literal_string(word)
                .is_some_and(|name| name == "trap")
        };
        if !words.iter().any(is_trap) {
            return;
        }
        for word in words {
            let place = parsed.positions.get(&word.id());
            let Some((from, to)) =
                place.and_then(|(from, to)| lines.byte_of(from).zip(lines.byte_of(to)))
            else {
                continue;
            };
            let text = &script[from..to];
            let starts_an_expansion = |at: usize| {
                let backslashes = text[..at].bytes().rev().take_while(|b| *b == b'\\').count();
                backslashes % 2 == 0
                    && text[at + 1..].starts_with(
                        rshellcheck_core::script::parser::is_cased_letter_outside_ascii,
                    )
            };
            dollars.extend(
                text.match_indices('$')
                    .filter(|(at, _)| starts_an_expansion(*at))
                    .map(|(at, _)| from + at),
            );
        }
    });
    dollars
}

/// The SC3049 that a script must have on each text with a letter outside ASCII that has a case:
/// those of the oracle for the script with a `\` before each `$` that starts an expansion for the
/// oracle alone, at their places in the script. The findings of the port have no part in it.
/// `None` where the oracle can't read that script.
fn signals_with_a_case(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    ask: impl Fn(&str) -> Option<Vec<CommentKey>>,
) -> Option<Vec<CommentKey>> {
    let takes_the_letter =
        port_dialect(script, filename, shell).has(Feature::LettersOutsideAsciiWithoutBraces);
    let dollars = if takes_the_letter {
        BTreeSet::new()
    } else {
        dollars_in_traps(script, filename, shell)
    };
    let findings = if dollars.is_empty() {
        oracle.to_vec()
    } else {
        let mut twin = script.to_string();
        for at in dollars.iter().rev() {
            twin.insert(*at, '\\');
        }
        let answer = ask(&twin)?;
        if codes(&answer).contains(&1072) != codes(oracle).contains(&1072) {
            return None;
        }
        answer
    };
    let place = |at: usize| {
        let start = script[..at].rfind('\n').map_or(0, |end| end + 1);
        let line = script[..at].matches('\n').count() + 1;
        let column = script[start..at].chars().count() + 1;
        Some((i64::try_from(line).ok()?, i64::try_from(column).ok()?))
    };
    let dollars: Vec<_> = dollars.into_iter().filter_map(place).collect();
    // From the first `\` on, each one moved what comes after it.
    let without = |line: i64, column: i64| {
        dollars
            .iter()
            .filter(|(on, _)| *on == line)
            .fold(
                column,
                |column, (_, at)| {
                    if *at < column { column - 1 } else { column }
                },
            )
    };
    Some(
        findings
            .into_iter()
            .map(|k| CommentKey {
                column: without(k.line, k.column),
                end_column: without(k.end_line, k.end_column),
                ..k
            })
            .filter(|k| is_a_signal_with_a_case(script, k))
            .collect(),
    )
}

/// The classes of what else differs, where the oracle takes a letter outside ASCII in the name
/// of a variable because it has a case. The twin of the script has a letter without a case for
/// each one, or an ASCII letter where the shell takes the letter in a name. The port must answer
/// the same for both. The oracle must answer the same for another
/// letter with a case, so its answer depends on the case alone, and what it answers for the twin
/// is compared with the port. A code that is apart is no part of the difference: both tools must
/// give the same ones for the script itself.
fn explain_letters(
    classes: &[&'static Deviation],
    letters: &ChangedLetters,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let script = letters.script;
    let twin = letters.twin();
    let neighbour = letters.neighbour();
    if twin == script || neighbour == script {
        return None;
    }
    let ask = |text: &str, shell: Option<&str>| oracle_on_a_twin(runner?, text, filename, shell);
    // Where the oracle refuses the dialect, its answers for the floor tell how it reads the
    // letters.
    let refuses = shell.is_none()
        && oracle
            .iter()
            .any(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code));
    let told = if refuses {
        let parameters = port_parameters(script, filename, shell);
        Some(parameters.map_or("bash", |p| Dialect::from(p.shell).name()))
    } else {
        shell
    };
    let for_the_script = if refuses {
        ask(script, told)?
    } else {
        oracle.to_vec()
    };
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    // SC3049 is about the case of a letter in the name of a signal, and the twin can have none.
    // Both tools must give the same.
    let ask_told = |text: &str| ask(text, told);
    let is_a_signal = |k: &&CommentKey| is_a_signal_with_a_case(script, k) && !keys.contains(k);
    let mut signals = signals_with_a_case(script, filename, told, &for_the_script, ask_told)?;
    if refuses && !named_dialect_includes(script, filename, 3049) {
        signals.clear();
    }
    let agrees = |k: &CommentKey| times(&signals, k) == times(port, k);
    if !port.iter().chain(&signals).filter(is_a_signal).all(agrees) {
        return None;
    }
    let rest: Vec<_> = port.iter().filter(|k| !is_a_signal(k)).cloned().collect();
    let only = |apart: bool, keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_one = |k: &&CommentKey| letters.apart.contains(&k.code) == apart;
        keys.iter().filter(is_one).cloned().collect()
    };
    if only(false, &keys) != letters.for_the_twin(&only(false, &rest)) {
        return None;
    }
    if ask(&neighbour, shell)? != letters.for_the_neighbour(oracle) {
        return None;
    }
    let answer = ask(&twin, shell)?;
    // The oracle reads both letters the same way, and the difference has another cause.
    let for_the_twin = if refuses {
        ask(&twin, told)?
    } else {
        answer.clone()
    };
    let reads_them_the_same =
        letters.for_the_twin(&only(false, &for_the_script)) == only(false, &for_the_twin);
    if reads_them_the_same || only(true, port) != only(true, &for_the_script) {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The evidence of [`explain_letters`] for one of the ways to change the letters. Each one is
/// enough.
pub fn letters_with_a_case(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let dialect = port_dialect(script, filename, shell);
    if !script.contains(|character| is_a_letter(dialect, character)) {
        return None;
    }
    let explain = |letters: &ChangedLetters| {
        explain_letters(classes, letters, filename, shell, port, oracle, runner)
    };
    let all = ChangedLetters::all(script, dialect)?;
    if dialect.has(Feature::LettersOutsideAsciiInNames) {
        // An ASCII letter has a case too, so the twin needs no letter that stays.
        return explain(&all);
    }
    let in_names = ChangedLetters::all(script, dialect)?.in_names();
    explain(&in_names).or_else(|| {
        let is_another = all.twin() != in_names.twin();
        is_another.then(|| explain(&all)).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;

    #[test]
    fn a_letter_with_a_case_needs_the_same_answers_for_a_letter_without_one() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\né=1\necho \"$é\"\n",
            "#!/bin/sh\nfor é in a b; do echo \"$é\"; done\n",
            "#!/bin/bash\naß=1\necho \"$aß\" \"${aß}\" $Σ&Σ\nexec {é}<&-\n",
            // The shells take the letter in the name of a function, and so do both tools.
            "#!/bin/bash\nÉ() { echo \"$1\"; }\nfunction ǆ { É x; }\nß=1 ǆ \"${ß}\"\n",
            // A variable with the name of a function.
            "#!/bin/bash\nß() { echo; }\nß=1\nfor ß in \"$ß\" \"${ß}\"; do ß; done\n",
            // The oracle reads the script as bash only when it is told to.
            "#!/bin/osh\né=1\necho \"$é\" $x\n",
            // The oracle gives SC3049 for the floor of yash, and the rules of yash drop it.
            "#!/bin/yash\ntrap 'echo' é\necho \"$é\"\n",
            // yash takes the letter in `${é}` and not in `$é`.
            "#!/bin/yash\né=1\necho \"$é\" \"$aé\"\n",
            // The message names the file `$é`, as it stands.
            "#!/bin/yash\n. \"$é\"; é=1\n",
            // The port takes the whole name where the shell does, as a name in ASCII.
            "#!/bin/ksh\nfor aé in 1; do echo \"$aé\" \"${aé:-x}\" $((aé + 1)); done\n",
            "#!/bin/zsh\nread -r éa; echo $éa ${É}; É=1\n",
            "#!/bin/yash\né() { local aé; aé=1; }; é; echo \"${aé}\" \"$aé\"\n",
            "#!/bin/ksh\nx=1; echo ${é$x} 'l'été a&é\n",
            // The name of a signal has a case, and the twin has none.
            "#!/bin/sh\ntrap 'echo' \"$é\" ${é}\n",
            // Both tools give SC1132 for each `&`, and neither gives one in the twin.
            "#!/bin/bash\necho a&é=1\ntrap 'a&ß=1' EXIT; echo a&b\n",
            // The same for what comes after a quote, and for a `\` that turns off an alias.
            "#!/bin/bash\necho 'l'été 'a\nb1'é \"c\nd\"É \"$\"é `e\nf`é \"$é\"\n",
            "#!/bin/bash\n\\été \"$é\" \\é `\\\\É \\\\ß`\né=1 \\é\n",
            // The port stops at the loop, and the oracle goes on to the quotes and the `&`.
            "for ß in \"3\n\"\"",
            "#!/bin/dash\nfor Σ in \"a\n\"é",
            "#!/bin/bash\nfor É in 'l'été a&é",
            // A line can continue between the parts of the function's head, and after `for`.
            "#!/bin/bash\né \\\n() { echo; }\né=1; é\n",
            "#!/bin/bash\nmy_é\\\n \\\n ( \\\n ) { echo; }; my_é \"$é\"\n",
            "#!/bin/bash\nfunction \\\n é { echo; }\né\nfor \\\n é in a; do :; done\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            let classes = sanctions(&port, &oracle, Some(&runner));
            let is_added = |name| script.starts_with(&format!("#!/bin/{name}"));
            let mut expected = vec!["letters-outside-ascii"];
            if ["osh", "yash", "zsh"].into_iter().any(is_added) {
                expected.push("added-dialect");
            }
            // The name of the function is a finding of its own for yash.
            if codes(&port).contains(&3033) {
                expected.push("by-shell");
            }
            assert_eq!(classes, expected, "{script}");
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let any: Vec<i64> = port.iter().chain(&oracle).map(|k| k.code).collect();
            for port in changed(&port, &any) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
            for oracle in changed(&oracle, &any) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
        }
    }

    /// Both tools give these for a letter that has a case, and neither for one without. None of
    /// them is about the name of a variable.
    #[test]
    fn a_letter_explains_no_missing_finding_beside_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, codes) in [
            ("#!/bin/bash\ncurl http://h/a&été\n", &[1132][..]),
            ("#!/bin/bash\ncurl http://h/?a=1&été=2\n", &[1132]),
            ("#!/bin/zsh\ncurl http://h/?a=1&été=2\n", &[1132]),
            ("#!/bin/bash\necho 'l'été est lé'\n", &[1011]),
            ("#!/bin/sh\necho 'it'ß \"$ß\"\n", &[1011]),
            (
                "#!/bin/bash\nx=\"foo\nbar\"été\necho \"$x\"\n",
                &[1078, 1079],
            ),
            ("#!/bin/zsh\necho 'foo\nba1'été \"$é\"\n", &[1078, 1079]),
            ("#!/bin/bash\necho `foo\necho `été\n", &[1078, 1079]),
            ("#!/bin/bash\necho \"It costs $\"été\n", &[1135]),
        ] {
            let (port, oracle) = both(script, None, &runner);
            for code in codes {
                let without: Vec<_> = port.iter().filter(|k| k.code != *code).cloned().collect();
                assert!(without.len() < port.len(), "{script}: {code}");
                let classes = sanctioned(script, "-", None, &without, &oracle, Some(&runner));
                assert!(classes.is_empty(), "{script}: {code} {:?}", ids(&classes));
            }
        }
    }

    /// The oracle reads `$é` as an expansion, and gives no SC3049 for it. sh, dash and busybox read
    /// text there, as in `\$é`, and the text is a signal with a small letter.
    #[test]
    fn a_letter_explains_no_missing_sc3049() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for script in [
            "#!/bin/sh\ntrap 'echo' \"$é\"\n",
            "#!/bin/sh\ntrap 'echo' $é INT \"a$É\" \\$é '$é' é\n",
            "#!/bin/sh\nx() {\n\ttrap \"echo $é\" \"$aé$é\" \"$é\"; echo \"$(trap - $é)\"\n}\n",
            "#!/bin/sh\ncommand trap 'echo' \"$é\"\ntrap - \"$é\"\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)))
            };
            assert_eq!(sanctions(&port), ["letters-outside-ascii"], "{script}");
            let signals: Vec<_> = (0..port.len())
                .filter(|at| port[*at].code == 3049)
                .collect();
            assert!(!signals.is_empty(), "{script}");
            for at in signals {
                let mut without = port.clone();
                without.remove(at);
                if !sanctions(&without).is_empty() {
                    accepted.push(format!("{script}: no {:?}", port[at]));
                }
                let mut twice = port.clone();
                twice.insert(at, port[at].clone());
                if !sanctions(&twice).is_empty() {
                    accepted.push(format!("{script}: twice {:?}", port[at]));
                }
            }
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
        // bash knows no such finding, and ksh reads an expansion.
        for script in [
            "#!/bin/bash\ntrap 'echo' \"$é\"\n",
            "#!/bin/ksh\ntrap 'echo' \"$é\"\n",
        ] {
            let (mut port, oracle) = both(script, None, &runner);
            assert!(!sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
            let (signal, _) = both("#!/bin/sh\ntrap 'echo' \"$é\"\n", None, &runner);
            port.extend(signal.into_iter().filter(|k| k.code == 3049));
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    /// A port that takes a part of the name says so in a finding about that part.
    #[test]
    fn a_letter_explains_no_cut_of_a_name_that_the_shell_takes() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for header in ["#!/bin/ksh\n", "#!/bin/zsh\n", "#!/bin/yash\n"] {
            for body in [
                "for aé in 1; do echo \"${aé}\"; done\n",
                "read -r aé; echo \"${aé:-x}\"\n",
                "aé=1; echo $((aé + 1))\n",
            ] {
                let script = format!("{header}{body}");
                let (port, oracle) = both(&script, None, &runner);
                let sanctions = |port: &[CommentKey]| {
                    let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                    ids(&classes)
                };
                assert!(!codes(&port).contains(&2154), "{script}");
                assert!(port == oracle || !sanctions(&port).is_empty(), "{script}");
                let (mut cut, _) = both(&format!("{header}echo \"${{a}}\"\n"), None, &runner);
                cut.retain(|k| k.code == 2154);
                assert_eq!(cut.len(), 1);
                cut.extend(port.iter().cloned());
                assert_eq!(sanctions(&cut), [""; 0], "{script}");
            }
        }
    }

    /// yash keeps variables apart from functions, so the function is no use of the variable. Its name
    /// stays in the twin and in the findings about it, and the variable gets another one.
    #[test]
    fn a_letter_in_the_name_of_a_function_and_of_a_variable_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (body, code) in [
            ("aé() { :; }; aé x; aé=1\n", 2034),
            ("aé() { echo \"$1\"; }; aé; aé=1\n", 2034),
            ("aé() { :; }; aé x; for aé in a b; do :; done\n", 2034),
            ("aé() { :; }; aé x; echo \"${aé}\"\n", 2154),
        ] {
            let script = format!("#!/bin/yash\n{body}");
            let (port, oracle) = both(&script, None, &runner);
            let sanctions = |port: &[CommentKey]| {
                let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                ids(&classes)
            };
            let classes = sanctions(&port);
            assert!(classes.contains(&"letters-outside-ascii"), "{script}");
            let mut renamed = port.clone();
            let finding = renamed.iter_mut().find(|k| k.code == code);
            let message = &mut finding.expect("a finding about the variable").message;
            *message = message.replace("aé", "ab");
            assert_eq!(sanctions(&renamed), [""; 0], "{script}");
            let mut fewer = port.clone();
            fewer.retain(|k| k.code != 3033);
            assert_eq!(sanctions(&fewer), [""; 0], "{script}");
            for code in [code, 3033] {
                for port in changed(&port, &[code]) {
                    assert_eq!(sanctions(&port), [""; 0], "{script}");
                }
            }
        }
    }

    /// ksh93, zsh and yash run each script. The answer of a port that reads the names as bash does
    /// is wrong there.
    #[test]
    fn a_letter_explains_no_refusal_of_a_name_that_the_shell_takes() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for header in [
            "#!/bin/ksh\n",
            "#!/bin/sh\n# shellcheck shell=ksh\n",
            "#!/bin/zsh\n",
            "#!/usr/bin/yash\n",
        ] {
            for body in [
                "é=1\necho \"${é}\"\n",
                "for é in a b; do echo \"${é}\"; done\n",
                "été=(a b)\necho \"${été[1]}\"\nrm $1\n",
                "for é in a; do (\n",
            ] {
                let script = format!("{header}{body}");
                let (port, oracle) = both(&script, None, &runner);
                let sanctions = |port: &[CommentKey]| {
                    let classes = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                    ids(&classes)
                };
                assert!(port == oracle || !sanctions(&port).is_empty(), "{script}");
                // As many lines as the header, so that each place is the same.
                let bash = format!(
                    "#!/bin/bash\n{}{body}",
                    "\n".repeat(header.lines().count() - 1)
                );
                let as_bash = crate::port_keys(&bash, "-", None).expect("port");
                assert_ne!(as_bash, port, "{script}");
                assert_eq!(sanctions(&as_bash), [""; 0], "{script}");
            }
        }
    }

    /// Both tools read a function before any `(`, and give SC1065 for what is inside. A port that
    /// gives none has no letter to thank for it.
    #[test]
    fn a_letter_explains_no_refusal_of_a_function_with_parameters() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\né(a) { :; }\n",
            "#!/bin/sh\né(a, b) { :; }; rm $x\n",
            "#!/bin/bash\né(",
            "#!/bin/ksh\nif é \\\n (a) { :; }; then :; fi\n",
            "#!/bin/bash\ntime É(a) { :; }\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!(port, oracle, "{script}");
            let mut without_the_letter = port.clone();
            without_the_letter.retain(|k| k.code != 1065);
            assert_ne!(without_the_letter, port, "{script}");
            let classes = sanctioned(
                script,
                "-",
                None,
                &without_the_letter,
                &oracle,
                Some(&runner),
            );
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    /// Both tools read `\é` as an escape of a character, but not where it starts a command.
    #[test]
    fn a_letter_explains_no_sc1001_on_the_name_of_a_command() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in ["#!/bin/bash\n\\été a\n", "#!/bin/sh\n\\été \"$é\" $x\n"] {
            let (mut port, oracle) = both(script, None, &runner);
            assert!(!codes(&port).contains(&1001) && !codes(&oracle).contains(&1001));
            let (letter, _) = both("#!/bin/bash\n\\日té a\n", None, &runner);
            let mut extra = letter.into_iter().find(|k| k.code == 1001).expect("SC1001");
            extra.message = extra.message.replace('日', "é");
            port.insert(0, extra);
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert!(classes.is_empty(), "{script}: {:?}", ids(&classes));
        }
    }

    #[test]
    fn a_letter_changes_everywhere_but_in_the_name_of_a_function() {
        let script = "É() { ß=1; }; function  ǆ { É \"$É\" aÉ; }\nfunction\nǅ (\n)\n日=é";
        assert_eq!(
            function_names_with_a_case(Dialect::Bash, script),
            HashSet::from(["É", "ǆ", "ǅ"])
        );
        // A line can continue wherever a blank can stand.
        assert_eq!(
            function_names_with_a_case(
                Dialect::Bash,
                "a\\\né \\\n\t\\\n(\\\n ) { :; }\nfunction \\\n É { :; }\nß \\ \n()\nfunction\\\nǅ {"
            ),
            HashSet::from(["é", "É"])
        );
        // Both tools look for parameters after any `(`.
        assert_eq!(
            function_names_with_a_case(Dialect::Bash, "é(a) { :; }; É \\\n(; ß=(a)"),
            HashSet::from(["é", "É"])
        );
        let names = function_names_with_a_case(Dialect::Bash, script);
        assert_eq!(
            with_other_letters(Dialect::Bash, script, &names, &[], None, |_| '日'),
            "É() { 日=1; }; function  ǆ { É \"$日\" a日; }\nfunction\nǅ (\n)\n日=日"
        );
        assert_eq!(
            with_other_letters(Dialect::Bash, script, &names, &[], None, |letter| {
                neighbour_with_the_same_case(Dialect::Bash, letter)
            }),
            "É() { à=1; }; function  ǆ { É \"$Ê\" aÊ; }\nfunction\nǅ (\n)\n日=ê"
        );
        assert_eq!(neighbour_with_the_same_case(Dialect::Bash, 'ÿ'), 'þ');
        let script = "\\été \"\\$é\" \\é=é 'é'été a&é";
        let all = |dialect| ChangedLetters::all(script, dialect).expect("letters to change");
        assert_eq!(
            all(Dialect::Bash).twin(),
            "\\ét日 \"\\$日\" \\é=日 '日'日t日 a&日"
        );
        assert_eq!(
            all(Dialect::Bash).in_names().twin(),
            "\\ét日 \"\\$日\" \\é=日 'é'ét日 a&é"
        );
        assert_eq!(
            all(Dialect::Yash).twin(),
            "\\étz \"\\$日\" \\é=z 'z'ztz a&z"
        );
        for dialect in [Dialect::Ksh, Dialect::Zsh] {
            assert_eq!(all(dialect).twin(), "\\étz \"\\$z\" \\é=z 'z'ztz a&z");
        }
        // The two letters of a pair stay one, and yash keeps the name of a function.
        let script = "é() { ß=1 É=$zé; }; é ${É}";
        let twin = |dialect| ChangedLetters::all(script, dialect).map(|letters| letters.twin());
        assert_eq!(
            twin(Dialect::Ksh).as_deref(),
            Some("y() { x=1 Y=$zy; }; y ${Y}")
        );
        assert_eq!(
            twin(Dialect::Yash).as_deref(),
            Some("é() { x=1 Y=$z日; }; é ${Y}")
        );
        // Two capital letters of one small letter, and a script with every ASCII letter.
        assert!(unused_ascii_letters(Dialect::Bash, "Ǆ ǅ ǆ").is_none());
        assert!(
            unused_ascii_letters(
                Dialect::Bash,
                "the quick brown fox jumps over the lazy dog é"
            )
            .is_none()
        );
        // The name of a function is the name of a variable in these places.
        assert_eq!(
            with_other_letters(
                Dialect::Bash,
                "É=1 É+=2 É[1]=3; for  É in ${É} ${!É}; do É; done",
                &HashSet::from(["É"]),
                &[],
                None,
                |_| '日'
            ),
            "日=1 日+=2 日[1]=3; for  日 in ${日} ${!日}; do É; done"
        );
    }
}
