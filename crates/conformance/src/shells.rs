//! External validity: do the tools agree with the shells they lint for?
//!
//! `gate` and `fuzz` establish *internal* validity — the port says what the
//! Haskell says. Both could be wrong together, and on a parse decision that is
//! not hypothetical: ShellCheck rejects `! # comment`, which bash runs.
//!
//! This mode asks the shells instead. For each script it compares two verdicts
//! per dialect:
//!
//! * the shell's: `<shell> -n`, which parses without running anything;
//! * each tool's: whether it reported the fatal parse trio (SC1073/SC1009/
//!   SC1072), which is exactly when it refuses to analyse the file.
//!
//! and sorts the disagreements into the two that matter:
//!
//! * **rejects-valid** — the shell accepts the script, the tool refuses to
//!   parse it. The expensive direction: the user gets no analysis at all for a
//!   script that runs.
//! * **accepts-invalid** — the shell rejects it, the tool analyses it happily.
//!   A syntax error the user is not told about.
//!
//! Both tools are measured the same way, so the oracle's own numbers are the
//! baseline: the port should be no worse, and where it is better that is a
//! sanctioned deviation (see [`crate::deviations`]).
//!
//! The shells are the validity matrix's cells (`validity/matrix.toml`), each
//! run in the same isolated container the validity runner uses. The port
//! checks a cell as its shell, or as the cell's `dialect` for an emulation
//! cell such as `zsh --emulate sh`. The oracle checks a cell only when it has
//! a `dialect`. A VM cell is skipped. Host binaries, where installed, give the
//! four-dialect summary at the end.
//!
//! ## What this does not prove
//!
//! `-n` is a syntax check. A script can parse and still be nonsense at runtime,
//! and shells differ in what they defer to runtime, so "accepts" here is a
//! weaker claim than "works". The host dialect mapping is also a judgement
//! call: `sh` is checked with dash, which is a POSIX shell but not *the* POSIX
//! shell, and `busybox` with `busybox sh`. Where a shell is not installed its
//! dialect is skipped and the report says so rather than quietly passing.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Read;
use std::io::Write;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use rshellcheck_core::Dialect;

use crate::Args;
use crate::corpus;
use crate::fuzz::Rng;
use crate::fuzz::generate;
use crate::oracle::Oracle;
use crate::oracle::Reach;
use crate::port_keys;
use crate::validity::docker;
use crate::validity::docker::Container;
use crate::validity::matrix;
use crate::validity::matrix::Cell;
use crate::validity::matrix::version_cmp;

/// ShellCheck's dialects, and the interpreter that speaks each one.
///
/// `ksh` is AT&T ksh93, the shell ShellCheck's ksh support is written against —
/// mksh is a different shell and is deliberately not used as a stand-in.
const DIALECTS: [(&str, &str, &[&str]); 4] = [
    ("bash", "bash", &["-n"]),
    ("sh", "dash", &["-n"]),
    ("ksh", "ksh93", &["-n"]),
    ("busybox", "busybox", &["sh", "-n"]),
];

/// The codes that mean "this file does not parse, so nothing was analysed".
const FATAL: [i64; 3] = [1073, 1009, 1072];

/// The scratch directory each cell's scripts are parsed from.
const DIR: &str = "/tmp/shells";

#[derive(Default)]
struct Tally {
    checked: usize,
    rejects_valid: usize,
    accepts_invalid: usize,
    /// One smallest example of each disagreement, to make the number actionable.
    example_rejects_valid: Option<String>,
    example_accepts_invalid: Option<String>,
}

/// One cell's numbers: the port's, and the oracle's where the cell has an
/// upstream dialect.
struct CellTally {
    id: String,
    port: Tally,
    oracle: Option<Tally>,
}

/// The oracle's codes per script, `None` where it crashed.
type OracleCodes = Vec<Option<Vec<i64>>>;

/// The oracle run for a dialect over a list of scripts.
type AskOracle<'a> = &'a dyn Fn(&str, &[String]) -> Result<OracleCodes, String>;

/// Ask a shell whether a script parses. `None` when the shell cannot be run at
/// all or ends without an answer, which the caller reports rather than silently
/// treating as agreement or as a refusal.
pub fn shell_parses(program: &str, args: &[&str], script: &str) -> Option<bool> {
    let mut shell = Command::new(program);
    let output = answer_on(shell.args(args).stderr(Stdio::null()), script).ok()?;
    verdict(output.status.code()?)
}

