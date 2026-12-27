//! Port of `ShellCheck.Interface`: the public data types shared across the
//! parse -> analyze -> format pipeline.
//!
//! Field names follow the Haskell record fields but rendered as idiomatic
//! `snake_case` (e.g. `posFile` -> `file`). Ordering-sensitive derives (`Ord`)
//! mirror the derived `Ord` on the Haskell side, which is used when sorting
//! messages for output.

use std::collections::BTreeMap;

/// `ErrorMessage`.
pub type ErrorMessage = String;
/// `Code`: the number of a diagnostic, such as 2086 for SC2086.
pub type Code = i64;

/// The code the CLI reports a [`CheckResult::dataflow_error`] under.
pub const RSC_DATAFLOW_SKIPPED: &str = "RSC1001";

/// `ShellCheck.Interface.SystemInterface`: everything the parser needs from the
/// outside world while following `source` statements.
///
/// Upstream this is a record of monadic functions supplied by the driver
/// (`shellcheck.hs`'s `ioInterface`) or by a test (`mockedSystemInterface`); the
/// port makes it a trait for the same reason -- the analysis core does no IO of
/// its own, and the caller decides what a sourced file may read.
///
/// `siGetConfig` has no counterpart here: this port reads rc files in the CLI
/// (see `rshellcheck::rc`) rather than from inside the parser.
///
/// One check asks each question once and keeps the answer until the parse ends,
/// also when the script sources a file twice or the parser reads the script
/// again. A question is all the arguments of one call. So a file is read again
/// only if the directives say something else about external files. A pipe
/// or a file that changes is no problem for one check. The next check asks again.
pub trait System {
    /// `siReadFile`: given what annotations say about including external files
    /// (`None` when nothing said anything) and a resolved filename from
    /// [`System::find_source`], read it or explain why not. The
    /// explanation is what SC1091 prints after "Not following: ".
    ///
    /// # Errors
    ///
    /// The explanation, when the file cannot be read.
    fn read_file(&self, external_sources: Option<bool>, file: &str)
    -> Result<String, ErrorMessage>;

    /// `siFindSource`: given the script being checked, what annotations say
    /// about external files, the `source-path` annotations in effect (innermost
    /// first) and the sourced name, produce the filename to read.
    fn find_source(
        &self,
        current_script: &str,
        external_sources: Option<bool>,
        source_paths: &[String],
        name: &str,
    ) -> String;
}

/// `newSystemInterface`: reads nothing and resolves a name to itself.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSystem;

impl System for NullSystem {
    fn read_file(
        &self,
        _external_sources: Option<bool>,
        _file: &str,
    ) -> Result<String, ErrorMessage> {
        Err("Not implemented".to_string())
    }

    fn find_source(
        &self,
        _current_script: &str,
        _external_sources: Option<bool>,
        _source_paths: &[String],
        name: &str,
    ) -> String {
        name.to_string()
    }
}

/// The interface [`crate::checker::check_script`] uses when the caller supplies
/// none: no file is ever read, and the refusal is worded exactly as the CLI
/// words it for a file that was not given as an input.
///
/// This is what `shellcheck` does without `-x` for a sourced file it was not
/// asked to check (`ioInterface`'s `allowable` branch), so an embedder that
/// never wires up an interface gets the same diagnostics as the default CLI
/// rather than a message about an unimplemented feature.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoExternalSources;

impl System for NoExternalSources {
    fn read_file(
        &self,
        external_sources: Option<bool>,
        file: &str,
    ) -> Result<String, ErrorMessage> {
        Err(not_an_input(external_sources, file))
    }

    fn find_source(
        &self,
        _current_script: &str,
        _external_sources: Option<bool>,
        _source_paths: &[String],
        name: &str,
    ) -> String {
        name.to_string()
    }
}

