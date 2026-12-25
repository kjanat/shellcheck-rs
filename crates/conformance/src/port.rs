//! The port in a process of its own.
//!
//! The gate and the fuzzer run the port in the process of the harness, on scripts of a few lines.
//! A script that people wrote can make the port run for minutes, use up the memory, or panic.
//! In the process of the harness that ends the run without a word about the script, or never
//! ends it. So `real-scripts` and `judge` start this binary again for each script, as
//! `conformance port`, and kill it at a deadline, as they do with ShellCheck. On Linux the process
//! also has limits on its memory and its running time. A script that the port gives no answer for
//! is named with the reason, and the run goes on to the next.
//!
//! The process reads the script from standard input and prints the port's findings as a `json1`
//! report, the format that the harness reads from ShellCheck.
//!
//! Where the findings differ, the deviation classes run the port again, on variants and on parts
//! of the script. That work has a process and a deadline too, `conformance classes`. It reads the
//! script and the findings of both tools as JSON.
//!
//! The classes also start ShellCheck and bash, and only their process holds those to a deadline.
//! So on Unix each process of the port leads a group ([`Reach::Group`]), which is killed when the
//! process ends or reaches its deadline. The group ends itself when the harness is gone
//! ([`end_with`]).

use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rshellcheck::formatter::fixer;
use rshellcheck::formatter::json1;
use serde::Deserialize;
use serde::Serialize;

use crate::Args;
use crate::CommentKey;
use crate::deviations;
use crate::oracle;
use crate::oracle::Oracle;
use crate::oracle::Reach;

/// How long the port may take for one script, before what each kilobyte of the script adds
/// ([`oracle::PER_KILOBYTE`]). The slowest of the pinned real scripts takes it about ten
/// seconds on an idle machine, and ShellCheck has a minute for one script.
const ALLOWANCE: Duration = Duration::from_secs(120);

/// How much address space the port's process may have. The hungriest of the pinned real scripts
/// takes it one gigabyte. Without a limit, a script that needs more than the machine has can end
/// the run, or the machine, before the deadline does.
#[cfg(target_os = "linux")]
const MEMORY: u64 = 4 << 30;

/// How much longer than its deadline a process may compute. The harness kills it at the deadline.
/// This ends it when the harness can't, because the harness itself is stopped (Ctrl-Z). ShellCheck
/// gets the same limit from the process that starts it.
#[cfg(target_os = "linux")]
const PAST_THE_DEADLINE: Duration = Duration::from_secs(60);

/// How many scripts of a run may keep the port past its deadline before the run stops asking it.
/// Each costs a worker two minutes or more, and a port that hangs on this many has a bug that the
/// other scripts say nothing new about.
const HUNG: usize = 10;

/// The port's findings on a script, or why it has none.
pub type Answer = Result<Vec<CommentKey>, String>;

/// The port's findings on a script, checked under a file name, as `--shell` names the dialect.
#[cfg(test)]
type Check = fn(&str, &str, Option<&str>) -> Result<Vec<CommentKey>, String>;

/// A script with the findings of both tools, which differ.
#[derive(Serialize, Deserialize)]
pub struct Difference {
    pub script: String,
    pub port: Vec<CommentKey>,
    pub oracle: Vec<CommentKey>,
}

/// What the deviation classes say about a difference.
pub enum Decision {
    /// The classes that sanction it, outermost first. None means that it stands.
    Classes(Vec<&'static str>),
    /// ShellCheck gave no answer to a question of a class, with the reason.
    NoOracleAnswer(String),
    /// The process that runs the classes gave none, with the reason.
    NoAnswer(String),
}

/// How a run reaches the port.
pub struct Port {
    how: How,
    /// How many scripts kept it past its deadline.
    hung: AtomicUsize,
}

enum How {
    /// A process of `program` for each script, killed after `allowance` and `per_kilobyte` for
    /// each kilobyte of the script.
    Process {
        program: PathBuf,
        allowance: Duration,
        per_kilobyte: Duration,
    },
    /// In the process of the caller, as the gate does.
    #[cfg(test)]
    Here(Check),
}

impl Port {
    /// The port of a run: this binary, started again for each script.
    #[cfg(not(test))]
    pub fn of_this_run() -> Result<Self, String> {
        let program = std::env::current_exe()
            .map_err(|e| format!("finding this binary to run the port with: {e}"))?;
        Ok(Self::new(How::Process {
            program,
            allowance: ALLOWANCE,
            per_kilobyte: oracle::PER_KILOBYTE,
        }))
    }