/// Whether a shell ends with the same verdict and the same message for two scripts. Its number of a
/// line does not count, nor the line of the script that bash gives below its message.
pub fn answers_alike(program: &str, args: &[&str], scripts: [&str; 2]) -> Option<bool> {
    let answer = |script| {
        let mut shell = Command::new(program);
        let shell = shell.args(args).stderr(Stdio::piped());
        let output = answer_on(shell, script).ok()?;
        let messages = String::from_utf8_lossy(&output.stderr);
        let message = messages.lines().find(|line| !line.contains("warning: "));
        let words = message.map(|message| message.replace(|c: char| c.is_ascii_digit(), ""));
        Some((verdict(output.status.code()?)?, words))
    };
    Some(answer(scripts[0])? == answer(scripts[1])?)
}

/// The time for a shell to read one script. Ksh93 reads some broken scripts for ever.
const LONGEST_ANSWER: Duration = Duration::from_secs(10);

const MOST_CRASHES: usize = 8;

/// What a shell answers on a script that it reads from its standard input. It closes the pipe where it
/// gives up on a long script, and that is no error. A shell without an answer in time is one. A shell
/// that crashed is asked again: zsh does that now and then behind its message about `${!a}`.
///
/// Each answer is that for UTF-8, whatever the caller has: ksh93 refuses `${é}` in the locale `C`.
pub fn answer_on(shell: &mut Command, script: &str) -> std::io::Result<Output> {
    let shell = shell.env("LC_ALL", "C.UTF-8");
    let mut answer = answer_within(LONGEST_ANSWER, shell, script)?;
    for _ in 1..MOST_CRASHES {
        if answer.status.code().is_some() {
            break;
        }
        answer = answer_within(LONGEST_ANSWER, shell, script)?;
    }
    Ok(answer)
}

fn answer_within(limit: Duration, shell: &mut Command, script: &str) -> std::io::Result<Output> {
    let mut child = shell.stdin(Stdio::piped()).stdout(Stdio::null()).spawn()?;
    let input = child.stdin.take();
    let messages = child.stderr.take();
    std::thread::scope(|scope| {
        scope.spawn(move || input.map(|mut input| input.write_all(script.as_bytes())));
        let messages = scope.spawn(move || -> std::io::Result<Vec<u8>> {
            let mut text = Vec::new();
            messages.map_or(Ok(0), |mut messages| messages.read_to_end(&mut text))?;
            Ok(text)
        });
        let until = Instant::now() + limit;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() > until {
                child.kill()?;
                child.wait()?;
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let stderr = messages.join().map_err(|_| std::io::ErrorKind::Other)??;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    })
}

/// What the exit status of a shell with `-n` says: whether the script is valid. `None` for one that
/// is no verdict. From 126 on, a shell says that it could not run something.
pub const fn verdict(code: i32) -> Option<bool> {
    match code {
        0 => Some(true),
        1..126 => Some(false),
        _ => None,
    }
}

/// One line that names the shells which give a deviation class its evidence, as `PATH` has them.
/// A class sanctions nothing when its shell is missing, and another version of a shell can give
/// another answer, so a run says which shells answered.
pub fn evidence() -> String {
    evidence_on(&std::env::var_os("PATH").unwrap_or_default())
}

/// [`evidence`] for the directories that `path` lists.
fn evidence_on(path: &std::ffi::OsStr) -> String {
    let shells: Vec<String> = ["bash", "dash", "ksh", "busybox"]
        .iter()
        .map(|shell| {
            let found = std::env::split_paths(path)
                .map(|directory| directory.join(shell))
                .find(|file| is_program(file) && starts(file));
            let Some(found) = found else {
                return format!("no {shell}");
            };
            // Bash holds its version in a variable. The other shells have no such common way.
            let version = (*shell == "bash")
                .then(|| bash_version(&found))
                .flatten()
                .map_or_else(String::new, |version| format!(" {version}"));
            format!("{shell}{version} at {}", found.display())
        })
        .collect();
    format!("shells: {}", shells.join(", "))
}

fn is_program(file: &std::path::Path) -> bool {
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    #[cfg(unix)]
    let runs = std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let runs = true;
    metadata.is_file() && runs
}

/// Whether a start by the name stops at `file`. It goes on to the next directory when this process
/// may not start the file, as when the right is another user's alone, and when the file names a
/// program to run it that is not there. The line would then name a shell that gave no answer.
/// Nothing but a start says which it is: the shell gets no script to read, and it is stopped at once,
/// because it need not end on its own.
fn starts(file: &std::path::Path) -> bool {
    use std::io::ErrorKind;
    let started = Command::new(file)
        .arg("-n")
        .env_remove("BASH_ENV")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut shell| {
            let _ = shell.kill();
            let _ = shell.wait();
        });
    !started.is_err_and(|error| {
        matches!(
            error.kind(),
            ErrorKind::PermissionDenied | ErrorKind::NotFound | ErrorKind::NotADirectory
        )
    })
}

