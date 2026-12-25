//! The scripts that rshellcheck does not read to the end although a shell accepts them.
//!
//! Both tools often stop at the same place, and such a script counts as identical or sanctioned
//! although neither tool looked at the rest of it. So the port parses each script here, and the
//! shell that the script is written for says whether the port is right to stop. The parser says
//! where it stopped, and not the findings: a `disable=` directive can hide them.
//!
//! A shell reads the script with `-n`, which runs nothing. So a test that fails when it runs, such
//! as `[ -z $1]`, counts as accepted. A shell that refuses a script can do so for another construct
//! than the one where the port stops, so the run names these scripts as well. A script that no shell
//! gives an answer for fails the run with an error, because it may be one of those that this counts.

use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use actions_rs::Annotation;
use rshellcheck_core::ast_lib::executable_from_shebang;
use rshellcheck_core::interface::NoExternalSources;
use rshellcheck_core::interface::decode_bytes;
use rshellcheck_core::parser::ParseSpec;
use rshellcheck_core::parser::parse_script_detailed;
use rshellcheck_core::parser::read_disable_list;
use rshellcheck_core::syntax_error::ErrorKind;
use rshellcheck_core::syntax_error::SyntaxError;

use super::on_one_line;
use super::path_on_one_line;
use crate::deviations;
use crate::judge::Comparison;
use crate::oracle::Oracle;
use crate::oracle::Reach;
use crate::shells::SHELL_LIMIT;

/// The scripts that the port does not read to the end.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refused {
    /// Those that their shell or bash accepts, each with its report.
    pub valid: Vec<String>,
    /// Those that no shell gives an answer for, each with its report.
    pub unjudged: Vec<String>,
    /// Those that each shell asked refuses too, each with its report.
    pub invalid: Vec<String>,
}