    /// The port of a run in a test: in the process of the test, because a test binary is no
    /// `conformance` that could be started again.
    #[cfg(test)]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature it has outside a test"
    )]
    pub fn of_this_run() -> Result<Self, String> {
        Ok(Self::here(crate::port_keys))
    }

    /// A port that is a process of `program` for each script, killed after `allowance` and
    /// [`oracle::testing::AMPLE`] for each kilobyte of the script.
    #[cfg(test)]
    pub const fn process(program: PathBuf, allowance: Duration) -> Self {
        Self::new(How::Process {
            program,
            allowance,
            per_kilobyte: oracle::testing::AMPLE,
        })
    }

    /// A port that is `check`, called in the process of the test.
    #[cfg(test)]
    pub const fn here(check: Check) -> Self {
        Self::new(How::Here(check))
    }

    const fn new(how: How) -> Self {
        Self {
            how,
            hung: AtomicUsize::new(0),
        }
    }

    /// Why the run asks the port about no more scripts, once [`HUNG`] of them kept it past its
    /// deadline.
    pub fn given_up(&self) -> Option<String> {
        (self.hung.load(Ordering::Relaxed) >= HUNG)
            .then(|| format!("rshellcheck ran out of time for {HUNG} scripts"))
    }

    /// Run `command`, a process of the port, with `input` until `limit`, and count a run that is
    /// killed there. What the process started ends with it.
    fn run_within(
        &self,
        command: &mut Command,
        input: &str,
        limit: Duration,
    ) -> Result<oracle::Run, String> {
        command.args(["--harness", &std::process::id().to_string()]);
        let run = Oracle::run_within(command, Some(input.as_bytes()), limit, Reach::Group)?;
        if run.out_of_time() {
            self.hung.fetch_add(1, Ordering::Relaxed);
        }
        Ok(run)
    }

    /// The port's findings on `script`, checked as the file `filename`.
    ///
    /// The inner error says why the port gave no answer: it ran out of time, it died, or it
    /// printed no report for the file. The outer error is one of the harness: the process could
    /// not be started.
    pub fn keys(
        &self,
        script: &str,
        filename: &str,
        shell: Option<&str>,
    ) -> Result<Answer, String> {
        match &self.how {
            How::Process {
                program,
                allowance,
                per_kilobyte,
            } => {
                let mut command = Command::new(program);
                command.args(["port", "--as", filename]);
                // The dialect comes from the caller alone.
                command.env_remove("CONFORMANCE_SHELL");
                if let Some(shell) = shell {
                    command.args(["--shell", shell]);
                }
                let limit = deadline(*allowance, *per_kilobyte, script);
                let run = self.run_within(&mut command, script, limit)?;
                let comments = (run.code() == 0)
                    .then(|| oracle::json1_report(&run.stdout, &[filename.to_string()]))
                    .flatten()
                    .and_then(|mut by_path| by_path.pop());
                Ok(comments
                    .map(|comments| crate::oracle_keys(&comments))
                    .ok_or_else(|| run.failure()))
            }
            #[cfg(test)]
            How::Here(check) => check(script, filename, shell).map(Ok),
        }
    }

    /// What the deviation classes say about `difference`, in a script checked as the file
    /// `filename`. They ask `oracle`.
    ///
    /// The error is one of the harness, as in [`Port::keys`].
    pub fn decide(
        &self,
        difference: &Difference,
        filename: &str,
        shell: Option<&str>,
        oracle: &Oracle,
    ) -> Result<Decision, String> {
        let decided: Decided = match &self.how {
            How::Process {
                program,
                allowance,
                per_kilobyte,
            } => {
                let mut command = Command::new(program);
                command.args(["classes", "--as", filename]);
                command.arg("--oracle").arg(oracle.binary());
                command.env_remove("CONFORMANCE_SHELL");
                // Its oracle puts scripts in a directory that a killed process leaves behind.
                // Here the oracle of this process removes it. Windows reads the last two.
                for name in ["TMPDIR", "TMP", "TEMP"] {
                    command.env(name, oracle.dir());
                }
                if let Some(shell) = shell {
                    command.args(["--shell", shell]);
                }
                let input = serde_json::to_string(difference)
                    .map_err(|e| format!("{filename}: the findings do not serialize: {e}"))?;
                // One question that ShellCheck hangs on fits in, and the classes ask no more after it.
                let limit = deadline(*allowance, *per_kilobyte, &difference.script)
                    .saturating_add(oracle.allowance_for(&difference.script));
                let run = self.run_within(&mut command, &input, limit)?;
                let decided = (run.code() == 0)
                    .then(|| serde_json::from_slice(&run.stdout).ok())
                    .flatten();
                let Some(decided) = decided else {
                    return Ok(Decision::NoAnswer(format!(
                        "while the deviation classes were tried: {}",
                        run.failure()
                    )));
                };
                decided
            }
            #[cfg(test)]
            How::Here(_) => decide_here(difference, filename, shell, oracle),
        };
        Ok(match decided {
            Ok(ids) => Decision::Classes(
                ids.iter()
                    .map(|id| deviations::id_of(id))
                    .collect::<Option<_>>()
                    .ok_or_else(|| format!("{filename}: no deviation class for one of {ids:?}"))?,
            ),
            Err(why) => Decision::NoOracleAnswer(why),
        })
    }
}