/// How long a shell may take for one answer. It needs well under a second for the largest script that
/// is compared.
pub const SHELL_LIMIT: Duration = Duration::from_secs(60);

fn bash_version(bash: &std::path::Path) -> Option<String> {
    version_from(&mut version_probe(bash), SHELL_LIMIT)
}

/// The command that has `bash` print its version. `-p` is there for what the environment can add
/// to the answer: bash then reads no file that `BASH_ENV` names and takes no function from the
/// environment, so neither runs for the probe or prints into the version.
fn version_probe(bash: &std::path::Path) -> Command {
    let mut probe = Command::new(bash);
    probe.args([
        "--noprofile",
        "--norc",
        "-p",
        "-c",
        "printf %s \"$BASH_VERSION\"",
    ]);
    probe
}

fn version_from(probe: &mut Command, limit: Duration) -> Option<String> {
    let run = Oracle::run_within(probe, None, limit, Reach::Leader).ok()?;
    run.exit_code().ok()?;
    let version = String::from_utf8_lossy(&run.stdout).trim().to_string();
    (!version.is_empty()).then_some(version)
}

fn tool_parses(codes: &[i64]) -> bool {
    !codes.iter().any(|c| FATAL.contains(c))
}

fn note(slot: &mut Option<String>, script: &str) {
    match slot {
        Some(existing) if existing.len() <= script.len() => {}
        _ => *slot = Some(script.to_string()),
    }
}

fn record(tally: &mut Tally, shell_ok: bool, codes: &[i64], script: &str) {
    tally.checked += 1;
    match (shell_ok, tool_parses(codes)) {
        (true, false) => {
            tally.rejects_valid += 1;
            note(&mut tally.example_rejects_valid, script);
        }
        (false, true) => {
            tally.accepts_invalid += 1;
            note(&mut tally.example_accepts_invalid, script);
        }
        _ => {}
    }
}

fn codes(keys: &[crate::CommentKey]) -> Vec<i64> {
    keys.iter().map(|k| k.code).collect()
}

/// The `--shell` the port checks a cell as: the cell's shell when the port
/// knows it, else the upstream dialect the cell stands in for.
fn port_dialect(cell: &Cell) -> Option<&str> {
    Dialect::from_name(&cell.shell)
        .map(Dialect::name)
        .or(cell.dialect.as_deref())
}

fn ordered<'a>(cells: impl Iterator<Item = &'a Cell>) -> Vec<&'a Cell> {
    let mut cells: Vec<&Cell> = cells.collect();
    cells.sort_by(|a, b| {
        a.shell
            .cmp(&b.shell)
            .then_with(|| version_cmp(&a.version, &b.version))
    });
    cells
}

/// The image to run a cell in, or why the cell is skipped.
fn plan(cell: &Cell, locate: impl Fn(&Cell) -> Option<String>) -> Result<String, &'static str> {
    if cell.vm {
        return Err("vm cell, skipped");
    }
    if port_dialect(cell).is_none() {
        return Err("no port dialect");
    }
    locate(cell).ok_or("no image")
}

