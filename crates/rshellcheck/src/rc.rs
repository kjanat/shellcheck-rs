//! `.shellcheckrc` / `--rcfile` configuration support.
//!
//! Mirrors the discovery of the Haskell driver (`shellcheck.hs`: `getConfig`,
//! `findConfig`, `getConfigPaths`, `defaultPaths`, `readConfig`) and the rc
//! grammar of the core parser (`ShellCheck.Parser.readConfigKVs`, which is
//! `readAnnotationWithoutPrefix False` repeated between spacing and comments,
//! terminated by `eof`).
//!
//! An rc file is therefore *not* one `key=value` per line: a line may carry
//! several whitespace-separated pairs, exactly as an inline `# shellcheck`
//! annotation may, and anything that is not a pair is a configuration parse
//! failure reported as SC1134 (`readConfigFile`'s `Left` branch), which
//! discards every directive in the file.
//!
//! The directives are those of `readAnnotationWithoutPrefix` with
//! `sandboxed = False`, and the parser places them as `readScriptFile` does
//! (see `RcDirectives`).
//!
//! `readConfig` adds the parse notes of an rc file that parses (SC1018,
//! SC1103, SC1107, SC1125, SC1145, SC1146) to the script's, positioned in the
//! rc file. Its parse problems (SC1017) stand even when the rc file fails.

use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;

use rshellcheck_core::Dialect;
use rshellcheck_core::ast::Annotation;
use rshellcheck_core::editor_config::invalid_root_lines;
use rshellcheck_core::editor_config::is_editor_config_root;
use rshellcheck_core::editor_config::is_rejection;
use rshellcheck_core::editor_config::rejected_root;
use rshellcheck_core::interface::CheckSpec;
use rshellcheck_core::interface::RcDirectives;
use rshellcheck_core::interface::RcParseNote;
use rshellcheck_core::interface::RcParseProblem;
use rshellcheck_core::interface::Severity;
use rshellcheck_core::interface::decode_bytes;
use rshellcheck_core::parser::ALMOST_SPACE_CHARS;
use rshellcheck_core::parser::read_disable_list;
use rshellcheck_core::parser::read_extended_analysis_value;
use rshellcheck_core::parser::unknown_disable_value_message;

use crate::paths::app_user_data_directory;
use crate::paths::does_file_exist;
use crate::paths::io_error_message;
use crate::paths::normalize_path;
use crate::paths::xdg_config_file;

/// The directives of one rc file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// `rcAnnotations`, in file order.
    pub annotations: Vec<Annotation>,
    /// Set when the file could not be parsed; then no directive applies.
    pub parse_problem: Option<RcParseProblem>,
    /// The parse notes of a file that parsed.
    pub parse_notes: Vec<RcParseNote>,
    /// The parse problems, whether or not the file parsed.
    pub parse_problems: Vec<RcParseNote>,
}

/// Parse the contents of the rc file at `filename` (used only in the SC1134
/// message).
///
/// Never fails: a parse failure becomes `parse_problem`, with every
/// directive discarded, as `readConfigFile` returns `[]` on `Left`.
#[must_use]
pub fn parse_contents(filename: &str, contents: &str) -> Config {
    let mut p = ConfigParser::new(contents);
    let result = read_config_kvs(&mut p);
    let positioned = |notes: Vec<ConfigNote>| -> Vec<RcParseNote> {
        notes
            .into_iter()
            .map(|n| RcParseNote {
                filename: filename.to_string(),
                line: n.line,
                column: n.column,
                severity: n.severity,
                code: n.code,
                message: n.message.to_string(),
            })
            .collect()
    };
    let parse_problems = positioned(std::mem::take(&mut p.problems));
    match result {
        Ok(annotations) => Config {
            annotations,
            parse_problem: None,
            parse_notes: positioned(std::mem::take(&mut p.notes)),
            parse_problems,
        },
        Err(fail) => Config {
            parse_problem: Some(RcParseProblem {
                filename: filename.to_string(),
                line: fail.line,
                column: fail.column,
                suggestion: fail.suggestion(),
            }),
            parse_problems,
            ..Config::default()
        },
    }
}

/// Hand one rc file's annotations to the checker.
pub fn merge_into(spec: &mut CheckSpec, rc: &Config) {
    let directives = spec
        .rc
        .get_or_insert_with(|| Box::new(RcDirectives::default()));
    directives
        .parse_problems
        .extend(rc.parse_problems.iter().cloned());
    directives
        .parse_notes
        .extend(rc.parse_notes.iter().cloned());
    if let Some(problem) = &rc.parse_problem {
        directives.parse_problem = Some(problem.clone());
        return;
    }
    directives
        .annotations
        .extend(rc.annotations.iter().cloned());
}

/// A parse failure. `message` is the explicit `fail "..."` string of whichever
/// parser gave up, which is all `getStringFromParsec` shows (`Expect` /
/// `UnExpect` / `SysUnExpect` are deliberately dropped there).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fail {
    line: i64,
    column: i64,
    message: Option<String>,
}

impl Fail {
    /// `getStringFromParsec`: the message plus a period, or nothing at all.
    fn suggestion(&self) -> String {
        self.message
            .as_ref()
            .map_or_else(String::new, |m| format!("{m}."))
    }
}

/// `readConfigKVs`, hand-rolled: `anySpacingOrComment`, then
/// `many (readAnnotationWithoutPrefix False <* anySpacingOrComment)`, then
/// `eof`. As in Parsec, an inner parser that fails without consuming ends the
/// `many`, while one that fails after consuming takes the whole file down.
fn read_config_kvs(p: &mut ConfigParser) -> Result<Vec<Annotation>, Fail> {
    p.any_spacing_or_comment()?;
    let mut out = Vec::new();
    let mut parsed_any = false;
    loop {
        let start = p.idx;
        match p.read_annotation_without_prefix() {
            Ok(mut annotations) => {
                out.append(&mut annotations);
                parsed_any = true;
                // `ann <* anySpacingOrComment`: a failure here is the `many`'s.
                p.any_spacing_or_comment()?;
            }
            Err(fail) => {
                if p.idx != start {
                    return Err(fail);
                }
                break;
            }
        }
    }
    if !p.eof() {
        // `eof` failed: what is left is neither a directive, spacing, nor a
        // comment. The suggestion the oracle shows for this is the "Expected
        // whitespace" of `allspacingOrFail` while no directive has been read,
        // and nothing once one has (the `eof` failure no longer merges with it).
        return Err(Fail {
            line: p.line,
            column: p.column,
            message: if parsed_any {
                None
            } else {
                Some("Expected whitespace".to_string())
            },
        });
    }
    Ok(out)
}

/// A character cursor over an rc file, with the line and column the parsec
/// error position would report.
struct ConfigParser {
    chars: Vec<char>,
    idx: usize,
    line: i64,
    column: i64,
    /// The parse notes, in the order they were raised.
    notes: Vec<ConfigNote>,
    /// The parse problems, in the order they were raised.
    problems: Vec<ConfigNote>,
}

/// A parse note or problem, at its position in the rc file.
struct ConfigNote {
    line: i64,
    column: i64,
    severity: Severity,
    code: i64,
    message: &'static str,
}

