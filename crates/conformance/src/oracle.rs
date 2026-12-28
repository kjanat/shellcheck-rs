//! Running the Haskell ShellCheck binary as the oracle.
//!
//! The oracle is a separate process, so the cost that matters is process
//! startup, not analysis. ShellCheck accepts many files in one invocation and
//! tags every diagnostic with the file it came from, so this module writes a
//! batch of scripts to a scratch directory and checks them all in a single
//! run: ~1700 corpus scripts cost about nine invocations instead of 1700.
//!
//! The environment is scrubbed the way the port's own defaults are, so a
//! personal `SHELLCHECK_OPTS` or a stray `.shellcheckrc` in a parent directory
//! cannot silently change what the oracle says.

use std::collections::HashMap;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;
use std::time::Duration;
use std::time::Instant;

use serde_json::Value;

pub struct Oracle {
    /// The resolved binary, so every later use (running it, reading it for a
    /// fingerprint) names the same file, whatever the caller wrote.
    binary: PathBuf,
    dir: PathBuf,
    counter: std::cell::Cell<u64>,
    /// Inputs the oracle could not answer for: it crashed, or produced nothing
    /// readable. Recorded rather than fatal, because a reference
    /// implementation that dies on an input is a finding about *it* — and a
    /// run that stops there tells us nothing about the rest of the corpus.
    crashes: std::cell::RefCell<Vec<(String, String)>>,
    /// Cleared by [`Oracle::without_extended_analysis`].
    extended_analysis: std::cell::Cell<bool>,
    /// Why an [`Oracle::probe`] got no answer, until [`Oracle::take_unanswered_probe`].
    unanswered_probe: std::cell::RefCell<Option<String>>,
    /// What [`Oracle::probe`] found.
    probed: crate::recent::Recent<(Vec<Value>, i32)>,
    allowance: Allowance,
}

/// How long the output of a run may take to arrive after its deadline. A
/// killed oracle's pipes close at once, unless a process it started still
/// holds them, which [`Reach::Leader`] leaves running with its reader.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// How often a run whose pipes are open is asked whether it has ended. A process
/// that it started can hold them after that.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// How many scripts in a row may run out of time before the oracle counts as
/// broken. One stuck input is a finding about it. Three in a row mean the
/// oracle answers nothing, and retrying the rest of a batch would take hours.
const HUNG_IN_A_ROW: usize = 3;

/// How long one invocation may run before it is killed: `base`, plus
/// `per_script` for each script it checks and `per_kilobyte` for each
/// kilobyte of them. A run past this is stuck, and its
/// scripts are retried one at a time like those of a crashed batch.
#[derive(Debug, Clone, Copy)]
struct Allowance {
    base: Duration,
    per_script: Duration,
    per_kilobyte: Duration,
}

impl Allowance {
    /// ShellCheck reads about 19 kilobytes a second, so a script of 290
    /// kilobytes takes it 15 seconds on an idle machine and over a minute on a
    /// loaded one. Half a second for a kilobyte is ten times its pace.
    const DEFAULT: Self = Self {
        base: Duration::from_secs(60),
        per_script: Duration::from_secs(2),
        per_kilobyte: PER_KILOBYTE,
    };

    fn for_scripts(self, scripts: usize, bytes: usize) -> Duration {
        let times =
            |each: Duration, n: usize| each.saturating_mul(u32::try_from(n).unwrap_or(u32::MAX));
        self.base
            .saturating_add(times(self.per_script, scripts))
            .saturating_add(times(self.per_kilobyte, bytes / 1024))
    }
}

/// What a deadline grows by for each kilobyte of script, for the oracle and for the port.
pub const PER_KILOBYTE: Duration = Duration::from_millis(500);

/// How many scripts to check per oracle invocation.
pub const BATCH: usize = 200;

/// The diagnostics of each script the oracle answered for, by the script's name.
type Answers = HashMap<String, Vec<Value>>;

/// An oracle that was given up on before it was asked about every script.
#[derive(Debug)]
pub struct GaveUp {
    /// How many of the scripts it was asked about, from the first on.
    pub asked: usize,
    /// Why it counts as broken.
    pub why: String,
}

/// Resolve an oracle spec to the file that will actually be run.
///
/// A spec with a path separator (or a leading `.`) is a path and is used as
/// given; a bare name is looked up on `PATH`, the way a shell would -- on
/// Windows trying each `PATHEXT` suffix as well. Resolving here rather than
/// leaving it to `Command` means the fingerprint and the banner name the same
/// file the comparison ran against, instead of a name that only the OS can
/// turn into one.
fn resolve(spec: &str) -> Result<PathBuf, String> {
    let as_path = Path::new(spec);
    if spec.contains('/') || spec.contains('\\') || as_path.components().count() > 1 {
        return if as_path.is_file() {
            Ok(as_path.to_path_buf())
        } else {
            Err(format!("oracle {spec}: not a file"))
        };
    }
    // A bare name: PATH, with the Windows extensions where they apply.
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|e| !e.is_empty())
            .map(std::string::ToString::to_string)
            .collect()
    } else {
        Vec::new()
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let base = dir.join(spec);
        if base.is_file() {
            return Ok(base);
        }
        for ext in &exts {
            let candidate = dir.join(format!("{spec}{ext}"));
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "oracle {spec}: not found on PATH. Pass --oracle with a path, or put \
         shellcheck on PATH, or build the pinned upstream oracle:\n    \
         tools/oracle.sh"
    ))
}

/// The diagnostics of a `--format=json1` report, one list for each of `paths`
/// in the same order.
///
/// `None` unless ShellCheck could have printed the report for exactly these
/// files: a `comments` array whose every entry carries each json1 field the
/// comparison reads and names one of `paths`. A comment naming no file or
/// another file would otherwise leave every real input looking clean.
pub fn json1_report(stdout: &[u8], paths: &[String]) -> Option<Vec<Vec<Value>>> {
    let stdout = String::from_utf8_lossy(stdout);
    let report = serde_json::from_str::<Value>(stdout.trim()).ok()?;
    let mut by_path = vec![Vec::new(); paths.len()];
    for comment in report.get("comments")?.as_array()? {
        let file = comment.get("file")?.as_str()?;
        let at = paths.iter().position(|p| p == file)?;
        if !json1_comment(comment) {
            return None;
        }
        by_path[at].push(comment.clone());
    }
    Some(by_path)
}

/// Does `comment` carry every field of a json1 comment, each with its type?
fn json1_comment(comment: &Value) -> bool {
    let fields = |value: &Value, numbers: &[&str], texts: &[&str]| {
        numbers
            .iter()
            .all(|k| value.get(k).is_some_and(Value::is_i64))
            && texts
                .iter()
                .all(|k| value.get(k).is_some_and(Value::is_string))
    };
    fields(
        comment,
        &["line", "endLine", "column", "endColumn", "code"],
        &["level", "message"],
    ) && match comment.get("fix") {
        None | Some(Value::Null) => true,
        Some(fix) => fix
            .get("replacements")
            .and_then(Value::as_array)
            .is_some_and(|replacements| {
                replacements.iter().all(|r| {
                    fields(
                        r,
                        &["line", "endLine", "column", "endColumn", "precedence"],
                        &["insertionPoint", "replacement"],
                    )
                })
            }),
    }
}