fn measure_cell(
    cell: &Cell,
    scripts: &[String],
    shell: &mut dyn FnMut(&str) -> Result<Option<bool>, String>,
    oracle: AskOracle<'_>,
) -> Result<CellTally, String> {
    let dialect = port_dialect(cell).ok_or_else(|| format!("{}: no port dialect", cell.id()))?;
    let oracle_codes = match cell.dialect.as_deref() {
        Some(upstream) => Some(oracle(upstream, scripts)?),
        None => None,
    };
    let mut port = Tally::default();
    let mut oracle_tally = oracle_codes.as_ref().map(|_| Tally::default());
    for (i, script) in scripts.iter().enumerate() {
        let Some(shell_ok) = shell(script)? else {
            continue;
        };
        let pcodes = codes(&port_keys(script, "-", Some(dialect))?);
        record(&mut port, shell_ok, &pcodes, script);
        if let (Some(tally), Some(all)) = (&mut oracle_tally, &oracle_codes)
            && let Some(ocodes) = &all[i]
        {
            record(tally, shell_ok, ocodes, script);
        }
    }
    Ok(CellTally {
        id: cell.id(),
        port,
        oracle: oracle_tally,
    })
}

fn in_container(
    container: &Container,
    cell: &Cell,
    scripts: &[String],
    oracle: AskOracle<'_>,
) -> Result<CellTally, String> {
    container.mkdir(DIR)?;
    let mut argv = cell.argv.clone();
    argv.extend(cell.parse.iter().cloned());
    let mut shell = |script: &str| -> Result<Option<bool>, String> {
        let run = container.exec(DIR, &argv, script)?;
        Ok((!run.timed_out).then_some(run.status == 0))
    };
    measure_cell(cell, scripts, &mut shell, oracle)
}

fn oracle_codes(oracle: &Oracle, dialect: &str, scripts: &[String]) -> Result<OracleCodes, String> {
    let named: Vec<(String, String)> = scripts.iter().map(|s| (oracle.name(), s.clone())).collect();
    let by_name = oracle.check(&named, Some(dialect))?;
    Ok(named
        .iter()
        .map(|(name, _)| by_name.get(name).map(|c| codes(&crate::oracle_keys(c))))
        .collect())
}

const CELL_HEADER: &str = "cell                  scripts       rejects-valid     accepts-invalid";

fn skip_line(cell: &Cell, why: &str) -> String {
    format!("{:<20} {why}", cell.id())
}

fn cell_line(t: &CellTally) -> String {
    let oracle = |count: fn(&Tally) -> usize| {
        t.oracle
            .as_ref()
            .map_or_else(|| "-".to_string(), |o| format!("o:{}", count(o)))
    };
    let mut line = format!(
        "{:<20} {:>8}  {:>8} / {:<7} {:>8} / {:<7}",
        t.id,
        t.port.checked,
        t.port.rejects_valid,
        oracle(|o| o.rejects_valid),
        t.port.accepts_invalid,
        oracle(|o| o.accepts_invalid),
    );
    if t.oracle.is_none() {
        line.push_str("  no upstream dialect");
    }
    line.trim_end().to_string()
}