impl Refused {
    /// Find them among the scripts of `compared`, with `workers` workers. A script that got no
    /// comparison is left out: it fails the run on its own.
    pub fn among(
        compared: &[(&Path, Comparison)],
        shell: Option<&str>,
        workers: usize,
    ) -> Result<Self, String> {
        let paths: Vec<&Path> = compared
            .iter()
            .filter(|(_, comparison)| {
                matches!(
                    comparison,
                    Comparison::Identical
                        | Comparison::Sanctioned { .. }
                        | Comparison::Differs { .. }
                )
            })
            .map(|(path, _)| *path)
            .collect();
        let judge_share = |worker: usize| -> Result<Vec<_>, String> {
            let share = paths.iter().enumerate().skip(worker).step_by(workers);
            share
                .filter_map(|(index, path)| {
                    let judged = judge(path, shell).transpose()?;
                    Some(judged.map(|judged| (index, judged)))
                })
                .collect()
        };
        let shares: Result<Vec<_>, String> = std::thread::scope(|scope| {
            let mut running = Vec::with_capacity(workers);
            for worker in 0..workers {
                let judge_share = &judge_share;
                running.push(scope.spawn(move || judge_share(worker)));
            }
            running
                .into_iter()
                .map(|worker| {
                    worker
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect()
        });
        let mut judged = shares?.concat();
        judged.sort_by_key(|(index, _)| *index);
        let mut refused = Self::default();
        for (_, judged) in judged {
            match judged {
                Judged::Valid(report) => refused.valid.push(report),
                Judged::Unjudged(report) => refused.unjudged.push(report),
                Judged::Invalid(report) => refused.invalid.push(report),
            }
        }
        Ok(refused)
    }

    /// Print each script with what the shells say about it, and how many there are.
    pub fn print(&self) {
        let reports = [&self.invalid, &self.valid, &self.unjudged];
        for report in reports.into_iter().flatten() {
            println!("\n{report}");
        }
        println!("\n{}", self.headline());
    }

    fn headline(&self) -> String {
        let (valid, invalid) = (self.valid.len(), self.invalid.len());
        let unjudged = self.unjudged.len();
        format!(
            "rshellcheck does not read {} scripts to the end: a shell accepts {valid}, each shell \
             asked refuses {invalid}, and no shell gives an answer for {unjudged}",
            valid + invalid + unjudged
        )
    }

    /// Whether the shells accept at most `ceiling` of the scripts. It is an error when a shell
    /// gave no answer: the number is not known then.
    pub fn within(&self, ceiling: usize) -> Result<bool, String> {
        if !self.unjudged.is_empty() {
            return Err(format!(
                "no shell says whether rshellcheck is right to refuse {} scripts: {}",
                self.unjudged.len(),
                self.unjudged.join("; ").replace("\n  ", ": ")
            ));
        }
        let valid = self.valid.len();
        if valid == ceiling {
            return Ok(true);
        }
        let too_many = valid > ceiling;
        let counted = if too_many {
            format!(
                "rshellcheck refuses {valid} scripts that a shell accepts, and \
                 --refused-ceiling allows {ceiling}"
            )
        } else {
            format!(
                "note: --refused-ceiling {ceiling} is too high now: lower it to {valid} where this \
                 run gets it (.cargo/config.toml for cargo conformance-real)"
            )
        };
        println!("{counted}");
        if crate::reports_to_ci() {
            let annotation = Annotation::new().title("Valid scripts that rshellcheck refuses");
            let listed = format!("{counted}\n{}", self.valid.join("\n"));
            if too_many {
                annotation.error(listed);
            } else {
                annotation.notice(listed);
            }
        }
        Ok(!too_many)
    }
}

/// What the shell says about a script that the port does not read to the end.
#[derive(Clone)]
enum Judged {
    Valid(String),
    Unjudged(String),
    Invalid(String),
}

/// Ask the shell about the script at `path`. `None` when the port reads it to the end.
fn judge(path: &Path, shell: Option<&str>) -> Result<Option<Judged>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let script = decode_bytes(&bytes);
    let filename = path.to_string_lossy();
    let Some(stop) = stop(&script, &filename, shell) else {
        return Ok(None);
    };
    let answer = shell_for(path, &script, shell).and_then(|native| answer(native, &bytes));
    let (judged, said): (fn(String) -> Judged, _) = match answer {
        Ok((true, said)) => (Judged::Valid, said),
        Ok((false, said)) => (Judged::Invalid, said),
        Err(why) => (
            Judged::Unjudged,
            format!("no shell gives an answer ({why})"),
        ),
    };
    Ok(Some(judged(format!(
        "{}\n  {}",
        path_on_one_line(path),
        on_one_line(&format!("{said}, and rshellcheck stops {stop}"))
    ))))
}

/// Whether a shell accepts the text `script`, which is written for `native`, and which shell says so.
///
/// The port reads the syntax of bash in a script for any shell, and only warns about it. So what
/// `native` refuses need not be where the port stops, and bash has the last word: `a=(1 2)` ends a
/// script for dash, and the port goes on to the next lines.
fn answer(native: &str, script: &[u8]) -> Result<(bool, String), String> {
    if accepts(native, script, SHELL_LIMIT)? {
        return Ok((true, format!("{native} accepts it")));
    }
    if native == "bash" {
        return Ok((false, "bash refuses it too".to_string()));
    }
    Ok(if accepts("bash", script, SHELL_LIMIT)? {
        (true, format!("bash accepts it, {native} does not"))
    } else {
        (false, format!("{native} and bash refuse it too"))
    })
}

/// Where the port stops before the end of `script`, and why. `None` when it reads all of it.
fn stop(script: &str, filename: &str, shell: Option<&str>) -> Option<String> {
    let parse = |script: &str| {
        parse_script_detailed(&ParseSpec {
            filename: filename.to_string(),
            script: script.to_string(),
            shell_flag_specified: shell.is_some(),
            shell_hint: deviations::shell_hint(filename, shell),
            sys: Rc::new(NoExternalSources),
            ..ParseSpec::default()
        })
    };
    let parsed = parse(script);
    let stopped = parsed
        .syntax_error
        .map(|error| (line_at(script, error.stopped_at), error))
        .or_else(|| hidden_error(script, |script| parse(script).syntax_error));
    let Some((line, error)) = stopped else {
        let has_tree = parsed.output.root.is_some();
        return (!has_tree).then(|| "without an error".to_string());
    };
    Some(format!("at line {line}: {error}"))
}

/// The number of the line of `text` that has the byte `at`.
fn line_at(text: &str, at: usize) -> usize {
    let before = text.get(..at).unwrap_or(text);
    before.matches('\n').count() + 1
}

/// The error in `script` that a directive hides, because it disables the code of the error, with the
/// number of its line. The parser can keep a tree then, so this parses the text again with
/// directives that disable nothing.
///
/// Such a text can also end a here document, whose word can be written in parts:
/// `<<'# shell''check disable=all'`. The changed line ends it no longer, so the line stays as it is
/// when a here document misses it.
fn hidden_error(
    script: &str,
    error_in: impl Fn(&str) -> Option<SyntaxError>,
) -> Option<(usize, SyntaxError)> {
    let lines: Vec<&str> = script.split_inclusive('\n').collect();
    // A file that no directive of the script has, so a changed line is equal to none that stays.
    let mut file = "x".to_string();
    while ["", "'", "\""]
        .iter()
        .any(|quote| script.contains(&format!("source={quote}{file}")))
    {
        file.push('x');
    }
    let mut changed: Vec<String> = lines
        .iter()
        .map(|line| disabling_nothing(line, &file))
        .collect();
    let without_ends = |line: &str| {
        let line = line.strip_suffix('\n').unwrap_or(line);
        line.trim_matches([' ', '\t']).to_string()
    };
    // Each round puts one line back.
    while changed != lines {
        let text = changed.concat();
        let error = error_in(&text)?;
        let ErrorKind::UnterminatedHereDocument { end_token, .. } = &error.kind else {
            return Some((line_at(&text, error.stopped_at), error));
        };
        let opening = line_at(&text, error.byte_range.start) - 1;
        let is_missed = |index: &usize| {
            changed[*index] != lines[*index]
                && (*index == opening || without_ends(lines[*index]) == without_ends(end_token))
        };
        let Some(end) = (opening..lines.len()).find(is_missed) else {
            return Some((line_at(&text, error.stopped_at), error));
        };
        changed[end] = lines[end].to_string();
    }
    None
}

/// `line` with `source=` and `file` before the codes of each `disable=` in it: still a directive that
/// needs a command, and one that hides nothing. A quote stays the start of the value, so the parser
/// finds the next key where it did.
///
/// Lines that differ stay different when none has `source=` and `file` yet, so a changed line ends
/// no here document that the line does not end. A directive that the parser can't read stays one.
fn disabling_nothing(line: &str, file: &str) -> String {
    const KEY: &str = "disable=";
    if !line.contains("shellcheck") {
        return line.to_string();
    }
    let mut parts = line.split(KEY);
    let mut changed = parts.next().unwrap_or_default().to_string();
    for part in parts {
        if has_readable_codes(part) {
            let (quote, codes) = part.split_at(usize::from(part.starts_with(['"', '\''])));
            changed.extend(["source=", quote, file, codes]);
        } else {
            changed.extend([KEY, part]);
        }
    }
    changed
}

/// Whether the parser finds codes in the value of the `disable=` that stands before `text`.
fn has_readable_codes(text: &str) -> bool {
    let is_in_a_value = |c: char| c.is_alphanumeric() || matches!(c, '-' | ',');
    let value = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => match text[1..].split_once(quote) {
            Some((value, _)) => value,
            None => return false,
        },
        _ => &text[..text.find(|c| !is_in_a_value(c)).unwrap_or(text.len())],
    };
    read_disable_list(value).is_some_and(|codes| !codes.is_empty())
}

