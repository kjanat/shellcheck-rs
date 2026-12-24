//! Scripts that ShellCheck gave no answer for.
//!
//! Such a script was not compared, so `gate` and `fuzz` end with an error when they have one, as
//! `real-scripts` does. The exceptions are the crashes of ShellCheck that PARITY-NOTES.md records.
//! Each is a class with a predicate, as in [`crate::deviations`], and the predicate fails closed:
//!
//! * ShellCheck ended with status 1, as an uncaught exception ends it. A script that ran out of
//!   time, that a signal ended or that ended with another status is no known crash.
//! * The script holds the spelling that crashes ShellCheck.
//! * ShellCheck answers for the script once only that spelling is replaced.
//!
//! A script in a class was still not compared. The run counts it and names its class.
//!
//! Each class is asked alone. A script that two classes crash still crashes after either
//! replacement, so it is in neither class and fails the run. A second spelling that does not
//! crash ShellCheck, as in a comment, changes nothing: the script answers once the first is
//! replaced, and that is the evidence its class asks for.

use std::collections::BTreeMap;
use std::collections::HashMap;

use actions_rs::Annotation;
use actions_rs::log;
use serde_json::Value;

use crate::oracle::Oracle;

/// A crash of ShellCheck that PARITY-NOTES.md records.
pub struct KnownCrash {
    pub id: &'static str,
    pub what: &'static str,
    /// The script with each spelling of the crash replaced by one that ShellCheck reads, or
    /// `None` for a script that holds no such spelling.
    without: fn(&str) -> Option<String>,
}

/// PARITY-NOTES item 5.
pub const ESCAPE_ABOVE_UNICODE: KnownCrash = KnownCrash {
    id: "escape-above-unicode",
    what: "ShellCheck crashes on a `\\U` escape above U+10FFFF",
    without: without_escapes_above_unicode,
};

/// PARITY-NOTES item 10.
pub const EMPTY_EXIT_STATUS: KnownCrash = KnownCrash {
    id: "empty-exit-status",
    what: "ShellCheck crashes on `exit` or `return` with an empty string",
    without: without_empty_statuses,
};

const KNOWN: [&KnownCrash; 2] = [&ESCAPE_ABOVE_UNICODE, &EMPTY_EXIT_STATUS];

/// The known crash that left `script` without an answer, when `why` is the oracle's reason.
pub fn known_crash(
    oracle: &Oracle,
    script: &str,
    shell: Option<&str>,
    enable: Option<&str>,
    why: &str,
) -> Option<&'static KnownCrash> {
    if !why.starts_with("exit 1: ") {
        return None;
    }
    KNOWN.into_iter().find(|crash| {
        (crash.without)(script).is_some_and(|rest| {
            oracle
                .check_one_enabled(&rest, shell, enable)
                .is_ok_and(|(_, status)| matches!(status, 0 | 1))
        })
    })
}