pub fn run(args: &Args) -> Result<bool, String> {
    let oracle = Oracle::new(args.oracle())?;
    println!(
        "{}",
        crate::oracle::verify(&oracle, &args.repo, args.any_oracle_version())?
    );

    // The same inputs the fuzzer uses: upstream's property scripts, plus
    // generated and mutated shell.
    let src = std::path::Path::new(&args.repo).join("src/ShellCheck");
    let seeds = corpus::seeds(&src)?;
    let mut rng = Rng::new(args.fuzzing.seed.wrapping_add(7));
    let mut scripts: Vec<String> = seeds.clone();
    for _ in 0..args.fuzzing.iterations {
        scripts.push(generate(&mut rng, &seeds));
    }

    let matrix = matrix::load()?;
    let cells = ordered(matrix.cells(&args.validity.cell));
    let cached: RefCell<BTreeMap<String, OracleCodes>> = RefCell::new(BTreeMap::new());
    let ask = |dialect: &str, scripts: &[String]| -> Result<OracleCodes, String> {
        if let Some(found) = cached.borrow().get(dialect) {
            return Ok(found.clone());
        }
        let fresh = oracle_codes(&oracle, dialect, scripts)?;
        cached
            .borrow_mut()
            .insert(dialect.to_string(), fresh.clone());
        Ok(fresh)
    };
    println!("\n{CELL_HEADER}");
    for cell in cells {
        let reference = match plan(cell, docker::locate) {
            Ok(reference) => reference,
            Err(why) => {
                println!("{}", skip_line(cell, why));
                continue;
            }
        };
        let container = Container::start(cell, &reference)?;
        let measured = in_container(&container, cell, &scripts, &ask);
        container.stop();
        println!("{}", cell_line(&measured?));
    }

    let mut tallies: Tallies = BTreeMap::new();
    let mut missing: Vec<&str> = Vec::new();

    for (dialect, program, flags) in DIALECTS {
        if shell_parses(program, flags, ":\n").is_none() {
            missing.push(dialect);
            continue;
        }
        // One oracle invocation per batch of scripts, as everywhere else.
        for chunk in scripts.chunks(crate::oracle::BATCH) {
            let named: Vec<(String, String)> =
                chunk.iter().map(|s| (oracle.name(), s.clone())).collect();
            let by_name = oracle.check(&named, Some(dialect))?;
            for (name, script) in &named {
                let Some(ocomments) = by_name.get(name) else {
                    continue;
                };
                let Some(shell_ok) = shell_parses(program, flags, script) else {
                    continue;
                };
                let ocodes = codes(&crate::oracle_keys(ocomments));
                let path = oracle.dir().join(name);
                let pcodes = codes(&port_keys(script, &path.to_string_lossy(), Some(dialect))?);

                let (oracle_tally, port_tally) = tallies.entry(dialect).or_default();
                record(oracle_tally, shell_ok, &ocodes, script);
                record(port_tally, shell_ok, &pcodes, script);
            }
        }
    }

    report(&tallies, &missing);

    // This mode reports; it does not gate. Both tools disagree with the shells
    // in both directions today, by design in places (ShellCheck rejects some
    // valid-but-awful syntax on purpose), so a threshold would be arbitrary
    // until the numbers have been read and triaged.
    Ok(true)
}

/// Per dialect: the oracle's tally, then the port's.
type Tallies<'a> = BTreeMap<&'a str, (Tally, Tally)>;

