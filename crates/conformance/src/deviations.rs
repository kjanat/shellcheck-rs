//! Sanctioned deviations: where the port is deliberately *not* bug-compatible.
//!
//! The gate's whole value is that any difference from the oracle is a defect, so
//! deviating from it needs more than an opinion. A hand-written list of scripts
//! would also rot on contact with the fuzzer, which invents new spellings of the
//! same shape faster than anyone can enumerate them.
//!
//! So a deviation is not recognised by matching text. It is recognised by a
//! *class*, and each class is decided by evidence the harness can gather at
//! comparison time — by examining the AST or asking the shell itself. If the evidence is unavailable (no such shell installed), the
//! difference counts as a divergence: this fails closed, never open.
//!
//! A class that asks the oracle about a twin of the script can get no answer: the
//! oracle ran out of time, or it crashed. That is no evidence for either side.
//! [`decided`] reports it, and the run counts a script without an answer.
//!
//! Adding a deviation means adding a class in [`classes`] with its predicate in the
//! module for that subject, an entry in `PARITY-NOTES.md` explaining what upstream
//! does and why the port refuses to, and a test in the port pinning the better
//! behaviour.

use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;

mod arithmetic_spellings;
mod bats;
mod by_shell;
mod carriage_returns;
mod classes;
mod command_spellings;
mod completed_statements;
mod dialects;
mod differences;
mod directives;
mod empty_negations;
mod equal_scripts;
mod extglob;
mod failed_tests;
mod failing_return;
mod function_names;
#[cfg(test)]
mod function_tail_cd;
mod here_document_twins;
mod here_documents;
mod later_stop;
mod letters;
mod lines;
mod locals_of_a_caller;
mod on_one_line;
mod refused_by_bash;
mod refused_when_it_runs;
mod spellings;
mod split_keywords;
mod test_spellings;
#[cfg(test)]
mod testing;
mod withheld;
mod words_of_find;

use bats::bats_test_without_name;
#[cfg(test)]
pub use by_shell::depends_on_the_shell;
#[cfg(test)]
pub use by_shell::worded_for;
use carriage_returns::refused_carriage_returns;
use classes::ADDED_DIALECT;
use classes::BACKTICKS_OVER_LINES;
use classes::BATS_TEST_WITHOUT_NAME;
use classes::BRACES_OF_A_REVISION;
use classes::BY_SHELL;
use classes::CLASSES;
use classes::COMPLETED_PARSE_NOTES;
pub use classes::Deviation;
use classes::EMPTY_BEFORE_ANOTHER;
use classes::ENV_SPLIT_SHEBANG;
use classes::FALSE_PARSE_ERROR;
use classes::GUARD_AFTER_LINE_FEED;
use classes::HERE_DOCUMENT_TEXT;
use classes::INTERPRETER_PATH_TYPO;
use classes::LATE_HERE_DOCUMENT;
use classes::LATER_STOP;
use classes::LETTERS_OUTSIDE_ASCII;
use classes::LOCALS_OF_A_CALLER;
use classes::READ_ON_AFTER_A_TEST;
use classes::REFUSED_BY_BASH;
use classes::REFUSED_WHEN_IT_RUNS;
use classes::RETURN_OUTSIDE_A_FUNCTION;
use classes::SHORT_ESCAPE;
use classes::SPLIT_KEYWORD;
use classes::TEXT_OVER_LINES;
use classes::UNCLOSED_TEST_QUOTE;
use classes::UNICODE_MINUS;
use classes::WORDS_OF_FIND;
pub use classes::id_of;
use completed_statements::completed_statement_letters;
use completed_statements::completed_statement_notes;
use completed_statements::unclosed_test_quote;
use completed_statements::with_the_stop_of;
use dialects::added_dialect;
use dialects::env_split_shebang;
pub use dialects::interpreter;
use dialects::parsed_root;
use dialects::port_dialect;
pub use dialects::shell_hint;
use empty_negations::nothing_to_negate;
use failing_return::return_outside_a_function;
#[cfg(test)]
pub use failing_return::with_false_for_return;
use function_names::hash_in_a_function_name;
use here_document_twins::here_document_ended_early;
use here_document_twins::quoted_here_document;
use here_document_twins::without_late_here_documents;
use later_stop::stops_in_zsh;
use later_stop::stops_later;
use letters::letters_with_a_case;
use on_one_line::without_backticks_over_lines;
use on_one_line::without_guards_after_a_line_feed;
use refused_by_bash::without_refusals;
use spellings::spelled_for_upstream;
use split_keywords::keywords_over_lines;
use withheld::ADDED;
use withheld::WITHHELD;
use withheld::without_added;
use withheld::without_braces_of_a_revision;
use withheld::without_empty_before_another;
use withheld::without_withheld;
use words_of_find::without_words_of_find;