impl ConfigParser {
    fn new(contents: &str) -> Self {
        Self {
            chars: contents.chars().collect(),
            idx: 0,
            line: 1,
            column: 1,
            notes: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// `parseNoteAt (line, column)`.
    fn note_at(
        &mut self,
        (line, column): (i64, i64),
        severity: Severity,
        code: i64,
        message: &'static str,
    ) {
        self.notes.push(ConfigNote {
            line,
            column,
            severity,
            code,
            message,
        });
    }

    /// `carriageReturn`: a `\r`, which is the parse problem SC1017.
    fn carriage_return(&mut self) {
        self.problems.push(ConfigNote {
            line: self.line,
            column: self.column,
            severity: Severity::ErrorC,
            code: 1017,
            message: "Literal carriage return. Run script through tr -d '\\r' .",
        });
        self.bump();
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.idx).copied()
    }

    const fn eof(&self) -> bool {
        self.idx >= self.chars.len()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.idx += 1;
        // `updatePosChar`: a tab moves to the next multiple of eight, plus one.
        match c {
            '\n' => {
                self.line += 1;
                self.column = 1;
            }
            '\t' => self.column += 8 - (self.column - 1) % 8,
            _ => self.column += 1,
        }
        Some(c)
    }

    /// Consume `c` if it is next.
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// A failure carrying an explicit `fail` message.
    fn fail_with<T>(&self, message: &str) -> Result<T, Fail> {
        Err(Fail {
            line: self.line,
            column: self.column,
            message: Some(message.to_string()),
        })
    }

    /// A failure with no message of its own, like Parsec's implicit errors.
    const fn fail<T>(&self) -> Result<T, Fail> {
        Err(Fail {
            line: self.line,
            column: self.column,
            message: None,
        })
    }

    /// Consume characters while `keep` holds, returning them.
    fn take_while(&mut self, keep: impl Fn(char) -> bool) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek().filter(|&c| keep(c)) {
            self.bump();
            out.push(c);
        }
        out
    }

