//! Command-line option parsing for the ShellCheck CLI.
//!
//! This mirrors the Haskell `shellcheck.hs` driver (`options`/`parseArguments`/
//! `parseOption`/`statusToCode`) closely enough to reproduce its user-visible
//! behaviour: the same recognised option set, the same `getOpt Permute`
//! semantics (options and files may be interleaved, short options may be
//! clustered/glued, long options accept `--opt=val` or `--opt val`), and the
//! same exit statuses.
//!
//! Exit statuses (Haskell `statusToCode`):
//!   * 0 = no problems / informational exit (`--version`, `--help`, ...)
//!   * 1 = problems found (decided by the caller after running the analysis)
//!   * 2 = runtime/IO error (decided by the caller)
//!   * 3 = `SyntaxFailure`  (getOpt/usage error: unknown flag, missing argument,
//!     bad number, bad boolean)
//!   * 4 = `SupportFailure` (unknown format / shell / severity / color value)
//!
//! One deliberate difference: an argument that starts with `-` and does not
//! read as valid options is a filename when a file by that name exists.
//! `getOpt` rejects it (exit 3); [POSIX Utility Syntax Guideline 14] only asks
//! that arguments identifiable as options be treated as options.
//!
//! [POSIX Utility Syntax Guideline 14]: https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/V1_chap12.html#tag_12_02
//!
//! The parser returns an [`Outcome`]; the binary is responsible for printing to
//! stderr/stdout and exiting. Its only IO is reading `--files-from` lists and
//! the existence check the caller passes in.

use std::ffi::OsString;
use std::fmt::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use rshellcheck_core::data::SUPPORTED_SHELL_DIALECTS;
use rshellcheck_core::interface::{CheckSpec, ColorOption, Severity, Shell};
use rshellcheck_core::parser::read_extended_analysis_value;
use rshellcheck_core::{Dialect, optional_checks};

#[cfg(feature = "completions")]
use crate::completions;
pub use crate::option_table::SUPPORTED_FORMATS;
use crate::option_table::{ArgKind, COLORS, OPTS, OptDef, SEVERITIES};

/// What the caller should do after parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Parsing succeeded; run the analysis with this configuration. Boxed: it
    /// dwarfs the other variants, which are a string at most.
    Run(Box<RunConfig>),
    /// Print the version banner to stdout and exit 0.
    PrintVersion,
    /// Print the usage summary to stdout and exit 0.
    PrintHelp,
    /// Print the (currently empty) optional-check listing to stdout and exit 0.
    ListOptional,
    /// Print the completion script for this shell, or for the detected one
    /// when `None`, to stdout and exit 0.
    #[cfg(feature = "completions")]
    Completions(Option<completions::Shell>),
    /// Print `message` to stderr and exit with `code` (3 or 4).
    Error {
        /// What to print.
        message: String,
        /// The exit status.
        code: u8,
    },
}

/// Options resulting from a successful CLI argument parse.
///
/// Holds the format, input targets, and a `CheckSpec` template that the caller
/// clones per input file when setting `filename` and `script`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConfig {
    /// The `-f`/`--format` name, `tty` by default.
    pub format: String,
    /// Input file paths, or `"-"` for stdin.
    pub inputs: Vec<PathBuf>,
    /// The `CheckSpec` every input starts from.
    pub spec_template: CheckSpec,
    /// The `-s`/`--shell` dialect every input is checked as.
    pub dialect: Option<Dialect>,
    /// Resolved color setting from `-C`/`--color` (defaults to `auto`), used by tty and diff output.
    pub color: ColorOption,
    /// Max wiki link count from `-W`/`--wiki-link-count` (defaults to 3), used by tty wiki summary.
    pub wiki_link_count: usize,
    /// Maximum file-analysis workers (default: available CPUs, capped at 4).
    pub jobs: usize,
    /// Explicit config path from `--rcfile <path>`. When `None`, standard `.shellcheckrc` discovery applies.
    pub rcfile: Option<String>,
    /// Search directories for sourced files from `-P`/`--source-path` in flag order. `SCRIPTDIR` expands to target script directory.
    pub source_paths: Vec<String>,
    /// Allows reading sourced files not included in `inputs` (`-x`/`--external-sources`).
    pub external_sources: bool,
}

fn find_short(c: char) -> Option<&'static OptDef> {
    OPTS.iter().find(|o| o.short == Some(c))
}

impl OptDef {
    /// `fmtShort`: the letter with its argument placeholder.
    fn short_form(&self) -> String {
        self.short.map_or_else(String::new, |c| match self.kind {
            ArgKind::None => format!("-{c}"),
            ArgKind::Required => format!("-{c} {}", self.arg),
            ArgKind::Optional => format!("-{c}[{}]", self.arg),
        })
    }

    /// `fmtLong`: the long name with its argument placeholder.
    fn long_form(&self) -> String {
        match self.kind {
            ArgKind::None => format!("--{}", self.long),
            ArgKind::Required => format!("--{}={}", self.long, self.arg),
            ArgKind::Optional => format!("--{}[={}]", self.long, self.arg),
        }
    }
}

/// `usageInfo`'s table: the short and long forms, each column padded to its
/// widest entry, then the help text.
fn usage_table<'a>(opts: impl Iterator<Item = &'a OptDef> + Clone) -> String {
    let short_w = opts
        .clone()
        .map(|o| o.short_form().len())
        .max()
        .unwrap_or(0);
    let long_w = opts.clone().map(|o| o.long_form().len()).max().unwrap_or(0);
    let mut s = String::new();
    for o in opts {
        let _ = writeln!(
            s,
            "  {:<short_w$}  {:<long_w$}  {}",
            o.short_form(),
            o.long_form(),
            o.help
        );
    }
    s
}

/// The usage summary (`getUsageInfo`).
#[must_use]
pub fn usage() -> String {
    format!(
        "Usage: rshellcheck [OPTIONS...] FILES...\n{}",
        usage_table(OPTS.iter())
    )
}

/// Renders the `--list-optional` catalog matching upstream `printOptional`.
///
/// Outputs six `key: value` lines (`name`, `id`, `wiki`, `desc`, `example`, `fix`) per check,
/// separated by blank lines (`newLinesBetween`), including a trailing blank line.
#[must_use]
pub fn list_optional_text() -> String {
    let mut s = String::new();
    for check in optional_checks() {
        let ids = check
            .codes
            .iter()
            .map(|code| format!("SC{code}"))
            .collect::<Vec<_>>()
            .join(", ");
        let wiki = check
            .codes
            .iter()
            .map(|code| format!("{}SC{code}", crate::formatter::tty::WIKI_LINK))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            s,
            "name:    {}\nid:      {}\nwiki:    {}\ndesc:    {}\nexample: {}\nfix:     {}\n",
            check.name, ids, wiki, check.description, check.example, check.fix
        );
    }
    s
}