/// The codes ShellCheck emits when a script does not parse: SC1073 names the
/// construct, SC1009 the enclosing one, SC1072 ends the run. Nothing else is
/// reported, and no analysis happens.
const FATAL_PARSE_CODES: [i64; 3] = [1073, 1009, 1072];

/// What ShellCheck says of a here document that no line ends: SC1044 where no line holds the end
/// token, SC1041 and SC1042 where one holds it with something else.
const UNTERMINATED_HERE_DOCUMENT: [i64; 3] = [1044, 1041, 1042];

/// SC1017 reports a carriage return.
const CARRIAGE_RETURN: i64 = 1017;

const CARRIAGE_RETURN_MESSAGE: &str = "Literal carriage return. Run script through tr -d '\\r' .";

/// What ShellCheck says of a here document that no line ends, where one holds the end token in
/// another case.
const END_TOKEN_IN_ANOTHER_CASE: i64 = 1043;

/// The port's findings without those of a code that upstream lacks. `None` where none qualifies.
type Without = fn(
    &str,
    &str,
    Option<&str>,
    &[CommentKey],
    &[CommentKey],
    Option<&Oracle>,
) -> Option<Vec<CommentKey>>;

/// The index of the character at a 1-based column, where a tab reaches to the next multiple of 8.
fn index_at_column(line: &[char], column: i64) -> usize {
    let mut here = 1;
    line.iter()
        .position(|character| {
            let is_there = here >= column;
            here += if *character == '\t' {
                8 - (here - 1) % 8
            } else {
                1
            };
            is_there
        })
        .unwrap_or(line.len())
}

/// How often a finding is among others.
fn times(keys: &[CommentKey], finding: &CommentKey) -> usize {
    keys.iter().filter(|k| *k == finding).count()
}

fn codes(keys: &[CommentKey]) -> Vec<i64> {
    keys.iter().map(|k| k.code).collect()
}

/// Is this difference one the port is entitled to?
///
/// `filename` is the name the port checked the script under, so a dialect its
/// extension selects holds for the evidence too; pass `"-"` for none.
///
/// Returns every class that took part, outermost first. An empty list means
/// the difference stands.
///
/// The parse-error class: the oracle rejects the file outright, the port does
/// not, and the shell being checked agrees with the port that the script parses.
/// Whatever else the oracle reported before it gave up, the port must report
/// too. A script no shell accepts is not covered, and neither is any difference
/// that leaves the oracle's fatal codes in the port's own output. What the port
/// finds in the rest of the file is compared too: the oracle answers for a twin
/// of the script that it does parse, and a script without a twin is not covered.
pub fn sanctioned(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Vec<&'static Deviation> {
    explain(CLASSES, script, filename, shell, port, oracle, runner)
        .filter(|classes| {
            classes.is_empty() || is_confirmed(script, filename, shell, oracle, runner)
        })
        .unwrap_or_default()
}

/// Whether the oracle gives these findings on the script when it is asked again. Many classes leave
/// out what it finds in only one of two scripts, or do not look at every field of its findings.
/// That says something of the script only if the findings are the oracle's own. A class that needs
/// no oracle can do without one.
fn is_confirmed(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    runner.is_none_or(|runner| {
        oracle_on_a_twin(runner, script, filename, shell).is_some_and(|answer| answer == oracle)
    })
}