/// `ioInterface`'s two refusals for a file that is not among the inputs.
#[must_use]
pub fn not_an_input(external_sources: Option<bool>, file: &str) -> ErrorMessage {
    if external_sources == Some(false) {
        format!(
            "{file} was not specified as input, and external files were disabled via directive."
        )
    } else {
        format!("{file} was not specified as input (see shellcheck -x).")
    }
}

/// `decodeString` (shellcheck.hs): turn the raw bytes of a script into the
/// character stream the parser sees.
///
/// Upstream opens every input with `openBinaryFile` and `hGetContents`, so each
/// byte arrives as a `Char` with that byte's value, and `decodeString` then
/// folds valid UTF-8 sequences into single characters. Anything that is not a
/// valid sequence is kept as-is, one character per byte -- which is why a file
/// with a stray `\xff` is analysed rather than rejected, and why the column of
/// everything after it is unchanged.
///
/// This is the single place where bytes become a `String` in the port; every
/// reader (main input, sourced file, rc file) goes through it, exactly as every
/// upstream reader goes through `inputFile`.
///
/// One representational difference: Haskell's `chr` accepts surrogate
/// codepoints (`\xD800`-`\xDFFF`), which a UTF-8 sequence can encode and a Rust
/// `char` cannot hold. Such a sequence becomes U+FFFD -- still exactly one
/// character, so columns continue to match; only the character's identity
/// differs, and it is a non-syntactic character either way.
#[must_use]
pub fn decode_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte.is_ascii() {
            out.push(byte as char);
            i += 1;
            continue;
        }
        // `num >= 0xF8` and `num < 0xC0` are `Nothing` outright; the rest name
        // the low bits of the lead byte and how many continuation bytes follow.
        let next = match byte {
            0xF0..=0xF7 => construct_codepoint(u32::from(byte & 0x07), 3, bytes, i + 1),
            0xE0..=0xEF => construct_codepoint(u32::from(byte & 0x0F), 2, bytes, i + 1),
            0xC0..=0xDF => construct_codepoint(u32::from(byte & 0x1F), 1, bytes, i + 1),
            _ => None,
        };
        if let Some((codepoint, rest)) = next {
            out.push(char::from_u32(codepoint).unwrap_or('\u{FFFD}'));
            i = rest;
        } else {
            // `c : decode rest`: the byte stands for itself, as ISO-8859-1.
            out.push(byte as char);
            i += 1;
        }
    }
    out
}

/// `construct`: accumulate `n` continuation bytes onto `x`, or fail.
fn construct_codepoint(mut x: u32, n: u32, bytes: &[u8], mut i: usize) -> Option<(u32, usize)> {
    for _ in 0..n {
        let byte = *bytes.get(i)?;
        if !(0x80..=0xBF).contains(&byte) {
            return None;
        }
        x = (x << 6) | u32::from(byte & 0x3F);
        i += 1;
    }
    // `guard $ x <= 0x10FFFF`
    (x <= 0x0010_FFFF).then_some((x, i))
}

/// `mockedSystemInterface`: a fixed list of (name, contents) pairs, with names
/// resolved to themselves.
///
/// Exported for the same reason the Haskell exports it:
/// the checker's own tests source files that do not exist on disk.
#[derive(Debug, Default, Clone)]
pub struct MockSystem {
    files: Vec<(String, String)>,
}

impl MockSystem {
    /// `mockedSystemInterface files`.
    #[must_use]
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(n, c)| ((*n).to_string(), (*c).to_string()))
                .collect(),
        }
    }
}

impl System for MockSystem {
    fn read_file(
        &self,
        _external_sources: Option<bool>,
        file: &str,
    ) -> Result<String, ErrorMessage> {
        match self.files.iter().find(|(n, _)| n == file) {
            Some((_, contents)) => Ok(contents.clone()),
            None => Err("File not included in mock.".to_string()),
        }
    }

    fn find_source(
        &self,
        _current_script: &str,
        _external_sources: Option<bool>,
        _source_paths: &[String],
        name: &str,
    ) -> String {
        name.to_string()
    }
}