/// The version banner (`printVersion`), using the crate version and the
/// upstream ShellCheck pin from `upstream.json`.
///
/// With `links`, each URL is an OSC 8 hyperlink, each name links to its GitHub
/// repository, and each version links to its GitHub release page. Release tags
/// are `rshellcheck-v<version>` here and `v<version>` upstream.
#[must_use]
pub fn version_banner(links: bool) -> String {
    const UPSTREAM_REPOSITORY: &str = "https://github.com/koalaman/shellcheck";
    let link = |text: &str, url: &str| {
        if links {
            format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
        } else {
            text.to_string()
        }
    };
    let url = |url: &str| link(url, url);
    let repository = env!("CARGO_PKG_REPOSITORY");
    let version = env!("CARGO_PKG_VERSION");
    let upstream = env!("RSHELLCHECK_UPSTREAM_VERSION");
    format!(
        "{} - shell script analysis tool\nversion: {}\nlicense: GNU General Public License, version 3\nwebsite: {}\nupstream: {} {} (git {}), {}",
        link("RShellCheck", repository),
        link(
            version,
            &format!("{repository}/releases/tag/rshellcheck-v{version}")
        ),
        url(repository),
        link("ShellCheck", UPSTREAM_REPOSITORY),
        link(
            upstream,
            &format!("{UPSTREAM_REPOSITORY}/releases/tag/v{upstream}")
        ),
        &env!("RSHELLCHECK_UPSTREAM_REVISION")[..12],
        url("https://www.shellcheck.net"),
    )
}

/// A recognised flag with its (optional) argument, in argv order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Flag {
    key: &'static str,
    value: Option<String>,
}

/// One result of `getOpt`'s `getNext` for an option argument.
enum OptResult {
    /// `Opt`: a recognised option.
    Opt(Flag),
    /// `UnreqOpt`: an option nothing declares, as written.
    Unrecognized(String),
    /// `OptErr`: an ambiguous long option, or a missing or unwanted argument.
    Error(String),
}

/// Phase 1: `getOpt Permute`. Returns the flags, the files, and the error
/// messages, each ending in a newline: the argument errors first, then the
/// unrecognized options, as `getOpt` orders them.
///
/// An argument that does not read as valid options is a filename when
/// `exists` says so, and otherwise keeps `getOpt`'s errors.
fn tokenize(
    argv: &[OsString],
    exists: &dyn Fn(&Path) -> bool,
) -> (Vec<Flag>, Vec<PathBuf>, Vec<String>) {
    let mut flags: Vec<Flag> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut unrecognized: Vec<String> = Vec::new();
    let mut rest = argv.iter();
    while let Some(native_arg) = rest.next() {
        let arg = native_arg.to_string_lossy();
        if arg == "--" {
            files.extend(rest.by_ref().map(PathBuf::from));
            continue;
        }
        if arg == "-" || !arg.starts_with('-') {
            files.push(PathBuf::from(native_arg));
            continue;
        }
        let mut ahead = rest.clone();
        let results = get_next(&arg, &mut ahead);
        if !results.iter().all(is_valid_opt) && exists(Path::new(native_arg)) {
            files.push(PathBuf::from(native_arg));
            continue;
        }
        rest = ahead;
        for result in results {
            match result {
                OptResult::Opt(flag) => flags.push(flag),
                OptResult::Unrecognized(u) => {
                    unrecognized.push(format!("unrecognized option `{u}'\n"));
                }
                OptResult::Error(e) => errors.push(e),
            }
        }
    }
    errors.extend(unrecognized);
    (flags, files, errors)
}

/// `getNext` for an argument that starts with `-` and is neither `-` nor
/// `--`. A short cluster yields one result per option, and an unrecognized
/// letter does not stop the rest of the cluster.
fn get_next(arg: &str, rest: &mut std::slice::Iter<'_, OsString>) -> Vec<OptResult> {
    if let Some(long) = arg.strip_prefix("--") {
        return vec![long_opt(long, rest)];
    }
    let mut out = Vec::new();
    let mut chars = arg[1..].chars();
    while let Some(c) = chars.next() {
        let tail = chars.as_str().to_string();
        let Some(def) = find_short(c) else {
            out.push(OptResult::Unrecognized(format!("-{c}")));
            continue;
        };
        let value = match def.kind {
            ArgKind::None => {
                out.push(OptResult::Opt(Flag {
                    key: def.key,
                    value: None,
                }));
                continue;
            }
            ArgKind::Required if tail.is_empty() => {
                let Some(v) = rest.next() else {
                    out.push(OptResult::Error(format!(
                        "option `-{c}' requires an argument {}\n",
                        def.arg
                    )));
                    return out;
                };
                Some(v.to_string_lossy().into_owned())
            }
            ArgKind::Required => Some(tail),
            ArgKind::Optional => (!tail.is_empty()).then_some(tail),
        };
        out.push(OptResult::Opt(Flag {
            key: def.key,
            value,
        }));
        return out;
    }
    out
}

/// `longOpt`: an exact name wins, otherwise any option whose name starts with
/// the one given; more than one candidate is ambiguous.
fn long_opt(long: &str, rest: &mut std::slice::Iter<'_, OsString>) -> OptResult {
    let (name, inline) = match long.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (long, None),
    };
    let exact: Vec<&OptDef> = OPTS.iter().filter(|o| o.long == name).collect();
    let candidates = if exact.is_empty() {
        OPTS.iter().filter(|o| o.long.starts_with(name)).collect()
    } else {
        exact
    };
    let def = match candidates.as_slice() {
        [] => return OptResult::Unrecognized(format!("--{long}")),
        [def] => def,
        many => {
            return OptResult::Error(format!(
                "option `--{name}' is ambiguous; could be one of:\n{}",
                usage_table(many.iter().copied())
            ));
        }
    };
    let value = match (def.kind, inline) {
        (ArgKind::None, None) => None,
        (ArgKind::None, Some(_)) => {
            return OptResult::Error(format!("option `--{name}' doesn't allow an argument\n"));
        }
        (ArgKind::Required | ArgKind::Optional, Some(v)) => Some(v.to_string()),
        (ArgKind::Required, None) => match rest.next() {
            Some(v) => Some(v.to_string_lossy().into_owned()),
            None => {
                return OptResult::Error(format!(
                    "option `--{name}' requires an argument {}\n",
                    def.arg
                ));
            }
        },
        (ArgKind::Optional, None) => separate_shell(def, rest),
    };
    OptResult::Opt(Flag {
        key: def.key,
        value,
    })
}

/// The word after a bare `--completions` when it names a shell, consumed.
/// Every other optional value attaches with `=`, as in `getOpt`.
#[cfg(feature = "completions")]
fn separate_shell(def: &OptDef, rest: &mut std::slice::Iter<'_, OsString>) -> Option<String> {
    if def.key != "completions" {
        return None;
    }
    let next = rest.clone().next()?.to_str()?;
    if next.starts_with('-') {
        return None;
    }
    completions::from_name(next)?;
    rest.next();
    Some(next.to_string())
}

