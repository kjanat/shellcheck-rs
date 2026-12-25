//! `judge`: whether the port's findings on given files differ from the
//! oracle's only by sanctioned deviations.
//!
//! The benchmark compares the port's output with a ShellCheck build it times
//! as its baseline. A byte difference there is either a port defect or a
//! deviation [`crate::deviations`] sanctions, and only the classifier can tell
//! which. `judge` reads one path per line on standard input, checks each file
//! with both tools and prints one JSON document:
//!
//! ```json
//! {"files": [{"path": "bin/a", "verdict": "sanctioned", "deviations": ["stable-trap-variables"]}]}
//! ```
//!
//! A verdict is `identical`, `sanctioned`, or `differs`. A file the oracle
//! produced nothing parseable for is `differs`: the judge fails closed. So is a
//! file the port gave no answer for within its time (see [`crate::port`]), and
//! standard error has the reason for either. A run
//! without a path judged nothing, which is a harness error. The
//! oracle is whatever `--oracle` names, at any version, since the caller picks
//! the build it compares against. Standard error names that build, and says
//! when its version is not the pinned one. It also names the shells that the
//! deviation classes ask for evidence.
//!
//! Exit codes: 0 = no file differs, 1 = at least one does, 2 = harness error.

use std::io::BufRead;
use std::io::Write;
use std::path::Path;

use rshellcheck_core::interface::decode_bytes;
use serde::Serialize;

use crate::Args;
use crate::CommentKey;
use crate::keys_match;
use crate::oracle;
use crate::oracle_keys;
use crate::port::Decision;
use crate::port::Difference;
use crate::port::Port;

/// One file's verdict.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Judgement {
    pub path: String,
    pub verdict: Verdict,
    /// The sanctioning classes, outermost first; empty unless `sanctioned`.
    pub deviations: Vec<&'static str>,
}

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Identical,
    Sanctioned,
    Differs,
}

#[derive(Serialize)]
struct Report<'a> {
    files: &'a [Judgement],
}

/// Judge every path named on standard input and print the report.
pub fn run(args: &Args) -> Result<bool, String> {
    run_on(args, std::io::stdin().lock(), &mut std::io::stdout().lock())
}

/// [`run`], reading the paths from `input` and writing the report to `out`.
fn run_on(args: &Args, input: impl BufRead, out: &mut impl Write) -> Result<bool, String> {
    let paths: Vec<String> = input
        .lines()
        .map(|line| line.map_err(|e| format!("reading paths from standard input: {e}")))
        .filter(|line| line.as_ref().map_or(true, |l| !l.trim().is_empty()))
        .collect::<Result<_, _>>()?;
    if paths.is_empty() {
        return Err("judge: no path on standard input, so nothing was compared".to_string());
    }
    let oracle = oracle::Oracle::new(args.oracle())?;
    eprintln!("{}", oracle::describe(&oracle));
    eprintln!("{}", crate::shells::evidence());
    let files = judge(&oracle, &paths, args.shell.as_deref())?;
    let json = serde_json::to_string(&Report { files: &files }).map_err(|e| e.to_string())?;
    writeln!(out, "{json}").map_err(|e| format!("writing the report: {e}"))?;
    Ok(files.iter().all(|f| f.verdict != Verdict::Differs))
}

/// What both tools found in one file.
#[derive(Debug)]
pub enum Comparison {
    Identical,
    /// They differ by deviations of these classes only, outermost first. The findings of both
    /// tools say what the classes excuse.
    Sanctioned {
        classes: Vec<&'static str>,
        port: Vec<CommentKey>,
        oracle: Vec<CommentKey>,
    },
    Differs {
        port: Vec<CommentKey>,
        oracle: Vec<CommentKey>,
    },
    /// The oracle printed nothing parseable for the file, with its reason.
    NoOracleAnswer(String),
    /// The oracle was given up on before this file's turn, with the reason.
    NotAsked(String),
    /// The port gave no findings for the file, with the reason: it ran out of
    /// time, it died, or the comparison panicked. Or the deviation classes ran
    /// out of time or died on the difference.
    NoPortAnswer(String),
    /// The port was given up on before this file's turn, with the reason.
    PortNotAsked(String),
}