/// What `conformance classes` prints: the ids of the classes, or ShellCheck's reason for no answer.
type Decided = Result<Vec<String>, String>;

/// How long the port may take for `script`.
fn deadline(allowance: Duration, per_kilobyte: Duration, script: &str) -> Duration {
    let kilobytes = u32::try_from(script.len() / 1024).unwrap_or(u32::MAX);
    allowance.saturating_add(per_kilobyte.saturating_mul(kilobytes))
}

/// `conformance port`: the port's findings on the script on standard input, as a `json1` report.
pub fn run(args: &Args) -> Result<bool, String> {
    end_with(args.harness)?;
    limit(Limited::Memory)?;
    let script = read_input()?;
    limit(Limited::Time(deadline(
        ALLOWANCE,
        oracle::PER_KILOBYTE,
        &script,
    )))?;
    run_on(args, &script, &mut std::io::stdout().lock())
}

/// `conformance classes`: what the deviation classes say about the [`Difference`] on standard
/// input, as JSON.
pub fn run_classes(args: &Args) -> Result<bool, String> {
    end_with(args.harness)?;
    // ShellCheck gets the limits of the process that starts it. It needs 1.5 gigabytes for the
    // hungriest question about a pinned script.
    limit(Limited::Memory)?;
    let input = read_input()?;
    let difference: Difference =
        serde_json::from_str(&input).map_err(|e| format!("classes: reading the findings: {e}"))?;
    let oracle = Oracle::new(args.oracle())?;
    let script = &difference.script;
    let time = deadline(ALLOWANCE, oracle::PER_KILOBYTE, script)
        .saturating_add(oracle.allowance_for(script));
    limit(Limited::Time(time))?;
    let decided = decide_here(
        &difference,
        name_of_the_file(args)?,
        args.shell.as_deref(),
        &oracle,
    );
    let json = serde_json::to_string(&decided).map_err(|e| format!("classes: {e}"))?;
    println!("{json}");
    Ok(true)
}

/// [`Port::decide`] in this process.
fn decide_here(
    difference: &Difference,
    filename: &str,
    shell: Option<&str>,
    oracle: &Oracle,
) -> Decided {
    let Difference {
        script,
        port,
        oracle: found,
    } = difference;
    let classes = deviations::decided(script, filename, shell, port, found, oracle)?;
    Ok(classes.iter().map(|class| class.id.to_string()).collect())
}