#[cfg(not(feature = "completions"))]
const fn separate_shell(_: &OptDef, _: &mut std::slice::Iter<'_, OsString>) -> Option<String> {
    None
}

/// A recognised option with a value that the option accepts. `parseOption`
/// and the format lookup decide.
fn is_valid_opt(result: &OptResult) -> bool {
    let OptResult::Opt(flag) = result else {
        return false;
    };
    match flag.key {
        "format" => flag
            .value
            .as_deref()
            .is_some_and(|f| SUPPORTED_FORMATS.contains(&f)),
        _ => !matches!(
            parse_option(flag, &mut Folded::new()),
            ControlFlow::Break(Outcome::Error { .. })
        ),
    }
}

/// Split a comma-separated list, dropping empty entries (Haskell
/// `filter (not . null) $ split ','`).
fn split_nonempty(s: &str) -> Vec<String> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(std::string::ToString::to_string)
        .collect()
}

/// `parseNum`: strip an optional leading `SC`, require all digits.
fn parse_num(s: &str) -> Result<i64, String> {
    let digits = s.strip_prefix("SC").unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid number: {s}"));
    }
    digits
        .parse::<i64>()
        .map_err(|_| format!("Invalid number: {s}"))
}

/// The codes of an `--include`/`--exclude` list; a bad one is a
/// `SyntaxFailure` (exit 3).
fn parse_codes(value: Option<&str>) -> ControlFlow<Outcome, Vec<i64>> {
    let mut codes = Vec::new();
    for c in split_nonempty(value.unwrap_or("")) {
        match parse_num(&c) {
            Ok(n) => codes.push(n),
            Err(message) => return ControlFlow::Break(Outcome::Error { message, code: 3 }),
        }
    }
    ControlFlow::Continue(codes)
}

/// `shellForExecutable` (ShellCheck.Data): maps interpreter names, including
/// the established aliases, to one of upstream's five shells.
#[must_use]
pub fn parse_shell(s: &str) -> Option<Shell> {
    Some(match s {
        "sh" => Shell::Sh,
        "bash" | "bats" => Shell::Bash,
        "busybox" | "busybox sh" | "busybox ash" => Shell::BusyboxSh,
        "dash" | "ash" => Shell::Dash,
        "ksh" | "ksh88" | "ksh93" | "oksh" => Shell::Ksh,
        _ => return None,
    })
}

/// Resolves a dialect name or executable alias such as `ksh93`.
/// Use [`parse_shell_flag`] for the CLI’s `--shell` option.
#[must_use]
pub fn parse_dialect(s: &str) -> Option<Dialect> {
    Dialect::from_name(s)
}

/// `Flag "enable"`: the non-empty names in a comma-separated list, each
/// `all` or an optional check.
fn enabled_checks(value: &str) -> Result<Vec<String>, Outcome> {
    let checks = split_nonempty(value);
    let unknown: Vec<&str> = checks
        .iter()
        .map(String::as_str)
        .filter(|name| *name != "all" && !optional_checks().iter().any(|check| check.name == *name))
        .collect();
    if unknown.is_empty() {
        return Ok(checks);
    }
    Err(Outcome::Error {
        message: format!(
            "Unrecognized optional checks: {}\nSupported checks: see `shellcheck --list-optional` (or 'all')",
            unknown.join(", ")
        ),
        code: 4,
    })
}

/// `Flag "shell"`: a name in `supportedShellDialects`, or the name of a
/// dialect the port adds. Executable aliases such as `ksh93` or `ash` are
/// rejected, as upstream does.
#[must_use]
pub fn parse_shell_flag(s: &str) -> Option<Dialect> {
    let dialect = Dialect::from_name(s)?;
    (SUPPORTED_SHELL_DIALECTS.contains(&s) || (dialect.is_added() && dialect.name() == s))
        .then_some(dialect)
}

fn parse_severity(s: &str) -> Option<Severity> {
    Some(match s {
        "error" => Severity::ErrorC,
        "warning" => Severity::WarningC,
        "info" => Severity::InfoC,
        "style" => Severity::StyleC,
        _ => return None,
    })
}

/// The options folded so far, flag by flag.
struct Folded {
    spec: CheckSpec,
    dialect: Option<Dialect>,
    format: Option<String>,
    color: ColorOption,
    wiki_link_count: usize,
    jobs: usize,
    rcfile: Option<String>,
    source_paths: Vec<String>,
    external_sources: bool,
}

impl Folded {
    const fn check_as(&mut self, dialect: Dialect) {
        self.spec.shell_type_override = Some(dialect.floor());
        self.dialect = Some(dialect);
    }

    fn new() -> Self {
        Self {
            spec: CheckSpec::default(),
            dialect: None,
            format: None,
            color: ColorOption::ColorAuto,
            wiki_link_count: 3,
            jobs: std::thread::available_parallelism()
                .map_or(1, std::num::NonZeroUsize::get)
                .min(4),
            rcfile: None,
            source_paths: Vec::new(),
            external_sources: false,
        }
    }
}

fn parse_worker_count(value: &str) -> ControlFlow<Outcome, usize> {
    match value.parse::<usize>() {
        Ok(n) if n > 0 => ControlFlow::Continue(n),
        _ => ControlFlow::Break(Outcome::Error {
            message: format!("Invalid worker count, expected a positive integer: {value}"),
            code: 3,
        }),
    }
}

/// The script `--completions` asks for; without a value the caller detects
/// the shell, and an unknown shell is a `SupportFailure` (exit 4).
#[cfg(feature = "completions")]
fn completions_outcome(flag: &Flag) -> Outcome {
    let Some(value) = flag.value.as_deref() else {
        return Outcome::Completions(None);
    };
    completions::from_name(value).map_or_else(
        || {
            support_error(
                "completions",
                &completions::Shell::ALL.map(completions::Shell::name),
            )
        },
        |shell| Outcome::Completions(Some(shell)),
    )
}