/// Which processes [`Oracle::run_within`] kills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The process that it started. This is for ShellCheck and for a shell with `-n`, which start
    /// none themselves. It stays in the group of the process that asks it. So Ctrl-C at a terminal
    /// ends it with the harness, and what ends the group of the deviation classes ends their
    /// ShellCheck too.
    Leader,
    /// Also each process that this one started, whether it is killed or ends by itself. On Unix
    /// it leads a group of its own for that, which Ctrl-C does not reach, so it has to see for
    /// itself that the harness is gone. A process that leaves the group survives. Elsewhere this
    /// is as [`Reach::Leader`].
    Group,
}

impl Reach {
    /// Have the process of `command` lead a group of its own, if this is to kill one.
    fn prepare(self, command: &mut Command) {
        #[cfg(unix)]
        if self == Self::Group {
            std::os::unix::process::CommandExt::process_group(command, 0);
        }
        #[cfg(not(unix))]
        let _ = command;
    }

    /// Kill what is in reach of `leader`. Nothing may have waited for `leader` yet, because after
    /// that its number can be the number of another group.
    fn kill(self, leader: &mut Child) {
        #[cfg(unix)]
        if self == Self::Group {
            let group = rustix::process::Pid::from_child(leader);
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            return;
        }
        let _ = leader.kill();
    }
}

/// Has the process ended? On Unix this does not wait for it, so its number stays its own.
#[cfg(unix)]
#[expect(
    clippy::needless_pass_by_ref_mut,
    reason = "the signature it has elsewhere"
)]
fn has_ended(child: &mut Child) -> std::io::Result<bool> {
    use rustix::process::WaitId;
    use rustix::process::WaitIdOptions;
    let pid = WaitId::Pid(rustix::process::Pid::from_child(child));
    let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    Ok(rustix::process::waitid(pid, look)?.is_some())
}

#[cfg(not(unix))]
fn has_ended(child: &mut Child) -> std::io::Result<bool> {
    Ok(child.try_wait()?.is_some())
}

/// How one oracle invocation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Exited(i32),
    Signalled,
    /// Killed when its allowance ran out.
    OutOfTime(Duration),
}