/// `ShellCheck.Interface.Shell`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shell {
    /// `Ksh`.
    Ksh,
    /// `Sh`.
    Sh,
    /// `Bash`.
    Bash,
    /// `Dash`.
    Dash,
    /// `BusyboxSh`.
    BusyboxSh,
}

/// `ShellCheck.Interface.ExecutionMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// `Executed`.
    Executed,
    /// `Sourced`.
    Sourced,
}

/// `ShellCheck.Interface.Severity`.
///
/// The Haskell `deriving Ord` orders constructors in declaration order:
/// `ErrorC < WarningC < InfoC < StyleC`. That ordering is used both for
/// `csMinSeverity` comparisons (`severity <= minSeverity`) and for sorting
/// output, so the derived Rust `Ord` must match it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// `ErrorC`.
    ErrorC,
    /// `WarningC`.
    WarningC,
    /// `InfoC`.
    InfoC,
    /// `StyleC`.
    StyleC,
}

impl Severity {
    /// Lowercase name used by JSON/GCC formatters ("error", "warning", ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ErrorC => "error",
            Self::WarningC => "warning",
            Self::InfoC => "info",
            Self::StyleC => "style",
        }
    }
}

/// `ShellCheck.Interface.Position`.
///
/// 1-based line and column; columns count tabs as 8. Derived `Ord` compares
/// (file, line, column) lexicographically as in Haskell.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Position {
    /// `posFile`: the filename.
    pub file: String,
    /// `posLine`: the 1-based source line.
    pub line: i64,
    /// `posColumn`: the 1-based source column, where tabs are 8.
    pub column: i64,
}

/// A character count as a `Position` column offset.
#[must_use]
pub fn columns(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl Default for Position {
    fn default() -> Self {
        // newPosition
        Self {
            file: String::new(),
            line: 1,
            column: 1,
        }
    }
}

/// `ShellCheck.Interface.Comment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// `cSeverity`.
    pub severity: Severity,
    /// `cCode`.
    pub code: Code,
    /// `cMessage`.
    pub message: String,
}

impl Default for Comment {
    fn default() -> Self {
        // newComment
        Self {
            severity: Severity::StyleC,
            code: 0,
            message: String::new(),
        }
    }
}

/// `ShellCheck.Interface.InsertionPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertionPoint {
    /// `InsertBefore`: insert immediately before the region.
    InsertBefore,
    /// `InsertAfter`: insert immediately after the region.
    InsertAfter,
}

/// `ShellCheck.Interface.Replacement`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    /// `repStartPos`.
    pub start: Position,
    /// `repEndPos`.
    pub end: Position,
    /// `repString`: the text to put in place of the region.
    pub string: String,
    /// Highest precedence applied first.
    pub precedence: i32,
    /// `repInsertionPoint`: whether to insert immediately before or immediately after the region.
    pub insertion_point: InsertionPoint,
}

impl Default for Replacement {
    fn default() -> Self {
        // newReplacement
        Self {
            start: Position::default(),
            end: Position::default(),
            string: String::new(),
            precedence: 1,
            insertion_point: InsertionPoint::InsertAfter,
        }
    }
}

/// `ShellCheck.Interface.Fix`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fix {
    /// `fixReplacements`.
    pub replacements: Vec<Replacement>,
}

/// `ShellCheck.Interface.PositionedComment`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PositionedComment {
    /// `pcStartPos`.
    pub start: Position,
    /// `pcEndPos`.
    pub end: Position,
    /// `pcComment`.
    pub comment: Comment,
    /// `pcFix`.
    pub fix: Option<Fix>,
}

/// `ShellCheck.Interface.TokenComment`: a comment attached to an AST node id,
/// resolved to a position later via the token position map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenComment {
    /// `tcId`.
    pub id: crate::ast::Id,
    /// `tcComment`.
    pub comment: Comment,
    /// `tcFix`.
    pub fix: Option<Fix>,
}