/// `parseOption` for one flag. `Break` ends the parse with that outcome.
fn parse_option(flag: &Flag, o: &mut Folded) -> ControlFlow<Outcome> {
    match flag.key {
        // Immediate informational exits (exit 0).
        "version" => return ControlFlow::Break(Outcome::PrintVersion),
        "help" => return ControlFlow::Break(Outcome::PrintHelp),
        "list-optional" => return ControlFlow::Break(Outcome::ListOptional),
        #[cfg(feature = "completions")]
        "completions" => return ControlFlow::Break(completions_outcome(flag)),

        // Wired into CheckSpec (effective in the analysis core).
        "shell" => {
            let v = flag.value.as_deref().unwrap_or("");
            match parse_shell_flag(v) {
                Some(dialect) => o.check_as(dialect),
                None => {
                    return ControlFlow::Break(Outcome::Error {
                        message: format!("Unknown shell: {v}"),
                        code: 4,
                    });
                }
            }
        }
        "severity" => {
            let Some(sev) = parse_severity(flag.value.as_deref().unwrap_or("")) else {
                return ControlFlow::Break(support_error("severity", &SEVERITIES));
            };
            o.spec.min_severity = sev;
        }
        "include" => {
            let mut new = parse_codes(flag.value.as_deref())?;
            // csIncludedWarnings = if null new then old else Just new <> old
            if !new.is_empty() {
                if let Some(old) = &mut o.spec.included_warnings {
                    new.append(old);
                }
                o.spec.included_warnings = Some(new);
            }
        }
        "exclude" => {
            let mut new = parse_codes(flag.value.as_deref())?;
            // csExcludedWarnings = new ++ old
            new.extend(std::mem::take(&mut o.spec.excluded_warnings));
            o.spec.excluded_warnings = new;
        }
        "enable" => match enabled_checks(flag.value.as_deref().unwrap_or("")) {
            Ok(checks) => o.spec.optional_checks.extend(checks),
            Err(error) => return ControlFlow::Break(error),
        },
        "norc" => o.spec.ignore_rc = true,

        // Accepted and set on the spec, effective where the core supports it.
        "sourced" => o.spec.check_sourced = true,
        "extended-analysis" => {
            let v = flag.value.as_deref().unwrap_or("");
            // `parseExtendedAnalysis`: the legacy values `true` and `false`,
            // and the new values `full`, `local` and `none`.
            let Some(mode) = read_extended_analysis_value(v) else {
                return ControlFlow::Break(Outcome::Error {
                    message: format!(
                        "Invalid extended-analysis value, expected full/local/none (or historical true=full, false=none): {v}"
                    ),
                    code: 3,
                });
            };
            o.spec.extended_analysis = Some(mode);
        }

        // Validated but not yet effective in the core.
        "color" => {
            // Default value when no argument is given is "always" (matches
            // the Haskell OptArg default), then validated.
            o.color = match flag.value.as_deref().unwrap_or("always") {
                "auto" => ColorOption::ColorAuto,
                "always" => ColorOption::ColorAlways,
                "never" => ColorOption::ColorNever,
                _ => {
                    return ControlFlow::Break(support_error("color", &COLORS));
                }
            };
        }
        "jobs" => o.jobs = parse_worker_count(flag.value.as_deref().unwrap_or(""))?,
        "wiki-link-count" => {
            // Parsed as a number; invalid -> SyntaxFailure (exit 3).
            match parse_num(flag.value.as_deref().unwrap_or("")) {
                Ok(n) => o.wiki_link_count = usize::try_from(n).unwrap_or(usize::MAX),
                Err(message) => return ControlFlow::Break(Outcome::Error { message, code: 3 }),
            }
        }

        // -P/--source-path: `sourcePaths = sourcePaths options ++ paths`,
        // where each flag's value is one search path (`splitSearchPath`).
        "source-path" => {
            o.source_paths
                .extend(split_search_path(flag.value.as_deref().unwrap_or("")));
        }
        // -x/--external-sources: allow 'source' outside of FILES.
        "externals" => o.external_sources = true,
        // --rcfile: captured here; resolved per input in the driver.
        // A later flag overwrites an earlier one (last-wins, matching the
        // Haskell fold `options { rcfile = Just str }`).
        "rcfile" => o.rcfile.clone_from(&flag.value),
        // --files-from: handled by `files_from` (expands into the input list).
        "files-from" => {}

        // --format: validated after the fold (handled specially, like Haskell).
        // getOption returns the FIRST matching flag, so `-f json -f tty`
        // keeps json. Only set when not already set.
        "format" => {
            if o.format.is_none() {
                o.format.clone_from(&flag.value);
            }
        }

        other => {
            // Should be unreachable: every OPTS key is handled above.
            return ControlFlow::Break(Outcome::Error {
                message: format!("Internal error for --{other}. Please file a bug :("),
                code: 3,
            });
        }
    }
    ControlFlow::Continue(())
}

/// The inputs every `--files-from` lists, in flag order: one path per line,
/// '#' comments and blanks skipped.
fn files_from(flags: &[Flag]) -> Result<Vec<String>, Outcome> {
    let mut inputs: Vec<String> = Vec::new();
    for flag in flags.iter().filter(|f| f.key == "files-from") {
        let path = flag.value.as_deref().unwrap_or("");
        let contents = if path == "-" {
            use std::io::Read;
            let mut s = String::new();
            if std::io::stdin().read_to_string(&mut s).is_err() {
                return Err(Outcome::Error {
                    message: "Could not read file list from stdin".to_string(),
                    code: 2,
                });
            }
            s
        } else {
            std::fs::read_to_string(path).map_err(|e| Outcome::Error {
                message: format!("Could not read file list: {path}: {e}"),
                code: 2,
            })?
        };
        inputs.extend(
            contents
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(str::to_string),
        );
    }
    Ok(inputs)
}

/// Parses CLI arguments following upstream's two-phase process.
///
/// - **Phase 1 (`parseArguments`)**: Tokenizes flags; exits with code 3 on `getOpt` errors.
/// - **Phase 2 (`process` / `parseOption`)**: Folds flags in order:
///   - Exits 0 immediately for `--version`, `--help`, and `--list-optional`.
///   - Exits 4 on option value validation errors.
///   - Validates format last.
///
/// `exists` says whether a file by a given name exists.
#[must_use]
pub fn parse(argv: &[String], exists: &dyn Fn(&str) -> bool) -> Outcome {
    let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
    parse_os(&argv, &|path| path.to_str().is_some_and(exists))
}