/// The classes of [`sanctioned`], or ShellCheck's reason where it gave no answer to a question
/// that a class asked about the script.
///
/// Such a difference is not decided. Counting it as a divergence would blame the port for a
/// ShellCheck that ran out of time, and the same script would be sanctioned in the next run. So the
/// first question without an answer is also the last one that the classes ask about the script.
pub fn decided(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: &Oracle,
) -> Result<Vec<&'static Deviation>, String> {
    let classes = sanctioned(script, filename, shell, port, oracle, Some(runner));
    runner.take_unanswered_probe().map_or(Ok(classes), |why| {
        Err(format!(
            "on a variant of the script that a deviation class asks about: {why}"
        ))
    })
}

/// The classes without one of them.
fn except(classes: &[&'static Deviation], class: &Deviation) -> Vec<&'static Deviation> {
    let is_another = |c: &&'static Deviation| c.id != class.id;
    classes.iter().copied().filter(is_another).collect()
}

fn agree_or_explain(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    if port == oracle {
        Some(Vec::new())
    } else {
        explain(classes, script, filename, shell, port, oracle, runner)
    }
}

/// The classes of what else differs on a twin of the script, which the oracle reads as the port
/// reads the script.
type OnATwin = fn(
    &[&'static Deviation],
    &str,
    &str,
    Option<&str>,
    &[CommentKey],
    &[CommentKey],
    Option<&Oracle>,
) -> Option<Vec<&'static Deviation>>;

const ON_A_TWIN: [(&Deviation, OnATwin); 17] = [
    (&SPLIT_KEYWORD, keywords_over_lines),
    (&READ_ON_AFTER_A_TEST, failed_tests::read_on_after),
    (&FALSE_PARSE_ERROR, hash_in_a_function_name),
    (&FALSE_PARSE_ERROR, nothing_to_negate),
    (&FALSE_PARSE_ERROR, quoted_here_document),
    (&FALSE_PARSE_ERROR, here_document_ended_early),
    (&FALSE_PARSE_ERROR, directives::without_a_command),
    (&FALSE_PARSE_ERROR, refused_carriage_returns),
    (&FALSE_PARSE_ERROR, spelled_for_upstream),
    (&HERE_DOCUMENT_TEXT, here_documents::end_token_of_bash),
    (&HERE_DOCUMENT_TEXT, here_documents::under_a_directive),
    (&HERE_DOCUMENT_TEXT, here_documents::text_at_another_place),
    (&TEXT_OVER_LINES, equal_scripts::text_over_lines),
    (&SHORT_ESCAPE, equal_scripts::short_escapes),
    (&UNICODE_MINUS, equal_scripts::unicode_minus),
    (&LETTERS_OUTSIDE_ASCII, letters_with_a_case),
    (&RETURN_OUTSIDE_A_FUNCTION, return_outside_a_function),
];

/// The port's findings without SC9001, a documented extension. The port must give the same ones for
/// the shebang alone.
fn without_misspelled_paths(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &&CommentKey| k.code == 9001 && !oracle.contains(k);
    let (added, rest): (Vec<_>, Vec<_>) = port.iter().partition(is_added);
    let header_lines = usize::try_from(added.iter().map(|k| k.end_line).max()?).ok()?;
    let header: Vec<_> = script.lines().take(header_lines).collect();
    let expected = crate::port_keys(&(header.join("\n") + "\n"), filename, shell).ok()?;
    let is_expected = added.iter().all(|k| expected.contains(k));
    is_expected.then(|| rest.into_iter().cloned().collect())
}

fn explain(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let enabled = |d: &Deviation| classes.iter().any(|c| c.id == d.id);
    let with = |d: &'static Deviation, rest: Option<Vec<&'static Deviation>>| {
        rest.map(|ids| std::iter::once(d).chain(ids).collect())
    };
    for (class, on_a_twin) in ON_A_TWIN {
        if enabled(class)
            && let Some(rest) = on_a_twin(classes, script, filename, shell, port, oracle, runner)
        {
            return with(class, Some(rest));
        }
    }
    let additions = [
        (&INTERPRETER_PATH_TYPO, without_misspelled_paths as Without),
        (&REFUSED_BY_BASH, without_refusals),
        (&REFUSED_WHEN_IT_RUNS, refused_when_it_runs::without_errors),
        (&BACKTICKS_OVER_LINES, without_backticks_over_lines),
        (&GUARD_AFTER_LINE_FEED, without_guards_after_a_line_feed),
        (&WORDS_OF_FIND, without_words_of_find),
        (&LATE_HERE_DOCUMENT, without_late_here_documents),
    ];
    for (class, without) in additions {
        if enabled(class)
            && let Some(rest) = without(script, filename, shell, port, oracle, runner)
        {
            // One pass takes out all that the class has evidence for.
            let others = except(classes, class);
            return with(
                class,
                agree_or_explain(&others, script, filename, shell, &rest, oracle, runner),
            );
        }
    }
    // The oracle's answer is still to come where it did not know the shell: that for an added
    // dialect's floor, or for the shell behind `env -S`.
    let has_an_answer = || {
        let is_added =
            || enabled(&ADDED_DIALECT) && port_dialect(script, filename, shell).is_added();
        let is_split = || {
            enabled(&ENV_SPLIT_SHEBANG)
                && env_split_shebang(script, filename, shell, port, oracle, runner).is_some()
        };
        !is_added() && !is_split()
    };
    if enabled(&BY_SHELL)
        && has_an_answer()
        && let Some((port, oracle)) =
            by_shell::without_what_the_shell_decides(script, filename, shell, port, oracle, runner)
    {
        let others = except(classes, &BY_SHELL);
        return with(
            &BY_SHELL,
            agree_or_explain(&others, script, filename, shell, &port, &oracle, runner),
        );
    }
    for &(class, codes, warnings) in ADDED {
        if enabled(class)
            && let Some(rest) =
                without_added(script, filename, shell, port, oracle, codes, warnings)
        {
            return with(
                class,
                agree_or_explain(classes, script, filename, shell, &rest, oracle, runner),
            );
        }
    }
    for &(class, codes, warnings) in WITHHELD {
        if enabled(class)
            && let Some(rest) =
                without_withheld(script, filename, shell, port, oracle, codes, warnings)
        {
            return with(
                class,
                agree_or_explain(classes, script, filename, shell, port, &rest, runner),
            );
        }
    }
    let lacking = [
        (
            &EMPTY_BEFORE_ANOTHER,
            without_empty_before_another as Without,
        ),
        (&BRACES_OF_A_REVISION, without_braces_of_a_revision),
        (
            &LOCALS_OF_A_CALLER,
            locals_of_a_caller::without_words_that_are_numbers,
        ),
    ];
    for (class, without) in lacking {
        if enabled(class)
            && let Some(rest) = without(script, filename, shell, port, oracle, runner)
        {
            return with(
                class,
                agree_or_explain(classes, script, filename, shell, port, &rest, runner),
            );
        }
    }
    explain_as_a_whole(classes, script, filename, shell, port, oracle, runner)
}

/// The classes that explain all of a difference, or none of it.
fn explain_as_a_whole(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let enabled = |d: &Deviation| classes.iter().any(|c| c.id == d.id);
    let with = |d: &'static Deviation, rest: Option<Vec<&'static Deviation>>| {
        rest.map(|ids| std::iter::once(d).chain(ids).collect())
    };
    if enabled(&ADDED_DIALECT)
        && let Some(floor) = added_dialect(script, filename, shell, port, oracle, runner)
    {
        let others: Vec<_> = classes
            .iter()
            .copied()
            .filter(|c| c.id != ADDED_DIALECT.id)
            .collect();
        return with(
            &ADDED_DIALECT,
            agree_or_explain(&others, script, filename, shell, port, &floor, runner),
        );
    }
    if enabled(&ENV_SPLIT_SHEBANG)
        && let Some(floor) = env_split_shebang(script, filename, shell, port, oracle, runner)
    {
        let others = except(classes, &ENV_SPLIT_SHEBANG);
        return with(
            &ENV_SPLIT_SHEBANG,
            agree_or_explain(&others, script, filename, shell, port, &floor, runner),
        );
    }
    if enabled(&COMPLETED_PARSE_NOTES)
        && completed_statement_notes(script, filename, shell, port, oracle, runner)
    {
        return Some(vec![&COMPLETED_PARSE_NOTES]);
    }
    if enabled(&COMPLETED_PARSE_NOTES)
        && enabled(&LETTERS_OUTSIDE_ASCII)
        && completed_statement_letters(script, filename, shell, port, oracle, runner)
    {
        return Some(vec![&COMPLETED_PARSE_NOTES, &LETTERS_OUTSIDE_ASCII]);
    }
    if enabled(&UNCLOSED_TEST_QUOTE) && unclosed_test_quote(script, port, oracle) {
        let rest = with_the_stop_of(port, oracle);
        let others = agree_or_explain(classes, script, filename, shell, port, &rest, runner);
        return with(&UNCLOSED_TEST_QUOTE, others);
    }
    if enabled(&BATS_TEST_WITHOUT_NAME)
        && let Some(rest) =
            bats_test_without_name(classes, script, filename, shell, port, oracle, runner)
    {
        return with(&BATS_TEST_WITHOUT_NAME, Some(rest));
    }
    let is_later = || {
        stops_later(classes, script, filename, shell, port, oracle, runner)
            .or_else(|| stops_in_zsh(script, filename, shell, port, oracle))
            .unwrap_or(false)
    };
    (enabled(&LATER_STOP) && is_later()).then(|| vec![&LATER_STOP])
}

/// The line and column after a text that starts at the given ones.
fn past(start: (i64, i64), text: &str) -> (i64, i64) {
    text.chars().fold(start, |(line, column), c| match c {
        '\n' => (line + 1, 1),
        _ => (line, column + 1),
    })
}

/// The oracle's answer for a twin of a script. The oracle refuses a dialect that upstream lacks, and
/// the answer that [`added_dialect`] puts in its place for the script is the one for the twin too:
/// that of the dialect's floor, without the codes the dialect drops.
fn answer_for_a_twin(
    twin: &str,
    filename: &str,
    shell: Option<&str>,
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    let answer = |shell: Option<&str>| oracle_on_a_twin(runner, twin, filename, shell);
    let root = parsed_root(twin, filename).filter(|_| shell.is_none());
    let added = root.as_ref().and_then(|root| {
        rshellcheck_core::script::which_shell::named_dialect(root)
            .filter(|dialect| dialect.is_added())
    });
    let (Some(root), Some(dialect)) = (root, added) else {
        return answer(shell);
    };
    let policy = rshellcheck_core::report::codes_per_shell::Policy::of(dialect, &root);
    let mut floor = answer(Some(Dialect::from(dialect.floor()).name()))?;
    floor.retain(|key| key.code != 1103 && policy.includes(key.code));
    Some(floor)
}

/// The oracle's findings on a twin of a script. The twin gets the script's own file name, in a
/// directory of its own, so that a recognised extension selects the dialect there too. `None`
/// where the oracle's exit status does not fit its report.
fn oracle_on_a_twin(
    runner: &Oracle,
    twin: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Vec<CommentKey>> {
    let base = std::path::Path::new(filename).file_name()?.to_str()?;
    let (comments, status) = runner.probe(base, twin, shell)?;
    // ShellCheck ends with 1 after a report with findings, and with 0 after one without.
    (status == i32::from(!comments.is_empty())).then(|| crate::oracle_keys(&comments))
}

/// The oracle's answer on a script or a twin of it. The oracle can stop before it refuses the
/// dialect, so the class for that one counts too. Once it does, the comparison is with the dialect's
/// floor.
fn answer_in_the_dialect(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    if classes.iter().any(|class| class.id == ADDED_DIALECT.id) {
        oracle_on_a_twin(runner, script, filename, shell)
    } else {
        answer_for_a_twin(script, filename, shell, runner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::dialects::shell_accepts;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctioned_all_the_same;

    #[test]
    fn a_script_bash_accepts_and_the_oracle_rejects_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        let (comments, _) = runner.check_one("! # c", shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        assert_eq!(
            ids(&sanctioned(
                "! # c",
                "-",
                shell,
                &[],
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
        // Without the oracle's answer on the twin, nothing is established.
        assert!(sanctioned("! # c", "-", shell, &[], &oracle, None).is_empty());
        // An extension selects bash for the script, and for its twin.
        let name = format!("{}/x.bash", runner.name());
        let (comments, _) = runner
            .check_named(&name, "! # c", None, None)
            .expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
        let path = runner.dir().join(name).to_string_lossy().into_owned();
        assert_eq!(
            ids(&sanctioned(
                "! # c",
                &path,
                None,
                &[],
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
    }

    /// The oracle's own report with an exit status that does not fit it is no answer. Each class
    /// that asks about a changed script needs one.
    #[cfg(unix)]
    #[test]
    fn no_class_takes_an_answer_with_an_exit_status_that_does_not_fit() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let binary = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.cache/shellcheck-oracle")
            .canonicalize();
        let binary = std::env::var("CONFORMANCE_ORACLE")
            .unwrap_or_else(|_| binary.expect("the oracle").display().to_string());
        for (script, class) in [
            (
                "#!/bin/bash\nfunction f#(){ e;}",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\nfunction f#a { e; }\nf#a\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\ncat <<'a'b $1\nx\nab\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\necho '`printf é\n`' $1\n",
                "backticks-over-lines",
            ),
            ("#!/bin/bash\né=1\necho \"$é\"\n", "letters-outside-ascii"),
            ("#!/bin/bash\n@test { echo; }\n", "bats-test-without-name"),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions =
                |runner: &Oracle| ids(&sanctioned(script, "-", None, &port, &oracle, Some(runner)));
            assert_eq!(sanctions(&runner), [class], "{script}");
            for (name, end) in [
                ("wrong-0", "exit 0"),
                ("wrong-2", "exit 2"),
                ("killed", "kill -9 $$"),
            ] {
                let scratch = Scratch::new(name);
                let fake = fake_oracle(scratch.path(), &format!("'{binary}' \"$@\"; {end}"));
                assert_eq!(sanctions(&fake), [""; 0], "{script}: {end}");
            }
        }
    }

    #[test]
    fn a_problem_both_tools_report_does_not_block_the_sanction() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        let port = crate::port_keys("!;true", "-", shell).expect("port");
        assert_eq!(codes(&port), [1035]);
        let (comments, _) = runner.check_one("!;true", shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1035, 1072]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(
                "!;true",
                "-",
                shell,
                port,
                oracle,
                Some(&runner),
            ))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&[], &oracle), [""; 0]);
        let mut shifted = oracle;
        shifted[0].column += 1;
        assert_eq!(sanctions(&port, &shifted), [""; 0]);
    }

    #[test]
    fn a_script_the_shell_also_rejects_is_not_sanctioned() {
        let oracle = [key(1073), key(1072)];
        let runner = crate::oracle::test_oracle();
        let runner = runner.as_ref();
        assert!(sanctioned("if", "-", Some("bash"), &[], &oracle, runner).is_empty());
        // dash rejects `! # c`, so for a POSIX target the oracle is right.
        assert!(sanctioned("! # c", "-", Some("dash"), &[], &oracle, runner).is_empty());
    }

    #[test]
    fn an_ordinary_difference_is_never_sanctioned() {
        // Same script, but the disagreement is about an analysis code rather
        // than about whether the file parses at all.
        assert!(sanctioned("echo $1", "-", Some("bash"), &[key(2086)], &[], None).is_empty());
        assert!(
            sanctioned("! # c", "-", Some("bash"), &[key(1072)], &[key(1072)], None).is_empty()
        );
    }

    /// ShellCheck gives the errors of text in backticks and in a trap although a directive disables
    /// them, where the file fails later or the directive is not the file's own. The port does too.
    #[test]
    fn a_directive_hides_the_errors_of_nested_text_where_shellcheck_does() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/sh\n# shellcheck disable=all\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC1072\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC1009,SC1073\necho `(`\nif\n",
            "#!/bin/sh\n# shellcheck disable=SC2086\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=all\ntrap '(' INT\nif\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1072\necho `(`\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=all\ntrap '(' INT\necho $1\n",
            "#!/bin/sh\necho hi\n# shellcheck disable=SC1000-SC1100\ntrap \\( INT\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1000-SC1072\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=SC1072\necho a\necho `(`\n",
            "#!/bin/sh\necho\n# shellcheck disable=all\necho a; trap '(' INT\n",
            "#!/bin/sh\nf() {\n  # shellcheck disable='SC1073'\n  echo \"`b; (`\"; echo `(`\n}\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!(port, oracle, "{script}");
            for code in FATAL_PARSE_CODES {
                assert!(codes(&port).contains(&code), "{script}: SC{code}");
            }
        }
        // A directive for the whole file holds where the file parses.
        for script in [
            "#!/bin/sh\n# shellcheck disable=all\necho `(`\n",
            "#!/bin/sh\n# shellcheck disable=all\ntrap '(' INT\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_eq!((port, oracle), (Vec::new(), Vec::new()), "{script}");
        }
        // ShellCheck gives SC1008 for the shell too.
        let script = "#!/bin/mksh\n# shellcheck disable=SC1072\necho `(`\nif\n";
        let (port, oracle) = both(script, None, &runner);
        let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&classes), ["added-dialect"]);
        // `sh -n` reads no text of a trap and accepts this script. That is no reason to leave out
        // the errors of the text.
        let script = "#!/bin/sh\ntrap '(' INT\n";
        let (complete, oracle) = both(script, None, &runner);
        assert_eq!(complete, oracle);
        assert_eq!(codes(&oracle), [1009, 1073, 1072]);
        assert!(sanctioned(script, "-", None, &[], &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn no_change_to_one_finding_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for (script, class) in [
            ("#!/bin/bash\necho \"${a/b\n-}\"\n", "guard-after-line-feed"),
            (
                "#!/bin/bash\necho \"${a/b\n-}\" \"${c#x\ny\n:?}\" $1\n",
                "guard-after-line-feed",
            ),
            (
                "#!/bin/bash\né=1\necho \"$é\" $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/ksh\né=1\necho \"$é\" ${é} $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/sh\ntrap 'echo' \"$é\" ${é} é\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/sh\ntrap 'echo' \"$é\" $É$é aé\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\necho a&é=1\ntrap 'a&ß=1' EXIT; echo a&b\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\necho 'l'été 'a\nb1'é \"c\nd\"É \"$\"é \"$é\"\n\\été \\é\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\né \\\n() { echo; }\né=1; é $1\n",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/bash\nfor É in 'l'été \"a\nb\"É",
                "letters-outside-ascii",
            ),
            (
                "#!/bin/zsh\n\n#shellcheck e=\n # a\necho $x\n",
                "added-dialect",
            ),
            (
                "#!/bin/bash\nfunction f#(){ e;}",
                "upstream-false-parse-error",
            ),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes), [class], "{script}");
            let wrong = sanctioned_all_the_same(script, None, &port, &oracle, &runner);
            accepted.extend(wrong.into_iter().map(|what| format!("{script:?}: {what}")));
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
    }

    /// The two negative tests for a script that bash accepts and the oracle rejects, on the
    /// oracle's side: what it finds besides the refusal is the port's to find at the same place.
    #[test]
    fn another_finding_of_the_oracle_is_no_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (script, shell) = ("!;true", Some("bash"));
        if shell_accepts(script, "bash") != Some(true) {
            return;
        }
        let port = crate::port_keys(script, "-", shell).expect("port");
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1035, 1072]);
        let sanctions = |oracle: &[CommentKey]| {
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                oracle,
                Some(&runner),
            ))
        };
        assert_eq!(sanctions(&oracle), ["upstream-false-parse-error"]);
        let mut shifted = oracle.clone();
        shifted[0].column += 1;
        assert_eq!(sanctions(&shifted), [""; 0]);
        let mut unrelated = oracle;
        unrelated.insert(1, key(9999));
        assert_eq!(sanctions(&unrelated), [""; 0]);
    }
}