impl From<(String, Comparison)> for Judgement {
    fn from((path, comparison): (String, Comparison)) -> Self {
        let (verdict, deviations) = match comparison {
            Comparison::Identical => (Verdict::Identical, Vec::new()),
            Comparison::Sanctioned { classes, .. } => (Verdict::Sanctioned, classes),
            Comparison::Differs { .. }
            | Comparison::NoOracleAnswer(_)
            | Comparison::NotAsked(_)
            | Comparison::NoPortAnswer(_)
            | Comparison::PortNotAsked(_) => (Verdict::Differs, Vec::new()),
        };
        Self {
            path,
            verdict,
            deviations,
        }
    }
}

/// The verdict for each of `paths`, in order.
pub fn judge(
    oracle: &oracle::Oracle,
    paths: &[String],
    shell: Option<&str>,
) -> Result<Vec<Judgement>, String> {
    let comparisons = compare(oracle, paths, shell)?;
    // The report has no verdict for a file that a tool was never asked about.
    if let Some(why) = comparisons.iter().find_map(|comparison| match comparison {
        Comparison::NotAsked(why) | Comparison::PortNotAsked(why) => Some(why),
        _ => None,
    }) {
        return Err(why.clone());
    }
    Ok(paths
        .iter()
        .cloned()
        .zip(comparisons)
        .map(Judgement::from)
        .collect())
}

/// Check each of `paths` with both tools, in order. The oracle is asked about
/// all of them first, and then standard error has each file it gave no answer
/// for. A file that the port, or a deviation class, gets no answer for is there
/// as soon as that is known. So a run that is stopped has named it.
pub fn compare(
    oracle: &oracle::Oracle,
    paths: &[impl AsRef<Path>],
    shell: Option<&str>,
) -> Result<Vec<Comparison>, String> {
    compare_with(oracle, &Port::of_this_run()?, paths, shell)
}

/// [`compare`], with `port` as the port.
pub fn compare_with(
    oracle: &oracle::Oracle,
    port: &Port,
    paths: &[impl AsRef<Path>],
    shell: Option<&str>,
) -> Result<Vec<Comparison>, String> {
    let mut named = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Upstream's lenient decoding, as the CLI reads a file.
        let script = decode_bytes(&bytes);
        // Both tools infer a dialect from a recognised extension, so the copy
        // the oracle reads keeps the file's own name, in a directory of its
        // own: a prefix could push a valid name past the length limit.
        // A name that isn't UTF-8 gets longer when it is decoded, so only its extension stays.
        let base = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .map_or_else(
                || {
                    let extension = path.extension().and_then(std::ffi::OsStr::to_str);
                    extension.map_or_else(|| "x".to_string(), |extension| format!("x.{extension}"))
                },
                str::to_string,
            );
        named.push((format!("{}/{base}", oracle.name()), script));
    }
    let recorded = oracle.crashes().len();
    // An oracle that is given up on keeps its answers, and each script it answered for is compared.
    let (by_name, gave_up) = oracle.check_while_answering(&named, shell, None)?;
    // The oracle records a reason for each script without an answer, in the order of the scripts.
    let mut reasons = oracle.crashes().into_iter().skip(recorded);
    let asked = paths.iter().zip(&named).enumerate();
    // The port can take minutes for a file, so those without an answer are named before that.
    let answers: Vec<Result<_, Comparison>> = asked
        .map(|(index, (path, (name, script)))| {
            by_name.get(name).ok_or_else(|| {
                if let Some(gave_up) = gave_up.as_ref().filter(|gave_up| index >= gave_up.asked) {
                    return Comparison::NotAsked(gave_up.why.clone());
                }
                let why = reasons.find(|(body, _)| body == script);
                let why = why.map_or_else(|| "it gave no reason".to_string(), |(_, why)| why);
                say_if_unanswered(path.as_ref(), Comparison::NoOracleAnswer(why))
            })
        })
        .collect();
    let compared = paths.iter().zip(&named).zip(answers);
    compared
        .map(|((path, (name, script)), answer)| {
            let comments = match answer {
                Ok(comments) => comments,
                Err(without) => return Ok(without),
            };
            if let Some(why) = port.given_up() {
                return Ok(Comparison::PortNotAsked(why));
            }
            let ok = oracle_keys(comments);
            let filename = oracle.dir().join(name).to_string_lossy().into_owned();
            // A panic is about this script, and the others are still compared.
            let against = || against_port(oracle, port, script, &filename, shell, ok);
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(against))
                .unwrap_or_else(|panic| {
                    let said = panic.downcast_ref::<String>().map(String::as_str);
                    let said = said.or_else(|| panic.downcast_ref::<&str>().copied());
                    let said = said.unwrap_or("it gave no message");
                    Ok(Comparison::NoPortAnswer(format!(
                        "the comparison panicked: {said}"
                    )))
                })
                .map(|comparison| say_if_unanswered(path.as_ref(), comparison))
        })
        .collect()
}