/// Parse native CLI arguments without using their display text as file identity.
///
/// Option names and values are textual; input filenames retain their exact
/// platform representation, including filenames beginning with a dash.
#[must_use]
pub fn parse_os(argv: &[OsString], exists: &dyn Fn(&Path) -> bool) -> Outcome {
    // Phase 1: getOpt-level recognition.
    let (flags, files, errors) = tokenize(argv, exists);
    if !errors.is_empty() {
        return Outcome::Error {
            message: format!("{}\n{}", errors.concat(), usage()),
            code: 3,
        };
    }

    // Phase 2: fold over flags in order.
    let mut o = Folded::new();
    for flag in &flags {
        if let ControlFlow::Break(outcome) = parse_option(flag, &mut o) {
            return outcome;
        }
    }

    let inputs = match files_from(&flags) {
        Ok(inputs) => inputs,
        Err(e) => return e,
    };
    let mut inputs: Vec<PathBuf> = inputs.into_iter().map(PathBuf::from).collect();
    inputs.extend(files);

    // An empty input list with NO --files-from is a usage error (exit 3), NOT
    // an implicit stdin read: the oracle requires one or more filenames or an
    // explicit `-` and prints "No files specified." with the usage summary
    // (shellcheck.hs `parseArguments`). Reading stdin here would turn a common
    // invocation mistake into a hang on an interactive terminal.
    //
    // An explicit but empty --files-from (e.g. `--files-from=/dev/null`) is
    // deliberately permitted: the oracle checks zero files and exits 0. In that
    // case we fall through with an empty input list, which renders nothing.
    if inputs.is_empty() && !flags.iter().any(|f| f.key == "files-from") {
        return Outcome::Error {
            message: format!("No files specified.\n\n{}", usage()),
            code: 3,
        };
    }

    // Validate format last (mirrors `process`: fold, then format lookup).
    let format = o.format.unwrap_or_else(|| "tty".to_string());
    if !SUPPORTED_FORMATS.contains(&format.as_str()) {
        let mut message = format!("Unknown format {format}\nSupported formats:");
        for f in SUPPORTED_FORMATS {
            let _ = write!(message, "\n  {f}");
        }
        return Outcome::Error { message, code: 4 };
    }

    Outcome::Run(Box::new(RunConfig {
        format,
        inputs,
        spec_template: o.spec,
        dialect: o.dialect,
        color: o.color,
        wiki_link_count: o.wiki_link_count,
        jobs: o.jobs,
        rcfile: o.rcfile,
        source_paths: o.source_paths,
        external_sources: o.external_sources,
    }))
}

/// `System.FilePath.splitSearchPath` on POSIX: split on `:`, and an empty entry
/// means the working directory.
fn split_search_path(value: &str) -> Vec<String> {
    value
        .split(':')
        .map(|p| if p.is_empty() { "." } else { p }.to_string())
        .collect()
}