/// `script` with the digits of every `\U` escape above U+10FFFF made zeros.
///
/// ShellCheck reads at most eight hexadecimal digits after `\U`.
fn without_escapes_above_unicode(script: &str) -> Option<String> {
    let mut out = String::with_capacity(script.len());
    let mut changed = false;
    let mut rest = script;
    while let Some(at) = rest.find("\\U") {
        let (before, after) = rest.split_at(at + 2);
        out.push_str(before);
        let digits = after
            .bytes()
            .take(8)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        let (hex, after) = after.split_at(digits);
        if u32::from_str_radix(hex, 16).is_ok_and(|value| value > 0x0010_FFFF) {
            out.push_str(&"0".repeat(digits));
            changed = true;
        } else {
            out.push_str(hex);
        }
        rest = after;
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// `script` with every empty string that follows `exit` or `return` made `0`.
fn without_empty_statuses(script: &str) -> Option<String> {
    const EMPTY: [&str; 4] = ["\"\"", "''", "$''", "$\"\""];
    let mut out = String::with_capacity(script.len());
    let mut changed = false;
    let mut rest = script;
    while let Some((at, command)) = ["exit", "return"]
        .into_iter()
        .filter_map(|command| Some((rest.find(command)?, command)))
        .min()
    {
        out.push_str(&rest[..at]);
        let starts_a_word = !out.ends_with(|c: char| c.is_alphanumeric() || c == '_');
        out.push_str(command);
        rest = &rest[at + command.len()..];
        let argument = rest.trim_start_matches([' ', '\t']);
        let mut after = argument;
        while let Some(shorter) = EMPTY.iter().find_map(|empty| after.strip_prefix(empty)) {
            after = shorter;
        }
        let ends_a_word = after
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || ";&|)`<>".contains(c));
        if starts_a_word
            && argument.len() < rest.len()
            && after.len() < argument.len()
            && ends_a_word
        {
            out.push_str(&rest[..rest.len() - argument.len()]);
            out.push('0');
            changed = true;
            rest = after;
        }
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// ShellCheck's answers for `scripts`, as [`Oracle::check_with`] gives them, and its reasons for
/// the scripts that have none.
pub fn check(
    oracle: &Oracle,
    scripts: &[(String, String)],
    shell: Option<&str>,
    enable: Option<&str>,
) -> Result<(HashMap<String, Vec<Value>>, Reasons), String> {
    let recorded = oracle.crashes().len();
    let by_name = oracle.check_with(scripts, shell, enable)?;
    let reasons = oracle.crashes().split_off(recorded).into_iter();
    Ok((by_name, Reasons(reasons)))
}

/// The reasons of one [`check`]. The oracle records them in the order of the scripts, so they are
/// asked for in that order.
pub struct Reasons(std::vec::IntoIter<(String, String)>);

impl Reasons {
    /// Why `script` has no answer.
    pub fn of(&mut self, script: &str) -> String {
        let why = self.0.find(|(body, _)| body == script);
        why.map_or_else(|| "it gave no reason".to_string(), |(_, why)| why)
    }
}

/// A script of a run: what it is, and its text.
type Input = (String, String);

/// The scripts of one run that ShellCheck gave no answer for.
#[derive(Default)]
pub struct Unanswered {
    /// The scripts of each known crash, by the id of its class.
    known: BTreeMap<&'static str, (&'static KnownCrash, Vec<Input>)>,
    /// Every other script: what it is, its text and ShellCheck's reason.
    unexplained: Vec<(String, String, String)>,
}

impl Unanswered {
    /// Record that `script` has no answer. `name` says which input of the run it is.
    pub fn record(
        &mut self,
        oracle: &Oracle,
        name: &str,
        script: &str,
        shell: Option<&str>,
        enable: Option<&str>,
        why: String,
    ) {
        match known_crash(oracle, script, shell, enable, &why) {
            Some(crash) => {
                let (_, scripts) = self.known.entry(crash.id).or_insert((crash, Vec::new()));
                scripts.push((name.to_string(), script.to_string()));
            }
            None => self
                .unexplained
                .push((name.to_string(), script.to_string(), why)),
        }
    }

    /// How many scripts a known crash left without an answer.
    pub fn known(&self) -> usize {
        self.known.values().map(|(_, scripts)| scripts.len()).sum()
    }

    /// How many scripts have no answer for another reason.
    pub const fn unexplained(&self) -> usize {
        self.unexplained.len()
    }

    /// Print each script without an answer, at most `max` of a kind, and one line for each class
    /// of known crash.
    pub fn report(&self, max: usize, quiet: bool) {
        let ci = actions_rs::env::is_github_actions();
        if !quiet {
            for (name, script, why) in self.unexplained.iter().take(max) {
                println!("NO ANSWER for {name} ({why})");
                println!("  script: {script:?}");
                if ci {
                    Annotation::new()
                        .title(format!("No answer from ShellCheck for {name}"))
                        .error(format!("{why}\nscript: {script:?}"));
                }
            }
            if self.unexplained.len() > max {
                println!("... and {} more", self.unexplained.len() - max);
            }
            for (crash, scripts) in self.known.values() {
                for (name, script) in scripts.iter().take(max) {
                    println!("KNOWN CRASH [{}] for {name}", crash.id);
                    println!("  script: {script:?}");
                }
                if scripts.len() > max {
                    println!("... and {} more", scripts.len() - max);
                }
            }
        }
        for (crash, scripts) in self.known.values() {
            let line = format!(
                "known ShellCheck crash [{}]: {} inputs not compared: {}",
                crash.id,
                scripts.len(),
                crash.what
            );
            println!("{line}");
            if ci {
                log::notice(line);
            }
        }
    }

    /// The error that ends a run of `inputs` inputs when a script has no answer and no known
    /// crash explains it. It names the first such script with its text and ShellCheck's reason,
    /// so that a run with `--quiet` says why it failed too, and a generated script, which has no
    /// name of its own, can be run again.
    pub fn verdict(&self, oracle: &str, inputs: usize) -> Result<(), String> {
        let Some((name, script, why)) = self.unexplained.first() else {
            return Ok(());
        };
        Err(format!(
            "{oracle} gives no answer for {} of {inputs} inputs, so they were not compared. \
             The first is {name} ({why}): {script:?}",
            self.unexplained.len()
        ))
    }
}

/// Fixtures the tests of this crate share.
#[cfg(all(test, unix))]
pub mod testing {
    /// The body of an oracle that ends with `status` for a file that holds `text`, and finds
    /// nothing in any other.
    pub fn dies_on(text: &str, status: u8) -> String {
        format!(
            r#"for f; do
              case $f in --*) continue ;; esac
              case $(cat "$f") in *'{text}'*) echo died >&2; exit {status} ;; esac
            done
            printf '{{"comments":[]}}\n'"#
        )
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::testing::dies_on;
    use super::*;

    #[test]
    fn only_an_escape_above_unicode_is_replaced() {
        assert_eq!(
            without_escapes_above_unicode("echo $'a\\U110000z' $'\\UFFFFFFFF9'\n").as_deref(),
            Some("echo $'a\\U000000z' $'\\U000000009'\n")
        );
        for reads in [
            "echo $'\\U0010FFFF'\n",
            "echo $'\\U10FFFF' $'\\u1100'\n",
            "echo $'\\U' $'\\Ug' \\U\n",
            "echo 110000\n",
        ] {
            assert_eq!(without_escapes_above_unicode(reads), None, "{reads}");
        }
    }

    #[test]
    fn only_an_empty_status_is_replaced() {
        for (script, without) in [
            ("exit \"\"\n", "exit 0\n"),
            ("exit ''", "exit 0"),
            ("exit\t$''\"\"; true\n", "exit\t0; true\n"),
            ("f() { return \"\"; }\n", "f() { return 0; }\n"),
            ("x=$(exit '')\n", "x=$(exit 0)\n"),
            (
                "exit \"\" || return $\"\"\nexit 1\n",
                "exit 0 || return 0\nexit 1\n",
            ),
            // ShellCheck reads this one. A replacement only has to keep what it reads readable.
            ("exit \"\" 1\n", "exit 0 1\n"),
        ] {
            assert_eq!(
                without_empty_statuses(script).as_deref(),
                Some(without),
                "{script}"
            );
        }
        for reads in [
            "exit\n",
            "exit 1\n",
            "exit \"$x\"\n",
            "exit \"\"x\n",
            "exit\"\"\n",
            "my_exit \"\"\n",
            "echo \"\" ''\n",
        ] {
            assert_eq!(without_empty_statuses(reads), None, "{reads}");
        }
    }

    #[test]
    fn the_recorded_crashes_of_shellcheck_are_known() {
        let Some(oracle) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, shell, class) in [
            ("echo $'\\U110000'\n", None, &ESCAPE_ABOVE_UNICODE),
            ("x=$'\\UFFFFFFFF'\n", Some("bash"), &ESCAPE_ABOVE_UNICODE),
            ("exit \"\"\n", None, &EMPTY_EXIT_STATUS),
            ("exit ''\n", Some("dash"), &EMPTY_EXIT_STATUS),
            ("f() { return \"\"; }\n", Some("bash"), &EMPTY_EXIT_STATUS),
        ] {
            let named = [(oracle.name(), script.to_string())];
            let (by_name, mut reasons) = check(&oracle, &named, shell, None).expect("check");
            assert!(by_name.is_empty(), "{script}: ShellCheck answers");
            let why = reasons.of(script);
            let known = known_crash(&oracle, script, shell, None, &why);
            assert_eq!(
                known.map(|crash| crash.id),
                Some(class.id),
                "{script}: {why}"
            );
        }
    }

    /// The oracle's reason for `script`, and the known crash it is.
    #[cfg(unix)]
    fn judged(test: &str, oracle: &str, script: &str) -> (String, Option<&'static str>) {
        let scratch = crate::oracle::testing::Scratch::new(test);
        let oracle = crate::oracle::testing::fake_oracle(scratch.path(), oracle);
        let named = [(oracle.name(), script.to_string())];
        let (by_name, mut reasons) = check(&oracle, &named, None, None).expect("check");
        assert!(by_name.is_empty(), "{script}: the oracle answers");
        let why = reasons.of(script);
        let known = known_crash(&oracle, script, None, None, &why);
        (why, known.map(|crash| crash.id))
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_on_the_spelling_alone_is_known() {
        let (why, known) = judged(
            "crash-known",
            &dies_on("exit \"\"", 1),
            "#!/bin/sh\nexit \"\"\n",
        );
        assert_eq!(why, "exit 1: died");
        assert_eq!(known, Some(EMPTY_EXIT_STATUS.id));
    }

    /// The script holds the spelling, and ShellCheck has no answer without it either.
    #[cfg(unix)]
    #[test]
    fn a_script_without_an_answer_after_the_replacement_is_not_known() {
        let (why, known) = judged("crash-other", "exit 1", "#!/bin/sh\nexit \"\"\n");
        assert!(why.starts_with("exit 1: "), "{why}");
        assert_eq!(known, None);
    }

    /// ShellCheck answers without the spelling, and it did not end as a crash ends it.
    #[cfg(unix)]
    #[test]
    fn another_ending_than_a_crash_is_not_known() {
        let (why, known) = judged(
            "crash-status",
            &dies_on("exit \"\"", 3),
            "#!/bin/sh\nexit \"\"\n",
        );
        assert_eq!(why, "exit 3: died");
        assert_eq!(known, None);
        let scratch = crate::oracle::testing::Scratch::new("crash-reasons");
        let oracle = crate::oracle::testing::fake_oracle(scratch.path(), &dies_on("exit \"\"", 1));
        for why in [
            "no answer within 62s: no json1 report for the file",
            "killed by a signal: died",
            "it gave no reason",
        ] {
            let known = known_crash(&oracle, "exit \"\"\n", None, None, why);
            assert!(known.is_none(), "{why}");
        }
    }

    /// A script that holds no spelling of a known crash is not known, whatever the oracle does.
    #[cfg(unix)]
    #[test]
    fn a_crash_on_a_script_without_the_spelling_is_not_known() {
        let (why, known) = judged(
            "crash-unrelated",
            &dies_on("pushd", 1),
            "#!/bin/sh\npushd /\n",
        );
        assert!(why.starts_with("exit 1: "), "{why}");
        assert_eq!(known, None);
    }

    /// Each class is asked alone, so a script with the spellings of both is in neither.
    #[cfg(unix)]
    #[test]
    fn a_script_with_the_spellings_of_two_classes_is_not_known() {
        let dies_on_either = r#"for f; do
              case $f in --*) continue ;; esac
              case $(cat "$f") in *'exit ""'*|*'\U110000'*) echo died >&2; exit 1 ;; esac
            done
            printf '{"comments":[]}\n'"#;
        for (test, script, class) in [
            ("crash-first", "exit \"\"\n", Some(EMPTY_EXIT_STATUS.id)),
            (
                "crash-second",
                "echo $'\\U110000'\n",
                Some(ESCAPE_ABOVE_UNICODE.id),
            ),
            ("crash-both", "echo $'\\U110000'\nexit \"\"\n", None),
        ] {
            let (why, known) = judged(test, dies_on_either, script);
            assert_eq!(why, "exit 1: died", "{script}");
            assert_eq!(known, class, "{script}");
        }
    }

    #[test]
    fn the_error_names_the_first_script_without_an_answer_and_its_reason() {
        let mut unanswered = Unanswered::default();
        assert_eq!(unanswered.verdict("shellcheck", 3), Ok(()));
        for (name, why) in [
            ("prop_first", "exit 3: died"),
            ("prop_second", "exit 4: no"),
        ] {
            let script = "true\n".to_string();
            unanswered
                .unexplained
                .push((name.to_string(), script, why.to_string()));
        }
        assert_eq!(
            unanswered.verdict("shellcheck", 3),
            Err(
                "shellcheck gives no answer for 2 of 3 inputs, so they were not compared. The \
                 first is prop_first (exit 3: died): \"true\\n\""
                    .to_string()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn scripts_with_the_same_text_each_have_their_own_reason() {
        let scratch = crate::oracle::testing::Scratch::new("crash-twins");
        let oracle = crate::oracle::testing::fake_oracle(
            scratch.path(),
            r#"for f; do
              case $f in --*) continue ;; esac
              echo "nothing for $f" >&2
              exit 2
            done"#,
        );
        let named = [
            (oracle.name(), "true\n".to_string()),
            (oracle.name(), "true\n".to_string()),
        ];
        let (_, mut reasons) = check(&oracle, &named, None, None).expect("check");
        let (first, second) = (reasons.of("true\n"), reasons.of("true\n"));
        assert!(first.ends_with(&named[0].0), "{first}");
        assert!(second.ends_with(&named[1].0), "{second}");
    }
}