/// End the group of this process once `harness` is gone, the process that started it as the
/// leader of the group. Ctrl-C at a terminal reaches only the group of the harness, and a harness
/// that is killed can end nothing.
///
/// It is an error when this process leads no group: the one it is in holds the process that
/// started it.
#[cfg(unix)]
fn end_with(harness: Option<u32>) -> Result<(), String> {
    // Without one, somebody else started this process, and the group can hold more than its own.
    let Some(harness) = harness else {
        return Ok(());
    };
    if rustix::process::getpgrp() != rustix::process::getpid() {
        return Err("--harness is for a process that leads a group of its own".to_string());
    }
    std::thread::spawn(move || {
        // A process gets another parent when its own is gone.
        while std::os::unix::process::parent_id() == harness {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = rustix::process::kill_current_process_group(rustix::process::Signal::KILL);
    });
    Ok(())
}

/// Elsewhere there is no group, and Ctrl-C reaches every process of the console.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "the signature it has on Unix")]
const fn end_with(_: Option<u32>) -> Result<(), String> {
    Ok(())
}

/// What a process of the port has a limit on.
#[derive(Clone, Copy)]
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "only Linux has the limits")
)]
enum Limited {
    /// Its address space, which is held to [`MEMORY`]. An allocation past it aborts this process
    /// and no other.
    Memory,
    /// Its time on a processor, which is held to this deadline and [`PAST_THE_DEADLINE`].
    Time(Duration),
}

/// Hold this process to a limit, or to the one it was started with if that is lower. A process it
/// starts gets the same limit.
#[cfg(target_os = "linux")]
fn limit(what: Limited) -> Result<(), String> {
    use rustix::process::Resource;
    use rustix::process::Rlimit;
    let (resource, most) = match what {
        Limited::Memory => (Resource::As, MEMORY),
        Limited::Time(deadline) => (
            Resource::Cpu,
            deadline.saturating_add(PAST_THE_DEADLINE).as_secs(),
        ),
    };
    let given = rustix::process::getrlimit(resource);
    let limit = Rlimit {
        current: Some(given.current.map_or(most, |given| given.min(most))),
        maximum: given.maximum,
    };
    rustix::process::setrlimit(resource, limit)
        .map_err(|e| format!("port: limiting the process: {e}"))
}

/// Elsewhere only the deadline of the harness holds.
#[cfg(not(target_os = "linux"))]
#[expect(clippy::unnecessary_wraps, reason = "the signature it has on Linux")]
const fn limit(_: Limited) -> Result<(), String> {
    Ok(())
}

fn read_input() -> Result<String, String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("reading standard input: {e}"))?;
    Ok(input)
}

fn name_of_the_file(args: &Args) -> Result<&str, String> {
    let name = args.checked_as.as_deref();
    name.ok_or_else(|| "--as names the file that the script is checked as".to_string())
}