/// Build a `SupportFailure` (exit 4) error mirroring `parseEnum`.
fn support_error(name: &str, valid: &[&str]) -> Outcome {
    Outcome::Error {
        message: format!(
            "Unknown value for --{name}. Valid options are: {}",
            valid.join(", ")
        ),
        code: 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rshellcheck_core::interface::ExtendedAnalysisMode;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(std::string::ToString::to_string).collect()
    }

    /// `parse` in a directory with no files in it.
    fn parse(argv: &[String]) -> Outcome {
        super::parse(argv, &|_| false)
    }

    #[test]
    #[cfg(feature = "completions")]
    fn completions_names_a_shell_or_leaves_it_to_detection() {
        for shell in completions::Shell::ALL {
            for argv in [
                vec!["--completions", shell.name()],
                vec![&*format!("--completions={}", shell.name())],
                vec!["--comp", shell.name()],
            ] {
                assert_eq!(parse(&args(&argv)), Outcome::Completions(Some(shell)));
            }
        }
        assert_eq!(
            parse(&args(&["--completions=/usr/bin/pwsh"])),
            Outcome::Completions(Some(completions::Shell::Powershell))
        );
        for argv in [
            vec!["--completions"],
            vec!["--completions", "script.sh"],
            vec!["--completions", "--", "zsh"],
        ] {
            assert_eq!(parse(&args(&argv)), Outcome::Completions(None), "{argv:?}");
        }
        match parse(&args(&["--completions", "--bogus=/bin/zsh"])) {
            Outcome::Error { message, code } => {
                assert_eq!(code, 3);
                assert!(
                    message.starts_with("unrecognized option `--bogus=/bin/zsh'\n"),
                    "{message}"
                );
            }
            other => panic!("expected an option error, got {other:?}"),
        }
        for value in ["Bash", "sh", ""] {
            assert_eq!(
                parse(&args(&[&*format!("--completions={value}")])),
                Outcome::Error {
                    message: "Unknown value for --completions. Valid options are: bash, zsh, fish, powershell".to_string(),
                    code: 4,
                }
            );
        }
    }

    #[test]
    #[cfg(not(feature = "completions"))]
    fn completions_is_unrecognized_without_the_feature() {
        match parse(&args(&["--completions", "bash"])) {
            Outcome::Error { message, code } => {
                assert_eq!(code, 3);
                assert!(
                    message.starts_with("unrecognized option `--completions'\n"),
                    "{message}"
                );
                assert!(!message.contains("--completions["), "{message}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// `--co` was upstream's abbreviation of `--color`; it now also prefixes
    /// `--completions`.
    #[test]
    #[cfg(feature = "completions")]
    fn co_is_ambiguous_and_col_is_color() {
        match parse(&args(&["--co=never", "script.sh"])) {
            Outcome::Error { message, code } => {
                assert_eq!(code, 3);
                assert!(
                    message.starts_with("option `--co' is ambiguous; could be one of:\n"),
                    "{message}"
                );
                assert!(message.contains("--color[=WHEN]"), "{message}");
                assert!(message.contains("--completions[=SHELL]"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            run(&["--col=never", "script.sh"]).color,
            ColorOption::ColorNever
        );
    }

    #[test]
    #[cfg(feature = "completions")]
    fn every_script_offers_every_option() {
        for shell in completions::Shell::ALL {
            let script = completions::script(shell);
            for def in OPTS {
                let long = match shell {
                    completions::Shell::Fish => format!("-l '{}'", def.long),
                    completions::Shell::Zsh => format!("'--{}:", def.long),
                    completions::Shell::Bash | completions::Shell::Powershell => {
                        format!("'--{}'", def.long)
                    }
                };
                assert!(script.contains(&long), "{}: {long}", shell.name());
                if let Some(short) = def.short {
                    let short = match shell {
                        completions::Shell::Fish => format!("-s '{short}'"),
                        completions::Shell::Zsh => format!("'-{short}:"),
                        completions::Shell::Bash | completions::Shell::Powershell => {
                            format!("'-{short}'")
                        }
                    };
                    assert!(script.contains(&short), "{}: {short}", shell.name());
                }
            }
        }
    }

    #[test]
    fn worker_defaults_and_explicit_overrides() {
        let expected = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(4);
        assert_eq!(run(&["script.sh"]).jobs, expected);
        for flags in [vec!["-j1"], vec!["-j", "1"], vec!["--jobs", "1"]] {
            let mut argv = flags;
            argv.push("script.sh");
            assert_eq!(run(&argv).jobs, 1);
        }
        assert_eq!(run(&["-j8", "script.sh"]).jobs, 8);
    }

    #[test]
    fn an_unknown_dash_argument_is_a_file_only_when_the_file_exists() {
        let names = ["-.sh", "-nope.sh", "--bogus", "-y"];
        let exists = |name: &str| names.contains(&name);
        match super::parse(&args(&names), &exists) {
            Outcome::Run(c) => {
                assert_eq!(c.inputs, names.map(PathBuf::from));
                assert_eq!(c.spec_template.optional_checks, Vec::<String>::new());
            }
            other => panic!("expected Run, got {other:?}"),
        }
        match parse(&args(&["-y"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 3);
                assert!(message.starts_with("unrecognized option `-y'\n\nUsage:"));
            }
            other => panic!("expected Error(3), got {other:?}"),
        }
        assert_eq!(run(&["--", "-h"]).inputs, [PathBuf::from("-h")]);
        assert_eq!(parse(&args(&["-h"])), Outcome::PrintHelp);
    }

    #[test]
    fn a_failing_option_argument_is_a_file_only_when_the_file_exists() {
        let exists = |name: &str| matches!(name, "-fope.sh" | "-ope.sh" | "-xZ" | "-xa");
        match super::parse(&args(&["-fope.sh", "-ope.sh", "-xZ"]), &exists) {
            Outcome::Run(c) => {
                assert_eq!(c.inputs, ["-fope.sh", "-ope.sh", "-xZ"].map(PathBuf::from));
            }
            other => panic!("expected Run, got {other:?}"),
        }
        // Without the files they stay options, with their errors.
        match parse(&args(&["-fope.sh", "x"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 4);
                assert!(message.starts_with("Unknown format ope.sh"));
            }
            other => panic!("expected Error(4), got {other:?}"),
        }
        match parse(&args(&["-xZ", "x"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 3);
                assert!(message.starts_with("unrecognized option `-Z'\n\nUsage:"));
            }
            other => panic!("expected Error(3), got {other:?}"),
        }
        // A valid option stays an option, whatever files exist.
        match super::parse(&args(&["-xa", "f.sh"]), &exists) {
            Outcome::Run(c) => {
                assert!(c.external_sources);
                assert!(c.spec_template.check_sourced);
                assert_eq!(c.inputs, [PathBuf::from("f.sh")]);
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn a_long_option_may_be_abbreviated_to_a_unique_prefix() {
        assert_eq!(parse(&args(&["--vers"])), Outcome::PrintVersion);
        assert_eq!(
            run(&["--exten=false", "-"]).spec_template.extended_analysis,
            Some(ExtendedAnalysisMode::None)
        );
    }

    #[test]
    fn an_ambiguous_prefix_lists_its_candidates() {
        match parse(&args(&["--e", "x"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 3);
                let candidates = "option `--e' is ambiguous; could be one of:\n  \
                    -e CODE1,CODE2..    --exclude=CODE1,CODE2..   Exclude types of warnings\n  \
                    \x20                   --extended-analysis=mode  Perform dataflow analysis: true|local|false (default true; local treats sourced files as boundaries)\n  \
                    -o check1,check2..  --enable=check1,check2..  List of optional checks to enable (or 'all')\n  \
                    -x                  --external-sources        Allow 'source' outside of FILES\n\nUsage:";
                assert!(message.starts_with(candidates), "{message}");
            }
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    #[test]
    fn every_option_error_is_reported_argument_errors_first() {
        match parse(&args(&["-xZ", "--norc=1", "--shell"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 3);
                assert!(
                    message.starts_with(
                        "option `--norc' doesn't allow an argument\n\
                         option `--shell' requires an argument SHELLNAME\n\
                         unrecognized option `-Z'\n\nUsage:"
                    ),
                    "{message}"
                );
            }
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    /// Every optional check upstream lists is implemented and reachable.
    #[test]
    fn list_optional_has_upstream_and_extension_checks() {
        assert_eq!(list_optional_text().matches("name:").count(), 13);
    }

    #[test]
    fn list_optional_includes_ids_and_wiki_links() {
        let text = list_optional_text();
        assert!(text.ends_with("\n\n"));
        let blocks: Vec<_> = text.trim_end_matches('\n').split("\n\n").collect();
        for block in &blocks {
            let keys: Vec<_> = block
                .lines()
                .map(|line| {
                    line.split_once(':')
                        .unwrap_or_else(|| panic!("missing field separator: {line}"))
                        .0
                })
                .collect();
            assert_eq!(keys, ["name", "id", "wiki", "desc", "example", "fix"]);
        }
        let block = |name: &str| {
            *blocks
                .iter()
                .find(|block| block.starts_with(&format!("name:    {name}\n")))
                .unwrap_or_else(|| panic!("missing check: {name}"))
        };
        assert_eq!(
            block("deprecate-which"),
            concat!(
                "name:    deprecate-which\n",
                "id:      SC2230\n",
                "wiki:    https://www.shellcheck.net/wiki/SC2230\n",
                "desc:    Suggest 'command -v' instead of 'which'\n",
                "example: which javac\n",
                "fix:     command -v javac",
            )
        );
        assert_eq!(
            block("avoid-nullary-conditions"),
            concat!(
                "name:    avoid-nullary-conditions\n",
                "id:      SC2243, SC2244\n",
                "wiki:    https://www.shellcheck.net/wiki/SC2243, https://www.shellcheck.net/wiki/SC2244\n",
                "desc:    Suggest explicitly using -n in `[ $var ]`\n",
                "example: [ \"$var\" ] && [ \"$(cmd)\" ]\n",
                "fix:     [ -n \"$var\" ] && [ -n \"$(cmd)\" ]",
            )
        );
        assert!(block("check-set-e-suppressed").contains(concat!(
            "id:      SC2310, SC2311\n",
            "wiki:    https://www.shellcheck.net/wiki/SC2310, https://www.shellcheck.net/wiki/SC2311\n",
        )));
        assert!(
            block("clarify-parse-errors")
                .starts_with("name:    clarify-parse-errors\nid:      \nwiki:    \n")
        );
    }

    fn run(a: &[&str]) -> RunConfig {
        match parse(&args(a)) {
            Outcome::Run(c) => *c,
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn explicit_stdin_tty() {
        let c = run(&["-"]);
        assert_eq!(c.inputs, vec![PathBuf::from("-")]);
        assert_eq!(c.format, "tty");
    }

    #[test]
    fn no_files_is_syntax_error() {
        // No filenames and no explicit `-`: usage error (exit 3), never an
        // implicit stdin read. Matches the oracle's "No files specified."
        match parse(&args(&[])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 3);
                assert!(message.contains("No files specified."));
            }
            other => panic!("expected Error(3), got {other:?}"),
        }
        // Options-only, still no input target: same error.
        match parse(&args(&["-s", "bash"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 3),
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    #[test]
    fn empty_files_from_is_ok_not_error() {
        // An explicit but empty --files-from is permitted and yields an empty
        // input list (the oracle exits 0 having checked nothing), unlike the
        // no-arguments case which is a usage error.
        let c = run(&["--files-from=/dev/null"]);
        assert_eq!(c.inputs, [] as [PathBuf; 0]);
    }

    #[test]
    fn format_first_wins() {
        // getOption returns the first match: `-f json -f tty` keeps json.
        let c = run(&["-f", "json", "-f", "tty", "-"]);
        assert_eq!(c.format, "json");
    }

    #[test]
    fn version_exits_zero() {
        assert_eq!(parse(&args(&["-V"])), Outcome::PrintVersion);
        assert_eq!(parse(&args(&["--version"])), Outcome::PrintVersion);
    }

    #[test]
    fn version_banner_names_the_port_and_the_upstream_pin() -> Result<(), Box<dyn std::error::Error>>
    {
        let pin: crate::oracle::UpstreamPin =
            serde_json::from_str(include_str!("../upstream.json"))?;
        let banner = version_banner(false);
        let lines: Vec<&str> = banner.lines().collect();
        assert_eq!(
            lines,
            [
                "RShellCheck - shell script analysis tool".to_string(),
                concat!("version: ", env!("CARGO_PKG_VERSION")).to_string(),
                "license: GNU General Public License, version 3".to_string(),
                "website: https://github.com/kjanat/shellcheck-rs".to_string(),
                format!(
                    "upstream: ShellCheck {} (git {}), https://www.shellcheck.net",
                    pin.version,
                    &pin.revision[..12]
                ),
            ]
        );
        assert_ne!(pin.version, env!("CARGO_PKG_VERSION"));
        Ok(())
    }

    #[test]
    fn version_banner_links_its_urls_on_request() -> Result<(), Box<dyn std::error::Error>> {
        let pin: crate::oracle::UpstreamPin =
            serde_json::from_str(include_str!("../upstream.json"))?;
        let version = env!("CARGO_PKG_VERSION");
        let link = |text: &str, url: &str| format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\");
        let ours = "https://github.com/kjanat/shellcheck-rs";
        let theirs = "https://github.com/koalaman/shellcheck";
        let linked = version_banner(true);
        let lines: Vec<&str> = linked.lines().collect();
        assert_eq!(
            lines,
            [
                format!("{} - shell script analysis tool", link("RShellCheck", ours)),
                format!(
                    "version: {}",
                    link(
                        version,
                        &format!("{ours}/releases/tag/rshellcheck-v{version}")
                    )
                ),
                "license: GNU General Public License, version 3".to_string(),
                format!("website: {}", link(ours, ours)),
                format!(
                    "upstream: {} {} (git {}), {}",
                    link("ShellCheck", theirs),
                    link(
                        &pin.version,
                        &format!("{theirs}/releases/tag/v{}", pin.version)
                    ),
                    &pin.revision[..12],
                    link("https://www.shellcheck.net", "https://www.shellcheck.net")
                ),
            ]
        );
        // Stripping each `ESC ] 8 ; ; <url> ESC \` opener and closer leaves the plain banner.
        let mut plain = String::new();
        let mut rest = linked.as_str();
        while let Some(start) = rest.find("\x1b]8;;") {
            plain.push_str(&rest[..start]);
            let end = rest[start..].find("\x1b\\").ok_or("unterminated OSC 8")?;
            rest = &rest[start + end + 2..];
        }
        plain.push_str(rest);
        assert_eq!(plain, version_banner(false));
        Ok(())
    }

    #[test]
    fn version_wins_over_later_bad_value() {
        // Fold is left-to-right: version exits before shell is validated.
        assert_eq!(
            parse(&args(&["--version", "--shell=zsh"])),
            Outcome::PrintVersion
        );
    }

    #[test]
    fn an_option_error_beats_version() {
        // getOpt recognition (phase 1) runs before the fold, so an option
        // error anywhere is exit 3 even with --version present.
        match parse(&args(&["--version", "--shell"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 3),
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    #[test]
    fn help_exits_zero() {
        assert_eq!(parse(&args(&["--help"])), Outcome::PrintHelp);
    }

    #[test]
    fn shell_help_lists_every_dialect() {
        let shell = OPTS
            .iter()
            .find(|o| o.long == "shell")
            .expect("--shell exists");
        let names: Vec<_> = Dialect::ALL.iter().map(|d| d.name()).collect();
        assert_eq!(
            shell.help,
            format!("Specify dialect ({})", names.join(", "))
        );
    }

    #[test]
    fn unknown_format_is_support_error() {
        // With a valid input target, format is validated last (exit 4).
        match parse(&args(&["--format=bogus", "-"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 4);
                assert!(message.contains("Unknown format bogus"));
                assert!(message.contains("json1"));
            }
            other => panic!("expected Error(4), got {other:?}"),
        }
    }

    #[test]
    fn json1_format_ok() {
        assert_eq!(run(&["--format=json1", "-"]).format, "json1");
        assert_eq!(run(&["-f", "json1", "-"]).format, "json1");
        assert_eq!(run(&["--format", "json1", "-"]).format, "json1");
    }

    #[test]
    fn unknown_shell_is_support_error() {
        for a in [
            vec!["--shell=tcsh"],
            vec!["-s", "tcsh"],
            vec!["--shell", "tcsh"],
        ] {
            match parse(&args(&a)) {
                Outcome::Error { code, message } => {
                    assert_eq!(code, 4, "for {a:?}");
                    assert_eq!(message, "Unknown shell: tcsh", "for {a:?}");
                }
                other => panic!("expected Error(4) for {a:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn added_dialects_are_shells() {
        let c = run(&["--shell", "yash", "-"]);
        assert_eq!(c.dialect, Some(Dialect::Yash));
        let c = run(&["-s", "zsh", "-"]);
        assert_eq!(c.dialect, Some(Dialect::Zsh));
        assert_eq!(c.spec_template.shell_type_override, Some(Shell::Bash));
    }

    #[test]
    fn shell_takes_upstreams_names_and_the_added_dialects_but_no_aliases() {
        for name in SUPPORTED_SHELL_DIALECTS {
            assert!(parse_shell_flag(name).is_some(), "{name}");
        }
        for dialect in Dialect::ALL {
            assert_eq!(parse_shell_flag(dialect.name()), Some(dialect));
        }
        for alias in [
            "ash",
            "bats",
            "ksh88",
            "ksh93",
            "busybox sh",
            "busybox ash",
            "fish",
        ] {
            assert_eq!(parse_shell_flag(alias), None, "{alias}");
            match parse(&args(&["-s", alias, "-"])) {
                Outcome::Error { code, message } => {
                    assert_eq!(code, 4);
                    assert_eq!(message, format!("Unknown shell: {alias}"));
                }
                other => panic!("expected Error(4), got {other:?}"),
            }
        }
    }

    #[test]
    fn enable_rejects_unknown_checks_and_skips_empty_names() {
        match parse(&args(&["--enable=foo,,bar,all", "-"])) {
            Outcome::Error { code, message } => {
                assert_eq!(code, 4);
                assert_eq!(
                    message,
                    "Unrecognized optional checks: foo, bar\nSupported checks: see `shellcheck --list-optional` (or 'all')"
                );
            }
            other => panic!("expected Error(4), got {other:?}"),
        }
        assert_eq!(
            run(&["--enable=,quote-safe-variables,", "-o", "all", "-"])
                .spec_template
                .optional_checks,
            ["quote-safe-variables", "all"]
        );
    }

    #[test]
    fn the_spec_template_keeps_the_upstream_shell_override() {
        for (name, shell) in [
            ("sh", Shell::Sh),
            ("bash", Shell::Bash),
            ("dash", Shell::Dash),
            ("ksh", Shell::Ksh),
            ("busybox", Shell::BusyboxSh),
            ("yash", Shell::Sh),
            ("mksh", Shell::Ksh),
        ] {
            let c = run(&["-s", name, "-"]);
            assert_eq!(c.spec_template.shell_type_override, Some(shell), "{name}");
        }
        assert_eq!(run(&["-"]).spec_template.shell_type_override, None);
    }

    #[test]
    fn parse_shell_names_upstream_shells_only() {
        assert_eq!(parse_shell("bats"), Some(Shell::Bash));
        assert_eq!(parse_shell("oksh"), Some(Shell::Ksh));
        assert_eq!(parse_shell("busybox ash"), Some(Shell::BusyboxSh));
        assert_eq!(parse_shell("zsh"), None);
        assert_eq!(parse_dialect("oksh"), Some(Dialect::Oksh));
        assert_eq!(parse_dialect("zsh"), Some(Dialect::Zsh));
    }

    #[test]
    fn valid_shell_both_forms() {
        // Separate-arg form must set the shell, not be treated as a filename.
        let c = run(&["-s", "bash", "-"]);
        assert_eq!(c.dialect, Some(Dialect::Bash));
        assert_eq!(c.inputs, vec![PathBuf::from("-")]);

        let c = run(&["--shell=ksh", "-"]);
        assert_eq!(c.dialect, Some(Dialect::Ksh));

        let c = run(&["-sdash", "-"]); // glued short
        assert_eq!(c.dialect, Some(Dialect::Dash));

        assert_eq!(
            run(&["-s", "busybox", "-"]).dialect,
            Some(Dialect::BusyboxSh)
        );
        assert_eq!(run(&["-s", "sh", "-"]).dialect, Some(Dialect::Sh));
    }

    #[test]
    fn severity_wired() {
        let c = run(&["-S", "error", "-"]);
        assert_eq!(c.spec_template.min_severity, Severity::ErrorC);
        let c = run(&["--severity=warning", "-"]);
        assert_eq!(c.spec_template.min_severity, Severity::WarningC);
    }

    #[test]
    fn bad_severity_is_support_error() {
        match parse(&args(&["-S", "bogus"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 4),
            other => panic!("expected Error(4), got {other:?}"),
        }
    }

    #[test]
    fn include_wired_and_accumulates() {
        let c = run(&["-i", "SC2086,2154", "--include=SC1000", "-"]);
        // include: Just new <> old, so later flags prepend.
        assert_eq!(
            c.spec_template.included_warnings,
            Some(vec![1000, 2086, 2154])
        );
    }

    #[test]
    fn exclude_wired_and_accumulates() {
        let c = run(&["-e", "SC2086", "-e", "2154", "-"]);
        // exclude: new ++ old, later flags prepend.
        assert_eq!(c.spec_template.excluded_warnings, vec![2154, 2086]);
    }

    #[test]
    fn bad_include_number_is_syntax_error() {
        match parse(&args(&["-i", "notanumber"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 3),
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    #[test]
    fn enable_wired() {
        let c = run(&[
            "-o",
            "avoid-nullary-conditions,check-extra-masked-returns",
            "-",
        ]);
        assert_eq!(
            c.spec_template.optional_checks,
            vec![
                "avoid-nullary-conditions".to_string(),
                "check-extra-masked-returns".to_string()
            ]
        );
    }

    #[test]
    fn norc_wired() {
        assert!(run(&["--norc", "-"]).spec_template.ignore_rc);
    }

    #[test]
    fn missing_required_arg_is_syntax_error() {
        match parse(&args(&["--shell"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 3),
            other => panic!("expected Error(3), got {other:?}"),
        }
    }

    #[test]
    fn source_following_flags_are_wired() {
        // -P, -x, -a parse without error and do not become filenames.
        // --rcfile is captured into RunConfig (last-wins) but still does not
        // become a filename.
        let c = run(&["-x", "-a", "-P", "src", "--rcfile", "my.rc", "-"]);
        assert_eq!(c.inputs, vec![PathBuf::from("-")]);
        assert!(c.spec_template.check_sourced);
        assert!(c.external_sources);
        assert_eq!(c.source_paths, vec!["src".to_string()]);
        assert_eq!(c.rcfile, Some("my.rc".to_string()));
        // Neither is on by default.
        let c = run(&["-"]);
        assert!(!c.external_sources);
        assert_eq!(c.source_paths, [] as [std::string::String; 0]);
        assert!(!c.spec_template.check_sourced);
    }

    #[test]
    fn source_paths_accumulate_in_flag_order() {
        // `sourcePaths options ++ paths`, one flag's value split on ':'.
        let c = run(&["-P", "a:b", "--source-path=c", "-P", "SCRIPTDIR/d", "-"]);
        assert_eq!(
            c.source_paths,
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "SCRIPTDIR/d".to_string()
            ]
        );
    }

    #[test]
    fn split_search_path_turns_empty_entries_into_dot() {
        // POSIX `splitSearchPath`.
        assert_eq!(split_search_path("a:b"), vec!["a", "b"]);
        assert_eq!(split_search_path(""), vec!["."]);
        assert_eq!(split_search_path("a::b"), vec!["a", ".", "b"]);
        assert_eq!(split_search_path(":a"), vec![".", "a"]);
    }

    #[test]
    fn rcfile_last_wins() {
        let c = run(&["--rcfile", "a.rc", "--rcfile=b.rc", "-"]);
        assert_eq!(c.rcfile, Some("b.rc".to_string()));
    }

    #[test]
    fn no_rcfile_is_none() {
        assert_eq!(run(&["-"]).rcfile, None);
    }

    #[test]
    fn color_invalid_is_support_error() {
        match parse(&args(&["--color=purple"])) {
            Outcome::Error { code, .. } => assert_eq!(code, 4),
            other => panic!("expected Error(4), got {other:?}"),
        }
        // Bare --color defaults to "always" and is accepted.
        assert!(matches!(parse(&args(&["--color", "-"])), Outcome::Run(_)));
    }

    #[test]
    fn files_and_options_interleave() {
        let c = run(&["a.sh", "-s", "bash", "b.sh"]);
        assert_eq!(c.inputs, vec![PathBuf::from("a.sh"), PathBuf::from("b.sh")]);
        assert_eq!(c.dialect, Some(Dialect::Bash));
    }

    #[test]
    fn double_dash_stops_option_parsing() {
        let c = run(&["--", "-s", "bash"]);
        assert_eq!(c.inputs, vec![PathBuf::from("-s"), PathBuf::from("bash")]);
    }
}