/// The shell that `script` is written for. The port has no tree for a script that it can't parse,
/// so this has it read the comments at the top: the shebang and the directives. It leaves out a
/// directive that the port can't parse, which can be the one where it stops.
fn shell_for(path: &Path, script: &str, shell: Option<&str>) -> Result<&'static str, String> {
    let is_bats = |name: &str| name == "bats";
    let first_line = script.lines().next().unwrap_or_default();
    if path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(is_bats)
        || first_line
            .strip_prefix("#!")
            .is_some_and(|interpreter| is_bats(&executable_from_shebang(interpreter.trim())))
    {
        return Err("Bats rewrites a script before bash reads it".to_string());
    }
    let filename = path.to_string_lossy();
    // Another key in place of `disable=`, which the parser skips, also when its value is wrong.
    let comments: String = script
        .lines()
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect::<String>()
        .replace("disable=", "ignored=");
    let mut top = String::new();
    for line in comments.lines() {
        let with_a_command = format!("{line}\n:\n");
        if line.starts_with("#!") || stop(&with_a_command, &filename, shell).is_none() {
            top.push_str(line);
            top.push('\n');
        } else if shell.is_none() && line.contains("shell=") {
            return Err(
                "the port can't read the directive that names the dialect at the top".to_string(),
            );
        }
    }
    top.push_str(":\n");
    deviations::interpreter(&top, &filename, shell)
        .ok_or_else(|| "none is asked for the dialect that its first comments name".to_string())
}

/// The options that have a shell read a script and run nothing. Bash has two sets, and a script
/// is valid when it accepts one of them: a script can switch `extglob` on, which `-n` does not do.
fn options(shell: &str) -> &'static [&'static [&'static str]] {
    match shell {
        "bash" => &[
            &["--noprofile", "--norc", "-n"],
            &["--noprofile", "--norc", "-O", "extglob", "-n"],
        ],
        "busybox" => &[&["sh", "-n"]],
        _ => &[&["-n"]],
    }
}