/// What one invocation of the oracle, of a shell, of the `rshellcheck` command, or of the port in a
/// process of its own, produced.
#[derive(PartialEq, Eq)]
pub struct Run {
    pub ended: Ended,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Run {
    /// Did the oracle check every file it was given? ShellCheck exits 0
    /// without findings and 1 with them; any other ending means it gave up
    /// on some input, whatever it printed first.
    pub const fn checked(&self) -> bool {
        matches!(self.ended, Ended::Exited(0 | 1))
    }

    /// Was it killed when its time ran out?
    pub const fn out_of_time(&self) -> bool {
        matches!(self.ended, Ended::OutOfTime(_))
    }

    /// The exit code, with -1 for a process a signal ended.
    pub const fn code(&self) -> i32 {
        match self.ended {
            Ended::Exited(code) => code,
            Ended::Signalled | Ended::OutOfTime(_) => -1,
        }
    }

    /// Why the oracle gave no usable report: how it ended and the first line
    /// it wrote to standard error, which is what names an upstream bug.
    pub fn failure(&self) -> String {
        let stderr = String::from_utf8_lossy(&self.stderr);
        let why = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no json1 report for the file")
            .trim();
        match self.ended {
            Ended::Exited(code) => format!("exit {code}: {why}"),
            Ended::Signalled => format!("killed by a signal: {why}"),
            Ended::OutOfTime(limit) => format!("no answer within {limit:?}: {why}"),
        }
    }

    /// The exit code, or how the run ended without one.
    pub fn exit_code(&self) -> Result<i32, String> {
        match self.ended {
            Ended::Exited(code) => Ok(code),
            Ended::Signalled => Err("killed by a signal".to_string()),
            Ended::OutOfTime(limit) => Err(format!("no answer within {limit:?}")),
        }
    }
}

impl Oracle {
    /// Prepare an oracle runner with its own scratch directory.
    ///
    /// `spec` is either a path to the binary or a bare command name to look up
    /// on `PATH`, so `--oracle shellcheck` uses the installed ShellCheck
    /// without a build of its own.
    pub fn new(spec: &str) -> Result<Self, String> {
        static INSTANCES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let binary = resolve(spec)?;
        let instance = INSTANCES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "shellcheck-conformance-{}-{instance}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Self {
            binary,
            dir,
            counter: std::cell::Cell::new(0),
            crashes: std::cell::RefCell::new(Vec::new()),
            extended_analysis: std::cell::Cell::new(true),
            unanswered_probe: std::cell::RefCell::new(None),
            probed: crate::recent::Recent::new(),
            allowance: Allowance::DEFAULT,
        })
    }

    /// This oracle with `base` as its allowance and [`testing::AMPLE`] more for each kilobyte, so
    /// a test reaches the deadline of a small script without waiting a minute.
    #[cfg(test)]
    pub const fn with_allowance(mut self, base: Duration) -> Self {
        self.allowance = Allowance {
            base,
            per_script: Duration::ZERO,
            per_kilobyte: testing::AMPLE,
        };
        self
    }

    /// The file that is run.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// How long it may take for `script` alone.
    pub fn allowance_for(&self, script: &str) -> Duration {
        self.allowance.for_scripts(1, script.len())
    }

    /// The scratch directory, so callers can name files inside it.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A fresh file name for one script. Deliberately extension-less: both
    /// tools derive a dialect from a recognised extension, and a batch must not
    /// change what a script means.
    pub fn name(&self) -> String {
        let n = self.counter.get();
        self.counter.set(n + 1);
        format!("s{n:06}")
    }

    /// Check `scripts` (name -> source) in as few invocations as possible,
    /// returning each script's diagnostics keyed by the same name.
    ///
    /// A name the oracle gave no usable report for is missing from the
    /// result, and [`Oracle::crashes`] says why.
    pub fn check(
        &self,
        scripts: &[(String, String)],
        shell: Option<&str>,
    ) -> Result<HashMap<String, Vec<Value>>, String> {
        self.check_with(scripts, shell, None)
    }

    /// As [`Oracle::check`], with an optional check enabled (`--enable`).
    pub fn check_with(
        &self,
        scripts: &[(String, String)],
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<HashMap<String, Vec<Value>>, String> {
        let (out, gave_up) = self.check_while_answering(scripts, shell, enable)?;
        gave_up.map_or(Ok(out), |gave_up| Err(gave_up.why))
    }

    /// As [`Oracle::check_with`], but an oracle that counts as broken ends the
    /// run without an error: the answers it gave before stay, with how far it
    /// got. A caller with a result for each script keeps those it has.
    pub fn check_while_answering(
        &self,
        scripts: &[(String, String)],
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<(Answers, Option<GaveUp>), String> {
        let recorded = self.crashes.borrow().len();
        let mut out: HashMap<String, Vec<Value>> = HashMap::new();
        let mut hung = 0;
        for chunk in scripts.chunks(BATCH) {
            let mut paths: Vec<String> = Vec::with_capacity(chunk.len());
            for (name, body) in chunk {
                paths.push(self.place(name, body)?);
            }
            let bytes = chunk.iter().map(|(_, body)| body.len()).sum();
            let run = self.invoke(&paths, bytes, shell, enable);
            for p in &paths {
                self.clear(p);
            }
            let run = run?;
            if run.checked()
                && let Some(by_path) = json1_report(&run.stdout, &paths)
            {
                out.extend(chunk.iter().map(|(name, _)| name.clone()).zip(by_path));
                hung = 0;
                continue;
            }
            // One input in this batch killed the oracle, or its report is not
            // one for these files, and the answer for the other 199 went with
            // it. Re-run them one at a time so the run continues and the
            // culprit is named, rather than ending the comparison there.
            for (name, body) in chunk {
                let why = match self.run_named(name, body, shell, enable) {
                    Ok((Some(comments), run)) if run.checked() => {
                        out.insert(name.clone(), comments);
                        hung = 0;
                        continue;
                    }
                    Ok((_, run)) => {
                        hung = if run.out_of_time() { hung + 1 } else { 0 };
                        run.failure()
                    }
                    Err(why) => {
                        hung = 0;
                        why
                    }
                };
                self.crashes.borrow_mut().push((body.clone(), why.clone()));
                if hung == HUNG_IN_A_ROW {
                    let why = format!(
                        "{}: {HUNG_IN_A_ROW} scripts in a row got no answer, the last: {why}",
                        self.binary.display()
                    );
                    // Each script so far has an answer or a recorded reason.
                    let asked = out.len() + self.crashes.borrow().len() - recorded;
                    return Ok((out, Some(GaveUp { asked, why })));
                }
            }
        }
        Ok((out, None))
    }

    /// Write `body` under `name` in the scratch directory, creating the
    /// directory a name such as `s000001/build.bash` puts it in, and return
    /// the path the oracle is given.
    fn place(&self, name: &str, body: &str) -> Result<String, String> {
        let p = self.dir.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&p, body).map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(p.to_string_lossy().into_owned())
    }

    /// Remove a file [`Oracle::place`] wrote, and the directory it created.
    fn clear(&self, path: &str) {
        let p = Path::new(path);
        let _ = std::fs::remove_file(p);
        if let Some(parent) = p.parent()
            && parent != self.dir
        {
            let _ = std::fs::remove_dir(parent);
        }
    }

    /// The oracle invocation every check shares: json1 output, no rc file,
    /// no `SHELLCHECK_OPTS`.
    fn command(&self, shell: Option<&str>, enable: Option<&str>) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.arg("--norc").arg("--format=json1");
        if let Some(s) = shell {
            cmd.arg(format!("--shell={s}"));
        }
        if let Some(e) = enable {
            cmd.arg(format!("--enable={e}"));
        }
        if !self.extended_analysis.get() {
            cmd.arg("--extended-analysis=false");
        }
        cmd.env_remove("SHELLCHECK_OPTS");
        cmd
    }

    /// Run the oracle over `paths`, killing it once its allowance runs out.
    /// `Err` means it could not be started.
    fn invoke(
        &self,
        paths: &[String],
        bytes: usize,
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<Run, String> {
        let mut command = self.command(shell, enable);
        command.args(paths);
        let limit = self.allowance.for_scripts(paths.len(), bytes);
        Self::run_within(&mut command, None, limit, Reach::Leader)
    }

    /// Run `command` with `input` on its standard input, killing what `reach`
    /// says once `limit` runs out. `Err` means it could not be started. The
    /// port in a process of its own runs this way too, and so does a shell
    /// that is asked about a script.
    pub fn run_within(
        command: &mut Command,
        input: Option<&[u8]>,
        limit: Duration,
        reach: Reach,
    ) -> Result<Run, String> {
        reach.prepare(command);
        let program = command.get_program().to_string_lossy().into_owned();
        let running = |e: std::io::Error| format!("running {program}: {e}");
        let mut child = command
            .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(running)?;
        let deadline = Instant::now() + limit;
        // A process that reads none of its input must not hold this thread at
        // a full pipe. The writer ends when the process does.
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
            let input = input.to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
        let (sent, drained) = std::sync::mpsc::channel();
        drain(child.stdout.take(), Stream::Out, sent.clone());
        drain(child.stderr.take(), Stream::Err, sent);
        let mut output = Output::default();
        // The pipes close when the process exits, which wakes this thread at
        // once. A process that closes them and runs on is polled until the
        // deadline.
        let in_time = loop {
            output.collect(&drained, deadline.min(Instant::now() + LOOK_AGAIN));
            if has_ended(&mut child).map_err(running)? {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        if !in_time || reach == Reach::Group {
            // Also what it started and left running, which can hold the pipes.
            reach.kill(&mut child);
        }
        // A reader on a busy machine can take a while to get to what a
        // process that ended in time printed.
        let grace = Instant::now() + DRAIN_GRACE;
        output.collect(&drained, if in_time { grace.max(deadline) } else { grace });
        let status = child.wait().map_err(running)?;
        Ok(Run {
            ended: if in_time {
                status.code().map_or(Ended::Signalled, Ended::Exited)
            } else {
                Ended::OutOfTime(limit)
            },
            stdout: output.stdout.unwrap_or_default(),
            stderr: output.stderr.unwrap_or_default(),
        })
    }

    /// Check a single script, also returning the process exit status, which a
    /// batch cannot attribute to one file. As in a batch, a run that ended
    /// another way than with 0 or 1 answers nothing, whatever it printed.
    pub fn check_one(
        &self,
        script: &str,
        shell: Option<&str>,
    ) -> Result<(Vec<Value>, i32), String> {
        self.check_one_enabled(script, shell, None)
    }

    /// As [`Oracle::check_one`], with an optional check enabled (`--enable`).
    pub fn check_one_enabled(
        &self,
        script: &str,
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<(Vec<Value>, i32), String> {
        self.check_named(&self.name(), script, shell, enable)
    }

    /// As [`Oracle::check_one_enabled`], under `name`, so a recognised
    /// extension in it still selects the dialect.
    pub fn check_named(
        &self,
        name: &str,
        script: &str,
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<(Vec<Value>, i32), String> {
        let (comments, run) = self.run_named(name, script, shell, enable)?;
        let comments = comments
            .filter(|_| run.checked())
            .ok_or_else(|| run.failure())?;
        Ok((comments, run.code()))
    }

    /// Check `script` alone under `name`: its diagnostics, if the oracle
    /// printed a usable report, and how the oracle ended.
    fn run_named(
        &self,
        name: &str,
        script: &str,
        shell: Option<&str>,
        enable: Option<&str>,
    ) -> Result<(Option<Vec<Value>>, Run), String> {
        let path = self.place(name, script)?;
        let run = self.invoke(std::slice::from_ref(&path), script.len(), shell, enable);
        self.clear(&path);
        let run = run?;
        let comments = json1_report(&run.stdout, std::slice::from_ref(&path))
            .and_then(|mut by_path| by_path.pop());
        Ok((comments, run))
    }

    /// What `ask` returns, where each question it asks this oracle leaves out the data flow
    /// analysis. The answer then lacks some findings of the checks, and no parse note.
    pub fn without_extended_analysis<T>(&self, ask: impl FnOnce() -> T) -> T {
        self.extended_analysis.set(false);
        let answer = ask();
        self.extended_analysis.set(true);
        answer
    }

    /// The diagnostics for `script` and the exit status. A deviation class asks
    /// about it to decide on another script: a twin of it, or the same text in
    /// another dialect. The script goes under `name`, so a recognised extension
    /// in it still selects the dialect.
    ///
    /// `None` unless the oracle checked the script to its end. A run that was
    /// killed at its deadline or that failed says nothing about the script,
    /// whatever it printed first, and the class can't tell that from an
    /// answer it does not accept. So the reason is kept for
    /// [`Oracle::take_unanswered_probe`]. Until that takes it, the oracle is
    /// not asked again: the script that the classes decide on stays undecided
    /// whatever it says, and an oracle that hangs takes a minute to say nothing.
    /// It is asked once for an answer that it gave a moment ago.
    pub fn probe(
        &self,
        base: &str,
        script: &str,
        shell: Option<&str>,
    ) -> Option<(Vec<Value>, i32)> {
        if self.unanswered_probe.borrow().is_some() {
            return None;
        }
        let ask = || {
            let name = format!("{}/{base}", self.name());
            let why = match self.run_named(&name, script, shell, None) {
                Ok((Some(comments), run)) if run.checked() => return Some((comments, run.code())),
                Ok((_, run)) => run.failure(),
                Err(why) => why,
            };
            *self.unanswered_probe.borrow_mut() = Some(why);
            None
        };
        if self.extended_analysis.get() {
            self.probed.answer(script, base, shell, ask)
        } else {
            ask()
        }
    }

    /// Why a probe since the last call got no answer, if one did. The next probe
    /// asks the oracle again.
    pub fn take_unanswered_probe(&self) -> Option<String> {
        self.unanswered_probe.borrow_mut().take()
    }

    /// Inputs the oracle could not answer for, as (script, reason) pairs.
    ///
    /// These are not divergences — there is nothing to compare against — but
    /// they are findings about the reference implementation, so a run reports
    /// them separately rather than dropping them.
    pub fn crashes(&self) -> Vec<(String, String)> {
        self.crashes.borrow().clone()
    }
}

impl Oracle {
    /// The version the binary reports, from its `--version` banner.
    pub fn version(&self) -> Result<String, String> {
        let out = Command::new(&self.binary)
            .arg("--version")
            .output()
            .map_err(|e| format!("running {} --version: {e}", self.binary.display()))?;
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .find_map(|l| l.strip_prefix("version:"))
            .map(|v| v.trim().to_string())
            .ok_or_else(|| {
                format!(
                    "{}: no version line in --version output",
                    self.binary.display()
                )
            })
    }

    /// A cheap fingerprint of the binary (FNV-1a), enough to tell two builds
    /// apart in a log. Not a cryptographic digest and not claimed to be one.
    pub fn fingerprint(&self) -> Result<String, String> {
        let bytes = std::fs::read(&self.binary)
            .map_err(|e| format!("reading {}: {e}", self.binary.display()))?;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in &bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(format!("{h:016x} ({} bytes)", bytes.len()))
    }
}

/// Establish that the binary being trusted as the oracle really is the
/// ShellCheck of this repository's sources, and say so out loud.
///
/// A conformance result means nothing if it was measured against the wrong
/// reference: a stale binary, or one built from a different version, turns
/// every "agrees" into a statement about something else entirely. The version
/// check below is necessary, not sufficient — the sufficient check is to
/// rebuild the pinned upstream checkout and compare behaviour, which `--verify-oracle`
/// documents how to do. `allow_mismatch` (`--any-oracle-version`) keeps a
/// differently-versioned binary usable, but says so in the banner every time.
pub fn verify(oracle: &Oracle, repo: &str, allow_mismatch: bool) -> Result<String, String> {
    let cabal_path = std::path::Path::new(repo).join("ShellCheck.cabal");
    // The file that holds the version, which the messages below name.
    let (source, cabal) = if cabal_path.is_file() {
        let cabal = std::fs::read_to_string(&cabal_path)
            .map_err(|e| format!("{}: {e}", cabal_path.display()))?;
        (cabal_path, cabal)
    } else {
        let path = std::path::Path::new(repo).join("tools/oracle.json");
        let pin: rshellcheck::oracle::UpstreamPin = serde_json::from_str(
            &std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?,
        )
        .map_err(|e| e.to_string())?;
        (path, format!("Version: {}", pin.version))
    };
    let expected = cabal
        .lines()
        .find_map(|l| {
            let l = l.trim();
            let rest = l
                .strip_prefix("Version:")
                .or_else(|| l.strip_prefix("version:"))?;
            Some(rest.trim().to_string())
        })
        .ok_or_else(|| format!("{}: no Version: field", source.display()))?;
    verify_version(
        oracle,
        &expected,
        &source.display().to_string(),
        allow_mismatch,
    )
}

/// [`verify`] for a mode that reads no upstream sources: the version is the one that
/// `tools/oracle.json` pinned when this binary was built. Such a mode runs in any directory, so
/// it can't look for the file.
pub fn verify_pinned(oracle: &Oracle, allow_mismatch: bool) -> Result<String, String> {
    verify_version(
        oracle,
        &pinned_version()?,
        "tools/oracle.json",
        allow_mismatch,
    )
}

/// The banner of an oracle that reports the version `expected`, which `source` holds.
fn verify_version(
    oracle: &Oracle,
    expected: &str,
    source: &str,
    allow_mismatch: bool,
) -> Result<String, String> {
    let actual = oracle.version()?;
    let mismatch = if actual == expected {
        String::new()
    } else if allow_mismatch {
        // Said out loud on every run: the results describe the binary that
        // answered, which is no longer the ShellCheck of this tree.
        format!(" -- MISMATCH: {source} says {expected}")
    } else {
        return Err(format!(
            "oracle is version {actual}, but {source} says {expected}.\n  \
             Build the pinned upstream oracle:\n    \
             tools/oracle.sh\n  \
             To compare against this binary anyway, pass --any-oracle-version."
        ));
    };
    Ok(format!(
        "oracle: {} version {actual}, fingerprint {}{mismatch}",
        oracle.binary.display(),
        oracle.fingerprint()?
    ))
}

/// The ShellCheck version that `tools/oracle.json` pinned when this binary was built.
fn pinned_version() -> Result<String, String> {
    serde_json::from_str::<rshellcheck::oracle::UpstreamPin>(include_str!(
        "../../../tools/oracle.json"
    ))
    .map(|pin| pin.version)
    .map_err(|error| format!("tools/oracle.json: {error}"))
}

/// One line that names the oracle, for a mode that takes any ShellCheck: its version and
/// fingerprint, and a note when the version is not the pinned one. Such a mode can't stop there,
/// since its caller chose the binary, but its verdicts are about that binary.
pub fn describe(oracle: &Oracle) -> String {
    let named = oracle.version().and_then(|version| {
        let note = match pinned_version()? {
            pinned if pinned == version => String::new(),
            pinned => format!(" -- not the pinned ShellCheck {pinned}"),
        };
        Ok(format!(
            "version {version}, fingerprint {}{note}",
            oracle.fingerprint()?
        ))
    });
    match named {
        Ok(named) => format!("oracle: {} {named}", oracle.binary.display()),
        Err(error) => format!("oracle: {error}"),
    }
}

/// Which of a run's output streams a drained buffer holds.
#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

/// The output of one run, each stream once its pipe has closed.
#[derive(Default)]
struct Output {
    stdout: Option<Vec<u8>>,
    stderr: Option<Vec<u8>>,
}

impl Output {
    /// Take drained streams from `drained` until both are in or `until`
    /// passes. A stream still open then stays `None`, and its reader is left
    /// behind rather than waited for.
    fn collect(&mut self, drained: &Receiver<(Stream, Vec<u8>)>, until: Instant) {
        while self.stdout.is_none() || self.stderr.is_none() {
            match drained.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok((Stream::Out, bytes)) => self.stdout = Some(bytes),
                Ok((Stream::Err, bytes)) => self.stderr = Some(bytes),
                Err(_) => break,
            }
        }
    }
}

/// Read `pipe` to its end on a thread of its own, then send what it read.
fn drain(
    pipe: Option<impl Read + Send + 'static>,
    stream: Stream,
    sent: Sender<(Stream, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        let _ = sent.send((stream, buf));
    });
}

impl Drop for Oracle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The oracle for the tests that ask ShellCheck itself: the one
/// `CONFORMANCE_ORACLE` names, or the one `tools/oracle.sh` built.
///
/// Without an oracle such a test returns early and passes. That suits a
/// checkout with no Haskell toolchain. Where the oracle has been built,
/// `CONFORMANCE_REQUIRE_ORACLE` set to anything but `0`, `false` or nothing
/// makes a missing oracle a failure, so that the tests cannot pass unrun.
#[cfg(test)]
pub fn test_oracle() -> Option<Oracle> {
    let spec = std::env::var("CONFORMANCE_ORACLE").unwrap_or_else(|_| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.cache/shellcheck-oracle")
            .to_string_lossy()
            .into_owned()
    });
    oracle_for_tests(&spec, oracle_required())
}

/// True if `CONFORMANCE_REQUIRE_ORACLE` says that the oracle and the upstream
/// tree it was built from are there, so a test must not skip for want of one.
#[cfg(test)]
pub fn oracle_required() -> bool {
    std::env::var("CONFORMANCE_REQUIRE_ORACLE")
        .is_ok_and(|v| !matches!(v.as_str(), "" | "0" | "false"))
}

/// The oracle at `spec`, or `None` when there is none and none is `required`.
///
/// # Panics
///
/// When there is no oracle at `spec` and one is `required`.
#[cfg(test)]
fn oracle_for_tests(spec: &str, required: bool) -> Option<Oracle> {
    match Oracle::new(spec) {
        Ok(oracle) => Some(oracle),
        Err(e) if required => panic!(
            "CONFORMANCE_REQUIRE_ORACLE is set and there is no oracle at {spec}: {e} \
             (build one: tools/oracle.sh)"
        ),
        Err(e) => {
            println!("skipped: no oracle at {spec}: {e} (build one: tools/oracle.sh)");
            None
        }
    }
}

/// Fixtures the tests of this crate share.
#[cfg(test)]
pub mod testing {
    use super::*;

    /// The allowance of a process that a test expects to be killed. Such a process sleeps for
    /// much longer, so that nothing but its deadline ends it.
    pub const SHORT: Duration = Duration::from_millis(100);

    /// The allowance of a process that a test expects to answer or to die. Starting a shell can
    /// take a second on a loaded machine, and no load makes it take this long.
    pub const AMPLE: Duration = Duration::from_secs(120);

    /// `script` with a comment that makes it larger than a kilobyte. A process with
    /// [`SHORT`] for any script and [`AMPLE`] for each kilobyte has the time to answer for it.
    #[cfg(unix)]
    pub fn with_ample_time(script: &str) -> String {
        format!("{script}# {}\n", "-".repeat(1024))
    }

    /// The start of a fake oracle's body that fails at once when it is given several scripts.
    /// Each is then checked alone, with the time that its own size gives it.
    #[cfg(unix)]
    pub const ONE_AT_A_TIME: &str = "[ $# -gt 3 ] && exit 3\n";

    /// What `attempt` returns with the first allowance that is long enough for it to return
    /// something, from [`SHORT`] on. It is for a process that has to get somewhere before its
    /// deadline ends it. The error says what came instead.
    #[cfg(unix)]
    pub fn with_enough_time<T>(mut attempt: impl FnMut(Duration) -> Result<T, String>) -> T {
        let mut allowance = SHORT;
        loop {
            match attempt(allowance) {
                Ok(result) => return result,
                Err(why) => assert!(allowance < AMPLE, "no result within {allowance:?}: {why}"),
            }
            allowance *= 2;
        }
    }

    /// Does the process with the id `pid` end within [`AMPLE`]? One that is dead and not yet
    /// waited for has ended. One that has not is killed, so that the test leaves none behind.
    #[cfg(target_os = "linux")]
    pub fn ends(pid: i32) -> bool {
        let started = Instant::now();
        while started.elapsed() < AMPLE {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            // The state is after the name of the program, which is in parentheses.
            let state = stat.rsplit(") ").next().and_then(|s| s.chars().next());
            if matches!(state, None | Some('X' | 'Z')) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(pid) = rustix::process::Pid::from_raw(pid) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        false
    }

    /// A scratch directory removed when the test ends.
    pub struct Scratch(PathBuf);

    impl Scratch {
        pub fn new(test: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("conformance-{test}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("scratch directory");
            Self(dir)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The pinned version, which [`fake_oracle`] reports and a test tree has to name.
    pub fn pinned() -> String {
        pinned_version().expect("the pin")
    }

    /// What `command` gives, when it starts a file that this test has just written.
    ///
    /// A child another test thread forked while the write was open holds the descriptor until it
    /// execs, and exec fails with ETXTBSY until then. Once one exec succeeds, no process can hold
    /// it any more.
    #[cfg(unix)]
    pub fn started(command: &mut Command) -> std::process::Output {
        for _ in 0..100 {
            match command.output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                ran => return ran.expect("start the file"),
            }
        }
        panic!("{command:?} stays busy")
    }

    /// A shell script in `dir` standing in for the oracle, running `body` for
    /// every invocation except `--version`. It reports the pinned version.
    #[cfg(unix)]
    pub fn fake_oracle(dir: &Path, body: &str) -> Oracle {
        fake_oracle_of(dir, &pinned(), body)
    }

    /// [`fake_oracle`], reporting `version` as its own.
    #[cfg(unix)]
    pub fn fake_oracle_of(dir: &Path, version: &str, body: &str) -> Oracle {
        let fake = dir.join("oracle");
        let banner = format!("[ \"$1\" = --version ] && echo 'version: {version}' && exit 0");
        std::fs::write(&fake, format!("#!/bin/sh\n{banner}\n{body}\n")).expect("write oracle");
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod oracle");
        started(Command::new(&fake).arg("--version"));
        Oracle::new(&fake.to_string_lossy()).expect("oracle")
    }

    /// A fake oracle body that reports one SC2086 for every file containing
    /// `dirty`, and nothing for any other.
    #[cfg(unix)]
    pub const DIRTY_ORACLE: &str = r#"sep=
    printf '{"comments":['
    for f; do
      case $f in --*) continue ;; esac
      case $(cat "$f") in
        *dirty*)
          printf '%s{"file":"%s","line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"m","fix":null}' "$sep" "$f"
          sep=,
          ;;
      esac
    done
    printf ']}\n'"#;

    /// A script with one finding of the port that a deviation class decides by a question to
    /// the oracle: the text in single quotes holds backticks and a line break.
    #[cfg(unix)]
    pub const BACKTICKS_OVER_LINES: &str = "#!/bin/sh\necho 'a\n`b`'\n";

    /// A fake oracle body that finds nothing in [`BACKTICKS_OVER_LINES`]. Asked about the twin
    /// with the text on one line, it prints the finding that sanctions the difference if
    /// `answers`, and then runs `then`.
    #[cfg(unix)]
    pub fn asked_about_the_twin(answers: bool, then: &str) -> String {
        let finding = r#"printf '{"comments":[{"file":"%s","line":2,"endLine":2,"column":6,"endColumn":13,"level":"info","code":2016,"message":"%s","fix":null}]}\n' "$f" "Expressions don't expand in single quotes, use double quotes for that.""#;
        let answer = if answers { finding } else { ":" };
        format!(
            r#"for f; do
              case $f in --*) continue ;; esac
              case $(cat "$f") in *'a `b`'*) {answer}; {then} ;; esac
            done
            printf '{{"comments":[]}}\n'"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn oracle() -> Option<Oracle> {
        test_oracle()
    }

    #[test]
    fn a_missing_oracle_skips_a_test_only_when_none_is_required() {
        let scratch = Scratch::new("no-oracle");
        let missing = scratch.path().join("shellcheck-oracle");
        let missing = missing.to_string_lossy();
        assert!(oracle_for_tests(&missing, false).is_none());
    }

    #[test]
    #[should_panic(expected = "CONFORMANCE_REQUIRE_ORACLE is set and there is no oracle at")]
    fn a_missing_oracle_fails_a_test_when_one_is_required() {
        let scratch = Scratch::new("oracle-required");
        let missing = scratch.path().join("shellcheck-oracle");
        let _ = oracle_for_tests(&missing.to_string_lossy(), true);
    }

    /// An input that kills the oracle must not take the rest of the batch with
    /// it: upstream 0.12.0 dies on `$'\U110000'` (`Prelude.chr: bad argument`),
    /// and a run that stopped there would say nothing about the other 199
    /// scripts it was given.
    #[test]
    fn a_crashing_input_does_not_lose_the_rest_of_the_batch() {
        let Some(o) = oracle() else { return };
        let scripts = vec![
            ("crasher".to_string(), "echo $'\\U110000'\n".to_string()),
            ("healthy".to_string(), "echo $x\n".to_string()),
        ];
        let out = o.check(&scripts, None).expect("batch must not fail");
        assert!(
            !out.contains_key("crasher"),
            "an unanswered script must have no answer, not an empty one"
        );
        let healthy = out.get("healthy").expect("the rest of the batch survives");
        assert!(
            healthy
                .iter()
                .any(|c| c.get("code").and_then(Value::as_i64) == Some(2086)),
            "expected SC2086 for `echo $x`, got {healthy:?}"
        );
        let crashes = o.crashes();
        assert_eq!(crashes.len(), 1, "one recorded crash: {crashes:?}");
        assert!(crashes[0].0.contains("U110000"));
    }

    /// The one-at-a-time retry after a crash checks each script under its own
    /// name, so a `.bash` file keeps the dialect its extension implies.
    #[test]
    fn a_crash_retry_keeps_each_scripts_file_name() {
        let Some(o) = oracle() else { return };
        let scripts = vec![
            ("crasher".to_string(), "echo $'\\U110000'\n".to_string()),
            ("healthy.bash".to_string(), "true\n".to_string()),
        ];
        let out = o.check(&scripts, None).expect("batch must not fail");
        let healthy = out
            .get("healthy.bash")
            .expect("the rest of the batch survives");
        assert!(
            healthy.is_empty(),
            "a `.bash` file needs no shebang, got {healthy:?}"
        );
    }

    #[cfg(unix)]
    fn scripts(oracle: &Oracle, bodies: &[&str]) -> Vec<(String, String)> {
        bodies
            .iter()
            .map(|b| (oracle.name(), (*b).to_string()))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn each_file_gets_the_comments_naming_it() {
        let dir = Scratch::new("naming-it");
        let o = fake_oracle(dir.path(), DIRTY_ORACLE);
        let batch = scripts(&o, &["dirty\n", "clean\n"]);
        let out = o.check(&batch, None).expect("check");
        assert_eq!(out[&batch[0].0].len(), 1, "{out:?}");
        assert!(out[&batch[1].0].is_empty(), "{out:?}");
        assert_eq!(o.crashes(), Vec::<(String, String)>::new());
    }

    /// A report the oracle could not have printed for these files answers
    /// for none of them, so no input reads as clean on its say-so.
    #[cfg(unix)]
    #[test]
    fn a_report_with_an_unusable_comment_answers_nothing() {
        let fields = r#""line":1,"endLine":1,"column":1,"endColumn":2,"level":"style","code":2086,"message":"m""#;
        let reporting = |comment: &str| {
            format!(
                "for f; do last=$f; done\nprintf '%s\\n' '{{\"comments\":[{comment}]}}' | sed \"s|@FILE@|$last|\""
            )
        };
        let dir = Scratch::new("usable");
        let o = fake_oracle(
            dir.path(),
            &reporting(&format!(r#"{{"file":"@FILE@",{fields},"fix":null}}"#)),
        );
        let one = scripts(&o, &["true\n"]);
        let out = o.check(&one, None).expect("check");
        assert_eq!(
            out[&one[0].0].len(),
            1,
            "the control report is usable: {out:?}"
        );
        for comment in [
            "{}".to_string(),
            format!("{{{fields}}}"),
            format!(r#"{{"file":"elsewhere",{fields}}}"#),
            r#"{"file":"@FILE@","line":1}"#.to_string(),
            format!(r#"{{"file":"@FILE@",{fields},"fix":{{"replacements":[{{}}]}}}}"#),
        ] {
            let dir = Scratch::new("unusable");
            let o = fake_oracle(dir.path(), &reporting(&comment));
            let batch = scripts(&o, &["true\n", "true\n"]);
            let out = o.check(&batch, None).expect("check");
            assert!(out.is_empty(), "{comment}: {out:?}");
            assert_eq!(o.crashes().len(), 2, "{comment}");
        }
    }

    /// A run that failed answers for no file it was given, even when it
    /// printed a valid report first.
    #[cfg(unix)]
    #[test]
    fn a_report_from_a_failed_run_answers_nothing() {
        for (body, why) in [
            (r#"echo '{"comments":[]}'; exit 2"#, "exit 2: "),
            (
                r#"echo '{"comments":[]}'; kill -9 $$"#,
                "killed by a signal: ",
            ),
        ] {
            let dir = Scratch::new("failed-run");
            let o = fake_oracle(dir.path(), body);
            let batch = scripts(&o, &["true\n", "true\n"]);
            let out = o.check(&batch, None).expect("check");
            assert!(out.is_empty(), "{body}: {out:?}");
            let crashes = o.crashes();
            assert_eq!(crashes.len(), 2, "{body}");
            assert!(
                crashes.iter().all(|(_, reason)| reason.starts_with(why)),
                "{crashes:?}"
            );
        }
    }

    /// A single check still reports the exit status, so the fuzzer can
    /// compare it with the port's.
    #[cfg(unix)]
    #[test]
    fn a_single_check_returns_the_exit_status_with_the_report() {
        let dir = Scratch::new("single-status");
        let o = fake_oracle(dir.path(), r#"echo '{"comments":[]}'; exit 1"#);
        assert_eq!(o.check_one("true\n", None), Ok((Vec::new(), 1)));
    }

    /// Only the questions asked inside leave out the data flow analysis.
    #[cfg(unix)]
    #[test]
    fn a_question_can_leave_out_the_extended_analysis() {
        let dir = Scratch::new("extended-analysis");
        let body = r#"echo '{"comments":[]}'
            case " $* " in *" --extended-analysis=false "*) exit 1 ;; esac"#;
        let o = fake_oracle(dir.path(), body);
        let status = || o.check_one("true\n", None).map(|(_, status)| status);
        assert_eq!(status(), Ok(0));
        assert_eq!(o.without_extended_analysis(status), Ok(1));
        assert_eq!(status(), Ok(0));
    }

    /// A single check that failed answers nothing, as a batch does, even
    /// when it printed a valid report first. A deviation class takes the
    /// answer as evidence.
    #[cfg(unix)]
    #[test]
    fn a_single_check_from_a_failed_run_answers_nothing() {
        for (body, why) in [
            (r#"echo '{"comments":[]}'; exit 2"#, "exit 2: "),
            (
                r#"echo '{"comments":[]}'; kill -9 $$"#,
                "killed by a signal: ",
            ),
        ] {
            let dir = Scratch::new("single-failed");
            let o = fake_oracle(dir.path(), body);
            let answer = o.check_one("true\n", None);
            assert!(
                answer.as_ref().is_err_and(|e| e.starts_with(why)),
                "{body}: {answer:?}"
            );
        }
    }

    /// An oracle that hangs is killed when its allowance runs out, and the
    /// scripts it held are recorded as unanswered.
    #[cfg(unix)]
    #[test]
    fn a_hung_oracle_is_killed_at_its_deadline() {
        // The second oracle closes its output first, so only polling sees it.
        for body in ["exec sleep 300", "exec >&- 2>&-; exec sleep 300"] {
            let dir = Scratch::new("hung");
            let o = fake_oracle(dir.path(), body).with_allowance(SHORT);
            let batch = scripts(&o, &["true\n", "true\n"]);
            let started = Instant::now();
            let out = o.check(&batch, None).expect("check");
            assert!(started.elapsed() < AMPLE, "{body}: {:?}", started.elapsed());
            assert!(out.is_empty(), "{body}: {out:?}");
            let crashes = o.crashes();
            assert_eq!(crashes.len(), 2, "{body}");
            assert!(
                crashes
                    .iter()
                    .all(|(_, why)| why.starts_with("no answer within 100ms: ")),
                "{body}: {crashes:?}"
            );
        }
    }

    /// A process the oracle started can hold its output open after the oracle
    /// is gone. The run still ends one grace period after the deadline.
    #[cfg(unix)]
    #[test]
    fn a_process_holding_the_output_does_not_outlast_the_deadline() {
        for body in ["sleep 90 & wait", r#"sleep 90 & echo '{"comments":[]}'"#] {
            let dir = Scratch::new("held-output");
            let o = fake_oracle(dir.path(), body).with_allowance(SHORT);
            let batch = scripts(&o, &["true\n", "true\n"]);
            let started = Instant::now();
            let out = o.check(&batch, None).expect("check");
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{body}: {:?}",
                started.elapsed()
            );
            assert!(out.is_empty(), "{body}: {out:?}");
            assert_eq!(o.crashes().len(), 2, "{body}");
        }
    }

    /// An oracle that answers nothing for three scripts in a row fails the
    /// run, so a dead oracle does not take hours to report.
    #[cfg(unix)]
    #[test]
    fn three_hung_scripts_in_a_row_fail_the_run() {
        let dir = Scratch::new("dead");
        let o = fake_oracle(dir.path(), "exec sleep 300").with_allowance(SHORT);
        let batch = scripts(&o, &["true\n"; 5]);
        let err = o.check(&batch, None).expect_err("a dead oracle");
        assert!(err.contains("3 scripts in a row got no answer"), "{err}");
        assert_eq!(o.crashes().len(), 3);
    }

    /// Scripts the oracle answers between two that hang reset the count,
    /// and each hanging script is named.
    #[cfg(unix)]
    #[test]
    fn hung_scripts_between_answers_are_each_recorded() {
        let dir = Scratch::new("some-hang");
        let hangs = r#"for f; do case $f in --*) ;; *) case $(cat "$f") in *hang*) exec sleep 300 ;; esac ;; esac; done
echo '{"comments":[]}'"#;
        let o = fake_oracle(dir.path(), &format!("{ONE_AT_A_TIME}{hangs}")).with_allowance(SHORT);
        let ok = &with_ample_time("ok\n");
        let batch = scripts(&o, &[ok, "hang\n", "hang\n", ok, "hang\n", ok]);
        let out = o.check(&batch, None).expect("check");
        assert_eq!(out.len(), 3, "{out:?}");
        let crashes = o.crashes();
        assert_eq!(crashes.len(), 3);
        assert!(
            crashes.iter().all(|(body, _)| body == "hang\n"),
            "{crashes:?}"
        );
    }

    /// A probe is an answer only from a run that checked the script to its end. A report that
    /// a failed or a killed run printed first is none, and the reason is kept.
    #[cfg(unix)]
    #[test]
    fn a_probe_takes_no_answer_from_a_run_that_did_not_end_well() {
        let report = r#"echo '{"comments":[]}'"#;
        for (then, allowance, why) in [
            ("exit 1", AMPLE, None),
            ("exit 2", AMPLE, Some("exit 2: ")),
            ("kill -9 $$", AMPLE, Some("killed by a signal: ")),
            ("exec sleep 300", SHORT, Some("no answer within 100ms: ")),
        ] {
            let dir = Scratch::new("probe");
            let o = fake_oracle(dir.path(), &format!("{report}; {then}")).with_allowance(allowance);
            let answer = o.probe("-", "true\n", None);
            assert_eq!(answer.is_some(), why.is_none(), "{then}");
            let recorded = o.take_unanswered_probe();
            assert_eq!(
                recorded
                    .as_deref()
                    .map(|recorded| recorded.starts_with(why.unwrap_or("-"))),
                why.map(|_| true),
                "{then}: {recorded:?}"
            );
        }
    }

    #[test]
    fn the_allowance_grows_with_the_scripts_in_a_run() {
        assert_eq!(
            Allowance::DEFAULT.for_scripts(1, 0),
            Duration::from_secs(62)
        );
        assert_eq!(
            Allowance::DEFAULT.for_scripts(BATCH, 0),
            Duration::from_secs(460)
        );
    }

    /// A deviation class asks ShellCheck about a variant of ble.sh's `keymap.vi.sh`, 289,940
    /// bytes. That takes it 15 seconds on an idle machine. Under load it passed the 62 seconds
    /// that any one script had.
    #[test]
    fn the_allowance_grows_with_the_size_of_the_scripts() {
        let allowance = Allowance::DEFAULT;
        assert_eq!(allowance.for_scripts(1, 1023), Duration::from_secs(62));
        assert_eq!(
            allowance.for_scripts(1, 289_940),
            Duration::from_millis(62_000 + 283 * 500)
        );
        assert_eq!(
            allowance.for_scripts(BATCH, 1 << 20),
            Duration::from_secs(460 + 512)
        );
        assert!(
            allowance.for_scripts(usize::MAX, usize::MAX)
                >= Duration::from_secs(u64::from(u32::MAX))
        );
    }

    #[test]
    fn without_a_cabal_file_the_pin_supplies_the_version() {
        let Some(o) = oracle() else { return };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let banner = verify(&o, &root.to_string_lossy(), false).unwrap();
        assert!(banner.starts_with("oracle: "), "{banner}");
    }

    #[cfg(unix)]
    #[test]
    fn an_oracle_of_another_version_is_named_as_such() {
        let dir = Scratch::new("describe");
        let pinned = pinned_version().expect("the pin");
        let line = describe(&fake_oracle(dir.path(), "true"));
        assert!(line.starts_with("oracle: "), "{line}");
        assert!(line.contains(&format!(" version {pinned}, fingerprint ")));
        assert!(!line.contains("not the pinned"), "{line}");
        let line = describe(&fake_oracle_of(dir.path(), "0.9.0", "true"));
        assert!(line.contains(" version 0.9.0, fingerprint "), "{line}");
        let note = format!(" -- not the pinned ShellCheck {pinned}");
        assert!(line.ends_with(&note), "{line}");
        std::fs::write(dir.path().join("mute"), "").expect("write oracle");
        let mute = Oracle::new(&dir.path().join("mute").to_string_lossy()).expect("oracle");
        assert!(
            describe(&mute).starts_with("oracle: running "),
            "{}",
            describe(&mute)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_mismatch_names_the_file_that_holds_the_version() {
        let dir = Scratch::new("verify-source");
        let pinned = pinned_version().expect("the pin");
        let old = fake_oracle_of(dir.path(), "0.9.0", "true");
        // The compiled-in pin, for a mode that runs in any directory.
        let refused = verify_pinned(&old, false).expect_err("another version");
        let said = format!("oracle is version 0.9.0, but tools/oracle.json says {pinned}.");
        assert!(refused.starts_with(&said), "{refused}");
        let note = format!(" -- MISMATCH: tools/oracle.json says {pinned}");
        let allowed = verify_pinned(&old, true).expect("allowed");
        assert!(allowed.ends_with(&note), "{allowed}");
        // This repository has no cabal file, so the pin file is the one that was read.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let refused = verify(&old, &root.to_string_lossy(), false).expect_err("another version");
        let file = root.join("tools/oracle.json");
        let said = format!("but {} says {pinned}.", file.display());
        assert!(refused.contains(&said), "{refused}");
        // A checkout of the upstream sources has one, and it wins.
        let cabal = dir.path().join("ShellCheck.cabal");
        std::fs::write(&cabal, "Name: ShellCheck\nVersion: 0.8.0\n").expect("write the file");
        let refused = verify(&old, &dir.path().to_string_lossy(), false).expect_err("another");
        let said = format!("but {} says 0.8.0.", cabal.display());
        assert!(refused.contains(&said), "{refused}");
        let same = fake_oracle(dir.path(), "true");
        let banner = verify_pinned(&same, false).expect("the pinned version");
        assert!(!banner.contains("MISMATCH"), "{banner}");
    }

    /// The published `rshellcheck` package cannot reach `tools/oracle.json`, so
    /// it builds its banner from a copy that a pin move has to update too.
    #[test]
    fn the_cli_copy_of_the_pin_matches_tools_oracle_json() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |path: &str| -> rshellcheck::oracle::UpstreamPin {
            let text = std::fs::read_to_string(root.join(path)).unwrap();
            serde_json::from_str(&text).unwrap()
        };
        assert_eq!(
            read("crates/rshellcheck/upstream.json"),
            read("tools/oracle.json"),
            "copy the pin in tools/oracle.json to crates/rshellcheck/upstream.json"
        );
    }
}