/// `ShellCheck.Interface.ExtendedAnalysisMode`: the scope of the data-flow
/// ("extended") analysis.
///
/// Upstream keeps a twin, `ExtendedAnalysisAnnotation`, in `AST.hs` to avoid a
/// circular import; here the annotation carries this type directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtendedAnalysisMode {
    /// No data-flow analysis.
    None,
    /// Dataflow analysis stops at 'source' boundaries
    Local,
    /// Whole-program: data flow is followed into sourced files.
    Full,
}

/// `ShellCheck.Interface.ColorOption`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorOption {
    /// `ColorAuto`.
    ColorAuto,
    /// `ColorAlways`.
    ColorAlways,
    /// `ColorNever`.
    ColorNever,
}

/// A half-open range of codes `[from, to)`, as carried by
/// A configuration file that failed to parse, as reported by SC1134.
///
/// The Haskell driver reads the rc file inside the parser
/// (`Parser.readConfigFile`), so a failure there becomes a parse problem at its
/// position in the configuration file. This port reads rc files in the CLI, so
/// the failure travels on the spec instead and the checker emits the comment;
/// the message is assembled exactly as `errorFor` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcParseProblem {
    /// The rc file path, as it was used to open the file.
    pub filename: String,
    /// 1-based line of the parse failure (`sourceLine $ errorPos err`).
    pub line: i64,
    /// 1-based column of the parse failure (`sourceColumn $ errorPos err`).
    pub column: i64,
    /// `getStringFromParsec`'s suggestion: the explicit `fail` message plus a
    /// period, or empty when the failure carried no message.
    pub suggestion: String,
}

/// A note or problem that parsing an rc file reports, positioned in the rc
/// file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RcParseNote {
    /// The rc file path, as it was used to open the file.
    pub filename: String,
    /// 1-based line.
    pub line: i64,
    /// 1-based column.
    pub column: i64,
    /// How serious the note is.
    pub severity: Severity,
    /// The `SC` code number.
    pub code: Code,
    /// The message text.
    pub message: String,
}

/// What an rc file contributes to a check.
///
/// Upstream `readScriptFile` reads the rc file itself, puts its annotations in
/// scope around the whole parse, and appends them to the file's own on the
/// root `T_Annotation`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RcDirectives {
    /// `rcAnnotations`, in file order.
    pub annotations: Vec<crate::ast::Annotation>,
    /// Set when the rc file itself could not be parsed; the checker turns it
    /// into the SC1134 comment and no rc directive takes effect.
    pub parse_problem: Option<RcParseProblem>,
    /// The parse notes of an rc file that parsed (`readConfig`'s
    /// `mapM_ addParseNote`). Like the script's own parse notes, they are
    /// dropped when the script does not parse.
    pub parse_notes: Vec<RcParseNote>,
    /// The parse problems of the rc file, such as SC1017, which stand whether
    /// or not the rc file or the script parses.
    pub parse_problems: Vec<RcParseNote>,
}

/// `ShellCheck.Interface.CheckSpec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckSpec {
    /// `csFilename`.
    pub filename: String,
    /// `csScript`.
    pub script: String,
    /// `csCheckSourced`.
    pub check_sourced: bool,
    /// `csIgnoreRC`.
    pub ignore_rc: bool,
    /// `csExcludedWarnings`.
    pub excluded_warnings: Vec<Code>,
    /// `csIncludedWarnings`.
    pub included_warnings: Option<Vec<Code>>,
    /// `csShellTypeOverride`.
    pub shell_type_override: Option<Shell>,
    /// `csMinSeverity`.
    pub min_severity: Severity,
    /// `csExtendedAnalysis`.
    pub extended_analysis: Option<ExtendedAnalysisMode>,
    /// `csOptionalChecks`.
    pub optional_checks: Vec<String>,
    /// Whatever an rc file contributed that has no `csXxx` counterpart. Boxed
    /// so that a spec without an rc file costs one pointer.
    pub rc: Option<Box<RcDirectives>>,
}