    /// `many linewhitespace`, returning what it matched. `linewhitespace` is
    /// `oneOf " \t" <|> almostSpace`, and a unicode space draws SC1018.
    fn line_whitespace(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' {
                out.push(c);
            } else if ALMOST_SPACE_CHARS.contains(c) {
                self.note_at(
                    (self.line, self.column),
                    Severity::ErrorC,
                    1018,
                    "This is a unicode space. Delete and retype it.",
                );
                out.push(' ');
            } else {
                break;
            }
            self.bump();
        }
        out
    }

    /// `readAnyComment`: `#` and the rest of the line.
    fn read_any_comment(&mut self) -> bool {
        if !self.eat('#') {
            return false;
        }
        while matches!(self.peek(), Some(c) if c != '\n' && c != '\r') {
            self.bump();
        }
        true
    }

    /// `anySpacingOrComment = many (void allspacingOrFail <|> void readAnyComment)`.
    ///
    /// The `<|>` only reaches `readAnyComment` if `allspacingOrFail` failed
    /// without consuming; having consumed, its failure is the whole parse's.
    fn any_spacing_or_comment(&mut self) -> Result<(), Fail> {
        loop {
            let start = self.idx;
            match self.allspacing_or_fail() {
                Ok(()) => {}
                Err(fail) => {
                    if self.idx != start {
                        return Err(fail);
                    }
                    if !self.read_any_comment() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// `allspacingOrFail`: `allspacing` that must have collected something.
    ///
    /// Emptiness is about the *string* `allspacing` returns, not about input
    /// consumed: a comment, and the trailing part of a line continuation,
    /// contribute nothing to it. So `\<newline>` at the start of a line
    /// consumes input and then fails, taking the file down with it.
    fn allspacing_or_fail(&mut self) -> Result<(), Fail> {
        if self.allspacing()?.is_empty() {
            return self.fail_with("Expected whitespace");
        }
        Ok(())
    }

    /// `allspacing`: `spacing`, then a `linefeed` and as much again, returning
    /// the spacing collected (a linefeed counts as a character).
    ///
    /// `linefeed = optional carriageReturn >> char '\n'`, so a carriage return
    /// with no linefeed after it leaves `allspacing` having consumed input and
    /// failing — which no caller can recover from.
    fn allspacing(&mut self) -> Result<String, Fail> {
        let mut out = String::new();
        loop {
            out.push_str(&self.spacing());
            if self.peek() == Some('\r') {
                self.carriage_return();
                if !self.eat('\n') {
                    return self.fail();
                }
            } else if !self.eat('\n') {
                return Ok(out);
            }
            out.push('\n');
        }
    }

    /// `spacing`: `many (many1 linewhitespace <|> continuation)` then an
    /// optional comment, returning `concat` of the whitespace it matched. Note
    /// that a carriage return is NOT line whitespace, and that neither the
    /// comment nor a continuation's `\<newline>` is part of the result.
    fn spacing(&mut self) -> String {
        let mut out = String::new();
        loop {
            let start = self.idx;
            out.push_str(&self.line_whitespace());
            // `continuation = try (string "\\\n") >> many linewhitespace >> ..`
            if self.peek() == Some('\\') && self.chars.get(self.idx + 1) == Some(&'\n') {
                self.bump();
                self.bump();
                out.push_str(&self.line_whitespace());
                // `optional readComment` (its SC1143 is a discarded note).
                self.read_comment();
            }
            if self.idx == start {
                break;
            }
        }
        // `optional readComment`
        self.read_comment();
        out
    }

    /// `readComment`: a comment that is not a `# shellcheck` directive, which
    /// `anySpacingOrComment` picks up with `readAnyComment` instead.
    fn read_comment(&mut self) -> bool {
        if self.looks_like_annotation_prefix() {
            return false;
        }
        self.read_any_comment()
    }

    /// `readAnnotationPrefix`: `#`, line whitespace, `shellcheck`.
    fn looks_like_annotation_prefix(&self) -> bool {
        let mut i = self.idx;
        if self.chars.get(i) != Some(&'#') {
            return false;
        }
        i += 1;
        while matches!(self.chars.get(i), Some(' ' | '\t')) {
            i += 1;
        }
        self.chars[i..].starts_with(&['s', 'h', 'e', 'l', 'l', 'c', 'h', 'e', 'c', 'k'])
    }

    /// `readAnnotationWithoutPrefix False`: one or more `key=value` pairs,
    /// an optional trailing comment, then the end of the line.
    fn read_annotation_without_prefix(&mut self) -> Result<Vec<Annotation>, Fail> {
        let mut out = Vec::new();
        // `many1 readKey` counts keys, not annotations: `disable=` is a key
        // whose value parses to nothing.
        let mut keys = 0;
        loop {
            let key_pos = (self.line, self.column);
            let key = self.read_key_name();
            if key.is_empty() {
                // `many1 (letter <|> char '-')` failed without consuming.
                break;
            }
            if !self.eat('=') {
                return self.fail_with("Expected '=' after directive key");
            }
            out.append(&mut self.read_value(&key, key_pos)?);
            keys += 1;
            self.line_whitespace();
        }
        if keys == 0 {
            return self.fail();
        }
        self.read_any_comment();
        // `void linefeed <|> eof <|> do { SC1125; many (noneOf "\n"); .. }`,
        // where `linefeed = optional carriageReturn >> char '\n'`: a carriage
        // return that is not followed by one has consumed input, so neither
        // `eof` nor the SC1125 recovery gets a turn and the file fails.
        if self.peek() == Some('\r') {
            self.carriage_return();
            if !self.eat('\n') {
                return self.fail();
            }
            self.line_whitespace();
            return Ok(out);
        }
        if !self.eat('\n') && !self.eof() {
            self.note_at(
                (self.line, self.column),
                Severity::ErrorC,
                1125,
                "Invalid key=value pair? Ignoring the rest of this directive starting here.",
            );
            while matches!(self.peek(), Some(c) if c != '\n') {
                self.bump();
            }
            self.eat('\n');
        }
        self.line_whitespace();
        Ok(out)
    }

    /// `many1 (letter <|> char '-')`, possibly empty (the caller decides).
    fn read_key_name(&mut self) -> String {
        self.take_while(|c| c.is_ascii_alphabetic() || c == '-')
    }

    /// The `case key of` in `readKey`.
    fn read_value(&mut self, key: &str, key_pos: (i64, i64)) -> Result<Vec<Annotation>, Fail> {
        let pos = (self.line, self.column);
        match key {
            "disable" => self.read_disable_value(),
            "enable" => self.plain_or_quoted(Self::read_enable_names),
            "source" => Ok(vec![Annotation::SourceOverride(self.read_word_value()?)]),
            "source-path" => Ok(vec![Annotation::SourcePath(self.read_word_value()?)]),
            // An unknown shell only draws SC1103; the override itself still
            // stands.
            "shell" => {
                let shell = self.read_word_value()?;
                if Dialect::from_name(&shell).is_none() {
                    self.note_at(
                        pos,
                        Severity::ErrorC,
                        1103,
                        "This shell type is unknown. Use e.g. sh or bash.",
                    );
                }
                Ok(vec![Annotation::ShellOverride(shell)])
            }
            "extended-analysis" => {
                let value = self.plain_or_quoted(Self::read_letters)?;
                let Some(mode) = read_extended_analysis_value(&value) else {
                    self.note_at(
                        pos,
                        Severity::ErrorC,
                        1146,
                        "Unknown extended-analysis value. Expected full/local/none (or true/false).",
                    );
                    return Ok(Vec::new());
                };
                Ok(vec![Annotation::ExtendedAnalysis(mode)])
            }
            "external-sources" => {
                let value = self.plain_or_quoted(Self::read_letters)?;
                Ok(match value.as_str() {
                    // Not sandboxed in an rc file, so `true` is allowed here.
                    "true" => vec![Annotation::ExternalSources(true)],
                    "false" => vec![Annotation::ExternalSources(false)],
                    _ => {
                        self.note_at(
                            pos,
                            Severity::ErrorC,
                            1145,
                            "Unknown external-sources value. Expected true/false.",
                        );
                        Vec::new()
                    }
                })
            }
            // `anyChar reluctantlyTill whitespace`
            _ => {
                self.note_at(
                    key_pos,
                    Severity::WarningC,
                    1107,
                    "This directive is unknown. It will be ignored.",
                );
                while matches!(self.peek(), Some(c) if !c.is_whitespace()) {
                    self.bump();
                }
                Ok(Vec::new())
            }
        }
    }

    /// `plainOrQuoted p = quoted p <|> p`: run `p` on the contents of a quoted
    /// value, or on the input directly.
    fn plain_or_quoted<T>(&mut self, p: impl Fn(&mut Self) -> Result<T, Fail>) -> Result<T, Fail> {
        let Some(quote @ ('\'' | '"')) = self.peek() else {
            return p(self);
        };
        self.bump();
        let (line, column) = (self.line, self.column);
        let inner = self.take_while(|c| c != quote && c != '\n');
        // `many1 $ noneOf (c:"\n")` — an empty pair of quotes fails, and the
        // opening quote is already consumed, so there is no going back to `p`.
        if inner.is_empty() {
            return self.fail();
        }
        if !self.eat(quote) {
            return self.fail_with("Missing terminating quote for directive.");
        }
        // `subParse start p str`, with `start` taken just after the opening
        // quote: the quoted text cannot span lines, so a failure inside it is
        // reported on this line, at its column from there.
        let mut sub = Self::new(&inner);
        sub.line = line;
        sub.column = column;
        p(&mut sub)
    }

    /// `many1 letter`.
    fn read_letters(&mut self) -> Result<String, Fail> {
        let s = self.take_while(|c| c.is_ascii_alphabetic());
        if s.is_empty() {
            return self.fail();
        }
        Ok(s)
    }

    /// `quoted (many1 anyChar) <|> (many1 $ noneOf " \n")`, as used by
    /// `source`, `source-path` and `shell`.
    fn read_word_value(&mut self) -> Result<String, Fail> {
        if let Some(q @ ('\'' | '"')) = self.peek() {
            self.bump();
            let inner = self.take_while(|c| c != q && c != '\n');
            if inner.is_empty() {
                return self.fail();
            }
            if !self.eat(q) {
                return self.fail_with("Missing terminating quote for directive.");
            }
            return Ok(inner);
        }
        let s = self.take_while(|c| c != ' ' && c != '\n');
        if s.is_empty() {
            return self.fail();
        }
        Ok(s)
    }

    /// `"disable"`: the value is read whole, as
    /// `quoted (many1 anyChar) <|> many1 (letter <|> digit <|> char '-' <|> char ',') <|> return ""`,
    /// and then parsed as a list of codes. A value that does not parse fails
    /// after the value, naming it.
    fn read_disable_value(&mut self) -> Result<Vec<Annotation>, Fail> {
        let value = if matches!(self.peek(), Some('\'' | '"')) {
            self.read_word_value()?
        } else {
            self.take_while(|c| c.is_alphabetic() || c.is_ascii_digit() || c == '-' || c == ',')
        };
        if let Some(annotations) = read_disable_list(&value) {
            return Ok(annotations);
        }
        self.fail_with(&unknown_disable_value_message(&value))
    }

    /// `readName `sepBy` char ','` for `enable=`, with
    /// `readName = many1 (letter <|> char '-')`.
    fn read_enable_names(&mut self) -> Result<Vec<Annotation>, Fail> {
        let mut out = Vec::new();
        let first = self.read_key_name();
        if first.is_empty() {
            // `sepBy` with no elements: nothing was consumed.
            return Ok(out);
        }
        out.push(Annotation::EnableComment(first));
        while self.eat(',') {
            let name = self.read_key_name();
            if name.is_empty() {
                return self.fail();
            }
            out.push(Annotation::EnableComment(name));
        }
        Ok(out)
    }
}

/// A configuration file's name and contents, as `siGetConfig` returns them.
pub type RawConfig = (String, String);

/// `siGetConfig` of `ioInterface` (`getConfig`): the `.shellcheckrc` that
/// applies to an input, merged with what its EditorConfig files say about it.
pub struct ConfigLookup {
    /// `--rcfile`, which replaces the `.shellcheckrc` search.
    rcfile: Option<String>,
    /// `getRcConfig`'s cache: the directory last searched and what was found,
    /// with `/` standing for the `--rcfile`.
    cache: RefCell<Option<(String, Option<RawConfig>)>>,
    /// `rcReadFailed`: set when an rc file could not be read, which ends the
    /// run with a failure status.
    rc_read_failed: Cell<bool>,
}

impl ConfigLookup {
    /// A lookup that reads `rcfile` in place of searching, when given.
    #[must_use]
    pub const fn new(rcfile: Option<String>) -> Self {
        Self {
            rcfile,
            cache: RefCell::new(None),
            rc_read_failed: Cell::new(false),
        }
    }

    /// Whether an rc file this lookup looked for could not be read: an
    /// unreadable `--rcfile`, or a `.shellcheckrc` that exists and fails to
    /// read.
    #[must_use]
    pub const fn rc_read_failed(&self) -> bool {
        self.rc_read_failed.get()
    }

    /// `getConfig`, parsed: returns the name and contents of .shellcheckrc for
    /// the given file, merged with any shellcheck.* directives found in
    /// applicable EditorConfig files.
    pub fn get(&self, filename: &str) -> Option<Config> {
        let rc = self.rc_config(filename);
        let ec = editor_config(filename);
        merge_configs(rc, ec).map(|(path, contents)| parse_contents(&path, &contents))
    }

    /// `getRcConfig`: an explicit `--rcfile` is read once and applied to every
    /// input; if unreadable, warn once and proceed with no config. Otherwise
    /// discover the rc config for the input by walking up from its directory
    /// to the filesystem root, then the user config dirs, and use the first
    /// candidate that exists (`findConfig`).
    ///
    /// For stdin (`-`) the current working directory is the starting point:
    /// `normalize` makes the name absolute against the CWD, as
    /// `canonicalizePath` does.
    fn rc_config(&self, filename: &str) -> Option<RawConfig> {
        let key = match self.rcfile {
            Some(_) => "/".to_string(),
            None => normalize_path(Path::new(filename))
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_string_lossy()
                .into_owned(),
        };
        if let Some((cached, result)) = &*self.cache.borrow()
            && *cached == key
        {
            return result.clone();
        }
        let on_rc_read_failure = || self.rc_read_failed.set(true);
        let result = self.rcfile.as_deref().map_or_else(
            // `findConfig`/`readConfig` select the FIRST candidate that EXISTS
            // (`rcFileExists`). A nearer existing-but-unreadable file is still
            // selected: the oracle reports the read error and uses an empty
            // config, rather than silently falling through to a parent or user
            // config.
            || {
                config_paths(&key)
                    .iter()
                    .find_map(|p| read_config_with(p, rc_file_exists, &on_rc_read_failure))
            },
            // We have a specified rcfile. Ignore normal rcfile resolution.
            |file| {
                let result = read_config_with(file, does_file_exist, &on_rc_read_failure);
                if result.is_none() {
                    eprintln!("Warning: unable to read --rcfile {file}");
                    on_rc_read_failure();
                }
                result
            },
        );
        *self.cache.borrow_mut() = Some((key, result.clone()));
        result
    }
}

/// `readConfig`: the contents of `file` if it exists. One that exists but
/// cannot be read is reported and counts as empty. The path is reported
/// verbatim in SC1134, as the oracle does.
#[must_use]
pub fn read_config(file: &str) -> Option<RawConfig> {
    read_config_with(file, does_file_exist, &|| {})
}

/// `readConfig fileExists onReadFailure file`: [`read_config`], with the test
/// for whether `file` exists, and what to do when it exists but cannot be
/// read.
fn read_config_with(
    file: &str,
    file_exists: fn(&str) -> bool,
    on_read_failure: &dyn Fn(),
) -> Option<RawConfig> {
    if !file_exists(file) {
        return None;
    }
    // `readConfig` goes through `inputFile`, so an rc file is decoded exactly
    // like a script: bytes, with an ISO-8859-1 fallback for invalid UTF-8.
    let contents = match std::fs::read(file) {
        Ok(bytes) => decode_bytes(&bytes),
        Err(e) => {
            eprintln!("{file}: {}", io_error_message(file, &e));
            on_read_failure();
            String::new()
        }
    };
    Some((file.to_string(), contents))
}

/// `rcFileExists`: a dangling symlink is a configured path even though its
/// target is absent.
fn rc_file_exists(file: &str) -> bool {
    does_file_exist(file)
        || (std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink())
            && !Path::new(file).is_dir())
}

/// `mergeConfigs`: the `.shellcheckrc` followed by the EditorConfig
/// directives, under the `.shellcheckrc`'s name, unless the EditorConfig
/// files were rejected.
#[must_use]
pub fn merge_configs(rc: Option<RawConfig>, ec: Option<RawConfig>) -> Option<RawConfig> {
    match (rc, ec) {
        (None, ec) => ec,
        (rc, None) => rc,
        (Some(_), Some(ec)) if is_rejection(&ec.1) => Some(ec),
        (Some((rc_path, rc)), Some((_, ec))) => Some((rc_path, format!("{rc}\n{ec}"))),
    }
}

/// `getEditorConfig`: Look for .editorconfig files in the target file's
/// directory and all its parents (as per the EditorConfig spec), plus the
/// global `${XDG_CONFIG_HOME}/editorconfig.ini` default.
///
/// `shellcheck.*` keys in matching sections are turned into directives. The
/// blobs are concatenated under the first contributing file's name.
#[must_use]
pub fn editor_config(filename: &str) -> Option<RawConfig> {
    let global = xdg_config_file("editorconfig.ini");
    editor_config_with(filename, global.as_deref())
}

/// `getEditorConfig` with the global EditorConfig file at `global`.
fn editor_config_with(filename: &str, global: Option<&str>) -> Option<RawConfig> {
    // Resolve the directory (to find .editorconfig files) but keep the leaf
    // filename as-is so that globs match the symlink name rather than the
    // resolved target.
    let filename = Path::new(filename);
    let dir = crate::paths::normalize_path(filename.parent().unwrap_or_else(|| Path::new(".")));
    let path = dir.join(filename.file_name().unwrap_or_default());
    let mut configs = dir_editor_configs(&dir);
    configs.extend(global.and_then(read_config));
    let contributions: Vec<RawConfig> = configs
        .iter()
        .filter_map(|config| directives_for(&path.to_string_lossy(), config))
        .collect();
    let (first, _) = contributions.first()?;
    Some((
        first.clone(),
        contributions
            .iter()
            .map(|(_, blob)| blob.as_str())
            .collect(),
    ))
}

/// `directivesFor`: for each EditorConfig file, report any invalid `root`
/// declaration (which takes priority) as a rejected config blob, otherwise
/// yield the matching shellcheck.* directives (invalid directives are reported
/// by `editorConfigDirectives` as a rejected blob so the .shellcheckrc parser
/// emits SC1134).
fn directives_for(path: &str, (file, contents): &RawConfig) -> Option<RawConfig> {
    let blob = match invalid_root_lines(contents).first() {
        Some(&line) => rejected_root(line),
        None => rshellcheck_core::editor_config::directives(
            contents,
            &make_relative_to(
                &Path::new(file)
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_string_lossy(),
                path,
            ),
        )?,
    };
    Some((file.clone(), blob))
}

/// `makeRelativeTo`: `path` below `dir`, or its file name when it is not.
fn make_relative_to(dir: &str, path: &str) -> String {
    let path = Path::new(path);
    let relative = path
        .strip_prefix(dir)
        .unwrap_or_else(|_| path.file_name().map_or_else(|| Path::new(""), Path::new));
    relative
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// `collectDirConfigs`: the `.editorconfig` files from `dir` upwards, nearest
/// first, up to the first that declares itself the root.
fn dir_editor_configs(dir: &Path) -> Vec<RawConfig> {
    let mut configs = Vec::new();
    for dir in dir.ancestors() {
        let current = read_config(&dir.join(".editorconfig").to_string_lossy());
        let is_root = current
            .as_ref()
            .is_some_and(|(_, contents)| is_editor_config_root(contents));
        configs.extend(current);
        if is_root {
            break;
        }
    }
    configs
}

/// `getConfigPaths`: get a list of candidate filenames. This includes
/// .shellcheckrc in all parent directories, plus the user's home dir and xdg
/// dir. The dot is optional for Windows and Snap users. In order:
/// `<dir>/.shellcheckrc` then `<dir>/shellcheckrc` at each level from `dir` up
/// to the root, followed by the user home and XDG config paths
/// (`defaultPaths`).
fn config_paths(dir: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for dir in Path::new(dir).ancestors() {
        paths.push(dir.join(".shellcheckrc").to_string_lossy().into_owned());
        paths.push(dir.join("shellcheckrc").to_string_lossy().into_owned());
    }
    paths.extend(default_paths());
    paths
}

/// `defaultPaths`: `getAppUserDataDirectory "shellcheckrc"` and then
/// `getXdgDirectory XdgConfig "shellcheckrc"`. On Unix-like systems these are
/// `$HOME/.shellcheckrc` and `$XDG_CONFIG_HOME/shellcheckrc`, the latter
/// under `$HOME/.config` by default. On Windows both sit in `%APPDATA%`
/// unless `%XDG_CONFIG_HOME%` is an absolute path.
fn default_paths() -> Vec<String> {
    app_user_data_directory("shellcheckrc")
        .into_iter()
        .chain(xdg_config_file("shellcheckrc"))
        .collect()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::options::parse_dialect;
    use rshellcheck_core::Dialect;
    use rshellcheck_core::interface::ExtendedAnalysisMode;
    use rshellcheck_core::interface::Shell;

    impl Config {
        fn disabled(&self) -> Vec<(i64, i64)> {
            self.annotations
                .iter()
                .filter_map(|a| match a {
                    Annotation::DisableComment(from, to) => Some((*from, *to)),
                    _ => None,
                })
                .collect()
        }

        fn enabled_checks(&self) -> Vec<String> {
            self.annotations
                .iter()
                .filter_map(|a| match a {
                    Annotation::EnableComment(name) => Some(name.clone()),
                    _ => None,
                })
                .collect()
        }

        /// `determineShell`: the first override, valid or not.
        fn shell(&self) -> Option<Dialect> {
            self.annotations
                .iter()
                .find_map(|a| match a {
                    Annotation::ShellOverride(s) => Some(s),
                    _ => None,
                })
                .and_then(|s| parse_dialect(s))
        }

        /// `getExtendedAnalysisDirective`: the first one.
        fn extended_analysis(&self) -> Option<ExtendedAnalysisMode> {
            self.annotations.iter().find_map(|a| match a {
                Annotation::ExtendedAnalysis(mode) => Some(*mode),
                _ => None,
            })
        }
    }

    /// The SC1134 suggestion for a `disable=` value that is not a list of
    /// codes, as the oracle renders it.
    fn unknown_disable_value(value: &str) -> String {
        format!("{}.", unknown_disable_value_message(value))
    }

    fn parse(contents: &str) -> Config {
        parse_contents("rc", contents)
    }

    fn ranges(contents: &str) -> Vec<(i64, i64)> {
        parse(contents).disabled()
    }

    /// The SC1134 message body the checker would build, or None if the file
    /// parsed.
    fn problem(contents: &str) -> Option<(i64, String)> {
        parse(contents)
            .parse_problem
            .map(|p| (p.line, p.suggestion))
    }

    #[test]
    fn prop_readAnnotation11() {
        let mut p = ConfigParser::new("external-sources='true'");
        assert!(p.read_annotation_without_prefix().is_ok() && p.eof());
    }

    /// `isOk readConfigKVs`: parses, with no notes or problems.
    fn is_ok(contents: &str) -> bool {
        let mut p = ConfigParser::new(contents);
        read_config_kvs(&mut p).is_ok() && p.notes.is_empty() && p.problems.is_empty()
    }

    #[test]
    fn prop_readConfigKVs1() {
        assert!(is_ok("disable=1234"));
    }
    #[test]
    fn prop_readConfigKVs2() {
        assert!(is_ok("# Comment\ndisable=1234 # Comment\n"));
    }
    #[test]
    fn prop_readConfigKVs3() {
        assert!(is_ok(""));
    }
    #[test]
    fn prop_readConfigKVs4() {
        assert!(is_ok("\n\n\n\n\t \n"));
    }
    #[test]
    fn prop_readConfigKVs5() {
        assert!(is_ok(
            "# shellcheck accepts annotation-like comments in rc files\ndisable=1234"
        ));
    }

    #[test]
    fn an_rc_file_that_is_not_valid_utf8_still_applies() {
        // `readConfig` reads the rc file through `inputFile` like any script,
        // so a stray byte in a comment does not discard the directives.
        let path = std::env::temp_dir().join("rshellcheck-rc-decode-test");
        std::fs::write(&path, b"# comment \xff here\ndisable=SC2086\n").unwrap();
        let (name, contents) =
            read_config(&path.display().to_string()).expect("rc file should be readable");
        let config = parse_contents(&name, &contents);
        assert_eq!(
            config.disabled().iter().map(|r| r.0).collect::<Vec<_>>(),
            vec![2086]
        );
        assert!(config.parse_problem.is_none());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn parses_single_disable() {
        assert_eq!(ranges("disable=SC1234"), vec![(1234, 1235)]);
    }

    #[test]
    fn strips_whole_line_and_trailing_comments() {
        assert_eq!(
            ranges("# a comment\ndisable=SC2148 # trailing comment\n"),
            vec![(2148, 2149)]
        );
    }

    #[test]
    fn ignores_blank_lines() {
        assert_eq!(parse("\n\n   \n\t\n"), Config::default());
    }

    #[test]
    fn disable_list_splits_and_accepts_sc_prefix_or_bare() {
        assert_eq!(
            ranges("disable=SC2086,2181"),
            vec![(2086, 2087), (2181, 2182)]
        );
    }

    #[test]
    fn disable_all_is_a_range() {
        // `readAll` is `DisableComment 0 1000000`, not a separate mode.
        assert_eq!(ranges("disable=all"), vec![(0, 1_000_000)]);
    }

    #[test]
    fn disable_range_keeps_endpoints() {
        assert_eq!(ranges("disable=2086-2089"), vec![(2086, 2089)]);
        // A huge range is two numbers, not a billion of them.
        assert_eq!(
            ranges("disable=SC1000-SC1000000000"),
            vec![(1000, 1_000_000_000)]
        );
    }

    #[test]
    fn multiple_disable_lines_accumulate() {
        assert_eq!(
            ranges("disable=SC2148\ndisable=SC2086\n"),
            vec![(2148, 2149), (2086, 2087)]
        );
    }

    #[test]
    fn several_directives_on_one_line() {
        // readConfigKVs is `many readAnnotationWithoutPrefix`, and one
        // annotation is `many1 readKey`: a line may carry several pairs.
        let c = parse("disable=SC2086 shell=sh\n");
        assert_eq!(c.disabled().len(), 1);
        assert_eq!(c.disabled()[0].0, 2086);
        assert_eq!(c.shell(), Some(Dialect::Sh));
        assert!(c.parse_problem.is_none());

        let c =
            parse("enable=require-variable-braces disable=SC1000-SC2000 extended-analysis=false");
        assert_eq!(
            c.enabled_checks(),
            vec!["require-variable-braces".to_string()]
        );
        assert_eq!(c.disabled().len(), 1);
        assert_eq!(c.extended_analysis(), Some(ExtendedAnalysisMode::None));
    }

    #[test]
    fn enable_appends_names() {
        assert_eq!(
            parse("enable=avoid-nullary-conditions,check-extra-masked-returns").enabled_checks(),
            vec![
                "avoid-nullary-conditions".to_string(),
                "check-extra-masked-returns".to_string()
            ]
        );
        // `sepBy` allows an empty list: `enable=` is not an error.
        let c = parse("enable=\n");
        assert_eq!(c.enabled_checks(), [] as [std::string::String; 0]);
        assert!(c.parse_problem.is_none());
    }

    #[test]
    fn shell_valid_and_invalid() {
        assert_eq!(parse("shell=bash").shell(), Some(Dialect::Bash));
        assert_eq!(parse("shell=sh").shell(), Some(Dialect::Sh));
        // Unknown dialect: SC1103 is discarded and there is no usable override.
        assert_eq!(parse("shell=fish").shell(), None);
        // Aliases route through parse_dialect (shellForExecutable).
        assert_eq!(parse("shell=ksh93").shell(), Some(Dialect::Ksh));
    }

    #[test]
    fn shell_accepts_an_added_dialect() {
        assert_eq!(parse("shell=posh").shell(), Some(Dialect::Posh));
        assert_eq!(
            check_with_rc(|| "shell=posh", script("[[ -n $1 ]]")),
            vec![3010]
        );
        assert_eq!(
            check_with_rc(|| "shell=bash", script("[[ -n $1 ]]")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn shell_keeps_first_override_even_if_unknown() {
        // determineShell takes the first ShellOverride and resolves that one, so
        // a valid override after an invalid one never applies.
        assert_eq!(parse("shell=sh\nshell=bash\n").shell(), Some(Dialect::Sh));
        assert_eq!(parse("shell=fish\nshell=sh\n").shell(), None);
    }

    #[test]
    fn quoted_values_are_unquoted() {
        assert_eq!(
            ranges("disable='SC2086,SC2181'"),
            vec![(2086, 2087), (2181, 2182)]
        );
        assert_eq!(parse("shell=\"bash\"").shell(), Some(Dialect::Bash));
        // An unterminated quote is a configuration parse failure.
        assert_eq!(
            problem("shell='bash\""),
            Some((1, "Missing terminating quote for directive..".to_string()))
        );
    }

    #[test]
    fn extended_analysis_first_wins() {
        for (value, mode) in [
            ("true", ExtendedAnalysisMode::Full),
            ("full", ExtendedAnalysisMode::Full),
            ("local", ExtendedAnalysisMode::Local),
            ("false", ExtendedAnalysisMode::None),
            ("none", ExtendedAnalysisMode::None),
        ] {
            assert_eq!(
                parse(&format!("extended-analysis={value}")).extended_analysis(),
                Some(mode)
            );
        }
        // getExtendedAnalysisDirective is listToMaybe: the first one wins.
        assert_eq!(
            parse("extended-analysis=false\nextended-analysis=true\n").extended_analysis(),
            Some(ExtendedAnalysisMode::None)
        );
        // Unrecognised value draws SC1146 (discarded) and no annotation.
        assert_eq!(parse("extended-analysis=maybe").extended_analysis(), None);
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let c = parse("severity=error\ninclude=SC1000\nbogus=stuff\ndisable=SC2148");
        // severity/include/bogus are not rc directives -> SC1107, discarded.
        assert_eq!(
            c.disabled().iter().map(|r| r.0).collect::<Vec<_>>(),
            vec![2148]
        );
        assert_eq!(c.enabled_checks(), [] as [std::string::String; 0]);
        assert!(c.parse_problem.is_none());
    }

    #[test]
    fn source_directives_are_kept() {
        let c = parse("external-sources=true\nsource-path=/x\nsource=lib.sh");
        assert_eq!(
            c.annotations,
            vec![
                Annotation::ExternalSources(true),
                Annotation::SourcePath("/x".to_string()),
                Annotation::SourceOverride("lib.sh".to_string()),
            ]
        );
        assert!(c.parse_problem.is_none());
    }

    #[test]
    fn malformed_lines_are_a_parse_failure() {
        // A key with no '=' is the common case (SC1134, and nothing applies).
        assert_eq!(
            problem("disable SC2086"),
            Some((1, "Expected '=' after directive key.".to_string()))
        );
        // ... and it discards the directives that did parse.
        let c = parse("disable=SC2086\noops here\n");
        assert_eq!(c.disabled(), [] as [(i64, i64); 0]);
        assert_eq!(
            c.parse_problem.map(|p| (p.line, p.suggestion)),
            Some((2, "Expected '=' after directive key.".to_string()))
        );
        // Garbage that cannot even start a key fails at `eof` instead, whose
        // suggestion depends on whether a directive was read first.
        assert_eq!(
            problem("!!!\n"),
            Some((1, "Expected whitespace.".to_string()))
        );
        assert_eq!(
            problem("# c\n=x\n"),
            Some((2, "Expected whitespace.".to_string()))
        );
        assert_eq!(problem("disable=SC2086\n\n!!!\n"), Some((3, String::new())));
        // A key whose value is missing entirely fails without a message.
        assert_eq!(problem("shell=\n"), Some((1, String::new())));
        assert_eq!(problem("disable=''\n"), Some((1, String::new())));
        assert_eq!(
            problem("disable=SC2086,\n"),
            Some((1, unknown_disable_value("SC2086,")))
        );
        assert_eq!(
            problem("disable=S\n"),
            Some((1, unknown_disable_value("S")))
        );
    }

    #[test]
    fn trailing_garbage_after_a_pair_is_not_a_failure() {
        // `readAnnotationWithoutPrefix` notes SC1125 and skips the rest of the
        // line.
        let c = parse("disable=SC2086 !!!\n");
        assert!(c.parse_problem.is_none());
        assert_eq!(c.disabled().len(), 1);
        assert_eq!(
            c.parse_notes
                .iter()
                .map(|n| (n.line, n.column, n.code))
                .collect::<Vec<_>>(),
            [(1, 16, 1125)]
        );
        // A disable value that is not a list of codes is named.
        assert_eq!(
            problem("disable=x\n"),
            Some((1, unknown_disable_value("x")))
        );
    }

    #[test]
    fn comments_and_continuations() {
        assert!(parse("# c\n").parse_problem.is_none());
        // A comment contributes nothing to `spacing`'s result, so a last one
        // with no newline after it fails `allspacingOrFail` having consumed it.
        assert_eq!(
            problem("# c"),
            Some((1, "Expected whitespace.".to_string()))
        );
        // An annotation-like comment is one `readComment` refuses, so it goes
        // to `readAnyComment` instead -- and then even the newline is optional.
        assert!(parse("# shellcheck disable=SC2086").parse_problem.is_none());
        assert_eq!(
            ranges("# shellcheck accepts this\ndisable=1234"),
            vec![(1234, 1235)]
        );
        // `spacing` collects no characters for a line continuation, so
        // `allspacingOrFail` fails after consuming one: the file is rejected.
        assert_eq!(
            problem("\\\ndisable=SC2086\n"),
            Some((2, "Expected whitespace.".to_string()))
        );
        // ... unless something else on the line contributed whitespace.
        assert_eq!(ranges("  \\\n  # c\ndisable=SC2086\n"), vec![(2086, 2087)]);
    }

    #[test]
    fn carriage_returns() {
        // `linefeed = optional carriageReturn >> char '\n'`: CRLF is fine
        // (SC1017 aside, which is a problem on the rc file, not on the script).
        assert_eq!(
            ranges("disable=SC2086\r\ndisable=SC2154\r\n"),
            vec![(2086, 2087), (2154, 2155)]
        );
        // A carriage return with no linefeed after it is fatal, wherever it is.
        assert_eq!(problem("disable=SC2086\rjunk\n"), Some((1, String::new())));
        assert_eq!(problem("disable=SC2086\r"), Some((1, String::new())));
        assert_eq!(problem("\rdisable=SC2086\n"), Some((1, String::new())));
    }

    #[test]
    fn merge_into_hands_over_the_annotations_in_order() {
        let rc = parse("disable=SC2086 enable=foo shell=sh extended-analysis=false");
        let mut spec = CheckSpec {
            shell_type_override: Some(Shell::Bash),
            extended_analysis: Some(ExtendedAnalysisMode::Full),
            ..CheckSpec::default()
        };
        merge_into(&mut spec, &rc);
        let directives = spec.rc.clone().expect("rc directives");
        assert_eq!(
            directives.annotations,
            vec![
                Annotation::DisableComment(2086, 2087),
                Annotation::EnableComment("foo".to_string()),
                Annotation::ShellOverride("sh".to_string()),
                Annotation::ExtendedAnalysis(ExtendedAnalysisMode::None),
            ]
        );
        assert!(directives.parse_problem.is_none());
        assert_eq!(spec.shell_type_override, Some(Shell::Bash));
        assert_eq!(spec.extended_analysis, Some(ExtendedAnalysisMode::Full));
        assert_eq!(spec.optional_checks, [] as [String; 0]);
    }

    #[test]
    fn a_parse_failure_is_positioned_where_the_oracle_puts_it() {
        let at = |contents: &str| {
            parse(contents)
                .parse_problem
                .map(|p| (p.line, p.column, p.suggestion))
        };
        let expected =
            |line, column, suggestion: &str| Some((line, column, suggestion.to_string()));
        assert_eq!(
            at("disable SC2086"),
            expected(1, 8, "Expected '=' after directive key.")
        );
        assert_eq!(
            at("disable=SC2086\noops here\n"),
            expected(2, 5, "Expected '=' after directive key.")
        );
        // A tab advances to the next multiple of eight; the formatters untab.
        assert_eq!(
            at("\tdisable SC2086"),
            expected(1, 16, "Expected '=' after directive key.")
        );
        assert_eq!(
            at("disable='SC2086"),
            expected(1, 16, "Missing terminating quote for directive..")
        );
        // A disable value that does not parse fails after the value.
        assert_eq!(
            at("disable=S"),
            expected(1, 10, &unknown_disable_value("S"))
        );
        assert_eq!(
            at("x\r"),
            expected(1, 2, "Expected '=' after directive key.")
        );
        assert_eq!(at("disable=SC2086\n  \"x\n"), expected(2, 3, ""));
        assert_eq!(at("\\\nx"), expected(2, 1, "Expected whitespace."));
    }

    /// `checkWithEditorConfig`: shellcheck.* directives extracted from an
    /// EditorConfig file are merged into the same "key=value" blob as
    /// .shellcheckrc. We simulate that here by feeding
    /// `editorConfigDirectives`' output through the rc parser.
    fn with_editor_config(ec: &str, name: &str) -> Config {
        let blob = rshellcheck_core::editor_config::directives(ec, name).unwrap_or_default();
        parse_contents(".editorconfig", &blob)
    }

    #[test]
    fn prop_editorConfigAppliesKnownShell() {
        let c = with_editor_config("[foo]\nshellcheck.shell=bash\n", "foo");
        assert_eq!(c.shell(), Some(Dialect::Bash));
        assert!(c.parse_problem.is_none());
    }

    #[test]
    fn prop_editorConfigAppliesDisable() {
        let c = with_editor_config("[foo]\nshellcheck.disable=SC2086\n", "foo");
        assert_eq!(c.disabled(), vec![(2086, 2087)]);
        assert!(c.parse_problem.is_none());
    }

    // An unknown shell can't be applied silently; it surfaces as a config
    // parse error (SC1134) rather than being dropped.
    #[test]
    fn prop_editorConfigUnknownShellIsReported() {
        let problem = with_editor_config("[foo]\nshellcheck.shell=fish\n", "foo")
            .parse_problem
            .expect("SC1134");
        assert_eq!((problem.line, problem.column), (2, 8));
    }

    // EditorConfig has no inline comments, so a '#'-prefixed value is
    // reported as a config error (SC1134) instead of being eaten.
    #[test]
    fn prop_editorConfigCommentValueIsReported() {
        let problem = with_editor_config("[foo]\nshellcheck.disable=#abc\n", "foo")
            .parse_problem
            .expect("SC1134");
        assert_eq!(problem.line, 2);
    }

    // A directive in a section whose glob does not match the file is not
    // applied (and produces no config error).
    #[test]
    fn prop_editorConfigNonMatchingSectionIgnored() {
        assert_eq!(
            with_editor_config("[bar]\nshellcheck.disable=SC2086\n", "foo"),
            Config::default()
        );
    }

    #[test]
    fn merge_configs_appends_the_editor_config_unless_it_was_rejected() {
        let rc = || Some(("/p/.shellcheckrc".to_string(), "disable=SC2086".to_string()));
        let ec = |blob: &str| Some(("/p/.editorconfig".to_string(), blob.to_string()));
        assert_eq!(merge_configs(None, None), None);
        assert_eq!(merge_configs(rc(), None), rc());
        assert_eq!(merge_configs(None, ec("shell=sh\n")), ec("shell=sh\n"));
        assert_eq!(
            merge_configs(rc(), ec("shell=sh\n")),
            Some((
                "/p/.shellcheckrc".to_string(),
                "disable=SC2086\nshell=sh\n".to_string()
            ))
        );
        let rejected = "\n\ninvalid editorconfig value\n";
        assert_eq!(merge_configs(rc(), ec(rejected)), ec(rejected));
    }

    #[test]
    fn make_relative_to_strips_whole_directories() {
        assert_eq!(make_relative_to("/a", "/a/b/c.sh"), "b/c.sh");
        assert_eq!(make_relative_to("/", "/c.sh"), "c.sh");
        assert_eq!(make_relative_to("/a/b", "/a/c.sh"), "c.sh");
        assert_eq!(make_relative_to("/ab", "/abc/d.sh"), "d.sh");
    }

    #[cfg(windows)]
    #[test]
    fn make_relative_to_uses_slashes_for_native_editorconfig_globs() {
        assert_eq!(make_relative_to(r"C:\a", r"C:\a\sub\x.sh"), "sub/x.sh");
        assert_eq!(make_relative_to(r"C:\a", r"D:\a\x.sh"), "x.sh");
        assert_eq!(
            make_relative_to(r"\\?\C:\a", r"\\?\C:\a\sub\x.sh"),
            "sub/x.sh"
        );
        assert_eq!(
            make_relative_to(r"\\server\share", r"\\server\share\sub\x.sh"),
            "sub/x.sh"
        );
    }

    /// A directory tree under the temp dir, removed on drop.
    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root =
                std::env::temp_dir().join(format!("rshellcheck-{name}-{}", std::process::id()));
            for (path, contents) in files {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            Self(std::fs::canonicalize(root).unwrap())
        }

        fn path(&self, path: &str) -> String {
            self.0.join(path).display().to_string()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn editor_config_collects_upwards_then_the_global_file() {
        let tree = Tree::new(
            "ec-collect",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.sh]\nshellcheck.disable=SC2154\n",
                ),
                ("inner/.editorconfig", "[sub/*.sh]\nshellcheck.shell=bash\n"),
                ("inner/sub/x.sh", ""),
                ("global.ini", "[*]\nshellcheck.extended-analysis=false\n"),
            ],
        );
        let (name, blob) =
            editor_config_with(&tree.path("inner/sub/x.sh"), Some(&tree.path("global.ini")))
                .expect("contributions");
        assert_eq!(name, tree.path("inner/.editorconfig"));
        let c = parse_contents(&name, &blob);
        assert!(c.parse_problem.is_none());
        assert_eq!(c.shell(), Some(Dialect::Bash));
        assert_eq!(c.disabled(), vec![(2154, 2155)]);
        assert_eq!(c.extended_analysis(), Some(ExtendedAnalysisMode::None));
    }

    #[test]
    fn editor_config_stops_at_the_root_and_rejects_an_invalid_root() {
        let tree = Tree::new(
            "ec-root",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.sh]\nshellcheck.disable=SC2154\n",
                ),
                (
                    "a/.editorconfig",
                    "root = true\n[*.sh]\nshellcheck.shell=sh\n",
                ),
                ("a/x.sh", ""),
                (
                    "b/.editorconfig",
                    "# c\nroot = maybe\n[*.sh]\nshellcheck.shell=sh\n",
                ),
                ("b/x.sh", ""),
            ],
        );
        let (name, blob) = editor_config_with(&tree.path("a/x.sh"), None).expect("root");
        assert_eq!(name, tree.path("a/.editorconfig"));
        let c = parse_contents(&name, &blob);
        assert_eq!(c.shell(), Some(Dialect::Sh));
        assert_eq!(c.disabled(), [] as [(i64, i64); 0]);

        let (name, blob) = editor_config_with(&tree.path("b/x.sh"), None).expect("rejected");
        assert_eq!(name, tree.path("b/.editorconfig"));
        assert!(!is_rejection(&blob));
        let c = parse_contents(&name, &blob);
        assert_eq!(c.disabled(), [] as [(i64, i64); 0]);
        let problem = c.parse_problem.expect("SC1134");
        assert_eq!((problem.line, problem.column), (2, 8));
    }

    #[test]
    fn editor_config_is_nothing_without_a_matching_section() {
        let tree = Tree::new(
            "ec-none",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.py]\nshellcheck.shell=sh\n",
                ),
                ("x.sh", ""),
            ],
        );
        assert_eq!(editor_config_with(&tree.path("x.sh"), None), None);
    }

    #[test]
    fn merge_into_a_broken_rc_applies_nothing() {
        let rc = parse("disable=SC2086\nnot a directive\n");
        let mut spec = CheckSpec::default();
        merge_into(&mut spec, &rc);
        let directives = spec.rc.expect("rc directives");
        assert_eq!(directives.annotations, [] as [Annotation; 0]);
        assert_eq!(spec.optional_checks, [] as [std::string::String; 0]);
        let problem = directives.parse_problem.expect("SC1134 problem");
        assert_eq!(problem.filename, "rc");
        assert_eq!(problem.line, 2);
        assert_eq!(problem.suggestion, "Expected '=' after directive key.");
    }

    type Finder = fn(&str, Option<bool>, &[String], &str) -> String;

    /// `mockedSystemInterface` with `siFindSource` replaced.
    struct Resolver {
        files: rshellcheck_core::interface::MockSystem,
        find: Finder,
    }

    impl rshellcheck_core::interface::System for Resolver {
        fn read_file(
            &self,
            external_sources: Option<bool>,
            file: &str,
        ) -> Result<String, rshellcheck_core::interface::ErrorMessage> {
            self.files.read_file(external_sources, file)
        }

        fn find_source(
            &self,
            current_script: &str,
            external_sources: Option<bool>,
            source_paths: &[String],
            name: &str,
        ) -> String {
            (self.find)(current_script, external_sources, source_paths, name)
        }
    }

    /// `checkWithRcIncludesAndSourcePath`. `mockRcFile` is never read when
    /// `csIgnoreRC` is set, so neither is `rc`.
    fn check_with_rc_includes(
        rc: impl FnOnce() -> &'static str,
        includes: &[(&str, &str)],
        find: Finder,
        mut spec: CheckSpec,
    ) -> Vec<i64> {
        if !spec.ignore_rc {
            merge_into(&mut spec, &parse_contents(".shellcheckrc", rc()));
        }
        let sys = std::rc::Rc::new(Resolver {
            files: rshellcheck_core::interface::MockSystem::new(includes),
            find,
        });
        let mut codes: Vec<i64> = rshellcheck_core::checker::check_script_with(sys, &spec)
            .comments
            .iter()
            .map(|c| c.comment.code)
            .collect();
        codes.sort_unstable();
        codes
    }

    /// `checkWithRc`.
    fn check_with_rc(rc: impl FnOnce() -> &'static str, spec: CheckSpec) -> Vec<i64> {
        check_with_rc_includes(rc, &[], |_, _, _, name| name.to_string(), spec)
    }

    fn script(s: &str) -> CheckSpec {
        CheckSpec {
            script: s.to_string(),
            ..CheckSpec::default()
        }
    }

    fn sourcing(s: &str) -> CheckSpec {
        CheckSpec {
            filename: "dir/myscript".to_string(),
            check_sourced: true,
            ..script(s)
        }
    }

    #[test]
    fn prop_readsRcFile() {
        assert_eq!(
            check_with_rc(|| "disable=2086", script("#!/bin/sh\necho $1")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessRc() {
        assert_eq!(
            check_with_rc(|| "shell=ksh\n", script("#!/bin/bash\ntrue|&")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessDirectiveOverridesRc() {
        assert_eq!(
            check_with_rc(
                || "shell=bash\n",
                script("#!/bin/bash\n#shellcheck shell=ksh\ntrue|&")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_canUseNoRC() {
        let spec = CheckSpec {
            ignore_rc: true,
            ..script("#!/bin/sh\necho $1")
        };
        assert_eq!(check_with_rc(|| "disable=2086", spec), vec![2086]);
    }

    #[test]
    fn prop_NoRCWontLookAtFile() {
        let spec = CheckSpec {
            ignore_rc: true,
            ..script("#!/bin/sh\necho $1")
        };
        assert_eq!(check_with_rc(|| panic!("Fail"), spec), vec![2086]);
    }

    #[test]
    fn prop_brokenRcGetsWarning() {
        assert_eq!(
            check_with_rc(|| "rofl", script("#!/bin/sh\necho $1")),
            vec![1134, 2086]
        );
    }

    #[test]
    fn prop_unknownRcDirectiveGetsWarning() {
        assert_eq!(
            check_with_rc(|| "foo=bar", script("#!/bin/sh\necho $1")),
            vec![1107, 2086]
        );
    }

    #[test]
    fn rc_notes_and_problems_are_reported_where_the_oracle_puts_them() {
        let notes = |contents: &str| {
            let c = parse(contents);
            let at = |n: &RcParseNote| (n.line, n.column, n.code);
            (
                c.parse_notes.iter().map(at).collect::<Vec<_>>(),
                c.parse_problems.iter().map(at).collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            notes("foo=bar\nshell=zzz disable=SC1000 extended-analysis=maybe external-sources=x\n"),
            (
                vec![(1, 1, 1107), (2, 7, 1103), (2, 44, 1146), (2, 67, 1145)],
                vec![]
            )
        );
        assert_eq!(
            notes("disable=SC2086\u{a0}shell=sh\n"),
            (vec![(1, 15, 1018)], vec![])
        );
        assert_eq!(notes("disable=SC2086\r\n"), (vec![], vec![(1, 15, 1017)]));
        // A problem stands when the file does not parse; its notes do not.
        let c = parse("foo=bar\ndisable=SC2086\rjunk\n");
        assert!(c.parse_problem.is_some());
        assert_eq!(c.parse_notes, []);
        assert_eq!(c.parse_problems.len(), 1);
    }

    #[test]
    fn a_script_level_disable_drops_rc_notes_and_problems() {
        // `isScriptLevelDisabled`: the rc file's own `disable=` and the
        // script's both cover what the rc file reported.
        assert_eq!(
            check_with_rc(|| "disable=SC1107\nfoo=bar", script("#!/bin/sh\necho $1")),
            vec![2086]
        );
        assert_eq!(
            check_with_rc(
                || "foo=bar",
                script("#!/bin/sh\n# shellcheck disable=SC1107\necho $1")
            ),
            vec![2086]
        );
        assert_eq!(
            check_with_rc(
                || "foo bar",
                script("#!/bin/sh\n# shellcheck disable=SC1134\necho $1")
            ),
            vec![2086]
        );
        // A script that does not parse drops the notes but no problem.
        assert_eq!(
            check_with_rc(|| "foo=bar", script("#!/bin/sh\necho $1\nif\n")),
            vec![1072, 1073]
        );
        assert_eq!(
            check_with_rc(|| "disable=SC1017\r\n", script("#!/bin/sh\necho $1\nif\n")),
            vec![1017, 1072, 1073]
        );
    }

    #[test]
    fn prop_canEnableOptionalsWithRc() {
        assert_eq!(
            check_with_rc(
                || "enable=avoid-nullary-conditions",
                script("#!/bin/sh\n[ \"$1\" ]")
            ),
            vec![2244]
        );
    }

    #[test]
    fn prop_rcCanAllowExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=true",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(true), "mylib")
                    );
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_rcCanDenyExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=false",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(false), "mylib")
                    );
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_rcCanLeaveExternalSourcesUnspecified() {
        assert_eq!(
            check_with_rc_includes(
                || "",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!((script, external, name), ("dir/myscript", None, "mylib"));
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_fileCanDisableExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=true",
                &[("withExternal", "echo $1"), ("withoutExternal", "_=`foo`")],
                |script, external, _, name| {
                    match (script, external, name) {
                        ("dir/myscript", Some(true), "withExternal")
                        | ("dir/myscript", Some(false), "withoutExternal") => name.to_string(),
                        unexpected => panic!("Unexpected {unexpected:?}"),
                    }
                },
                sourcing(
                    "#!/bin/bash\ntrue\nsource withExternal\n# shellcheck external-sources=false\nsource withoutExternal"
                ),
            ),
            vec![2006, 2086]
        );
    }

    #[test]
    fn prop_fileCannotEnableExternalSources2() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=false",
                &[("foo", "true")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(false), "foo")
                    );
                    "foo".to_string()
                },
                sourcing("#!/bin/bash\n# shellcheck external-sources=true\nsource foo"),
            ),
            vec![1144]
        );
    }

    #[test]
    fn prop_rcCanSuppressEarlyProblems1() {
        assert_eq!(
            check_with_rc(|| "disable=1071", script("#!/usr/bin/python\necho $1")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_rcCanSuppressEarlyProblems2() {
        assert_eq!(
            check_with_rc(|| "disable=1104", script("!/bin/bash\necho 'hello world'")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_rcCanSuppressDfa() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=false",
                script("#!/bin/sh\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileCanSuppressDfa() {
        assert_eq!(
            check_with_rc(
                || "",
                script("#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileWinsWhenSuppressingDfa1() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=true",
                script("#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileWinsWhenSuppressingDfa2() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=false",
                script("#!/bin/sh\n# shellcheck extended-analysis=true\nexit; foo;")
            ),
            vec![2317]
        );
    }

    #[test]
    fn prop_flagWinsWhenSuppressingDfa1() {
        let spec = CheckSpec {
            extended_analysis: Some(ExtendedAnalysisMode::Full),
            ..script("#!/bin/sh\n# shellcheck extended-analysis=none\nexit; foo;")
        };
        assert_eq!(
            check_with_rc(|| "extended-analysis=false", spec),
            vec![2317]
        );
    }

    #[test]
    fn prop_flagWinsWhenSuppressingDfa2() {
        let spec = CheckSpec {
            extended_analysis: Some(ExtendedAnalysisMode::None),
            ..script("#!/bin/sh\n# shellcheck extended-analysis=full\nexit; foo;")
        };
        assert_eq!(
            check_with_rc(|| "extended-analysis=true", spec),
            Vec::<i64>::new()
        );
    }
}