/// [`run`] on `script`, writing the report to `out`.
fn run_on(args: &Args, script: &str, out: &mut impl Write) -> Result<bool, String> {
    let filename = name_of_the_file(args)?;
    let comments = crate::port_comments(script, filename, args.shell.as_deref(), &[]);
    let report = json1::render(&fixer::make_non_virtual(&comments, script), &[])
        .map_err(|e| format!("{filename}: the json1 report does not serialize: {e}"))?;
    writeln!(out, "{report}").map_err(|e| format!("writing the report: {e}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::oracle::testing::AMPLE;
    #[cfg(unix)]
    use crate::oracle::testing::SHORT;
    use crate::oracle::testing::Scratch;
    use clap::Parser;

    /// What `conformance port` prints for `script`, checked as `filename`.
    fn report(script: &str, filename: &str, shell: Option<&str>) -> Vec<u8> {
        let shell = shell.map(|shell| ["--shell", shell]);
        let flags = ["conformance", "port", "--as", filename];
        let args = Args::try_parse_from(flags.into_iter().chain(shell.into_iter().flatten()))
            .expect("args");
        let mut out = Vec::new();
        assert_eq!(run_on(&args, script, &mut out), Ok(true));
        out
    }

    /// The findings pass through the report unchanged: codes, spans, fixes, and the dialect that
    /// the file name or `--shell` selects.
    #[test]
    fn the_report_of_the_process_holds_the_findings_of_the_port() {
        for (script, filename, shell) in [
            ("#!/bin/sh\necho $1 `date`\n", "/tmp/s000001/a", None),
            ("echo $1\n", "/tmp/s000001/a.bash", None),
            ("echo $1\n", "/tmp/s000001/a", None),
            ("echo $1\nlocal x\n", "/tmp/s000001/a", Some("dash")),
            ("#!/bin/sh\necho 'caf\u{e9}\n", "/tmp/s000001/a", None),
            ("#!/bin/sh\ntrue\n", "/tmp/s000001/a", None),
        ] {
            let printed = report(script, filename, shell);
            let comments = oracle::json1_report(&printed, &[filename.to_string()])
                .and_then(|mut by_path| by_path.pop())
                .expect("a report for the file");
            assert_eq!(
                crate::oracle_keys(&comments),
                crate::port_keys(script, filename, shell).expect("port"),
                "{script:?} as {filename}"
            );
        }
        let with_a_fix = crate::port_keys("#!/bin/sh\necho $1 `date`\n", "a", None).expect("port");
        assert!(crate::render_keys(&with_a_fix).contains("afterEnd"));
    }

    #[test]
    fn the_process_needs_the_name_of_the_file() {
        let args = Args::try_parse_from(["conformance", "port"]).expect("args");
        let refused = run_on(&args, "true\n", &mut Vec::new());
        assert!(refused.is_err_and(|why| why.contains("--as")));
    }

    /// The findings reach the process that runs the classes unchanged, with their fixes.
    #[test]
    fn a_difference_survives_the_way_to_its_process() {
        let script = "#!/bin/sh\necho $1 `date` 'caf\u{e9}\t'\n";
        let port = crate::port_keys(script, "a", None).expect("port");
        assert!(port.iter().any(|key| key.fix.is_some()));
        let difference = Difference {
            script: script.to_string(),
            port,
            oracle: Vec::new(),
        };
        let json = serde_json::to_string(&difference).expect("serialize");
        let read: Difference = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(read.script, difference.script);
        assert_eq!(read.port, difference.port);
        assert_eq!(read.oracle, difference.oracle);
    }

    /// A port that is the shell script `body`, with `allowance` for a small script.
    #[cfg(unix)]
    fn fake_port(scratch: &Scratch, body: &str, allowance: Duration) -> Port {
        drop(oracle::testing::fake_oracle(scratch.path(), body));
        Port::process(scratch.path().join("oracle"), allowance)
    }

    /// The body of a port that finds nothing in the file that `--as` names.
    #[cfg(unix)]
    const FINDS_NOTHING: &str = r#"cat >/dev/null; echo '{"comments":[]}'"#;

    #[cfg(unix)]
    #[test]
    fn a_port_process_answers_with_its_report() {
        let scratch = Scratch::new("port-answers");
        let port = fake_port(&scratch, FINDS_NOTHING, AMPLE);
        assert_eq!(port.keys("true\n", "/tmp/a", None), Ok(Ok(Vec::new())));
        let reports = r#"[ "$1 $2" = "port --as" ] || exit 9
          printf '{"comments":[{"file":"%s","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"%s","fix":null}]}\n' "$3" "$4 $5: $(cat)""#;
        let scratch = Scratch::new("port-reports");
        let port = fake_port(&scratch, reports, AMPLE);
        let keys = port.keys("true", "/tmp/a", Some("dash")).expect("starts");
        let keys = keys.expect("an answer");
        assert_eq!(keys.len(), 1);
        assert!(crate::render_keys(&keys).contains("--shell dash: true"));
    }

    /// The reason says how the process ended and holds the first line it wrote to standard
    /// error. A report from a process that did not end well is no answer.
    #[cfg(unix)]
    #[test]
    fn a_port_process_without_an_answer_has_the_reason() {
        for (body, allowance, why) in [
            ("exec sleep 300", SHORT, "no answer within 100ms: "),
            (
                "echo 'memory allocation of 1073741824 bytes failed' >&2; kill -ABRT $$",
                AMPLE,
                "killed by a signal: memory allocation of 1073741824 bytes failed",
            ),
            (
                "echo \"thread 'main' panicked at src/a.rs:1:1:\" >&2; exit 101",
                AMPLE,
                "exit 101: thread 'main' panicked at src/a.rs:1:1:",
            ),
            (
                "echo nothing",
                AMPLE,
                "exit 0: no json1 report for the file",
            ),
            (r#"echo '{"comments":[]}'; exit 1"#, AMPLE, "exit 1: "),
            (
                r#"echo '{"comments":[]}'; exec sleep 300"#,
                SHORT,
                "no answer within 100ms: ",
            ),
            (
                r#"echo '{"comments":[{"file":"/tmp/b","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"m","fix":null}]}'"#,
                AMPLE,
                "exit 0: no json1 report for the file",
            ),
        ] {
            let scratch = Scratch::new("port-no-answer");
            let port = fake_port(&scratch, body, allowance);
            let answer = port.keys("true\n", "/tmp/a", None).expect("starts");
            let reason = answer.expect_err("no answer");
            assert!(reason.starts_with(why), "{body}: {reason}");
        }
    }

    /// A process that reads none of a script larger than a pipe holds is still killed at its
    /// deadline.
    #[cfg(unix)]
    #[test]
    fn a_port_process_that_reads_nothing_does_not_outlast_the_deadline() {
        let scratch = Scratch::new("port-reads-nothing");
        drop(oracle::testing::fake_oracle(
            scratch.path(),
            "exec sleep 300",
        ));
        // Whatever the size of the script.
        let port = Port::new(How::Process {
            program: scratch.path().join("oracle"),
            allowance: SHORT,
            per_kilobyte: Duration::ZERO,
        });
        let script = "true\n".repeat(200_000);
        let started = std::time::Instant::now();
        let answer = port.keys(&script, "/tmp/a", None).expect("starts");
        assert!(answer.is_err_and(|why| why.starts_with("no answer within 100ms: ")));
        assert!(started.elapsed() < AMPLE);
    }

    /// A large script has more time. The process does not end for a small one, and still answers
    /// for one of two kilobytes after it outlasts the allowance of the small one.
    #[cfg(unix)]
    #[test]
    fn the_deadline_of_a_port_process_grows_with_the_script() {
        let scratch = Scratch::new("port-large-script");
        let body =
            r#"[ "$(wc -c)" -lt 1024 ] && exec sleep 300; sleep 0.5; echo '{"comments":[]}'"#;
        let port = fake_port(&scratch, body, SHORT);
        let small = port.keys("true\n", "/tmp/a", None).expect("starts");
        assert!(small.is_err_and(|why| why.starts_with("no answer within 100ms: ")));
        let large = "true\n".repeat(500);
        assert_eq!(port.keys(&large, "/tmp/a", None), Ok(Ok(Vec::new())));
    }

    /// The process that a [`fake_port`] started and named in the file `started`.
    #[cfg(target_os = "linux")]
    fn started_by_the_port(scratch: &Scratch) -> Option<i32> {
        let started = std::fs::read_to_string(scratch.path().join("oracle.started")).ok()?;
        started.trim().parse().ok()
    }

    /// The classes run ShellCheck and bash. Those must not go on without the process that holds
    /// them to a deadline, when it is killed at its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_port_process_started_is_killed_with_it_at_the_deadline() {
        let body = r#"sleep 600 & echo $! >"$0.started"; wait"#;
        let started = oracle::testing::with_enough_time(|allowance| {
            let scratch = Scratch::new("port-starts");
            let port = fake_port(&scratch, body, allowance);
            let answer = port.keys("true\n", "/tmp/a", None).expect("starts");
            let why = answer.expect_err("no answer");
            assert!(why.starts_with("no answer within "), "{why}");
            started_by_the_port(&scratch).ok_or(why)
        });
        assert!(oracle::testing::ends(started));
    }

    /// Nor may they go on after it ends by itself, with an answer or without. One that holds the
    /// output of the port open does not keep the answer back either.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_port_process_started_does_not_outlive_it() {
        let answer = r#"echo '{"comments":[]}'"#;
        for (output, then, answers) in [
            (">/dev/null 2>&1", answer, true),
            (">/dev/null 2>&1", "kill -KILL $$", false),
            ("", answer, true),
        ] {
            let scratch = Scratch::new("port-leaves");
            let body = format!(r#"sleep 600 {output} & echo $! >"$0.started"; {then}"#);
            let begun = std::time::Instant::now();
            let port = fake_port(&scratch, &body, AMPLE);
            let answer = port.keys("true\n", "/tmp/a", None).expect("starts");
            assert_eq!(answer.is_ok(), answers, "{answer:?}");
            assert!(
                begun.elapsed() < AMPLE,
                "{then}: it took the whole deadline"
            );
            let started = started_by_the_port(&scratch).expect("the process it started");
            assert!(oracle::testing::ends(started), "{then}");
        }
    }

    #[test]
    fn a_port_that_cannot_be_started_is_a_harness_error() {
        let port = Port::process(PathBuf::from("/absent/conformance"), ALLOWANCE);
        let refused = port.keys("true\n", "/tmp/a", None);
        assert!(refused.is_err_and(|why| why.starts_with("running /absent/conformance: ")));
    }
}