fn report(tallies: &Tallies<'_>, missing: &[&str]) {
    println!(
        "\nexternal validity: does each tool's idea of \"this parses\" match the shell's?\n\
         (rejects-valid = shell runs it, tool refuses to analyse; \
         accepts-invalid = shell rejects it, tool analyses anyway)\n"
    );
    println!(
        "{:<9} {:>8}  {:>18} {:>18}",
        "dialect", "scripts", "rejects-valid", "accepts-invalid"
    );
    for (dialect, _, _) in DIALECTS {
        let Some((o, p)) = tallies.get(dialect) else {
            continue;
        };
        println!(
            "{dialect:<9} {:>8}  {:>8} / {:<7} {:>8} / {:<7}",
            p.checked,
            format!("{}", p.rejects_valid),
            format!("o:{}", o.rejects_valid),
            format!("{}", p.accepts_invalid),
            format!("o:{}", o.accepts_invalid),
        );
    }
    if !missing.is_empty() {
        println!(
            "\nnot measured (interpreter not installed): {}",
            missing.join(", ")
        );
    }
    for (dialect, _, _) in DIALECTS {
        let Some((_, p)) = tallies.get(dialect) else {
            continue;
        };
        if let Some(s) = &p.example_rejects_valid {
            println!("\n{dialect}: port rejects, {dialect} runs it:\n  {s:?}");
        }
        if let Some(s) = &p.example_accepts_invalid {
            println!("\n{dialect}: port analyses, {dialect} rejects it:\n  {s:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validity::matrix::SourcePin;

    /// A shell that a signal ends, as one that is out of memory, says nothing about the script.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_ends_without_an_answer_refuses_nothing() {
        for (end, answer) in [
            ("exit 0", Some(true)),
            ("exit 1", Some(false)),
            ("exit 2", Some(false)),
            ("exit 126", None),
            ("exit 127", None),
            ("exit 137", None),
            ("kill -KILL $$", None),
            ("kill -TERM $$", None),
        ] {
            let shell = format!("while read -r line; do :; done; {end}");
            assert_eq!(shell_parses("sh", &["-c", &shell], ":\n"), answer, "{end}");
        }
        assert_eq!(shell_parses("/no/such/shell", &["-n"], ":\n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_crashed_is_asked_again() {
        let count = std::env::temp_dir().join(format!("crashes-{}", std::process::id()));
        let _ = std::fs::remove_file(&count);
        let file = count.to_str().expect("a name");
        let script = "echo >>\"$1\"; [ \"$(wc -l <\"$1\")\" -gt 2 ] || kill -SEGV $$";
        assert_eq!(
            shell_parses("sh", &["-c", script, "sh", file], ":\n"),
            Some(true)
        );
        std::fs::remove_file(&count).expect("the count");
    }

    /// `ksh -n` reads some broken scripts for ever.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_does_not_end_gives_no_answer() {
        let mut shell = Command::new("sh");
        shell.args(["-c", "while :; do :; done"]);
        let answer = answer_within(Duration::from_millis(50), &mut shell, ":\n");
        assert_eq!(
            answer.expect_err("no answer").kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    /// A pipe holds less than this script, and the shell stops at its first line.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_gives_up_on_a_long_script_refuses_it() {
        let rest = "echo a\n".repeat(100_000);
        for (shell, start, answer) in [
            ("bash", "fi\n", Some(false)),
            ("dash", "fi\n", Some(false)),
            ("bash", ":\n", Some(true)),
        ] {
            if shell_parses(shell, &["-n"], ":\n").is_some() {
                let script = format!("{start}{rest}");
                assert_eq!(shell_parses(shell, &["-n"], &script), answer, "{shell}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_evidence_line_names_each_shell_that_the_path_has() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::oracle::testing::Scratch::new("shells-evidence");
        let (first, second) = (scratch.path().join("first"), scratch.path().join("second"));
        for directory in [&first, &second] {
            std::fs::create_dir_all(directory).expect("create a directory");
        }
        // The real bash under the name, so that the version is one bash gives.
        let bash = installed_bash();
        std::os::unix::fs::symlink(&bash, second.join("bash")).expect("link bash");
        // The owner may not start the first dash, so a start by the name goes on to the second.
        let others = first.join("dash");
        for (file, mode) in [
            (second.join("dash"), 0o755),
            (first.join("ksh"), 0o644),
            (others.clone(), 0o011),
        ] {
            std::fs::write(&file, "").expect("write a file");
            std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).expect("set the mode");
        }
        // Root starts a file that anyone may start, and no test builds one that it may not.
        let denied = Command::new(&others)
            .status()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
        if !denied {
            std::fs::remove_file(&others).expect("remove a file");
        }
        let path = std::env::join_paths([&first, &second]).expect("a path");
        let line = evidence_on(&path);
        let version = bash_version(&bash).expect("bash names its version");
        assert_eq!(
            line,
            format!(
                "shells: bash {version} at {0}/bash, dash at {0}/dash, no ksh, no busybox",
                second.display()
            )
        );
        assert_eq!(
            evidence_on(std::ffi::OsStr::new("")),
            "shells: no bash, no dash, no ksh, no busybox"
        );
    }

    /// A file can have the name of a shell and every right, and name a program to run it that is
    /// not there. A start by the name goes on to the next directory then, and so does the line.
    #[cfg(unix)]
    #[test]
    fn the_evidence_line_passes_a_file_that_a_start_by_the_name_passes() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::oracle::testing::Scratch::new("shells-passed");
        let (first, second) = (scratch.path().join("first"), scratch.path().join("second"));
        for directory in [&first, &second] {
            std::fs::create_dir_all(directory).expect("create a directory");
        }
        // The program is missing for the first, and below a file for the second.
        for (shell, program) in [("dash", "/absent/shell"), ("ksh", "/dev/null/shell")] {
            for (file, text) in [
                (first.join(shell), format!("#!{program}\n")),
                (second.join(shell), "#!/bin/sh\necho second\n".to_string()),
            ] {
                std::fs::write(&file, text).expect("write a file");
                std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755))
                    .expect("set the mode");
            }
        }
        let path = std::env::join_paths([&first, &second]).expect("a path");
        for shell in ["dash", "ksh"] {
            // It tries both files, so the line below finds neither of them busy.
            let started = crate::oracle::testing::started(Command::new(shell).env("PATH", &path));
            assert_eq!(
                String::from_utf8_lossy(&started.stdout),
                "second\n",
                "{shell}"
            );
        }
        assert_eq!(
            evidence_on(&path),
            format!(
                "shells: no bash, dash at {0}/dash, ksh at {0}/ksh, no busybox",
                second.display()
            )
        );
    }

    /// The line is the first thing that a run prints. So a shell that never ends must not hold it up.
    #[cfg(unix)]
    #[test]
    fn a_shell_that_never_ends_does_not_hold_the_evidence_line_up() {
        let scratch = crate::oracle::testing::Scratch::new("shells-hang");
        drop(crate::oracle::testing::fake_oracle(
            scratch.path(),
            "exec sleep 90",
        ));
        let dash = scratch.path().join("dash");
        std::fs::rename(scratch.path().join("oracle"), &dash).expect("name it dash");
        let before = std::time::Instant::now();
        assert_eq!(
            evidence_on(scratch.path().as_os_str()),
            format!(
                "shells: no bash, dash at {}, no ksh, no busybox",
                dash.display()
            )
        );
        let version = version_from(&mut version_probe(&dash), Duration::from_secs(2));
        assert_eq!(version, None);
        assert!(before.elapsed() < Duration::from_secs(60));
    }

    /// The first bash that `PATH` has.
    #[cfg(unix)]
    fn installed_bash() -> std::path::PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").expect("a PATH"))
            .map(|directory| directory.join("bash"))
            .find(|file| is_program(file))
            .expect("bash is installed")
    }

    #[cfg(unix)]
    #[test]
    fn the_version_of_bash_is_not_what_its_environment_has_it_print() {
        let scratch = crate::oracle::testing::Scratch::new("shells-bash-env");
        let (startup, ran) = (
            scratch.path().join("startup.sh"),
            scratch.path().join("ran"),
        );
        std::fs::write(
            &startup,
            format!("echo startup-banner\n: >'{}'\n", ran.display()),
        )
        .expect("write a startup file");
        let bash = installed_bash();
        let version = bash_version(&bash).expect("bash names its version");
        assert!(version.starts_with(|first: char| first.is_ascii_digit()));
        assert_eq!(version.lines().count(), 1, "{version}");
        // A test can't set a variable of its own process, so the probe gets them here.
        let mut probe = version_probe(&bash);
        probe.env("BASH_ENV", &startup);
        assert_eq!(version_from(&mut probe, SHELL_LIMIT), Some(version.clone()));
        assert!(!ran.exists(), "the startup file ran");
        let mut probe = version_probe(&bash);
        probe.env("BASH_FUNC_printf%%", "() { echo a-function; }");
        assert_eq!(version_from(&mut probe, SHELL_LIMIT), Some(version));
    }

    fn cell(shell: &str, version: &str, dialect: Option<&str>) -> Cell {
        Cell {
            shell: shell.to_string(),
            version: version.to_string(),
            image: format!("ghcr.io/x/shell-{shell}:{version}"),
            digest: String::new(),
            base: String::new(),
            dockerfile: shell.to_string(),
            argv: vec![shell.to_string()],
            parse: vec!["-n".to_string()],
            shipped: false,
            vm: false,
            dialect: dialect.map(str::to_string),
            source: SourcePin::Crate {
                version: version.to_string(),
            },
        }
    }

    fn scripts(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_tally_counts_each_disagreement_once_and_keeps_the_smallest_example() {
        let mut t = Tally::default();
        record(&mut t, true, &[2086], "ok");
        record(&mut t, false, &[1073], "both reject");
        record(&mut t, true, &[1073, 1072], "longer rejected");
        record(&mut t, true, &[1009], "{}");
        record(&mut t, false, &[], "shell says no");
        assert_eq!(t.checked, 5);
        assert_eq!(t.rejects_valid, 2);
        assert_eq!(t.accepts_invalid, 1);
        assert_eq!(t.example_rejects_valid.as_deref(), Some("{}"));
        assert_eq!(t.example_accepts_invalid.as_deref(), Some("shell says no"));
    }

    #[test]
    fn cells_report_in_shell_then_version_order() {
        let cells = [
            cell("zsh-sh", "5.9", Some("sh")),
            cell("dash", "0.5.10.2", Some("sh")),
            cell("zsh", "5.9", None),
            cell("dash", "0.5.9.1", Some("sh")),
            cell("bash", "5.3", Some("bash")),
        ];
        let ids: Vec<String> = ordered(cells.iter()).iter().map(|c| c.id()).collect();
        assert_eq!(
            ids,
            [
                "bash:5.3",
                "dash:0.5.9.1",
                "dash:0.5.10.2",
                "zsh:5.9",
                "zsh-sh:5.9"
            ]
        );
    }

    #[test]
    fn a_vm_cell_is_skipped_before_any_image_lookup() {
        let mut guest = cell("netbsd-sh", "10.2", None);
        guest.vm = true;
        let why = plan(&guest, |_| panic!("a vm cell asks docker for nothing")).unwrap_err();
        assert_eq!(why, "vm cell, skipped");
        assert_eq!(
            skip_line(&guest, why),
            "netbsd-sh:10.2       vm cell, skipped"
        );
    }

    #[test]
    fn a_cell_without_a_port_dialect_is_skipped_and_a_missing_image_is_named() {
        let tcsh = cell("tcsh", "6.24.16", None);
        assert_eq!(plan(&tcsh, |_| None), Err("no port dialect"));
        let dash = cell("dash", "0.5.12", Some("sh"));
        assert_eq!(plan(&dash, |_| None), Err("no image"));
        assert_eq!(
            plan(&dash, |c| Some(c.image.clone())),
            Ok("ghcr.io/x/shell-dash:0.5.12".to_string())
        );
    }

    #[test]
    fn the_port_checks_a_cell_as_its_shell_or_as_its_stand_in() {
        assert_eq!(port_dialect(&cell("zsh", "5.9", None)), Some("zsh"));
        assert_eq!(port_dialect(&cell("zsh-sh", "5.9", Some("sh"))), Some("sh"));
        assert_eq!(
            port_dialect(&cell("busybox", "1.37.0", Some("busybox"))),
            Some("busybox")
        );
        assert_eq!(port_dialect(&cell("tcsh", "6.24.16", None)), None);
    }

    #[test]
    fn a_cell_without_dialect_yields_no_oracle_number() {
        let zsh = cell("zsh", "5.9", None);
        let list = scripts(&["echo hi\n", "if\n"]);
        let mut shell = |script: &str| Ok(Some(script.starts_with("echo")));
        let oracle = |_: &str, _: &[String]| panic!("no upstream dialect, no oracle run");
        let t = measure_cell(&zsh, &list, &mut shell, &oracle).unwrap();
        assert!(t.oracle.is_none());
        assert_eq!(t.port.checked, 2);
        assert_eq!(t.port.rejects_valid, 0);
        assert_eq!(t.port.accepts_invalid, 0);
        let line = cell_line(&t);
        assert!(line.starts_with("zsh:5.9 "), "{line}");
        assert!(line.contains(" 0 / -"), "{line}");
        assert!(line.ends_with("no upstream dialect"), "{line}");
    }

    #[test]
    fn a_cell_with_dialect_tallies_the_oracle_and_skips_its_crashes() {
        let dash = cell("dash", "0.5.12", Some("sh"));
        let list = scripts(&["echo hi\n", "if\n", "{}\n"]);
        let mut shell = |script: &str| Ok(Some(script != "if\n"));
        let oracle = |dialect: &str, scripts: &[String]| {
            assert_eq!(dialect, "sh");
            assert_eq!(scripts.len(), 3);
            Ok(vec![Some(vec![]), None, Some(vec![1073])])
        };
        let t = measure_cell(&dash, &list, &mut shell, &oracle).unwrap();
        let o = t
            .oracle
            .as_ref()
            .expect("an upstream dialect has an oracle tally");
        assert_eq!(t.port.checked, 3);
        assert_eq!(o.checked, 2);
        assert_eq!(o.rejects_valid, 1);
        assert_eq!(o.example_rejects_valid.as_deref(), Some("{}\n"));
        let line = cell_line(&t);
        assert!(line.contains("/ o:1"), "{line}");
        assert!(!line.contains("no upstream dialect"), "{line}");
        assert_eq!(line, line.trim_end());
    }

    #[test]
    fn a_timed_out_script_counts_for_neither_tool() {
        let dash = cell("dash", "0.5.12", Some("sh"));
        let list = scripts(&["echo hi\n", "sleep 9\n"]);
        let mut shell = |script: &str| Ok(script.starts_with("echo").then_some(true));
        let oracle = |_: &str, _: &[String]| Ok(vec![Some(vec![]), Some(vec![])]);
        let t = measure_cell(&dash, &list, &mut shell, &oracle).unwrap();
        assert_eq!(t.port.checked, 1);
        assert_eq!(t.oracle.unwrap().checked, 1);
    }
}
