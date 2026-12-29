//! The validity matrix: each diagnostic's reproducer and its fix run in real
//! shells, one container per shell and version. See `docs/validity.md`.

mod affected;
pub mod docker;
pub mod matrix;
pub mod outcomes;
mod pin;
mod rules;
mod run;
pub mod sources;
pub mod spec;

use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;

use clap::ValueEnum;

pub const SOURCES: &str = "validity/sources.toml";
pub const MATRIX: &str = "validity/matrix.toml";
pub const SPECS: &str = "validity/specs";
pub const OUTCOMES: &str = "validity/outcomes.toml";
pub const REPORT: &str = "validity/REPORT.md";
pub const RULES: &str = "crates/rshellcheck-core/src/shells/recorded_outcomes.rs";
pub const DOCKERFILES: &str = "docker/shells";
pub const REGISTRY: &str = "ghcr.io/kjanat/shellcheck-rs";
pub const SOURCE_URL: &str = "https://github.com/kjanat/shellcheck-rs";

/// Which part of the matrix to run.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum Step {
    /// Run every spec in every cell and compare with the recorded outcomes.
    #[default]
    Run,
    /// Resolve `sources.toml` into `matrix.toml`.
    Pin,
    /// Build the cell images, and push them with `--push`.
    Build,
    /// Print the cell ids as a JSON array.
    Cells,
    /// Print the ids of the cells whose image must be built as a JSON array.
    Affected,
    /// Write the added dialects' outcomes to `recorded_outcomes.rs`.
    Rules,
}

/// The options under the "Validity" heading.
#[derive(clap::Args)]
pub struct ValidityArgs {
    /// Rewrite `outcomes.toml` and `REPORT.md` with this run's results.
    #[arg(long, help_heading = "Validity")]
    pub record: bool,

    /// Push built images and record their digests (build only).
    #[arg(long, help_heading = "Validity")]
    pub push: bool,

    /// Re-resolve git tags and base image digests instead of keeping the
    /// recorded ones (pin only).
    #[arg(long, help_heading = "Validity")]
    pub refresh: bool,

    /// Only these cells, as `shell` or `shell:version`. Repeatable.
    #[arg(long, help_heading = "Validity")]
    pub cell: Vec<String>,

    /// The commit to compare for changed build inputs (affected only).
    /// Without it, the cells without a pushed image are affected. An edit of a
    /// Dockerfile counts once it is committed.
    #[arg(long, value_name = "COMMIT", help_heading = "Validity")]
    pub base: Option<String>,

    /// Only these diagnostic codes. Repeatable.
    #[arg(long, help_heading = "Validity")]
    pub code: Vec<i64>,
}

/// A TOML file that this tool writes. It is empty until the first run.
fn read_generated<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// How long to wait before each new try after a download of the formatter failed.
const DOWNLOAD_WAITS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// `text` as the formatter of this repository writes it to `path`.
pub fn formatted(path: &Path, text: &str) -> Result<String, String> {
    let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(format!("{}: no file name", path.display()));
    };
    let mut command = Command::new("npx");
    command
        .args(["--yes", "@kjanat/fmt", "--stdin"])
        .arg(name)
        .current_dir(dir);
    formatted_by(&mut command, text, &DOWNLOAD_WAITS)
        .map_err(|e| format!("npx @kjanat/fmt {}: {e}", path.display()))
}

/// The formatter downloads its settings, schemas and plugins. A server that has a problem for a
/// moment says nothing about `text`, so only that failure gets another try.
fn formatted_by(formatter: &mut Command, text: &str, waits: &[Duration]) -> Result<String, String> {
    let mut waits = waits.iter();
    loop {
        let failure = match filtered(formatter, text) {
            Err(failure) if failure.contains("Error downloading ") => failure,
            done => return done,
        };
        let Some(wait) = waits.next() else {
            return Err(failure);
        };
        eprintln!("conformance: {}; trying again", failure.trim_end());
        std::thread::sleep(*wait);
    }
}

fn filtered(command: &mut Command, text: &str) -> Result<String, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let (written, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(text.as_bytes()));
        let output = child.wait_with_output();
        (writer.join(), output)
    });
    let output = output.map_err(|e| e.to_string())?;
    // One that fails can leave its input unread. Its own message says more than the broken pipe.
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    written
        .map_err(|_| "stdin writer panicked".to_string())?
        .map_err(|e| e.to_string())?;
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

pub fn run(step: Step, args: &ValidityArgs) -> Result<bool, String> {
    match step {
        Step::Pin => pin::run(args.refresh, &args.cell).map(|()| true),
        Step::Build => docker::build_all(args).map(|()| true),
        Step::Cells => {
            let matrix = matrix::load()?;
            let ids: Vec<String> = matrix.cells(&args.cell).map(matrix::Cell::id).collect();
            println!(
                "{}",
                serde_json::to_string(&ids).map_err(|e| e.to_string())?
            );
            Ok(true)
        }
        Step::Affected => {
            let ids = affected::affected(args.base.as_deref(), Path::new("."))?;
            println!(
                "{}",
                serde_json::to_string(&ids).map_err(|e| e.to_string())?
            );
            Ok(true)
        }
        Step::Run => run::run(args),
        Step::Rules => rules::run().map(|()| true),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    /// A formatter that writes a line to `tries` each time and then does what `then` says.
    fn formatter(tries: &Path, then: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .args(["-c", &format!("echo x >>\"$0\"; {then}")])
            .arg(tries);
        command
    }

    fn after(name: &str, then: &str, waits: usize) -> (Result<String, String>, usize) {
        let tries = std::env::temp_dir().join(format!("validity-{name}-{}", std::process::id()));
        let waits = vec![Duration::ZERO; waits];
        // More than a pipe holds, so that one that fails early leaves input unread.
        let text = "a = 1\n".repeat(50_000);
        let result = formatted_by(&mut formatter(&tries, then), &text, &waits);
        if let Ok(result) = &result {
            assert_eq!(*result, text);
        }
        let lines = std::fs::read_to_string(&tries).expect("it ran");
        std::fs::remove_file(&tries).expect("remove the file");
        (result, lines.lines().count())
    }

    const DOWNLOAD: &str = "Error downloading https://example.com - Error: http status: 503";

    #[test]
    fn a_failed_download_of_the_formatter_is_tried_again() {
        let third = format!(
            "if [ \"$(wc -l <\"$0\")\" -lt 3 ]; then echo '{DOWNLOAD}' >&2; exit 12; fi; cat"
        );
        let (result, tries) = after("again", &third, 3);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(tries, 3);
    }

    #[test]
    fn a_download_that_keeps_failing_is_the_error() {
        let (result, tries) = after("failing", &format!("echo '{DOWNLOAD}' >&2; exit 12"), 2);
        assert_eq!(result, Err(format!("{DOWNLOAD}\n")));
        assert_eq!(tries, 3);
    }

    #[test]
    fn another_failure_of_the_formatter_is_not_tried_again() {
        let (result, tries) = after("refused", "echo 'expected a value' >&2; exit 14", 3);
        assert_eq!(result, Err("expected a value\n".to_string()));
        assert_eq!(tries, 1);
    }
}