impl Default for CheckSpec {
    fn default() -> Self {
        // emptyCheckSpec
        Self {
            filename: String::new(),
            script: String::new(),
            check_sourced: false,
            ignore_rc: false,
            excluded_warnings: Vec::new(),
            included_warnings: None,
            shell_type_override: None,
            min_severity: Severity::StyleC,
            extended_analysis: None,
            optional_checks: Vec::new(),
            rc: None,
        }
    }
}

/// `ShellCheck.Interface.CheckResult`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckResult {
    /// `crFilename`.
    pub filename: String,
    /// `crComments`.
    pub comments: Vec<PositionedComment>,
    /// The internal error that stopped the dataflow analysis, where upstream
    /// dies. The checks that need it did not run, so `comments` is incomplete.
    pub dataflow_error: Option<crate::cfg::InternalError>,
    /// The sourced files that were read, by resolved name, each once, in the
    /// order they were first read. A file that was refused, missing or
    /// recursively sourced is not in it.
    pub sources: Vec<String>,
}

/// Position span map: token id -> (start, end).
pub type PositionMap = BTreeMap<crate::ast::Id, (Position, Position)>;

#[cfg(test)]
mod decode_tests {
    use super::decode_bytes;

    #[test]
    fn ascii_and_valid_utf8_decode_to_themselves() {
        assert_eq!(decode_bytes(b"echo hi\n"), "echo hi\n");
        // "caf\u{e9}" as UTF-8 is one character, not two.
        assert_eq!(decode_bytes(b"caf\xc3\xa9"), "caf\u{e9}");
        assert_eq!(
            decode_bytes("\u{FEFF}#!/bin/sh".as_bytes()),
            "\u{FEFF}#!/bin/sh"
        );
        assert_eq!(decode_bytes("\u{1F600}".as_bytes()).chars().count(), 1);
    }

    #[test]
    fn an_invalid_byte_stands_for_itself_and_shifts_nothing() {
        // `decodeString`'s ISO-8859-1 fallback: one character per stray byte,
        // so every column after it is the one the oracle reports.
        assert_eq!(decode_bytes(b"echo \xff\xfe x"), "echo \u{ff}\u{fe} x");
        assert_eq!(decode_bytes(b"echo \xff\xfe x").chars().count(), 9);
        assert_eq!(decode_bytes(b"\xff"), "\u{ff}");
        // A lead byte with a missing or bad continuation is not consumed.
        assert_eq!(decode_bytes(b"\xc3"), "\u{c3}");
        assert_eq!(decode_bytes(b"\xc3z"), "\u{c3}z");
        assert_eq!(decode_bytes(b"\xe2\x82"), "\u{e2}\u{82}");
        // `num >= 0xF8` is rejected outright, as is a continuation byte alone.
        assert_eq!(decode_bytes(b"\xf8\x80"), "\u{f8}\u{80}");
        assert_eq!(decode_bytes(b"\x80"), "\u{80}");
    }

    #[test]
    fn overlong_and_out_of_range_sequences_follow_upstream() {
        // `construct` checks only the continuation bytes and `x <= 0x10FFFF`,
        // so an overlong encoding decodes to its codepoint...
        assert_eq!(decode_bytes(b"\xc0\x80"), "\0");
        // ...and anything above the maximum fails the guard and falls back to
        // raw bytes: U+110000 is one past the last codepoint.
        assert_eq!(
            decode_bytes(b"\xf4\x90\x80\x80"),
            "\u{f4}\u{90}\u{80}\u{80}"
        );
        assert_eq!(decode_bytes(b"\xf4\x8f\xbf\xbf"), "\u{10FFFF}");
        assert_eq!(
            decode_bytes(b"\xf7\xbf\xbf\xbf"),
            "\u{f7}\u{bf}\u{bf}\u{bf}"
        );
        // A surrogate is a codepoint Haskell's `chr` accepts and Rust's `char`
        // cannot: still exactly one character, so columns are unaffected.
        assert_eq!(decode_bytes(b"\xed\xa0\x80"), "\u{FFFD}");
    }
}