/// Whether `shell` accepts `script`, or why it gives no answer. Each time that it is asked, it has
/// `limit` to answer.
///
/// It gets the bytes that the port decoded: the file can change in between, and the decoded text can
/// differ from it. The port reads two bytes of a word in GBK as `(`.
fn accepts(shell: &str, script: &[u8], limit: Duration) -> Result<bool, String> {
    for options in options(shell) {
        let asked = format!("{shell} {}", options.join(" "));
        let ask = |script: &[u8]| {
            Oracle::run_within(
                Command::new(shell).args(*options),
                Some(script),
                limit,
                Reach::Leader,
            )
            .and_then(|run| run.exit_code())
            .and_then(|code| match code {
                0 => Ok(true),
                // From 126 on, a shell says that it could not run something.
                1..126 => Ok(false),
                _ => Err(format!("exit {code}")),
            })
            .map_err(|why| format!("{asked}: {why}"))
        };
        // Its exit status says something about the script only if it tells these two apart.
        for (known, valid) in [(":\n", true), ("if\n", false)] {
            if ask(known.as_bytes())? != valid {
                return Err(format!("{asked} gives a wrong answer for {known:?}"));
            }
        }
        if ask(script)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Args;
    use crate::CommentKey;
    use crate::oracle::testing::Scratch;
    use crate::oracle::testing::fake_oracle;
    use clap::Parser;

    /// Bash and dash run this, and both tools stop at the operator.
    const VALID: &str = "#!/bin/sh\nt=n\n[ ! -$t \"$1\" ]\n";

    fn write(scratch: &Scratch, name: &str, text: &str) -> std::path::PathBuf {
        let path = scratch.path().join(name);
        std::fs::write(&path, text).expect("write a script");
        path
    }

    /// The exit status of `conformance real-scripts` over one script, with an oracle that gives
    /// `findings` for it.
    fn status(test: &str, script: &str, findings: &[CommentKey], flags: &[&str]) -> u8 {
        let comments: Vec<String> = findings
            .iter()
            .map(|key| {
                format!(
                    r#"{{"file":"%s","line":{},"endLine":{},"column":{},"endColumn":{},"level":"{}","code":{},"message":{:?},"fix":null}}"#,
                    key.line, key.end_line, key.column, key.end_column, key.level, key.code,
                    key.message
                )
                .replace('\'', r"'\''")
            })
            .collect();
        let print = comments.iter().enumerate().map(|(index, comment)| {
            let comma = if index == 0 { "" } else { "," };
            format!("printf '{comma}{comment}' \"$file\"\n")
        });
        let scratch = Scratch::new(test);
        drop(fake_oracle(
            scratch.path(),
            &format!(
                "for file; do :; done\nprintf '{{\"comments\":['\n{}printf ']}}\\n'",
                print.collect::<String>()
            ),
        ));
        let scripts = scratch.path().join("scripts");
        std::fs::create_dir_all(&scripts).expect("create the directory");
        std::fs::write(scripts.join("a"), script).expect("write a script");
        let oracle = scratch.path().join("oracle");
        let mut args = vec![
            "conformance".as_ref(),
            "real-scripts".as_ref(),
            "--oracle".as_ref(),
            oracle.as_os_str(),
            "--scripts".as_ref(),
            scripts.as_os_str(),
        ];
        args.extend(flags.iter().map(std::ffi::OsStr::new));
        crate::status(&super::super::run(
            &Args::try_parse_from(args).expect("args"),
        ))
    }

    #[test]
    fn a_valid_script_that_both_tools_refuse_fails_the_run() {
        let port = crate::port_keys(VALID, "-", None).expect("port");
        assert!(port.iter().any(|key| key.code == 1072), "{port:?}");
        assert_eq!(status("refused-both", VALID, &port, &[]), 1);
        for (ceiling, expected) in [("0", 1), ("1", 0), ("2", 0)] {
            let flags = ["--refused-ceiling", ceiling];
            assert_eq!(status("refused-ceiling", VALID, &port, &flags), expected);
        }
        // The shell refuses this one too.
        let invalid = "#!/bin/sh\nif true; then\n";
        let port = crate::port_keys(invalid, "-", None).expect("port");
        assert!(port.iter().any(|key| key.code == 1072), "{port:?}");
        assert_eq!(status("refused-by-all", invalid, &port, &[]), 0);
    }

    /// A directive can hide each finding of a parser that stops, so the findings of both tools are
    /// those of a clean script.
    #[test]
    fn a_refusal_without_a_finding_fails_the_run() {
        let silent = VALID.replacen('\n', "\n# shellcheck disable=all\n", 1);
        let port = crate::port_keys(&silent, "-", None).expect("port");
        assert_eq!(port, []);
        assert_eq!(status("refused-silently", &silent, &port, &[]), 1);
        assert_eq!(status("refused-clean", "#!/bin/sh\ntrue\n", &[], &[]), 0);
    }

    /// The harness asks no zsh, so nothing says whether this script is one of those that count.
    #[test]
    fn a_refused_script_that_no_shell_judges_is_an_error() {
        let script = VALID.replacen("sh", "zsh", 1);
        let port = crate::port_keys(&script, "-", None).expect("port");
        assert!(port.iter().any(|key| key.code == 1072), "{port:?}");
        let flags = ["--refused-ceiling", "9"];
        assert_eq!(status("refused-unjudged", &script, &port, &flags), 2);
    }

    #[test]
    fn each_refused_script_has_the_answer_of_its_shell() {
        let scratch = Scratch::new("refused-answers");
        // The shell stops at the first line, before a pipe could take the rest.
        let long = format!("#!/bin/bash\nfi\n{}", "# a comment\n".repeat(20_000));
        let scripts = [
            ("clean.sh", "#!/bin/sh\ntrue\n"),
            ("valid.sh", VALID),
            ("long.sh", &long),
            // Bash reads the pattern once the script has run its first command, and `-n` runs none.
            (
                "extglob.sh",
                "#!/bin/bash\nshopt -s extglob\necho !(a)\n[ ! -$t \"$1\" ]\n",
            ),
            // The parser stops and has a tree of what came before.
            ("rest.sh", "#!/bin/bash\ntrue\n)\n"),
            // A directive hides both the error and the finding.
            (
                "silent.sh",
                "#!/bin/bash\n# shellcheck disable=all\n[ ! -$t \"$1\" ]\n",
            ),
            (
                "silent-rest.sh",
                "#!/bin/bash\n# shellcheck disable=all\ntrue\n)\n",
            ),
            // The parser stops in the directive, and the shell reads a comment.
            (
                "directive.sh",
                "#!/bin/sh\n# shellcheck disable=foo\ntrue\n",
            ),
            // Bash refuses the end of the test, and only Bats knows whether it is valid.
            ("a.bats", "@test \"a\" {\n  [ ! -$t \"$1\" ]\n}\n"),
            ("by-bats", "#!/usr/bin/env bats\n[ ! -$t \"$1\" ]\n"),
            ("no-answer.sh", VALID),
        ];
        let compared: Vec<_> = scripts
            .iter()
            .map(|(name, text)| (write(&scratch, name, text), name.starts_with("no")))
            .collect();
        for workers in [1, 3, 10] {
            let compared: Vec<_> = compared
                .iter()
                .map(|(path, unanswered)| {
                    let comparison = if *unanswered {
                        Comparison::NoOracleAnswer(String::new())
                    } else {
                        Comparison::Identical
                    };
                    (path.as_path(), comparison)
                })
                .collect();
            let refused = Refused::among(&compared, None, workers).expect("ask the shells");
            let report_of = |name: &str, said: &str, line: usize, error: &str| {
                format!(
                    "{}/{name}\n  {said}, and rshellcheck stops at line {line}: {error}",
                    scratch.path().display()
                )
            };
            let report = |name: &str, said: &str, line: usize| {
                report_of(name, said, line, "unsupported test expression")
            };
            let bats = "no shell gives an answer (Bats rewrites a script before bash reads it)";
            assert_eq!(
                refused,
                Refused {
                    valid: vec![
                        report("valid.sh", "dash accepts it", 3),
                        report("extglob.sh", "bash accepts it", 4),
                        report("silent.sh", "bash accepts it", 3),
                        report_of(
                            "directive.sh",
                            "dash accepts it",
                            2,
                            "invalid ShellCheck directive"
                        ),
                    ],
                    unjudged: vec![report("a.bats", bats, 2), report("by-bats", bats, 2)],
                    invalid: vec![
                        report_of(
                            "long.sh",
                            "bash refuses it too",
                            2,
                            "`fi` without a matching `if`"
                        ),
                        report_of(
                            "rest.sh",
                            "bash refuses it too",
                            3,
                            "`)` without a matching `(`"
                        ),
                        report_of(
                            "silent-rest.sh",
                            "bash refuses it too",
                            4,
                            "`)` without a matching `(`"
                        ),
                    ],
                }
            );
            assert_eq!(
                refused.headline(),
                "rshellcheck does not read 9 scripts to the end: a shell accepts 4, each shell \
                 asked refuses 3, and no shell gives an answer for 2"
            );
        }
    }

    /// The answer for `script`, without its path.
    fn said(scratch: &Scratch, script: &str) -> (bool, String) {
        let path = write(scratch, "a", script);
        let (valid, report) = match judge(&path, None).expect("read the script") {
            Some(Judged::Valid(report)) => (true, report),
            Some(Judged::Invalid(report)) => (false, report),
            Some(Judged::Unjudged(report)) => panic!("{report}"),
            None => panic!("the port reads {script:?}"),
        };
        let (_, said) = report.split_once("\n  ").expect("a path and an answer");
        (valid, said.to_string())
    }

    /// Here documents that end with a line that reads like a directive, each with that line last:
    /// the text of the word, and words that write it in parts.
    const DOCUMENTS: [&str; 11] = [
        "cat <<'# shellcheck disable=all'\n# shellcheck disable=foo\n# shellcheck disable=all\n",
        "cat <<'# shell''check disable=all'\n\n# shellcheck disable=all\n",
        "cat <<-'# shellcheck dis''able=all'\n\n\t# shellcheck disable=all\n",
        "cat <<'# shellcheck disable=SC10''72'\n\n# shellcheck disable=SC1072\n",
        "a=$(cat <<'# shell''check disable=all'\n# shellcheck disable=all\n)\n",
        "cat <<'# shellcheck disable=SC2072'\n# shellcheck disable=SC1072\n)\n\
         # shellcheck disable=SC2072\n",
        "cat <<'# shellcheck disable=SC1000-SC1099'\n# shellcheck disable=SC1000-SC1050\n)\n\
         # shellcheck disable=SC1000-SC1099\n",
        // The line that a rewritten one could become is there already.
        "cat <<'# shellcheck disable=SC2072'\n# shellcheck source=xSC2072\n)\n\
         # shellcheck disable=SC2072\n",
        "cat <<'# shellcheck source=xSC1072'\n# shellcheck disable=SC1072\n)\n\
         # shellcheck source=xSC1072\n",
        "cat <<'# shellcheck disable=SC2072'\n# shellcheck source=xSC2072\n)\n\
         # shellcheck source=xxSC2072\n)\n# shellcheck disable=SC2072\n",
        "cat <<'# shell''check disable=1'; cat <<'# shell''check disable=1'\n\
         # shellcheck disable=1\n# shellcheck disable=1\n",
    ];

    /// The text of a directive can also end a here document or stand in a text over lines. The port
    /// reads such a script to the end.
    #[test]
    fn the_text_of_a_directive_that_is_none_does_not_stop_the_port() {
        let text = "echo '\n# shellcheck disable=all\n'\n";
        for script in DOCUMENTS.into_iter().chain([text]) {
            assert_eq!(stop(script, "-", None), None, "{script}");
        }
        // Windows line ends: the return is part of the word and of the line that ends the document.
        let script = DOCUMENTS[1].replace('\n', "\r\n");
        assert_eq!(stop(&script, "-", None), None);
    }

    /// The port names the error that a directive hides as it does without the directive, whatever
    /// stands before the error.
    #[test]
    fn a_hidden_error_keeps_its_place_and_its_text() {
        const DIRECTIVE: &str = "invalid ShellCheck directive";
        let errors = [
            ("[ ! -$t \"$1\" ]\n", "unsupported test expression"),
            ("true\n)\n", "`)` without a matching `(`"),
            // The parser keeps a tree of each of these.
            ("[ a ] b\n", "unexpected `b`"),
            ("let a=(1)\n", "unexpected `(`"),
            ("{ true; } # shellcheck disable=SC2034\n", "unexpected `#`"),
            ("a=`# shellcheck foo\ntrue`\n", DIRECTIVE),
            // The error is in a directive, or a directive is what is wrong here.
            ("# shellcheck disable=foo\ntrue\n", DIRECTIVE),
            ("# shellcheck disable=foo\n", DIRECTIVE),
            (
                "if true; then true\n# shellcheck disable=SC2034\nfi\n",
                "no command after this directive",
            ),
            // This one disables nothing, and the port names what comes after it.
            (
                "if true; then true\n# shellcheck disable=\nfi\n",
                "`fi` without a matching `if`",
            ),
            (
                "cat <<'# shell''check disable=all'\n# shellcheck disable=1\n",
                "missing here-document end `# shellcheck disable=all`",
            ),
        ];
        let values = [
            "all",
            "1000-9999",
            "'SC1000-SC1200,SC2034'",
            "SC2034,all",
            // The next key can stand right after the quote.
            "'all'shell=bash",
            "\"all\"disable='SC2034'enable=all",
        ];
        for disabled in values {
            for before in DOCUMENTS.into_iter().chain(["true\n"]) {
                for (rest, error) in errors {
                    let shown = stop(&format!("# a comment\n{before}{rest}"), "-", None);
                    let shown = shown.expect("an error");
                    assert!(shown.ends_with(&format!(": {error}")), "{shown}");
                    let script = format!("# shellcheck disable={disabled}\n{before}{rest}");
                    assert_eq!(stop(&script, "-", None), Some(shown), "{script}");
                }
            }
        }
    }

    /// The port stops in the directive and has no tree for the comments at the top either.
    #[test]
    fn a_directive_that_the_port_cannot_read_does_not_hide_the_shell() {
        let scratch = Scratch::new("refused-directives");
        for directive in [
            "foo",
            "disable SC2034",
            "disable=SC2034 SC2035",
            "disable=SC2034, SC2035",
        ] {
            for (interpreter, shell) in [("bash", "bash"), ("sh", "dash")] {
                let script = format!("#!/bin/{interpreter}\n# shellcheck {directive}\ntrue\n");
                let expected = format!(
                    "{shell} accepts it, and rshellcheck stops at line 2: invalid ShellCheck \
                     directive"
                );
                assert_eq!(said(&scratch, &script), (true, expected), "{script}");
            }
        }
    }

    /// A file can change while it is judged. The named pipe gives another text each time that it is
    /// read, and the shell refuses the later ones.
    #[test]
    fn the_shell_reads_the_text_that_the_port_read() {
        let scratch = Scratch::new("refused-changes");
        let pipe = scratch.path().join("a");
        let made = Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("start mkfifo").success());
        let writes = pipe.clone();
        std::thread::spawn(move || {
            for text in [VALID, "fi\n", "fi\n"] {
                let _ = std::fs::write(&writes, text);
                // The reader sees the end of this text before the next one is there.
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        let judged = judge(&pipe, None).expect("read the script");
        assert!(matches!(judged, Some(Judged::Valid(_))));
    }

    /// The port reads the bytes C0 A8 as `(`, as ShellCheck does, and stops there. For the shell they
    /// are part of a word, here in GBK.
    #[test]
    fn the_shell_reads_the_bytes_of_the_file() {
        let scratch = Scratch::new("refused-bytes");
        let path = scratch.path().join("a");
        for interpreter in ["bash", "sh"] {
            let mut script = format!("#!/bin/{interpreter}\necho ").into_bytes();
            script.extend(b"\xc0\xa8\xba\xc5\n");
            std::fs::write(&path, script).expect("write a script");
            let judged = judge(&path, None).expect("read the script");
            let Some(Judged::Valid(report)) = judged else {
                panic!("{interpreter} accepts it");
            };
            let stops = "rshellcheck stops at line 2: unexpected `(`";
            assert!(report.ends_with(stops), "{report}");
        }
    }

    /// Dash stops at the array, which the port reads. So its answer says nothing about the test,
    /// where the port stops.
    #[test]
    fn bash_is_asked_about_a_script_that_dash_refuses() {
        let scratch = Scratch::new("refused-by-dash");
        for (script, valid, expected) in [
            (
                "#!/bin/sh\nfoo=(1 2)\n[ ! -$t \"$1\" ]\n",
                true,
                "bash accepts it, dash does not, and rshellcheck stops at line 3: unsupported test \
                 expression",
            ),
            (
                "#!/bin/sh\nif true; then\n",
                false,
                "dash and bash refuse it too, and rshellcheck stops at line 3: missing command \
                 after `then`",
            ),
        ] {
            assert_eq!(said(&scratch, script), (valid, expected.to_string()));
        }
    }

    #[test]
    fn a_shell_that_is_missing_or_answers_wrong_accepts_nothing() {
        let scratch = Scratch::new("refused-shells");
        assert_eq!(accepts("dash", VALID.as_bytes(), SHELL_LIMIT), Ok(true));
        assert_eq!(accepts("bash", VALID.as_bytes(), SHELL_LIMIT), Ok(true));
        assert_eq!(
            accepts("/absent/shell", VALID.as_bytes(), SHELL_LIMIT),
            Err(
                "/absent/shell -n: running /absent/shell: No such file or directory (os error 2)"
                    .to_string()
            )
        );
        // Shells that accept everything, refuse everything, and die at this script alone.
        for (body, expected) in [
            ("cat >/dev/null", "gives a wrong answer for \"if\\n\""),
            (
                "cat >/dev/null; exit 2",
                "gives a wrong answer for \":\\n\"",
            ),
            (
                "case $(cat) in :) exit 0 ;; if) exit 2 ;; esac; kill -9 $$",
                "killed by a signal",
            ),
            // Status 126 is for a program that can't be run, and no answer about the syntax.
            (
                "case $(cat) in :) exit 0 ;; if) exit 2 ;; esac; exit 126",
                "exit 126",
            ),
        ] {
            drop(fake_oracle(scratch.path(), body));
            let shell = scratch.path().join("oracle");
            let why = accepts(&shell.to_string_lossy(), VALID.as_bytes(), SHELL_LIMIT)
                .expect_err("no answer");
            assert!(why.contains(expected), "{why}");
        }
    }

    /// A shell can start and never end, for the control scripts or for this script alone.
    #[test]
    fn a_shell_that_does_not_answer_in_time_accepts_nothing() {
        let scratch = Scratch::new("refused-shell-hangs");
        for body in [
            "exec sleep 30",
            "case $(cat) in :) exit 0 ;; if) exit 2 ;; esac; exec sleep 30",
        ] {
            drop(fake_oracle(scratch.path(), body));
            let shell = scratch.path().join("oracle");
            let shell = shell.to_string_lossy();
            assert_eq!(
                accepts(&shell, VALID.as_bytes(), Duration::from_secs(2)),
                Err(format!("{shell} -n: no answer within 2s"))
            );
        }
    }

    #[test]
    fn a_refused_script_is_for_the_shell_that_its_first_comments_name() {
        for (name, script, shell, expected) in [
            ("a", "#!/bin/sh\n", None, Some("dash")),
            ("a", "#!/usr/bin/env bash\n", None, Some("bash")),
            ("a", "#!/bin/ksh\n", None, Some("ksh")),
            ("a", "#!/bin/busybox sh\n", None, Some("busybox")),
            ("a.dash", "", None, Some("dash")),
            ("a.sh", "", None, Some("bash")),
            ("a", "#!/bin/sh\n", Some("bash"), Some("bash")),
            (
                "a",
                "#!/bin/sh\n\n # note\n# shellcheck shell=bash\n",
                None,
                Some("bash"),
            ),
            // The port can't read these directives. One of them may name a shell.
            ("a", "#!/bin/sh\n# shellcheck foo\n", None, Some("dash")),
            (
                "a",
                "#!/bin/sh\n# shellcheck foo\n# shellcheck shell=bash\n",
                None,
                Some("bash"),
            ),
            (
                "a",
                "# shellcheck foo\n# shellcheck shell=zsh\n",
                None,
                None,
            ),
            ("a", "#!/bin/sh\n# shellcheck shell=bash foo\n", None, None),
            (
                "a",
                "#!/bin/sh\n# shellcheck shell=bash foo\n",
                Some("dash"),
                Some("dash"),
            ),
            ("a", "#!/bin/zsh\n", None, None),
            ("a", "#!/bin/bats\n", None, None),
            ("a.bats", "", None, None),
        ] {
            let script = format!("{script}[ ! -$t \"$1\" ]\n# shellcheck shell=ksh\n");
            assert_eq!(
                shell_for(Path::new(name), &script, shell).ok(),
                expected,
                "{name}: {script}"
            );
        }
    }

    #[test]
    fn a_shell_without_an_answer_is_an_error_under_any_ceiling() {
        let refused = |valid: usize, unjudged: usize| Refused {
            valid: vec!["a\n  accepted".to_string(); valid],
            unjudged: vec!["b\n  not asked".to_string(); unjudged],
            invalid: vec!["c\n  refused".to_string()],
        };
        assert_eq!(refused(0, 0).within(0), Ok(true));
        assert_eq!(refused(3, 0).within(3), Ok(true));
        assert_eq!(refused(2, 0).within(3), Ok(true));
        assert_eq!(refused(4, 0).within(3), Ok(false));
        assert_eq!(
            refused(2, 1).within(3),
            Err(
                "no shell says whether rshellcheck is right to refuse 1 scripts: b: not asked"
                    .to_string()
            )
        );
    }
}