/// `comparison`, after the reason on standard error if it is one without an answer.
fn say_if_unanswered(path: &Path, comparison: Comparison) -> Comparison {
    let (tool, why) = match &comparison {
        Comparison::NoOracleAnswer(why) => ("ShellCheck", why),
        Comparison::NoPortAnswer(why) => ("rshellcheck", why),
        _ => return comparison,
    };
    let path = crate::real_scripts::path_on_one_line(path);
    let why = crate::real_scripts::on_one_line(why);
    eprintln!("{path}: {tool} gives no answer: {why}");
    comparison
}

/// What the port finds in `script` against `ok`, the findings of the oracle.
fn against_port(
    oracle: &oracle::Oracle,
    port: &Port,
    script: &str,
    filename: &str,
    shell: Option<&str>,
    ok: Vec<CommentKey>,
) -> Result<Comparison, String> {
    let pk = match port.keys(script, filename, shell)? {
        Ok(pk) => pk,
        Err(why) => return Ok(Comparison::NoPortAnswer(why)),
    };
    if keys_match(&pk, &ok) {
        return Ok(Comparison::Identical);
    }
    let difference = Difference {
        script: script.to_string(),
        port: pk,
        oracle: ok,
    };
    Ok(match port.decide(&difference, filename, shell, oracle)? {
        Decision::Classes(ids) if ids.is_empty() => Comparison::Differs {
            port: difference.port,
            oracle: difference.oracle,
        },
        Decision::Classes(classes) => Comparison::Sanctioned {
            classes,
            port: difference.port,
            oracle: difference.oracle,
        },
        Decision::NoOracleAnswer(why) => Comparison::NoOracleAnswer(why),
        Decision::NoAnswer(why) => Comparison::NoPortAnswer(why),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::oracle::testing::AMPLE;
    #[cfg(unix)]
    use crate::oracle::testing::DIRTY_ORACLE;
    #[cfg(unix)]
    use crate::oracle::testing::ONE_AT_A_TIME;
    #[cfg(unix)]
    use crate::oracle::testing::SHORT;
    use crate::oracle::testing::Scratch;
    #[cfg(unix)]
    use crate::oracle::testing::with_ample_time;
    #[cfg(unix)]
    use crate::oracle::testing::with_enough_time;

    fn write(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write fixture");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn each_file_is_identical_or_sanctioned_in_input_order() {
        let Some(oracle) = crate::oracle::test_oracle() else {
            return;
        };
        let dir = Scratch::new("classify");
        let paths = [
            write(
                dir.path(),
                "stable-trap.sh",
                "ENGINE=podman; trap \"$ENGINE rm -f x\" EXIT\n",
            ),
            write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n"),
        ];
        let got = judge(&oracle, &paths, None).expect("judge");
        assert_eq!(
            got,
            [
                Judgement {
                    path: paths[0].clone(),
                    verdict: Verdict::Sanctioned,
                    deviations: vec!["stable-trap-variables"],
                },
                Judgement {
                    path: paths[1].clone(),
                    verdict: Verdict::Identical,
                    deviations: Vec::new(),
                },
            ]
        );
    }

    /// A fake oracle printing `stdout`, whatever it is asked.
    #[cfg(unix)]
    fn fake_oracle(dir: &Path, stdout: &str) -> oracle::Oracle {
        oracle::testing::fake_oracle(dir, &format!("echo '{stdout}'"))
    }

    #[cfg(unix)]
    #[test]
    fn a_file_the_oracle_cannot_answer_for_differs() {
        let dir = Scratch::new("unanswered");
        let oracle = fake_oracle(dir.path(), "not json");
        let path = write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n");
        let got = judge(&oracle, std::slice::from_ref(&path), None).expect("judge");
        assert_eq!(
            got,
            [Judgement {
                path,
                verdict: Verdict::Differs,
                deviations: Vec::new(),
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_oracle_answer_without_a_comments_array_differs() {
        let dir = Scratch::new("no-comments");
        let oracle = fake_oracle(dir.path(), "{}");
        let path = write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n");
        let got = judge(&oracle, std::slice::from_ref(&path), None).expect("judge");
        assert_eq!(
            got,
            [Judgement {
                path,
                verdict: Verdict::Differs,
                deviations: Vec::new(),
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_oracle_comment_naming_no_file_differs() {
        let dir = Scratch::new("malformed-comment");
        let oracle = fake_oracle(dir.path(), r#"{"comments":[{}]}"#);
        let path = write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n");
        let got = judge(&oracle, std::slice::from_ref(&path), None).expect("judge");
        assert_eq!(
            got,
            [Judgement {
                path,
                verdict: Verdict::Differs,
                deviations: Vec::new(),
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_invalid_utf8_is_judged() {
        let dir = Scratch::new("latin1");
        let oracle = fake_oracle(dir.path(), "{\"comments\":[]}");
        let path = dir.path().join("latin1.sh");
        std::fs::write(&path, b"#!/bin/sh\necho caf\xe9\n").expect("write fixture");
        let path = path.to_string_lossy().into_owned();
        let got = judge(&oracle, std::slice::from_ref(&path), None).expect("judge");
        assert_eq!(
            got,
            [Judgement {
                path,
                verdict: Verdict::Identical,
                deviations: Vec::new(),
            }]
        );
    }

    /// A name at the 255-byte limit stays valid in the oracle's scratch
    /// directory, and nothing of it is left there afterwards.
    #[cfg(unix)]
    #[test]
    fn a_file_name_of_maximum_length_is_judged() {
        let dir = Scratch::new("long-name");
        let oracle = oracle::testing::fake_oracle(dir.path(), DIRTY_ORACLE);
        let name = format!("{}.sh", "a".repeat(252));
        assert_eq!(name.len(), 255);
        let path = write(dir.path(), &name, "#!/bin/sh\ntrue\n");
        let got = judge(&oracle, std::slice::from_ref(&path), None).expect("judge");
        assert_eq!(
            got,
            [Judgement {
                path,
                verdict: Verdict::Identical,
                deviations: Vec::new(),
            }]
        );
        let left: Vec<_> = std::fs::read_dir(oracle.dir())
            .expect("scratch directory")
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Two inputs with the same file name get the oracle's answer for each
    /// file's own content.
    #[cfg(unix)]
    #[test]
    fn files_sharing_a_name_get_their_own_answers() {
        let dir = Scratch::new("same-name");
        let oracle = oracle::testing::fake_oracle(dir.path(), DIRTY_ORACLE);
        for sub in ["one", "two"] {
            std::fs::create_dir_all(dir.path().join(sub)).expect("fixture directory");
        }
        let paths = [
            write(dir.path(), "one/x.sh", "#!/bin/sh\n# dirty\n"),
            write(dir.path(), "two/x.sh", "#!/bin/sh\ntrue\n"),
        ];
        let got = judge(&oracle, &paths, None).expect("judge");
        assert_eq!(
            got,
            [
                Judgement {
                    path: paths[0].clone(),
                    verdict: Verdict::Differs,
                    deviations: Vec::new(),
                },
                Judgement {
                    path: paths[1].clone(),
                    verdict: Verdict::Identical,
                    deviations: Vec::new(),
                },
            ]
        );
    }

    /// Three scripts in a row without an answer end the questions to the
    /// oracle. Each script it answered for before is still compared, each
    /// script it hung on has its reason, and the rest are marked as not asked.
    #[cfg(unix)]
    #[test]
    fn an_oracle_that_is_given_up_on_keeps_the_answers_it_gave() {
        let dir = Scratch::new("gave-up");
        let hangs = r#"for f; do
          case $f in --*) continue ;; esac
          case $(cat "$f") in *hang*) exec sleep 300 ;; esac
        done"#;
        let body = format!("{ONE_AT_A_TIME}{hangs}\n{DIRTY_ORACLE}");
        let oracle = oracle::testing::fake_oracle(dir.path(), &body).with_allowance(SHORT);
        let texts = ["true", "# dirty", "# hang", "# hang", "# hang", "true"];
        let paths: Vec<String> = texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let mut script = format!("#!/bin/sh\n{text}\n");
                if *text != "# hang" {
                    script = with_ample_time(&script);
                }
                write(dir.path(), &format!("{index}.sh"), &script)
            })
            .collect();
        let compared = compare(&oracle, &paths, None).expect("the answers it gave");
        let [
            Comparison::Identical,
            Comparison::Differs { .. },
            Comparison::NoOracleAnswer(first),
            Comparison::NoOracleAnswer(_),
            Comparison::NoOracleAnswer(_),
            Comparison::NotAsked(why),
        ] = &compared[..]
        else {
            panic!("another result for a script");
        };
        assert!(first.starts_with("no answer within 100ms: "), "{first}");
        assert!(why.contains("3 scripts in a row got no answer"), "{why}");
        assert_eq!(judge(&oracle, &paths, None).as_ref(), Err(why));
    }

    /// A deviation class asks the oracle about a twin of the script. An oracle
    /// that does not check the twin to its end has decided nothing: the file is
    /// neither sanctioned on what such a run printed, nor a divergence.
    #[cfg(unix)]
    #[test]
    fn a_class_question_without_an_answer_leaves_the_file_without_one() {
        use oracle::testing::BACKTICKS_OVER_LINES;
        use oracle::testing::asked_about_the_twin;
        let within = |allowance, answers: bool, then: &str| {
            let dir = Scratch::new("class-question");
            let body = asked_about_the_twin(answers, then);
            let oracle = oracle::testing::fake_oracle(dir.path(), &body).with_allowance(allowance);
            let path = write(dir.path(), "backticks.sh", BACKTICKS_OVER_LINES);
            let mut compared = compare(&oracle, &[path], None).expect("compare");
            compared.pop().expect("one file")
        };
        let compared = |answers: bool, then: &str| within(AMPLE, answers, then);
        let question = "on a variant of the script that a deviation class asks about: ";
        assert!(matches!(
            compared(true, "exit 1"),
            Comparison::Sanctioned { classes, .. } if classes == ["backticks-over-lines"]
        ));
        assert!(matches!(
            compared(false, "printf '{\"comments\":[]}\\n'; exit 0"),
            Comparison::Differs { .. }
        ));
        for (answers, then, reason) in [
            (true, "exit 2", "exit 2: "),
            (false, "echo died >&2; exit 3", "exit 3: died"),
        ] {
            let Comparison::NoOracleAnswer(why) = compared(answers, then) else {
                panic!("{then}: the file has a verdict");
            };
            assert_eq!(
                why.strip_prefix(question)
                    .map(|why| why.starts_with(reason)),
                Some(true),
                "{why}"
            );
        }
        for answers in [false, true] {
            with_enough_time(|allowance| {
                let Comparison::NoOracleAnswer(why) = within(allowance, answers, "exec sleep 300")
                else {
                    panic!("the file has a verdict");
                };
                // The answer about the file itself has to come within the same allowance.
                let why = why.strip_prefix(question).ok_or_else(|| why.clone())?;
                let reason = format!("no answer within {allowance:?}: ");
                assert!(why.starts_with(&reason), "{why}");
                Ok(())
            });
        }
    }

    /// The port has a process of its own and a deadline for each file. A file
    /// it gives no answer for has the reason, and the next one is compared.
    #[cfg(unix)]
    #[test]
    fn a_file_the_port_gives_no_answer_for_does_not_end_the_run() {
        let dir = Scratch::new("port-hangs");
        let oracle = fake_oracle(dir.path(), "{\"comments\":[]}");
        let port_dir = Scratch::new("port-hangs-port");
        drop(oracle::testing::fake_oracle(
            port_dir.path(),
            r#"case $(cat) in *hang*) exec sleep 300 ;; esac; echo '{"comments":[]}'"#,
        ));
        let port = Port::process(port_dir.path().join("oracle"), SHORT);
        let clean = with_ample_time("#!/bin/sh\ntrue\n");
        let paths = [
            write(dir.path(), "hang.sh", "#!/bin/sh\n# hang\n"),
            write(dir.path(), "clean.sh", &clean),
        ];
        let compared = compare_with(&oracle, &port, &paths, None).expect("compare");
        let [Comparison::NoPortAnswer(why), Comparison::Identical] = &compared[..] else {
            panic!("another result for a file");
        };
        assert!(why.starts_with("no answer within 100ms: "), "{why}");
        let verdict = Judgement::from((paths[0].clone(), Comparison::NoPortAnswer(why.clone())));
        assert_eq!(verdict.verdict, Verdict::Differs);
    }

    /// The deviation classes have a process of their own too. A file is decided by the answer of
    /// that process alone, and one that hangs or dies does not end the run.
    #[cfg(unix)]
    #[test]
    fn a_file_the_classes_give_no_answer_for_does_not_end_the_run() {
        let within = |allowance, classes: &str| {
            let dir = Scratch::new("classes-process");
            let oracle = fake_oracle(dir.path(), "{\"comments\":[]}").with_allowance(allowance);
            let port_dir = Scratch::new("classes-process-port");
            let finding = r#"printf '{"comments":[{"file":"%s","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"m","fix":null}]}\n' "$3""#;
            let clean = r#"echo '{"comments":[]}'"#;
            drop(oracle::testing::fake_oracle(
                port_dir.path(),
                &format!(
                    "case $1$(cat) in port*dirty*) {finding} ;; port*) {clean} ;; \
                     classes*dirty*) {classes} ;; *) exit 9 ;; esac"
                ),
            ));
            let port = Port::process(port_dir.path().join("oracle"), allowance);
            let paths = [
                write(dir.path(), "dirty.sh", "#!/bin/sh\n# dirty\n"),
                write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n"),
            ];
            compare_with(&oracle, &port, &paths, None)
        };
        let compared = |classes: &str| {
            let compared = within(AMPLE, classes)?;
            let Ok([first, Comparison::Identical]) = <[_; 2]>::try_from(compared) else {
                panic!("another result for the clean file");
            };
            Ok::<_, String>(first)
        };
        let while_tried = "while the deviation classes were tried: ";
        assert!(matches!(
            compared(r#"echo '{"Ok":[]}'"#),
            Ok(Comparison::Differs { port, oracle }) if port.len() == 1 && oracle.is_empty()
        ));
        assert!(matches!(
            compared(r#"echo '{"Ok":["added-dialect","equal-constants"]}'"#),
            Ok(Comparison::Sanctioned { classes, port, oracle })
                if port.len() == 1 && oracle.is_empty() && classes == ["added-dialect", "equal-constants"]
        ));
        assert!(matches!(
            compared(r#"echo '{"Err":"no twin"}'"#),
            Ok(Comparison::NoOracleAnswer(why)) if why == "no twin"
        ));
        assert!(compared(r#"echo '{"Ok":["no-such-class"]}'"#).is_err());
        for (classes, reason) in [
            ("echo gone >&2; exit 101", "exit 101: gone"),
            (r#"echo '{"Ok":["added-dialect"]}'; exit 1"#, "exit 1: "),
            ("echo nothing", "exit 0: "),
        ] {
            let Ok(Comparison::NoPortAnswer(why)) = compared(classes) else {
                panic!("{classes}: the file has a verdict");
            };
            let why = why.strip_prefix(while_tried);
            assert!(
                why.is_some_and(|why| why.starts_with(reason)),
                "{classes}: {why:?}"
            );
        }
        with_enough_time(|allowance| {
            let compared = within(allowance, "exec sleep 300").expect("compare");
            // ShellCheck and the port have to answer for both files within the same allowance.
            let [Comparison::NoPortAnswer(why), Comparison::Identical] = &compared[..] else {
                return Err(format!("{compared:?}"));
            };
            let why = why.strip_prefix(while_tried).ok_or_else(|| why.clone())?;
            let reason = format!("no answer within {:?}: ", 2 * allowance);
            assert!(why.starts_with(&reason), "{why}");
            Ok(())
        });
    }

    /// A panic while one file is compared is about that file.
    #[cfg(unix)]
    #[test]
    fn a_panic_names_its_file_and_the_next_is_compared() {
        let dir = Scratch::new("port-panics");
        let oracle = fake_oracle(dir.path(), "{\"comments\":[]}");
        let port = Port::here(|script, filename, shell| {
            assert!(!script.contains("boom"), "the port met {}", "boom");
            crate::port_keys(script, filename, shell)
        });
        let paths = [
            write(dir.path(), "boom.sh", "#!/bin/sh\n# boom\n"),
            write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n"),
        ];
        let compared = compare_with(&oracle, &port, &paths, None).expect("compare");
        let [Comparison::NoPortAnswer(why), Comparison::Identical] = &compared[..] else {
            panic!("another result for a file");
        };
        assert_eq!(why, "the comparison panicked: the port met boom");
    }

    /// `conformance judge` as the benchmark runs it: `flags` after the command
    /// name, `stdin` holding the paths. Returns the exit status and stdout.
    fn cli(flags: &[&str], stdin: &str) -> (u8, String) {
        use clap::Parser;
        let args =
            Args::try_parse_from(["conformance", "judge"].iter().chain(flags)).expect("args");
        let mut out = Vec::new();
        let res = run_on(&args, stdin.as_bytes(), &mut out);
        (
            crate::status(&res),
            String::from_utf8(out).expect("utf-8 report"),
        )
    }

    /// The verdicts in a report, after checking it is one JSON document on
    /// one line.
    fn verdicts(report: &str) -> Vec<(String, String)> {
        assert_eq!(report.lines().count(), 1, "{report}");
        let doc: serde_json::Value = serde_json::from_str(report).expect("one JSON document");
        doc["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|f| {
                (
                    f["path"].as_str().expect("path").to_string(),
                    f["verdict"].as_str().expect("verdict").to_string(),
                )
            })
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn the_cli_reports_every_path_in_input_order_and_exits_by_verdict() {
        let dir = Scratch::new("cli-verdicts");
        let oracle = dir.path().join("oracle").to_string_lossy().into_owned();
        drop(oracle::testing::fake_oracle(dir.path(), DIRTY_ORACLE));
        let clean = write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n");
        let dirty = write(dir.path(), "dirty.sh", "#!/bin/sh\n# dirty\n");
        let (status, out) = cli(&["--oracle", &oracle], &format!("{dirty}\n\n{clean}\n"));
        assert_eq!(status, 1, "{out}");
        assert_eq!(
            verdicts(&out),
            [
                (dirty, "differs".to_string()),
                (clean.clone(), "identical".to_string())
            ]
        );
        let (status, out) = cli(&["--oracle", &oracle], &format!("{clean}\n"));
        assert_eq!(status, 0, "{out}");
        assert_eq!(verdicts(&out), [(clean, "identical".to_string())]);
    }

    #[cfg(unix)]
    #[test]
    fn the_cli_fails_closed_on_unusable_oracle_output() {
        let dir = Scratch::new("cli-garbage");
        let oracle = dir.path().join("oracle").to_string_lossy().into_owned();
        drop(oracle::testing::fake_oracle(dir.path(), "echo 'not json'"));
        let clean = write(dir.path(), "clean.sh", "#!/bin/sh\ntrue\n");
        let (status, out) = cli(&["--oracle", &oracle], &format!("{clean}\n"));
        assert_eq!(status, 1, "{out}");
        assert_eq!(verdicts(&out), [(clean, "differs".to_string())]);
    }

    #[cfg(unix)]
    #[test]
    fn the_cli_exits_2_and_prints_nothing_for_a_missing_file() {
        let dir = Scratch::new("cli-missing");
        let oracle = dir.path().join("oracle").to_string_lossy().into_owned();
        drop(oracle::testing::fake_oracle(dir.path(), DIRTY_ORACLE));
        let missing = dir.path().join("absent.sh").to_string_lossy().into_owned();
        let (status, out) = cli(&["--oracle", &oracle], &format!("{missing}\n"));
        assert_eq!((status, out.as_str()), (2, ""));
    }

    /// A run that was given no file has judged nothing, and does not pass.
    #[cfg(unix)]
    #[test]
    fn the_cli_exits_2_and_prints_nothing_without_a_path() {
        let dir = Scratch::new("cli-no-path");
        let oracle = dir.path().join("oracle").to_string_lossy().into_owned();
        drop(oracle::testing::fake_oracle(dir.path(), DIRTY_ORACLE));
        for stdin in ["", "\n \n"] {
            let (status, out) = cli(&["--oracle", &oracle], stdin);
            assert_eq!((status, out.as_str()), (2, ""), "{stdin:?}");
        }
    }

    /// `--shell` reaches both tools: the fake oracle refuses to answer
    /// without it, and the port would ask for a shebang.
    #[cfg(unix)]
    #[test]
    fn the_cli_checks_as_the_shell_it_is_given() {
        let dir = Scratch::new("cli-shell");
        let oracle = dir.path().join("oracle").to_string_lossy().into_owned();
        drop(oracle::testing::fake_oracle(
            dir.path(),
            r#"case " $* " in *" --shell=bash "*) ;; *) exit 3 ;; esac; echo '{"comments":[]}'"#,
        ));
        let script = write(dir.path(), "plain", "true\n");
        let (status, out) = cli(
            &["--oracle", &oracle, "--shell", "bash"],
            &format!("{script}\n"),
        );
        assert_eq!(status, 0, "{out}");
        assert_eq!(verdicts(&out), [(script.clone(), "identical".to_string())]);
        let (status, out) = cli(&["--oracle", &oracle], &format!("{script}\n"));
        assert_eq!(status, 1, "{out}");
        assert_eq!(verdicts(&out), [(script, "differs".to_string())]);
    }

    #[test]
    fn a_missing_file_is_a_harness_error() {
        let dir = Scratch::new("missing");
        let fake = dir.path().join("oracle");
        std::fs::write(&fake, "").expect("write oracle");
        let oracle = oracle::Oracle::new(&fake.to_string_lossy()).expect("oracle");
        let missing = dir.path().join("absent.sh").to_string_lossy().into_owned();
        let err = judge(&oracle, std::slice::from_ref(&missing), None).expect_err("missing file");
        assert!(err.starts_with(&missing), "{err}");
    }
}
