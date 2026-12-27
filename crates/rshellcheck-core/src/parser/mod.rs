//! Port of `ShellCheck.Parser` (recursive descent).
//!
//! The Haskell parser is Parsec-based over a monad-transformer stack carrying an
//! id counter, a `Id -> (start,end)` position map, buffered parse notes, and a
//! pending-here-doc queue. This is a hand-written recursive-descent equivalent:
//!
//! - [`Parser`] holds the input as a `Vec<char>` with an index and running
//!   1-based line/column (tabs advance to the next multiple of 8, matching
//!   Parsec's default `updatePosString`).
//! - Backtracking uses explicit checkpoint/restore of the cursor. Alternatives
//!   backtrack freely (PEG-like); ShellCheck's grammar uses `try` pervasively so
//!   this matches its accepted-input behaviour. Divergences in *error* handling
//!   are refined against the conformance harness.
//! - Node ids are allocated in creation order; each records its `(start,end)`
//!   span into the position map, exactly as `getNextIdBetween`.
//! - Parse *notes* are buffered and dropped if the whole parse fails; parse
//!   *problems* are always emitted. (`ShellCheck.Parser.parseNote` vs
//!   `parseProblem`.)

use self::bash_refusals::READ_AS_MEANT;
pub(crate) use self::bash_refusals::refusals_of_bash;
use self::located_syntax_error::LocatedSyntaxError;
use self::located_syntax_error::NestedText;
use self::sources::AskedOnce;
use self::syntax_errors::Blame;
use crate::ast::Annotation;
use crate::ast::AssignmentMode;
use crate::ast::CaseClause;
use crate::ast::CaseType;
use crate::ast::ConditionType;
use crate::ast::Dashed;
use crate::ast::Id;
use crate::ast::IfClause;
use crate::ast::InnerToken;
use crate::ast::Piped;
use crate::ast::Quoted;
use crate::ast::Token;
use crate::ast_lib;
use crate::dialect::Dialect;
use crate::interface::NoExternalSources;
use crate::interface::Position as FilePosition;
use crate::interface::Severity;
use crate::interface::Shell;
use crate::interface::System;
use crate::interface::columns;
use crate::parser::directives::DirectivePlace;
use crate::parser::directives::MisplacedDirective;
use crate::syntax_error::Construct;
use crate::syntax_error::SyntaxError;
use reblessive::Stk;
use std::collections::BTreeMap;
use std::hash::DefaultHasher;
use std::hash::Hash as _;
use std::hash::Hasher as _;
use std::ops::Range;
use std::rc::Rc;

mod arithmetic;
mod bash_refusals;
mod commands;
mod compound;
mod conditions;
mod directives;
mod located_syntax_error;
mod sources;
mod syntax_errors;
#[cfg(test)]
mod tests;
mod words;

pub use directives::read_disable_list;
pub use directives::read_extended_analysis_value;
pub use directives::unknown_disable_value_message;

/// `ShellCheck.Data.commonCommands` — used by the SC1014 parser note to detect
/// a command mistakenly used as a `[ .. ]`/`[[ .. ]]` test operand.
const COMMON_COMMANDS: &[&str] = &[
    "admin",
    "alias",
    "ar",
    "asa",
    "at",
    "awk",
    "basename",
    "batch",
    "bc",
    "bg",
    "break",
    "c99",
    "cal",
    "cat",
    "cd",
    "cflow",
    "chgrp",
    "chmod",
    "chown",
    "cksum",
    "cmp",
    "colon",
    "comm",
    "command",
    "compress",
    "continue",
    "cp",
    "crontab",
    "csplit",
    "ctags",
    "cut",
    "cxref",
    "date",
    "dd",
    "delta",
    "df",
    "diff",
    "dirname",
    "dot",
    "du",
    "echo",
    "ed",
    "env",
    "eval",
    "ex",
    "exec",
    "exit",
    "expand",
    "export",
    "expr",
    "fc",
    "fg",
    "file",
    "find",
    "fold",
    "fuser",
    "gencat",
    "get",
    "getconf",
    "getopts",
    "gettext",
    "grep",
    "hash",
    "head",
    "iconv",
    "ipcrm",
    "ipcs",
    "jobs",
    "join",
    "kill",
    "lex",
    "link",
    "ln",
    "locale",
    "localedef",
    "logger",
    "logname",
    "lp",
    "ls",
    "m4",
    "mailx",
    "make",
    "man",
    "mesg",
    "mkdir",
    "mkfifo",
    "more",
    "msgfmt",
    "mv",
    "newgrp",
    "ngettext",
    "nice",
    "nl",
    "nm",
    "nohup",
    "od",
    "paste",
    "patch",
    "pathchk",
    "pax",
    "pr",
    "printf",
    "prs",
    "ps",
    "pwd",
    "read",
    "readlink",
    "readonly",
    "realpath",
    "renice",
    "return",
    "rm",
    "rmdel",
    "rmdir",
    "sact",
    "sccs",
    "sed",
    "set",
    "sh",
    "shift",
    "sleep",
    "sort",
    "split",
    "strings",
    "strip",
    "stty",
    "tabs",
    "tail",
    "talk",
    "tee",
    "test",
    "time",
    "timeout",
    "times",
    "touch",
    "tput",
    "tr",
    "trap",
    "tsort",
    "tty",
    "type",
    "ulimit",
    "umask",
    "unalias",
    "uname",
    "uncompress",
    "unexpand",
    "unget",
    "uniq",
    "unlink",
    "unset",
    "uucp",
    "uudecode",
    "uuencode",
    "uustat",
    "uux",
    "val",
    "vi",
    "wait",
    "wc",
    "what",
    "who",
    "write",
    "xargs",
    "xgettext",
    "yacc",
    "zcat",
];

/// A place in the file a parser reads: a [`FilePosition`] without the file
/// name. The parser names the file only where it reports a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Position {
    /// `posLine`: the 1-based source line.
    line: i64,
    /// `posColumn`: the 1-based source column, where tabs are 8.
    column: i64,
}

/// A pending parse note/problem (SC1xxx), before id/position resolution.
#[derive(Debug, Clone)]
pub struct ParseNote {
    /// Where the note starts.
    pub start: FilePosition,
    /// Where the note ends.
    pub end: FilePosition,
    /// How serious the note is.
    pub severity: Severity,
    /// The `SC` code number.
    pub code: i64,
    /// The message text.
    pub message: String,
}

/// Result of parsing a script.
pub struct ParseOutput {
    /// `prRoot`: the script's root token, if the parse succeeded.
    pub root: Option<Token>,
    /// `prComments`: the parse notes and problems.
    pub notes: Vec<ParseNote>,
    /// `prTokenPositions`: each token's start and end.
    pub positions: BTreeMap<Id, (FilePosition, FilePosition)>,
    /// The sourced files that were read, by resolved name, each once, in the
    /// order they were first read.
    pub sources: Vec<String>,
}

/// Result of [`parse_script_detailed`].
#[non_exhaustive]
pub struct DetailedParse {
    /// What [`parse_script_spec`] returns for the same script.
    pub output: ParseOutput,
    /// The syntax error that stopped the parser. `output.root` can be there next
    /// to it: ShellCheck keeps the commands before an unmatched keyword.
    ///
    /// It is there wherever `output.notes` has SC1070, SC1072, SC1088 or SC1089.
    /// A `disable=` directive hides it with that comment, and then a later error
    /// can be the first one. SC1133 is a second comment on some errors past the
    /// last command, and those are there with either. A directive on a command
    /// does not hide SC1072 inside its backticks.
    pub syntax_error: Option<SyntaxError>,
    /// The dialect the script was read as.
    pub dialect: Dialect,
    /// The bytes of each keyword of a compound command that the shell reads, in a script that
    /// upstream misreads. Empty for another script. `output` can hold a keyword as the name of a
    /// command: a script that does not parse is read again as upstream reads it, which misses a
    /// keyword that a line continuation splits, and with a `for` the `in` that belongs to it.
    pub keywords: Vec<Range<usize>>,
    /// What the parser made of the script as the shell reads it, where that reading stops the shell
    /// and `output` holds upstream's reading, which finds no end to the script.
    pub(crate) refused_by_the_shell: Option<Box<ParseOutput>>,
    /// Where the parser read what the author meant and bash reads something else, also where a
    /// directive disables the comment on it.
    misread: Vec<FilePosition>,
}

/// Cursor snapshot for backtracking.
#[derive(Clone, Copy)]
struct Mark {
    idx: usize,
    line: i64,
    col: i64,
    /// Whether the parse had already committed when the mark was taken, so a
    /// `reset` can tell "we backtracked over a point of no return" from an
    /// ordinary rewind. See [`Parser::backtracked_over_commitment`].
    #[cfg(debug_assertions)]
    committed: bool,
}

/// The state of the parser at one place, for [`Parser::go_back_to`].
struct Checkpoint {
    mark: Mark,
    notes: usize,
    problems: usize,
    contexts: ContextStack,
    annotations: Vec<AnnContext>,
    committed: bool,
    frozen: Option<ContextStack>,
    failure: Option<Failure>,
    pending: Vec<PendingHereDoc>,
    bodies: usize,
    syntax_errors: usize,
    keywords: usize,
    outcome: Outcome,
}

type PResult<T> = Result<T, ()>;

// Speculation and failures retain complete context stacks. Persistent vectors
// share their structure, and immutable frames avoid copying filename strings
// when a shared vector chunk is changed. Restoring a snapshot also restores
// any prefix changes; it is not merely a truncation of the current stack.
type ContextStack = im_rc::Vector<Rc<Context>>;

/// The end token of a here document as the shell reads its word.
#[derive(Clone)]
struct EndInTheShell {
    /// With a replacement character for each byte that is part of no character.
    token: String,
    quoted: Quoted,
    /// Whether the token has no such byte. No line of a script that the parser gets can hold one.
    can_be_a_line: bool,
}

/// The body of a here document, and the end token that it was read with.
#[derive(Debug)]
struct HereDocBody {
    /// The id of the here document's token.
    id: Id,
    quoted: Quoted,
    delim: String,
    tokens: Vec<Token>,
}

#[derive(Clone)]
struct PendingHereDoc {
    dashed: Dashed,
    quoted: Quoted,
    delim: String,
    /// Whether a line can be `delim`.
    can_end: bool,
    end_in_the_shell: EndInTheShell,
    // id of the T_HereDoc token to fill in once the body is read
    id: Id,
    /// The context stack as it stood at the `<<`. `readPendingHereDocs` runs
    /// under `swapContext`, so a body that never terminates is reported
    /// against the redirection rather than whatever line it ran into.
    contexts: ContextStack,
    /// The annotation/source frames in scope at the `<<`, which in Haskell are
    /// `ContextAnnotation` frames on that same stack -- so a directive in
    /// front of the command covers what its here document reports, even
    /// though the body is read after the command is done.
    ann_contexts: Vec<AnnContext>,
}

/// The frames of Haskell's `contextStack` that carry meaning rather than a
/// production name: `ContextAnnotation [Annotation]` and `ContextSource file`.
///
/// The stack is kept outermost-first (Haskell's is innermost-first, since it
/// pushes to the front), so anything that reads it innermost-first iterates in
/// reverse.
#[derive(Debug, Clone)]
pub(super) enum AnnContext {
    /// `ContextAnnotation`: the directives in front of a command, in the order
    /// they were written.
    Annotations(Vec<Annotation>),
    /// `ContextSource`: a file being read through `source`, by the name
    /// `siFindSource` resolved it to.
    Source(String),
}

/// The state of a `ShellCheck.Parser` parse.
pub struct Parser {
    input: Vec<char>,
    /// Tells the texts apart that the parser reads.
    text_hash: u64,
    idx: usize,
    line: i64,
    col: i64,
    filename: String,
    next_id: i32,
    /// The span of each token read from this parser's file.
    positions: BTreeMap<Id, (Position, Position)>,
    /// The span of each token read from a sourced file, with that file's name.
    sourced_positions: BTreeMap<Id, (FilePosition, FilePosition)>,
    notes: Vec<ParseNote>,
    /// Notes from complete, separated top-level statements survive later failures.
    completed_notes: usize,
    problems: Vec<ParseNote>,
    /// Where the last directive ends that has a carriage return in it or a here document that starts
    /// below it.
    end_of_a_lone_directive: Option<usize>,
    /// Where the last directives that no command follows and that refuse nothing end.
    end_of_idle_directives: Option<usize>,
    /// Where the last comment or directive ends.
    end_of_comment: Option<usize>,
    /// The directives that this pass found where no command can follow.
    misplaced_directives: BTreeMap<DirectivePlace, MisplacedDirective>,
    /// Those of the passes before this one, which reads them as comments. See [`finish_parse`].
    directives_as_comments: Rc<BTreeMap<DirectivePlace, MisplacedDirective>>,
    outcome: Outcome,
    pending_heredocs: Vec<PendingHereDoc>,
    /// While `$((` or `((` is tried as the shell reads it: whether a line feed went by with a here
    /// document waiting. `None` at any other time, when such a line feed starts the body.
    line_feed_passed: Option<bool>,
    /// The body of each here document read so far. Bodies are only added at the end, so an attempt
    /// goes back by cutting off what it added.
    heredoc_bodies: Vec<HereDocBody>,
    end_of_upstream: EndOfUpstream,
    /// The productions currently being parsed, innermost last. Haskell keeps
    /// the same stack as `ContextName pos str` and reports the innermost two
    /// when a parse fails (`notesForContext`).
    contexts: ContextStack,
    /// Input index where each *currently* open production began, which
    /// [`Parser::contexts`] no longer tracks now that it keeps failed frames.
    /// A failure past the innermost of these has consumed input, which in
    /// Parsec means `<|>` can no longer recover.
    open_starts: Vec<usize>,
    /// The furthest input index the parser has ever reached. Parsec reports
    /// the error from the furthest failing alternative, not the last one
    /// tried, so failures are ranked by this rather than by the live cursor.
    reach: usize,
    /// The deepest failure seen, which is the one a fatal parse reports.
    failure: Option<Failure>,
    /// The `ContextAnnotation` / `ContextSource` frames in scope, outermost
    /// first. Haskell keeps these on the same `contextStack` as the production
    /// names and filters the parse-failure notes with `isIgnored`; on a failed
    /// parse the frames in scope are the ones read before the failure, which is
    /// what this collects.
    ann_contexts: Vec<AnnContext>,
    /// Counter behind `Context::serial`.
    next_serial: u64,
    /// Set when a production gave up after consuming input and no enclosing
    /// alternative could take over. Parsec propagates such a failure straight
    /// out of `readScript`, so the parse is over and no tree survives.
    committed: bool,
    /// Audit for the `try` emulation: `reset` call sites that rewound over a
    /// commitment. See [`Parser::backtracked_over_commitment`].
    #[cfg(debug_assertions)]
    commitment_backtracks: std::collections::BTreeSet<String>,
    /// The context stack as it stood when the parse committed. Parsec stops
    /// dead there, so that is the stack `notesForContext` reads at the end --
    /// whatever this parser goes on to push while it unwinds.
    frozen_contexts: Option<ContextStack>,
    /// What the caller knows of the dialect: the `--shell` dialect when
    /// `shell_flag_specified`, else the one the file name implies.
    shell_hint: Option<Dialect>,
    /// Whether the caller passed `--shell`, which like a `shell=` directive
    /// means the shebang no longer decides anything and is not checked.
    shell_flag_specified: bool,
    /// `parseShellType`: the dialect the body is parsed as. The top-level
    /// `readScriptFile` settles it before reading the body, and a sourced
    /// file is parsed as the dialect of the file that sources it.
    ///
    /// The parse decisions that consult it are a ksh `|&` (see
    /// `ksh_coprocess_op_ahead`), a letter outside ASCII in the name of a
    /// variable (see `read_variable_name`), and what the shell reads and
    /// upstream's parser rejects for every dialect (see `ReadingOfTheShell`
    /// and `PARITY-NOTES.md`).
    parse_dialect: Dialect,
    /// Whether this parser reads the checked script or a file it sources
    /// (`readScriptFile sourced`).
    script_file: ScriptFile,
    /// What this parse does where upstream misreads the script.
    reading_of_the_shell: ReadingOfTheShell,
    /// Where each keyword starts and ends that [`Parser::consume_keyword`] read.
    keywords: Vec<(Position, Position)>,
    /// `rcAnnotations`, which only the top-level `readScriptFile` reads.
    rc_annotations: Vec<Annotation>,
    /// The parse notes `readConfigFile` added from the rc file. Like every
    /// parse note, they only reach the result when the script parses.
    rc_notes: Vec<ParseNote>,
    /// `Environment.systemInterface`: how a sourced file is resolved and read.
    sys: Rc<dyn System>,
    /// `Environment.checkSourced`: whether diagnostics from inside a sourced
    /// file are kept (`-a`).
    check_sourced: bool,
    /// Whether a directive can disable a code.
    disables: Disables,
    /// Where a directive hides that the parser read what the author meant. See
    /// [`DetailedParse::misread`].
    hidden_misreads: Vec<FilePosition>,
    /// `Environment.currentFilename`: the script the check started from, which
    /// stays put while sourced files are read -- `SCRIPTDIR` is relative to it,
    /// not to whichever file the `source` was written in.
    root_filename: String,
    sources: Vec<String>,
    /// The syntax errors of sub-parses and past the last command that can be the
    /// first one shown. See [`Parser::needs_error`]. An error that ends the parse
    /// outranks them.
    syntax_errors: Vec<LocatedSyntaxError>,
    /// Where the input starts in the script.
    start: Position,
    /// Which text of the script the input is, where the shell can read it later.
    nested_text: Option<NestedText>,
    /// Where the last line started that opens with `|`, `||` or `&&`.
    bad_break: Option<(Position, &'static str)>,
    /// Where each double-quoted string started whose end looks like the start of
    /// another one (SC1078).
    suspect_quotes: Vec<Position>,
    /// Where the text after the last `[ .. ]` starts. The shell passes that text
    /// to `[` as arguments.
    after_single_bracket_test: Option<Position>,
    /// The index of the last `[` with an expansion in the place of an operator.
    unknown_test_operator: Option<usize>,
    /// The redirections between the brackets of a `[ .. ]` that is not read to its end yet, with
    /// the index of each.
    test_redirections: Vec<(usize, Token)>,
    /// The index of each `[` whose test is read as a plain command.
    tests_by_word: std::collections::BTreeSet<usize>,
    /// The index of each `((` after a function name that opens no arithmetic. A command around it can
    /// be read twice.
    subshells_by_word: std::collections::BTreeSet<usize>,
    /// Where the last body of a `coproc` starts. Bash takes no function there.
    coproc_body: Option<Position>,
    /// Where the function body without braces starts that the parser is in, in a script for dash.
    body_for_dash: Option<Position>,
}

/// The `sourced` argument of `readScriptFile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptFile {
    /// The script being checked.
    Checked,
    /// A file the checked script sources.
    Sourced,
}

fn hash_of(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Whether the parser came to the end. A `disable=` can hide the findings that say so. The last one
/// says the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Read,
    /// It did not, in the script or in backticks.
    Refused,
    /// The same as the next one, in backticks or in the argument of `trap`. Upstream keeps the file
    /// around these commands.
    RefusedExpressionInAText,
    /// The shell reads an expression where the parser takes a directive for a comment. Upstream has
    /// no tree for such a file.
    RefusedExpression,
}

/// What a `disable=` of a directive does. See [`parse_script_ignoring_disables`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Disables {
    Applied,
    Ignored,
}

/// Whether the parser reads what the shell reads and upstream refuses: a `!` with
/// nothing to negate, for bash, a here document whose word is partly quoted, a
/// keyword that a line continuation splits, a function body without braces, a test
/// whose operator comes from an expansion, a redirection or a lone `!` in `[ .. ]`, two kinds of
/// assignment in arithmetic, a ShellCheck directive where no command can follow, and a word of
/// `[[ .. ]]` that looks like its end or an operator.
/// `Upstream` is also about a carriage return in a directive or behind a backslash in `${..}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadingOfTheShell {
    /// It may, and nothing has needed it yet.
    Allowed,
    /// It may, and something did.
    Taken,
    /// It may not, but for a carriage return.
    Refused,
    /// It may not at all, as upstream has it.
    Upstream,
}

impl ReadingOfTheShell {
    const fn for_sub_parse(self) -> Self {
        match self {
            Self::Refused | Self::Upstream => self,
            Self::Allowed | Self::Taken => Self::Allowed,
        }
    }

    const fn is_refused(self) -> bool {
        matches!(self, Self::Refused | Self::Upstream)
    }
}

/// Whether upstream ends a here document at a line that is part of the body for the shell. What
/// upstream says of the script is then about text that the shell runs no command of. A pass that
/// starts with `InABody` ends each here document as the shell does, also in the strict reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndOfUpstream {
    AsInTheShell,
    InABody,
}

/// One open production, mirroring Haskell's `ContextName pos str`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Context {
    pos: Position,
    /// `None` for an annotation frame.
    construct: Option<Construct>,
    /// Identifies this entry into the production, so a frame kept in a
    /// failure snapshot can be told apart from a later one at the same depth.
    serial: u64,
    /// Annotation depth to restore only when this exact frame is popped.
    annotation_depth: Option<usize>,
}

/// The deepest parse failure, with the context stack as it stood at the time.
#[derive(Debug, Clone)]
pub(super) struct Failure {
    reach: usize,
    // Failure snapshots stay within this parser's file (including text
    // sub-parsers). Allocate the filename only if a diagnostic is emitted.
    pos: (i64, i64),
    message: String,
    /// Haskell reads `contextStack` once, after the parse has given up. This
    /// parser backtracks in places Parsec would not, and those recoveries pop
    /// frames off the top, so the stack is captured with the failure that will
    /// be reported instead of read at the end.
    contexts: ContextStack,
    /// True when the failing production had already consumed input. Parsec's
    /// `<|>` only tries the next alternative if the previous one failed
    /// *without* consuming, so such a failure both describes the error better
    /// and, when it came from an explicit `fail`, ends the parse outright.
    consumed: bool,
    /// True when the production failed deliberately (`fail_with`) rather than
    /// being backtracked out of by an enclosing alternative.
    explicit: bool,
    /// Whether the parser had read all of its input.
    at_end: bool,
    /// What the production that failed blames. It stays out of the ranking.
    blame: Option<Box<Blame>>,
    /// Where the word starts that stands in the place of a keyword. The failure is as deep in it as
    /// the letters match, and a line continuation can stand before that.
    word: Option<Position>,
    origin: FailureOrigin,
}

/// Which text a failure comes from.
#[derive(Debug, Clone)]
enum FailureOrigin {
    ThisInput,
    /// The body of a here document or an array index, which a sub-parser read. Holds
    /// what that parser makes of the failure, or `None` where a directive hides it.
    SubParse(Option<Box<LocatedSyntaxError>>),
}

const DOUBLE_QUOTABLE: &str = "\\\"$`";
const NBSP: char = '\u{A0}';

/// `quotableChars`: the characters a backslash meaningfully escapes outside of
/// quotes. Includes `doubleQuotableChars`.
const QUOTABLE_CHARS: &str = "|&;<>()\\ '\t\n\r\u{A0}\\\"$`";

/// `unicodeDoubleQuotes` / `unicodeSingleQuotes`: the curly quotes an editor
/// substitutes for the real ones, which the shell treats as ordinary text.
/// `bracedQuotable`: what a backslash escapes inside `${..}`.
const BRACED_QUOTABLE: &str = "}\"$`'";
/// `paramSubSpecialChars = oneOf "/:+-=%"`.
const PARAM_SUB_SPECIAL_CHARS: &str = "/:+-=%";

const UNICODE_DOUBLE_QUOTES: &str = "\u{201C}\u{201D}\u{2033}\u{2036}";
const UNICODE_SINGLE_QUOTES: &str = "\u{2018}\u{2019}";

/// `almostSpace`'s character set: the unicode spaces that a shell does *not*
/// treat as whitespace, so a script containing one behaves unexpectedly.
pub const ALMOST_SPACE_CHARS: &str =
    "\u{A0}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200B}\u{202F}";

/// True if `c` terminates a glob character class body (`readClass`'s inner
/// literal run). This is `customEnd ("]") ++ standardEnd` from `readNormalLiteralPart`,
/// where `standardEnd = "[{}" ++ quotableChars ++ extglobStartChars ++ unicodeDoubleQuotes`.
/// `]` is handled by the caller (closes the class); `\` is an escape; `[` and the
/// extglob chars `?*@!+` are accepted as globchars by the caller. What remains here
/// are the pure terminators.
const fn is_glob_class_terminator(c: char) -> bool {
    matches!(
        c,
        '{' | '}'
            | '|'
            | '&'
            | ';'
            | '<'
            | '>'
            | '('
            | ')'
            | ' '
            | '\''
            | '\t'
            | '\n'
            | '\r'
            | NBSP
            | '"'
            | '$'
            | '`'
            | '\u{201C}'
            | '\u{201D}'
            | '\u{2033}'
            | '\u{2036}'
    )
}

impl Parser {
    /// A parser over `script` with no `--shell` flag and no dialect hint.
    #[must_use]
    pub fn new(filename: &str, script: &str) -> Self {
        Self::with_shell_flag(filename, script, false, None)
    }

    /// `shell_flag_specified` mirrors Haskell's `shellTypeOverride`: `--shell`
    /// suppresses the shebang checks just as a `# shellcheck shell=` directive
    /// does, because the caller has already said what dialect this is.
    /// `shell_hint` is that dialect, when the caller or the filename named one.
    #[must_use]
    pub fn with_shell_flag(
        filename: &str,
        script: &str,
        shell_flag_specified: bool,
        shell_hint: Option<Shell>,
    ) -> Self {
        Self {
            shell_hint: shell_hint.map(Dialect::from),
            shell_flag_specified,
            parse_dialect: Dialect::Bash,
            script_file: ScriptFile::Checked,
            reading_of_the_shell: ReadingOfTheShell::Allowed,
            keywords: Vec::new(),
            rc_annotations: Vec::new(),
            rc_notes: Vec::new(),
            sys: Rc::new(NoExternalSources),
            check_sourced: false,
            disables: Disables::Applied,
            hidden_misreads: Vec::new(),
            root_filename: filename.to_string(),
            sources: Vec::new(),
            syntax_errors: Vec::new(),
            start: Position { line: 1, column: 1 },
            nested_text: None,
            bad_break: None,
            suspect_quotes: Vec::new(),
            after_single_bracket_test: None,
            unknown_test_operator: None,
            test_redirections: Vec::new(),
            tests_by_word: std::collections::BTreeSet::new(),
            subshells_by_word: std::collections::BTreeSet::new(),
            coproc_body: None,
            body_for_dash: None,
            input: script.chars().collect(),
            text_hash: hash_of(script),
            idx: 0,
            line: 1,
            col: 1,
            filename: filename.to_string(),
            next_id: 0,
            positions: BTreeMap::new(),
            sourced_positions: BTreeMap::new(),
            notes: Vec::new(),
            completed_notes: 0,
            problems: Vec::new(),
            end_of_a_lone_directive: None,
            end_of_idle_directives: None,
            end_of_comment: None,
            misplaced_directives: BTreeMap::new(),
            directives_as_comments: Rc::default(),
            outcome: Outcome::Read,
            pending_heredocs: Vec::new(),
            line_feed_passed: None,
            heredoc_bodies: Vec::new(),
            end_of_upstream: EndOfUpstream::AsInTheShell,
            contexts: ContextStack::new(),
            open_starts: Vec::new(),
            ann_contexts: Vec::new(),
            next_serial: 0,
            committed: false,
            #[cfg(debug_assertions)]
            commitment_backtracks: std::collections::BTreeSet::new(),
            frozen_contexts: None,
            reach: 0,
            failure: None,
        }
    }

    // cursor primitives

    #[inline]
    const fn mark(&self) -> Mark {
        Mark {
            idx: self.idx,
            line: self.line,
            col: self.col,
            #[cfg(debug_assertions)]
            committed: self.committed,
        }
    }

    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    fn reset(&mut self, m: Mark) {
        // A rewind past a point of no return is `try`'s job, not a plain
        // `reset`'s: `try` puts the commitment back, a `reset` leaves the parse
        // committed and everything reported after it is silently dropped. That
        // asymmetry is what hid SC1019, so every site where it happens is
        // recorded for the audit rather than being left to the eye.
        #[cfg(debug_assertions)]
        if self.committed && !m.committed {
            self.commitment_backtracks
                .insert(std::panic::Location::caller().to_string());
        }
        self.idx = m.idx;
        self.line = m.line;
        self.col = m.col;
    }

    /// The `reset` call sites that rewound over a commitment during this parse.
    ///
    /// Each is a place where the Haskell either wraps the attempt in `try` (and
    /// the port must too) or never commits in the first place. Empty is the
    /// goal; debug builds only.
    #[cfg(debug_assertions)]
    #[must_use]
    pub fn backtracked_over_commitment(&self) -> Vec<String> {
        let mut v: Vec<String> = self.commitment_backtracks.iter().cloned().collect();
        v.sort();
        v
    }

    #[inline]
    const fn pos(&self) -> Position {
        Position {
            line: self.line,
            column: self.col,
        }
    }

    /// The line and column of `p`, a place in this parser's file.
    const fn local_pos(p: &FilePosition) -> Position {
        Position {
            line: p.line,
            column: p.column,
        }
    }

    /// `p` in this parser's file.
    fn file_pos(&self, p: Position) -> FilePosition {
        FilePosition {
            file: self.filename.clone(),
            line: p.line,
            column: p.column,
        }
    }

    #[inline]
    fn peek(&self) -> Option<char> {
        self.input.get(self.idx).copied()
    }

    #[inline]
    fn peek_at(&self, n: usize) -> Option<char> {
        self.input.get(self.idx + n).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.input.get(self.idx).copied()?;
        // In Parsec an error travels with the reply, not in the state: when a
        // parser consumes input successfully, `parserBind` returns the consumed
        // reply as it is and whatever error had accumulated is dropped. So the
        // failure a parse finally reports is the furthest one since the last
        // input it managed to read, not the furthest one overall. Past a
        // commitment there is no more reading in Parsec at all, so the failure
        // that ended the parse stands.
        if !self.committed {
            self.failure = None;
        }
        self.idx += 1;
        if self.idx > self.reach {
            self.reach = self.idx;
        }
        match c {
            '\n' => {
                self.line += 1;
                self.col = 1;
            }
            '\t' => {
                // Parsec: advance to next multiple of 8.
                self.col += 8 - ((self.col - 1) % 8);
            }
            _ => self.col += 1,
        }
        Some(c)
    }

    const fn eof(&self) -> bool {
        self.idx >= self.input.len()
    }

    /// Enter a named production, Haskell `called "name"`. Every `push_ctx`
    /// must be matched by a `pop_ctx` on both the success and failure path;
    /// [`Parser::called`] does that for a whole production body.
    fn push_ctx(&mut self, construct: Option<Construct>) {
        let pos = self.pos();
        self.next_serial += 1;
        let serial = self.next_serial;
        self.contexts.push_back(Rc::new(Context {
            pos,
            construct,
            serial,
            annotation_depth: None,
        }));
    }

    fn pop_ctx(&mut self) {
        if let Some(context) = self.contexts.pop_back()
            && let Some(depth) = context.annotation_depth
        {
            self.ann_contexts.truncate(depth);
        }
    }

    /// Run `body` as the named production, so that a failure inside it can
    /// report "Couldn't parse this <name>".
    async fn called<T>(
        &mut self,
        stk: &mut Stk,
        construct: Construct,
        body: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<T>,
    ) -> PResult<T> {
        // Nothing runs after the parse has failed for good. A `try` around the
        // failure would keep the frame pushed here.
        if self.committed {
            return Err(());
        }
        let start_idx = self.idx;
        self.push_ctx(Some(construct));
        let serial = self.contexts.back().map_or(0, |c| c.serial);
        self.open_starts.push(start_idx);
        let r = body(self, stk).await;
        self.open_starts.pop();
        // `parsecBracket` runs no `after val` once the body has committed.
        if self.committed {
            return r;
        }
        if r.is_ok() || self.idx == start_idx {
            // `parsecBracket`: `after val` (popContext) runs when the body
            // succeeds, and on the `<|>` branch taken when it failed without
            // consuming. Note that it pops the *top* of the stack, which after
            // a recovered inner failure is not necessarily this frame.
            self.pop_ctx();
        }
        if r.is_err() && self.idx == start_idx {
            // This production bowed out cleanly, so Haskell would have
            // popped its frame before reading the stack at the end. Drop it
            // from the failure's snapshot too, but only when it is still on
            // top: a frame left behind by a consuming failure below stays.
            let popped = self.contexts.len() + 1;
            if let Some(f) = &mut self.failure
                && f.contexts.len() == popped
                && f.contexts[popped - 1].serial == serial
            {
                f.contexts.truncate(popped - 1);
            }
            // `parsecBracket`'s `<|> (after val *> fail "")` is only reached
            // when the failure consumed nothing: `<|>` cannot take over from
            // one that did, so no error is raised here at all.
            self.record_failure_as("", false, false);
        }
        r
    }

    /// `readAmbiguous`: a prefix that two productions both claim. Try the
    /// expected one; then the alternative, whose diagnostics are forgotten if
    /// it fails too (`forgetOnFailure`); and if both fail, run the expected one
    /// a second time, so the error reported is the one from the production the
    /// author most likely meant rather than from the fallback.
    async fn read_ambiguous(
        &mut self,
        stk: &mut Stk,
        expected: impl AsyncFn(&mut Self, &mut Stk) -> PResult<Token>,
        alternative: impl AsyncFn(&mut Self, &mut Stk) -> PResult<Token>,
        warn: impl FnOnce(&mut Self, Position),
    ) -> PResult<Token> {
        let pos = self.pos();
        let m = self.mark();
        // `try` rewinds Parsec's own state, which holds the buffered notes.
        let notes = self.notes.len();
        let failure = self.failure.clone();
        let syntax_errors = self.syntax_errors.len();
        // Both attempts sit behind `try`, so a consuming failure in either is
        // caught rather than propagated: the parse is not over.
        let committed = self.committed;
        let frozen = self.frozen_contexts.clone();
        // The here documents still to read are in Parsec's state too, so each
        // attempt that crosses a line feed reads them again.
        let pending = self.pending_heredocs.clone();
        let bodies = self.heredoc_bodies.len();
        if self.reads_parentheses_before_heredocs() {
            let problems = self.problems.len();
            let outcome = self.outcome;
            let contexts = self.contexts.clone();
            let annotations = self.ann_contexts.clone();
            self.line_feed_passed = Some(false);
            let read = expected(self, stk).await;
            let passed = self.line_feed_passed.take() == Some(true);
            // A here document that starts inside is read inside, and this reading has no place
            // for it.
            if let Ok(t) = read
                && self.committed == committed
                && self.pending_heredocs.len() == pending.len()
            {
                if passed {
                    self.reading_of_the_shell = ReadingOfTheShell::Taken;
                }
                return Ok(t);
            }
            self.committed = committed;
            self.reset(m);
            self.pending_heredocs.clone_from(&pending);
            self.heredoc_bodies.truncate(bodies);
            self.notes.truncate(notes);
            self.problems.truncate(problems);
            self.outcome = outcome;
            self.contexts = contexts;
            self.ann_contexts = annotations;
            self.failure.clone_from(&failure);
            self.syntax_errors.truncate(syntax_errors);
            self.frozen_contexts.clone_from(&frozen);
        }
        if let Ok(t) = expected(self, stk).await
            && self.committed == committed
        {
            return Ok(t);
        }
        self.committed = committed;
        self.reset(m);
        self.pending_heredocs.clone_from(&pending);
        self.heredoc_bodies.truncate(bodies);
        self.notes.truncate(notes);
        self.syntax_errors.truncate(syntax_errors);
        self.frozen_contexts.clone_from(&frozen);
        // Problems and contexts live outside Parsec, so the first attempt's
        // survive: `forgetOnFailure` only rewinds what the *alternative* adds.
        let problems = self.problems.len();
        let outcome = self.outcome;
        let contexts = self.contexts.clone();
        let annotations = self.ann_contexts.clone();
        if let Ok(t) = alternative(self, stk).await
            && self.committed == committed
        {
            warn(self, pos);
            return Ok(t);
        }
        self.notes.truncate(notes);
        self.problems.truncate(problems);
        self.outcome = outcome;
        self.contexts = contexts;
        self.ann_contexts = annotations;
        // Both attempts sat behind `try`, so neither error escapes; the last
        // run consumes input and its error alone is what Parsec propagates.
        self.failure = failure;
        self.syntax_errors.truncate(syntax_errors);
        self.committed = committed;
        self.frozen_contexts = frozen;
        self.reset(m);
        self.pending_heredocs = pending;
        self.heredoc_bodies.truncate(bodies);
        expected(self, stk).await
    }

    /// Whether the shell reads all of the `$((` or `((` here before the body of a here document
    /// that waits, where ShellCheck starts the body at the first line feed inside. For `$((` dash,
    /// bash, ksh93 and busybox sh do, and so do mksh, oksh, loksh, zsh, yash and posh, which are
    /// checked as one of those. bash and ksh do for `((`, which dash and busybox sh read as two
    /// subshells. osh, brush, bosh, FreeBSD sh and NetBSD sh were not run. They get the reading of
    /// the shell that they are checked as.
    fn reads_parentheses_before_heredocs(&self) -> bool {
        let is_read_first = match self.parse_shell_type() {
            Shell::Bash | Shell::Ksh => true,
            Shell::Sh | Shell::Dash | Shell::BusyboxSh => self.peek() == Some('$'),
        };
        is_read_first
            && !self.pending_heredocs.is_empty()
            && self.line_feed_passed.is_none()
            && !self.reading_of_the_shell.is_refused()
    }

    /// Fail the current production outright, Haskell `fail "msg"`. The message
    /// reaches the user as SC1072 when this turns out to be the deepest
    /// failure; an empty one is still a deliberate failure, as `fail ""` is in
    /// the Haskell, and is what ends the parse rather than backtracking out.
    fn fail_with<T>(&mut self, message: &str) -> PResult<T> {
        self.record_failure(message, true);
        Err(())
    }

    /// Fail deliberately from inside a `try`, as `unexpecting` does: the
    /// message is still the one reported if nothing gets further, but the
    /// failure reads as non-consuming so an enclosing alternative may recover.
    pub(super) fn fail_recoverable<T>(&mut self, message: &str) -> PResult<T> {
        self.record_failure_as(message, true, false);
        Err(())
    }

    /// `try (p >> fail msg)` -- `unexpecting`, `failIfIncompleteOp`, a
    /// `tryWordToken` that matched a prefix -- for a `p` that reads `n`
    /// characters: the failure is recorded past them, with a message when
    /// there is one, the cursor comes back, and what stood before merges
    /// with it rather than being dropped by the reading.
    pub(super) fn fail_past(&mut self, n: usize, message: &str) {
        self.fail_after(message, |p| {
            for _ in 0..n {
                p.bump();
            }
        });
    }

    /// The same, for a `p` that is more than a run of characters -- a
    /// `tryToken`, which reads the spacing after its string as well, so the
    /// failure past a `;;` sits past what follows it too.
    pub(super) fn fail_after(&mut self, message: &str, read: impl FnOnce(&mut Self)) {
        let saved = self.failure.clone();
        let m = self.mark();
        let notes = self.notes.len();
        read(self);
        self.record_failure_as(message, !message.is_empty(), false);
        self.restore_failure(saved);
        self.reset(m);
        self.notes.truncate(notes);
    }

    /// The next attempt of a `many p` after an iteration that consumed.
    /// `manyAccum` replies with the *failing attempt's* error alone, so
    /// whatever the successful iterations carried -- an `unexpecting` past
    /// the keyword that ended their last term -- is gone, and an attempt that
    /// recorded nothing of its own stands for Parsec's unknown error where it
    /// gave up. A success or a consuming failure keeps its own, as always.
    pub(super) async fn many_attempt<T>(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<T>,
    ) -> PResult<T> {
        let m = self.mark();
        // Past a commitment there is no accumulated error to lose: the failure
        // that ended the parse is the one reported, and Parsec would never
        // have run another iteration at all. Same guard as [`Parser::bump`].
        if !self.committed {
            self.failure = None;
        }
        let r = f(self, stk).await;
        if r.is_err() && self.idx == m.idx && self.failure.is_none() {
            self.fail_implicitly();
        }
        r
    }

    /// Whether a failure here has consumed input since the innermost
    /// production began, and so cannot be backtracked out of.
    fn has_consumed(&self) -> bool {
        self.open_starts.last().is_some_and(|&s| self.idx > s)
    }

    /// Whether a production has failed outright past the point of commitment,
    /// which is what ends the parse.
    pub(super) const fn has_committed_failure(&self) -> bool {
        self.committed
    }

    /// The parse is over: no enclosing alternative can recover, so Parsec
    /// propagates the failure straight out of `readScript`. Freeze the context
    /// stack as it stands, since that is the one `notesForContext` reads --
    /// whatever this parser goes on to push while it unwinds.
    pub(super) fn commit(&mut self) {
        if !self.committed {
            // A Parsec failure always carries an error, if only an unknown one.
            if self.failure.is_none() {
                self.fail_implicitly();
            }
            self.committed = true;
            self.frozen_contexts = Some(self.contexts.clone());
        }
    }

    /// `try p`: on failure the cursor goes back, and so does Parsec's own state
    /// -- the buffered parse notes, the here documents still waiting for a line
    /// feed and the bodies already read for them, and with all of it the
    /// commitment, since a consuming failure inside a `try` is caught rather
    /// than propagated. The context stack and the problems live in the `StateT`
    /// underneath and stay.
    pub(super) async fn try_parse<T>(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<T>,
    ) -> PResult<T> {
        let m = self.mark();
        let notes = self.notes.len();
        let syntax_errors = self.syntax_errors.len();
        let committed = self.committed;
        let frozen = self.frozen_contexts.clone();
        let pending = self.pending_heredocs.clone();
        let bodies = self.heredoc_bodies.len();
        if let Ok(v) = f(self, stk).await
            && self.committed == committed
        {
            Ok(v)
        } else {
            self.committed = committed;
            self.reset(m);
            self.notes.truncate(notes);
            self.syntax_errors.truncate(syntax_errors);
            self.frozen_contexts = frozen;
            self.pending_heredocs = pending;
            self.heredoc_bodies.truncate(bodies);
            Err(())
        }
    }

    /// `ignoreProblemsOf . optionMaybe . try . lookAhead $ p`: look at what `p`
    /// would read without keeping any of it. `try . lookAhead` puts the cursor
    /// and Parsec's own state back, and `ignoreProblemsOf`'s `p <* put
    /// systemState` -- total, because `optionMaybe` swallows the failure --
    /// puts back the `StateT` underneath, which is where the problems and the
    /// context frames live. Only the answer survives -- and, when `p`
    /// succeeded, not even the error it accumulated getting there: `lookAhead`
    /// then replies with an unknown error at its own position, which loses
    /// the merge against whatever stood before. A failure keeps its error,
    /// as `try` does.
    pub(super) async fn peek_ahead<T>(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<T>,
    ) -> Option<T> {
        let before = self.checkpoint();
        let out = f(self, stk).await.ok();
        let failure = self.failure.take();
        let has_failed = out.is_none();
        self.go_back_to(before);
        if has_failed {
            self.failure = failure;
        }
        out
    }

    /// What [`Parser::go_back_to`] needs to undo everything read from here on.
    fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            mark: self.mark(),
            notes: self.notes.len(),
            problems: self.problems.len(),
            contexts: self.contexts.clone(),
            annotations: self.ann_contexts.clone(),
            committed: self.committed,
            frozen: self.frozen_contexts.clone(),
            failure: self.failure.clone(),
            pending: self.pending_heredocs.clone(),
            bodies: self.heredoc_bodies.len(),
            syntax_errors: self.syntax_errors.len(),
            keywords: self.keywords.len(),
            outcome: self.outcome,
        }
    }

    /// Undo everything read since `before`, the failures and the problems too.
    fn go_back_to(&mut self, before: Checkpoint) {
        self.committed = before.committed;
        let index = before.mark.idx;
        self.test_redirections.retain(|&(at, _)| at < index);
        self.reset(before.mark);
        self.notes.truncate(before.notes);
        self.problems.truncate(before.problems);
        self.contexts = before.contexts;
        self.ann_contexts = before.annotations;
        self.frozen_contexts = before.frozen;
        self.failure = before.failure;
        self.pending_heredocs = before.pending;
        self.heredoc_bodies.truncate(before.bodies);
        self.syntax_errors.truncate(before.syntax_errors);
        self.keywords.truncate(before.keywords);
        self.outcome = before.outcome;
    }

    /// `shouldIgnoreCode`: any frame in scope that disables this code, where a
    /// `ContextSource` frame disables *everything* unless `--check-sourced`
    /// (`contextItemDisablesCode`).
    fn code_is_disabled(&self, code: i64) -> bool {
        self.ann_contexts.iter().any(|c| match c {
            AnnContext::Annotations(list) => list.iter().any(|a| match a {
                Annotation::DisableComment(from, to) => code >= *from && code < *to,
                _ => false,
            }),
            AnnContext::Source(_) => !self.check_sourced,
        })
    }

    /// `withAnnotations`: a `disable=` directive applies to the command it
    /// precedes, including the parse problems raised while reading it. Like any
    /// `parsecBracket` the scope closes on success or on a failure that
    /// consumed nothing; one that consumed leaves it open, which is what lets
    /// `# shellcheck disable=..` silence the failure notes too.
    pub(super) async fn with_annotations<T>(
        &mut self,
        stk: &mut Stk,
        anns: &[Annotation],
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<T>,
    ) -> PResult<T> {
        // Past a commitment the parse is over in Parsec: a directive read there
        // has no say in the notes on the failure, and one around it stays in scope.
        if self.committed {
            return f(self, stk).await;
        }
        let from = self.ann_contexts.len();
        let start_idx = self.idx;
        self.push_disables(anns);
        // `withContext (ContextAnnotation ..)` is the same `parsecBracket` as
        // `called`: the frame goes on the one context stack, and the pop it
        // takes on the way out removes whatever is on top -- which, after a
        // production below failed and left its own frame there, is not this
        // one. That shift is the whole difference a directive in front of a
        // command makes to what SC1073 names.
        if !anns.is_empty() {
            self.push_ctx(None);
            if let Some(context) = self.contexts.back_mut() {
                Rc::make_mut(context).annotation_depth = Some(from);
            }
        }
        let r = f(self, stk).await;
        if (r.is_ok() || self.idx == start_idx) && !self.committed && !anns.is_empty() {
            self.pop_ctx();
        }
        r
    }

    /// `withAnnotations`: these annotations, pushed as one `ContextAnnotation`
    /// frame. An empty list pushes nothing (`if null anns then p else ..`).
    pub(super) fn push_disables(&mut self, anns: &[Annotation]) {
        if !anns.is_empty() {
            let mut annotations = anns.to_vec();
            if self.disables == Disables::Ignored {
                annotations
                    .retain(|annotation| !matches!(annotation, Annotation::DisableComment(..)));
            }
            self.ann_contexts.push(AnnContext::Annotations(annotations));
        }
    }

    /// The diagnostics a fatal parse failure reports: the innermost two open
    /// productions as SC1073 / SC1009, and the failure itself as SC1072.
    /// Mirrors `notesForContext ++ [makeErrorFor err]`.
    fn failure_notes(&self) -> Vec<ParseNote> {
        let mut out = self.unfiltered_failure_notes();
        // `isIgnored`: a `disable=` directive in scope silences these too.
        out.retain(|n| !self.code_is_disabled(n.code));
        out
    }

    /// [`Parser::failure_notes`] before any directive has its say.
    fn unfiltered_failure_notes(&self) -> Vec<ParseNote> {
        let Some(f) = &self.failure else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // `contextStack` lives in the state *outside* Parsec, so nothing
        // backtracks it: a production that failed after consuming input leaves
        // its frame behind, and that residue is what the report names.
        // `notesForContext (contextStack state)`: the stack as it stands when
        // the parse gives up, which is the one frozen at the commitment (or the
        // live one, when nothing committed). Haskell has the innermost context
        // first; ours has it last.
        let stack = self.frozen_contexts.as_ref().unwrap_or(&self.contexts);
        // `[(pos, str) | ContextName pos str <- list]`: an annotation frame
        // occupies a place on the stack -- and takes a pop with it -- but is
        // not a production anything can be said to be inside of.
        let mut inner = stack
            .iter()
            .rev()
            .filter_map(|c| Some((c.pos, c.construct?.name())));
        if let Some((start, name)) = inner.next() {
            out.push(ParseNote {
                start: self.file_pos(start),
                end: self.file_pos(start),
                severity: Severity::ErrorC,
                code: 1073,
                message: format!("Couldn't parse this {name}. Fix to allow more checks."),
            });
        }
        if let Some((start, name)) = inner.next() {
            out.push(ParseNote {
                start: self.file_pos(start),
                end: self.file_pos(start),
                severity: Severity::InfoC,
                code: 1009,
                message: format!("The mentioned syntax error was in this {name}."),
            });
        }
        // `getStringFromParsec`: the explicit message, then the fixed tail.
        let detail = if f.message.is_empty() {
            String::new()
        } else {
            format!("{}.", f.message)
        };
        let pos = self.file_pos(Position {
            line: f.pos.0,
            column: f.pos.1,
        });
        out.push(ParseNote {
            start: pos.clone(),
            end: pos,
            severity: Severity::ErrorC,
            code: 1072,
            message: format!("{detail} Fix any mentioned problems and try again."),
        });
        out
    }

    /// `readStringForParser p`: the raw text `p` would consume, with everything
    /// it read and everything it reported forgotten -- `inSeparateContext
    /// $ lookAhead (p >> getPosition)`, then `anyChar` up to that position.
    pub(super) async fn read_string_for_parser(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> PResult<()>,
    ) -> PResult<String> {
        let m = self.mark();
        let notes = self.notes.len();
        let problems = self.problems.len();
        let contexts = self.contexts.clone();
        let annotations = self.ann_contexts.clone();
        let failure = self.failure.clone();
        let committed = self.committed;
        let frozen = self.frozen_contexts.clone();
        let syntax_errors = self.syntax_errors.len();
        let outcome = self.outcome;
        let r = f(self, stk).await;
        let failed = r.is_err() || self.committed != committed;
        let end = self.idx;
        self.reset(m);
        self.outcome = outcome;
        self.syntax_errors.truncate(syntax_errors);
        self.notes.truncate(notes);
        let forgotten = self.problems.split_off(problems);
        if !self.reading_of_the_shell.is_refused() {
            // Nothing reads an array index in the argument of `trap` a second time.
            let is_kept = |problem: &ParseNote| directives::WRONG_PLACE.contains(&problem.code);
            self.problems.extend(forgotten.into_iter().filter(is_kept));
        }
        self.contexts = contexts;
        self.ann_contexts = annotations;
        self.committed = committed;
        self.frozen_contexts = frozen;
        if failed {
            // `parseForgettingContext`'s failure branch is `Ms.put c >> fail
            // ""`, and the `<|>` above it merges that error with the one from
            // the `try parser` branch: Parsec keeps whichever reached further,
            // so the inner failure stands and only ties fall back to this
            // empty one. Restoring the old failure here instead would throw
            // away the only account of what actually went wrong -- `<<>` would
            // report at the `<<` rather than past the `>` that `readProcSub`
            // read before it went looking for a `(`.
            self.record_failure_as("", true, false);
            return Err(());
        }
        self.failure = failure;
        let str: String = self.input[m.idx..end].iter().collect();
        while self.idx < end {
            self.bump();
        }
        Ok(str)
    }

    /// The upstream shell whose grammar holds for the dialect.
    const fn parse_shell_type(&self) -> Shell {
        self.parse_dialect.floor()
    }

    /// `subParse`: a parser over a different input, continuing this one's id
    /// space, context stack and annotation scope. Parsec's state is swapped,
    /// but everything in the `StateT` underneath it -- contexts, problems --
    /// carries straight through, so the sub-parse's diagnostics name the
    /// productions that contain it.
    pub(super) fn sub_parser(&self, input: &str, start: &Position) -> Self {
        let mut sub = Self::with_shell_flag(&self.filename, input, self.shell_flag_specified, None);
        sub.shell_hint = self.shell_hint;
        sub.reading_of_the_shell = self.reading_of_the_shell.for_sub_parse();
        sub.body_for_dash = self.body_for_dash;
        sub.parse_dialect = self.parse_dialect;
        sub.script_file = self.script_file;
        sub.line = start.line;
        sub.col = start.column;
        sub.start = *start;
        sub.next_id = self.next_id;
        sub.contexts.clone_from(&self.contexts);
        sub.next_serial = self.next_serial;
        sub.ann_contexts.clone_from(&self.ann_contexts);
        sub.sys = Rc::clone(&self.sys);
        sub.check_sourced = self.check_sourced;
        sub.end_of_upstream = self.end_of_upstream;
        sub.disables = self.disables;
        sub.directives_as_comments = Rc::clone(&self.directives_as_comments);
        sub.root_filename.clone_from(&self.root_filename);
        sub
    }

    /// Take back what a sub-parser produced: ids, spans and diagnostics. Its keywords stay with it.
    /// They have the positions of the text it read, which can stand elsewhere in the script: a
    /// `$'..'` in a `trap` can write a line feed as `\n`.
    pub(super) fn merge_sub(&mut self, sub: Self) {
        self.next_id = sub.next_id;
        self.next_serial = sub.next_serial;
        if sub.reading_of_the_shell == ReadingOfTheShell::Taken {
            self.reading_of_the_shell = ReadingOfTheShell::Taken;
        }
        if sub.end_of_upstream == EndOfUpstream::InABody {
            self.end_of_upstream = EndOfUpstream::InABody;
        }
        for (k, v) in sub.positions {
            self.positions.entry(k).or_insert(v);
        }
        for (k, v) in sub.sourced_positions {
            self.sourced_positions.entry(k).or_insert(v);
        }
        self.notes.extend(sub.notes);
        self.misplaced_directives.extend(sub.misplaced_directives);
        // `hereDocMap` is in the state that `subParse` shares, so a here
        // document read inside backticks gets its body back like any other.
        self.heredoc_bodies.extend(sub.heredoc_bodies);
        for name in sub.sources {
            self.record_source(&name);
        }
        // Past the point of no return the outer parse is over in Parsec, which
        // never reads the text this sub-parse was made from -- so its problems
        // are ones the original had no chance to emit. Same rule as
        // [`Parser::problem_at`].
        if !self.committed {
            self.problems.extend(sub.problems);
            self.hidden_misreads.extend(sub.hidden_misreads);
            self.outcome = self.outcome.max(sub.outcome);
            let nested = sub.nested_text;
            let shell = self.parse_shell_type();
            for error in sub.syntax_errors {
                if self.needs_error(error.unread_rest) {
                    self.syntax_errors.push(error.in_nested_text(nested, shell));
                }
            }
        }
    }

    /// `tryWithErrors`: a sub-parse whose failure is reported rather than
    /// propagated -- the error itself plus the contexts it was left in -- after
    /// which the caller carries on with nothing (`<|> return []`).
    pub(super) fn report_sub_failure(&mut self, contexts: ContextStack, failure: Option<Failure>) {
        if self.committed {
            // The outer parse was already over, so this expansion is one the
            // original never reached, let alone reported on.
            return;
        }
        self.outcome = self.outcome.max(Outcome::Refused);
        // The sub-parse reports against its own stack, which is the one it
        // froze when it committed.
        let outer = self.frozen_contexts.replace(contexts);
        let saved = std::mem::replace(&mut self.failure, failure);
        let notes = self.unfiltered_failure_notes();
        self.frozen_contexts = outer;
        self.failure = saved;
        // `addParseProblem (makeErrorFor err)` then `notesForContext`, so the
        // error comes first. `addParseProblem` asks no directive, so only one
        // for the whole script silences these, and only if the script parses.
        if let Some(err) = notes.iter().find(|n| n.code == 1072) {
            self.problems.push(err.clone());
        }
        for n in notes.into_iter().filter(|n| n.code != 1072) {
            self.problems.push(n);
        }
    }

    /// Remember this failure if it is deeper than any seen so far, along with
    /// the productions open around it. Mirrors Parsec keeping the error from
    /// the furthest position reached.
    fn record_failure(&mut self, message: &str, explicit: bool) {
        let consumed = self.has_consumed();
        self.record_failure_as(message, explicit, consumed);
    }

    fn record_failure_as(&mut self, message: &str, explicit: bool, consumed: bool) {
        if self.committed {
            // The parse is over: Parsec would never have reached any of this,
            // so a later failure must not outrank the one that ended it.
            return;
        }
        // Rank failures the way Parsec picks one: by the position the parser
        // had actually reached when it gave up — furthest wins —
        // then — since `getStringFromParsec` keeps only explicit, non-empty
        // `Message`s and discards everything Parsec itself produced — one with
        // something to say, then a deliberate failure over one that was merely
        // backtracked out of, then a production that had committed to what it
        // was reading over an alternative that bailed immediately.
        let rank = (self.idx, !message.is_empty(), explicit, consumed);
        // On a tie the later failure wins: Parsec merges errors at the same
        // position, and what it reports the contexts from is the stack as it
        // stands then -- so the freshest snapshot is the right one.
        if self.outranks_current(rank) {
            self.failure = Some(Failure {
                reach: self.idx,
                pos: (self.line, self.col),
                message: message.to_string(),
                contexts: self.contexts.clone(),
                consumed,
                explicit,
                at_end: self.eof(),
                blame: None,
                word: None,
                origin: FailureOrigin::ThisInput,
            });
        }
    }

    /// Whether a failure of this rank displaces the one held. On a tie the
    /// later one wins: Parsec merges errors at the same position, and the
    /// contexts it reports come from the stack as it stands then, so the
    /// freshest snapshot is the right one.
    fn outranks_current(&self, rank: (usize, bool, bool, bool)) -> bool {
        self.failure
            .as_ref()
            .is_none_or(|f| rank >= (f.reach, !f.message.is_empty(), f.explicit, f.consumed))
    }

    /// Put back a failure that was accumulated before an attempt which has
    /// since been rewound, keeping whichever of the two ranks higher.
    ///
    /// Parsec drops the accumulated error when a parser *succeeds* having
    /// consumed input, which is what [`Parser::bump`] models. A `try` that
    /// fails is not that: it replies as though it consumed nothing, so the
    /// error from before it is merged with its own rather than lost. Every
    /// hand-rolled `try` -- read some, fail, `reset` -- has to say so, or the
    /// reads it rewound take an unrelated failure down with them.
    fn restore_failure(&mut self, saved: Option<Failure>) {
        let Some(f) = saved else { return };
        if self.outranks_current((f.reach, !f.message.is_empty(), f.explicit, f.consumed)) {
            self.failure = Some(f);
        }
    }

    // char-class combinators

    /// Parsec records an error for every failure, implicit ones included, and
    /// reports the one that got furthest. `getStringFromParsec` keeps only
    /// explicit `Message`s, so an implicit failure contributes its position and
    /// nothing else -- which is why `case '' i` reports no message at all.
    pub(super) fn fail_implicitly(&mut self) {
        self.record_failure_as("", false, false);
    }

    fn char(&mut self, c: char) -> PResult<char> {
        if self.peek() == Some(c) {
            self.bump();
            Ok(c)
        } else {
            self.fail_implicitly();
            Err(())
        }
    }

    fn one_of(&mut self, set: &str) -> PResult<char> {
        match self.peek() {
            Some(c) if set.contains(c) => {
                self.bump();
                Ok(c)
            }
            _ => {
                self.fail_implicitly();
                Err(())
            }
        }
    }

    /// `try (string s)`, which is how ShellCheck writes nearly every one of
    /// them: the cursor goes back on a mismatch, and the error is reported at
    /// the position the string started at however far into it the mismatch was
    /// -- so `optional (string "SC")` on `S]` fails at the `S`.
    fn string(&mut self, s: &str) -> PResult<()> {
        let m = self.mark();
        // `tokens` is one primitive: matching the string char by char is an
        // implementation detail that records no errors of its own.
        let saved = self.failure.clone();
        for c in s.chars() {
            if self.char(c).is_err() {
                self.reset(m);
                self.failure = saved;
                self.fail_implicitly();
                return Err(());
            }
        }
        Ok(())
    }

    fn satisfy<F: Fn(char) -> bool>(&mut self, f: F) -> PResult<char> {
        match self.peek() {
            Some(c) if f(c) => {
                self.bump();
                Ok(c)
            }
            _ => Err(()),
        }
    }

    // id / span / notes

    fn next_id_between(&mut self, start: Position, end: Position) -> Id {
        let id = Id(self.next_id);
        self.next_id += 1;
        self.positions.insert(id, (start, end));
        id
    }

    fn span_for(&self, id: Id) -> (Position, Position) {
        self.positions.get(&id).copied().unwrap_or_default()
    }

    fn note_at(&mut self, start: Position, end: Position, sev: Severity, code: i64, msg: &str) {
        // `addParseNote` checks `shouldIgnoreCode` too.
        if self.code_is_disabled(code) {
            self.note_a_hidden_misread(start, code);
            return;
        }
        self.notes.push(ParseNote {
            start: self.file_pos(start),
            end: self.file_pos(end),
            severity: sev,
            code,
            message: msg.to_string(),
        });
    }

    fn note_a_hidden_misread(&mut self, start: Position, code: i64) {
        if READ_AS_MEANT.contains(&code) {
            self.hidden_misreads.push(self.file_pos(start));
        }
    }

    fn problem_at(&mut self, start: Position, end: Position, sev: Severity, code: i64, msg: &str) {
        // `parseProblemAt` checks `shouldIgnoreCode` against the annotation
        // frames in scope.
        if self.code_is_disabled(code) {
            self.note_a_hidden_misread(start, code);
            return;
        }
        if self.committed {
            // Parsing is over as far as Haskell is concerned: everything this
            // parser reads past the point of no return is phantom, and its
            // diagnostics would be ones the oracle never had a chance to emit.
            return;
        }
        self.problems.push(ParseNote {
            start: self.file_pos(start),
            end: self.file_pos(end),
            severity: sev,
            code,
            message: msg.to_string(),
        });
    }

    // whitespace / comments

    fn line_whitespace(&mut self) -> PResult<char> {
        // " \t" <|> almostSpace <|> carriageReturn-not-before-newline handled elsewhere
        match self.peek() {
            Some(c) if c == ' ' || c == '\t' => {
                self.bump();
                Ok(c)
            }
            _ => self.almost_space(),
        }
    }

    /// `suspectCharAfterQuotes`: a character that, coming straight after a
    /// closing quote, suggests the quote was meant to stay open.
    pub(super) fn suspect_char_after_quotes(&self) -> Option<char> {
        match self.peek() {
            Some(c) if is_upstream_variable_char(c) || c == '%' => Some(c),
            _ => None,
        }
    }

    /// `suggestForgotClosingQuote`: a quoted string spanning a line feed and
    /// followed by a suspect character is usually a quote left open earlier.
    pub(super) fn suggest_forgot_closing_quote(
        &mut self,
        start: &Position,
        end: &Position,
        name: &str,
    ) {
        if name == Construct::DoubleQuotedString.name() && !self.committed {
            self.suspect_quotes.push(*start);
        }
        self.problem_at(
            *start,
            *start,
            Severity::WarningC,
            1078,
            &format!("Did you forget to close this {name}?"),
        );
        self.problem_at(
            *end,
            *end,
            Severity::InfoC,
            1079,
            "This is actually an end quote, but due to next char it looks suspect.",
        );
    }

    /// `almostSpace`: a unicode space that the shell does not treat as one.
    /// Reports SC1018 and yields a plain `' '` so the caller can carry on as
    /// though the author had typed a space.
    pub(super) fn almost_space(&mut self) -> PResult<char> {
        match self.peek() {
            Some(c) if ALMOST_SPACE_CHARS.contains(c) => {
                let p = self.pos();
                self.bump();
                self.note_at(
                    p,
                    p,
                    Severity::ErrorC,
                    1018,
                    "This is a unicode space. Delete and retype it.",
                );
                Ok(' ')
            }
            _ => {
                // `oneOf`: a failure here is an error at this position, like
                // any other primitive's.
                self.fail_implicitly();
                Err(())
            }
        }
    }

    /// `spacing`: linewhitespace / line-continuations, then optional comment.
    fn spacing(&mut self) -> String {
        let mut out = String::new();
        loop {
            let mut progressed = false;
            // many1 linewhitespace
            while let Ok(c) = self.line_whitespace() {
                out.push(c);
                progressed = true;
            }
            // continuation: "\\\n"
            let m = self.mark();
            if self.string("\\\n").is_ok() {
                progressed = true;
                // `continuation = try (string "\\\n") >> many linewhitespace`:
                // what it returns is that whitespace, which is what makes
                // `fi\` and an indented next line a keyword and a bare one
                // not.
                while let Ok(c) = self.line_whitespace() {
                    out.push(c);
                }
                // The line was continued. A comment on the next line ending in a
                // backslash does not continue it any further.
                let cm = self.mark();
                match self.read_comment() {
                    Ok(c) if c.ends_with('\\') => {
                        let pos = self.pos();
                        self.problem_at(
                            pos,
                            pos,
                            Severity::ErrorC,
                            1143,
                            "This backslash is part of a comment and does not continue the line.",
                        );
                    }
                    Ok(_) => {}
                    Err(()) => self.reset(cm),
                }
            } else {
                self.reset(m);
            }
            if !progressed {
                break;
            }
        }
        let _ = self.read_comment();
        out
    }

    fn spacing1(&mut self) -> PResult<String> {
        let before = self.idx;
        let s = self.spacing();
        if s.is_empty() {
            // `when (null spacing) $ fail "Expected whitespace"`. Whether the
            // reply is a consuming one is `spacing`'s doing alone, not the
            // enclosing production's: with nothing read, an alternative
            // recovers from it and the error is merged as any empty one is,
            // so a later failure at the same position -- the "Expected a
            // command" after a bare `!` -- is the one reported.
            self.record_failure_as("Expected whitespace", true, self.idx != before);
            Err(())
        } else {
            Ok(s)
        }
    }

    fn read_comment(&mut self) -> PResult<String> {
        if self.peek() != Some('#') {
            return Err(());
        }
        if let Some(directive) = self.directive_as_a_comment() {
            return Ok(self.read_misplaced_directive(directive));
        }
        // Do not consume shellcheck directive lines; leave them for
        // `read_annotation` (mirrors `readComment`'s `unexpecting` guard).
        if self.at_annotation_prefix() {
            self.fail_after("Unexpected shellcheck annotation", |p| {
                let _ = p.read_annotation_prefix();
            });
            return Err(());
        }
        // `readComment = unexpecting "shellcheck annotation" .. >> readAnyComment`:
        // the body is the same `many $ noneOf "\r\n"`, so a CR is left for
        // `carriageReturn` to report as SC1017 rather than swallowed here.
        self.read_any_comment()
    }

    /// `readAnyComment`: a `#` comment, directive or not, to the end of the
    /// line. Unlike `readComment` it does not spare annotations.
    fn read_any_comment(&mut self) -> PResult<String> {
        self.char('#')?;
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == '\n' || c == '\r' {
                break;
            }
            self.bump();
            s.push(c);
        }
        self.end_of_comment = Some(self.idx);
        Ok(s)
    }

    /// `skipAnnotationAndWarn`: a directive where a word would start is SC1126,
    /// and the comment is read so that whatever comes next fails on its own.
    fn skip_annotation_and_warn(&mut self) {
        let is_skipped = self.skip_misplaced_directive(directives::BEHIND_THE_COMMANDS);
        if !is_skipped && self.at_annotation_prefix() {
            self.warn_of_a_misplaced_directive(self.pos(), directives::BEHIND_THE_COMMANDS);
            let _ = self.read_any_comment();
        }
    }

    /// `readAnnotationPrefix`.
    pub(super) fn read_annotation_prefix(&mut self) -> PResult<()> {
        self.char('#')?;
        while self.line_whitespace().is_ok() {}
        self.string("shellcheck").map(drop)
    }

    /// `try . lookAhead $ readAnnotationPrefix`.
    fn at_annotation_prefix(&mut self) -> bool {
        if self.directive_as_a_comment().is_some() {
            return false;
        }
        // `readAnnotationPrefix` stops at "shellcheck": whatever follows,
        // `readComment`'s `unexpecting` refuses the line, so `# shellcheckfoo`
        // is a broken directive rather than a comment.
        let saved = self.failure.clone();
        let notes = self.notes.len();
        let m = self.mark();
        let found = self.read_annotation_prefix().is_ok();
        self.reset(m);
        self.notes.truncate(notes);
        self.failure = saved;
        found
    }

    /// `carriageReturn`: a literal CR, which the shell keeps as part of the
    /// word and which is therefore always worth reporting.
    fn carriage_return(&mut self) -> PResult<char> {
        if self.peek() != Some('\r') {
            return Err(());
        }
        let pos = self.pos();
        self.bump();
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1017,
            "Literal carriage return. Run script through tr -d '\\r' .",
        );
        Ok('\r')
    }

    async fn linefeed(&mut self, stk: &mut Stk) -> PResult<char> {
        // optional carriage return, then '\n', then read pending heredocs
        let _ = self.carriage_return();
        self.char('\n')?;
        // Most line feeds have no here-document waiting. Only one that has
        // starts a future for the bodies.
        if !self.pending_heredocs.is_empty() && !self.committed {
            if let Some(passed) = &mut self.line_feed_passed {
                *passed = true;
            } else {
                stk.run(|stk| self.read_pending_heredocs(stk)).await?;
            }
        }
        Ok('\n')
    }

    /// `linefeed <|> carriageReturn`, the unit `readNewlineList` repeats. A
    /// `linefeed` that consumed a CR and then found no `\n` takes the whole
    /// alternation down with it, as a bare `<|>` does.
    async fn linefeed_or_carriage_return(&mut self, stk: &mut Stk) -> PResult<char> {
        let m = self.mark();
        if let Ok(c) = self.linefeed(stk).await {
            Ok(c)
        } else {
            if self.idx != m.idx {
                return Err(());
            }
            self.carriage_return()
        }
    }

    pub(super) async fn whitespace(&mut self, stk: &mut Stk) -> PResult<char> {
        if let Ok(c) = self.line_whitespace() {
            return Ok(c);
        }
        // `whitespace = oneOf " \t" <|> carriageReturn <|> almostSpace <|> linefeed`:
        // a CR is whitespace on its own, CRLF or not.
        if let Ok(c) = self.carriage_return() {
            return Ok(c);
        }
        self.linefeed(stk).await
    }

    /// `allspacing`: whitespace including linefeeds and comments.
    /// `allspacing = do { s <- spacing; more <- option False (linefeed >> ..);
    /// if more then s ++ "\n" ++ rest else s }`, so it is `spacing` -- line
    /// continuations and a trailing comment included -- with linefeeds between.
    /// The text is what tells a condition whether it was given any space at all
    /// (SC1035) and whether a line was broken without a `\` (SC1080); a comment
    /// counts as neither, which is why `spacing` leaves it out of what it
    /// returns.
    async fn allspacing(&mut self, stk: &mut Stk) -> String {
        let mut out = String::new();
        loop {
            out.push_str(&self.spacing());
            let m = self.mark();
            if self.linefeed(stk).await.is_err() {
                // `option False (linefeed >> ..)` recovers only from a failure
                // that consumed nothing, and a carriage return without a line
                // feed is one that did.
                if self.idx != m.idx {
                    self.commit();
                }
                if !self.committed {
                    self.reset(m);
                }
                break;
            }
            out.push('\n');
        }
        out
    }

    async fn line_break(&mut self, stk: &mut Stk) {
        // `readLineBreak = optional readNewlineList`, after the spacing that
        // upstream's token parsers take with the token before it.
        self.spacing();
        self.newline_list(stk).await;
    }

    /// `checkBadBreak`: after a line break, a line that *starts* with `|`, `||`
    /// or `&&` is almost always a continuation the author meant to hang off the
    /// previous line. `&>`/`&>>` is a redirection, not an operator, so it is
    /// excluded (`notFollowedBy2 (string "&>")`), and that failure stays behind
    /// the two characters as Parsec's furthest one.
    pub(super) fn check_bad_break(&mut self) {
        let operator = match (self.peek(), self.peek_at(1)) {
            (Some('|'), Some('|')) => "||",
            (Some('|'), Some('&')) => "|&",
            (Some('|'), _) => "|",
            (Some('&'), Some('&')) => "&&",
            (Some('&'), Some('>')) => {
                let m = self.mark();
                self.bump();
                self.bump();
                let _: PResult<()> = self.fail_recoverable("Unexpected ");
                self.reset(m);
                return;
            }
            (Some('&'), _) => "&",
            _ => return,
        };
        let pos = self.pos();
        if !self.committed {
            self.bad_break = Some((pos, operator));
        }
        self.problem_at(
            pos,
            pos,
            Severity::ErrorC,
            1133,
            "Unexpected start of line. If breaking lines, |/||/&& should be at the end of the previous one.",
        );
    }
}

/// `isValidShell`: upstream's verdict on a shebang's interpreter. `Some(false)`
/// is SC1071 and an unparsed body, `None` is SC1008 and a body checked as bash.
#[must_use]
pub fn is_valid_shell(executable: &str) -> Option<bool> {
    Parser::is_valid_shell(executable)
}

/// Public entry point mirroring `ShellCheck.Parser.parseScript`.
#[must_use]
pub fn parse_script(filename: &str, script: &str) -> ParseOutput {
    parse_script_with(filename, script, false, None)
}

/// Parse `script` and report the `reset` sites that rewound over a commitment
/// (see [`Parser::backtracked_over_commitment`]).
///
/// For the `try`-emulation audit; debug builds only, and the parse result
/// itself is discarded.
#[cfg(debug_assertions)]
#[must_use]
pub fn audit_commitment_backtracks(filename: &str, script: &str) -> Vec<String> {
    let mut p = Parser::new(filename, script);
    let _ = reblessive::Stack::new()
        .enter(|stk| p.read_script_file(stk))
        .finish();
    p.backtracked_over_commitment()
}

/// `ShellCheck.Interface.ParseSpec`: everything `parseScript` is given.
///
/// `shell_flag_specified` / `shell_hint` stand for `psShellTypeOverride` plus
/// the filename-derived fallback the checker resolves before parsing.
pub struct ParseSpec {
    /// `psFilename`.
    pub filename: String,
    /// `psScript`.
    pub script: String,
    /// `psCheckSourced`.
    pub check_sourced: bool,
    /// Whether `--shell` (or an equivalent) settled the dialect.
    pub shell_flag_specified: bool,
    /// The dialect as far as the caller knows it.
    pub shell_hint: Option<Shell>,
    /// The annotations `readConfigFile` would have read for this script.
    pub rc_annotations: Vec<Annotation>,
    /// The parse notes `readConfigFile` adds from the rc file.
    pub rc_notes: Vec<ParseNote>,
    /// The parse problems `readConfigFile` reports for the rc file,
    /// including SC1134 when it does not parse.
    pub rc_problems: Vec<ParseNote>,
    /// How `source` statements are resolved and read.
    pub sys: Rc<dyn System>,
}

impl Default for ParseSpec {
    /// `newParseSpec`, with the interface that refuses every source as
    /// not-an-input (see [`NoExternalSources`]).
    fn default() -> Self {
        Self {
            filename: String::new(),
            script: String::new(),
            check_sourced: false,
            shell_flag_specified: false,
            shell_hint: None,
            rc_annotations: Vec::new(),
            rc_notes: Vec::new(),
            rc_problems: Vec::new(),
            sys: Rc::new(NoExternalSources),
        }
    }
}

/// `parseScript`: the full entry point, including source following.
#[must_use]
pub fn parse_script_spec(spec: &ParseSpec) -> ParseOutput {
    parse_script_detailed(spec).output
}

/// [`parse_script_spec`] with the syntax error as data.
#[must_use]
pub fn parse_script_detailed(spec: &ParseSpec) -> DetailedParse {
    parse_script_as(spec, None)
}

/// [`parse_script_detailed`], with the dialect that `--shell` names. It replaces the hint, which
/// can't name a dialect that upstream lacks.
#[must_use]
pub fn parse_script_as(spec: &ParseSpec, dialect: Option<Dialect>) -> DetailedParse {
    finish_parse(|| parser_for(spec, dialect))
}

/// [`parse_script_as`] as if no directive disabled a code. It returns the syntax error that a
/// `disable=` hides.
#[must_use]
pub fn parse_script_ignoring_disables(spec: &ParseSpec, dialect: Option<Dialect>) -> DetailedParse {
    finish_parse(|| {
        let mut p = parser_for(spec, dialect);
        p.disables = Disables::Ignored;
        p
    })
}

/// [`parse_script_as`], with a syntax error where upstream has a false one that the port otherwise
/// leaves out. See PARITY-NOTES.md, `upstream-false-parse-error`.
#[must_use]
pub fn parse_script_as_upstream(spec: &ParseSpec, dialect: Option<Dialect>) -> DetailedParse {
    finish_parse(|| {
        let mut p = parser_for(spec, dialect);
        p.reading_of_the_shell = ReadingOfTheShell::Upstream;
        p
    })
}

/// The parser for a script. `dialect` is the one that `--shell` names, if any.
fn parser_for(spec: &ParseSpec, dialect: Option<Dialect>) -> Parser {
    let mut p = Parser::with_shell_flag(
        &spec.filename,
        &spec.script,
        spec.shell_flag_specified || dialect.is_some(),
        spec.shell_hint,
    );
    p.shell_hint = dialect.or(p.shell_hint);
    p.sys = Rc::clone(&spec.sys);
    p.rc_annotations.clone_from(&spec.rc_annotations);
    p.rc_notes.clone_from(&spec.rc_notes);
    p.problems.extend(spec.rc_problems.iter().cloned());
    p.check_sourced = spec.check_sourced;
    p.root_filename.clone_from(&spec.filename);
    p
}

/// Parse a script, telling the parser whether the caller supplied `--shell`,
/// and which dialect the caller or the filename named if either did.
#[must_use]
pub fn parse_script_with(
    filename: &str,
    script: &str,
    shell_flag_specified: bool,
    shell_hint: Option<Shell>,
) -> ParseOutput {
    finish_parse(|| Parser::with_shell_flag(filename, script, shell_flag_specified, shell_hint))
        .output
}

/// The codes that say the parse failed or stopped short of the end.
const STOPPED_PARSE_CODES: [i64; 6] = [1009, 1070, 1072, 1073, 1088, 1089];

/// Haskell's `isAlpha`: a letter of the Unicode categories L. `char::is_alphabetic` takes a vowel
/// sign and a circled letter too.
fn is_letter(c: char) -> bool {
    static LETTER: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\p{L}$").ok());
    c.is_ascii_alphabetic()
        || !c.is_ascii()
            && LETTER
                .as_ref()
                .is_some_and(|letter| letter.is_match(c.encode_utf8(&mut [0; 4])))
}

/// Whether Parsec's `upper <|> lower` takes a character outside ASCII: a letter of the Unicode
/// categories Lu, Lt or Ll.
///
/// `variableStart` and `variableChars` take one. The port reads it in the name of a function, as
/// the start of a word after a quote, a `&` or a `\`, and in the name of a variable where
/// [`Dialect::takes_letters_outside_ascii_in_names`] says that the shell takes it.
#[must_use]
pub fn is_cased_letter_outside_ascii(c: char) -> bool {
    static CASED: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^[\p{Lu}\p{Lt}\p{Ll}]$").ok());
    !c.is_ascii()
        && CASED
            .as_ref()
            .is_some_and(|cased| cased.is_match(c.encode_utf8(&mut [0; 4])))
}

/// `variableChars`, for the places that look for the start of a word and not for the name of a
/// variable.
fn is_upstream_variable_char(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric() || is_cased_letter_outside_ascii(c)
}

/// Parse as the shell reads, and again as upstream reads when the script still
/// does not parse, unless upstream takes text of a here document for commands. The typed error
/// stays that of the first parse. See PARITY-NOTES.md, `upstream-false-parse-error`.
fn finish_parse(parser: impl Fn() -> Parser) -> DetailedParse {
    // A directive in the wrong place is a comment for the shell. Where that is so is known only once
    // the parser stands there, often behind the point where it reads comments. So the next pass reads
    // it as one. That gives the findings that a comment there gives. The passes share what they read
    // of the sourced files, so there are only so many directives to find.
    let mut sources: Option<Rc<dyn System>> = None;
    let mut next_parser = || {
        let mut p = parser();
        let shared = sources.get_or_insert_with(|| Rc::new(AskedOnce::new(Rc::clone(&p.sys))));
        p.sys = Rc::clone(shared);
        p
    };
    let mut directives = Rc::new(BTreeMap::new());
    let (lenient, parsed) = loop {
        let mut lenient = next_parser();
        lenient.directives_as_comments = Rc::clone(&directives);
        let parsed = parse_to_output(&mut lenient);
        let known = directives.len();
        Rc::make_mut(&mut directives).append(&mut lenient.misplaced_directives);
        if directives.len() == known {
            break (lenient, parsed);
        }
    };
    let has_stopped = |output: &ParseOutput| {
        let mut notes = output.notes.iter();
        notes.any(|n| STOPPED_PARSE_CODES.contains(&n.code))
    };
    // Behind a directive, a `disable=` that hides the stop must not make the parser go on.
    let is_refused = !directives.is_empty() && lenient.outcome != Outcome::Read;
    let is_refused_expression = lenient.outcome >= Outcome::RefusedExpressionInAText;
    let is_taken = lenient.reading_of_the_shell == ReadingOfTheShell::Taken
        && lenient.end_of_upstream != EndOfUpstream::InABody;
    if !(is_refused_expression || is_taken && (is_refused || has_stopped(&parsed.output))) {
        return parsed;
    }
    let mut parse_again = |reading_of_the_shell| {
        let mut strict = next_parser();
        strict.reading_of_the_shell = reading_of_the_shell;
        strict.end_of_upstream = lenient.end_of_upstream;
        strict.sources.clone_from(&parsed.output.sources);
        let parsed = parse_to_output(&mut strict);
        (parsed.output, parsed.misread, strict.outcome)
    };
    let (mut output, mut misread, outcome) = parse_again(ReadingOfTheShell::Refused);
    // A directive with a carriage return in it is a comment there too, also in an expression.
    if is_refused_expression && output.root.is_some() && outcome == Outcome::Read {
        (output, misread, _) = parse_again(ReadingOfTheShell::Upstream);
    }
    let error = parsed.syntax_error.as_ref();
    let is_missed =
        !is_refused && !has_stopped(&output) && error.is_some_and(|error| error.stops_the_shell);
    DetailedParse {
        output,
        refused_by_the_shell: is_missed.then(|| Box::new(parsed.output)),
        misread,
        ..parsed
    }
}

fn parse_to_output(p: &mut Parser) -> DetailedParse {
    // The parser recurses as deep as the script nests. It runs on a heap
    // stack, where that depth costs memory.
    reblessive::Stack::new()
        .enter(|stk| parse_to_output_on(p, stk))
        .finish()
}

/// `DetailedParse::keywords`.
fn keywords_of(p: &Parser) -> Vec<Range<usize>> {
    if p.reading_of_the_shell != ReadingOfTheShell::Taken {
        return Vec::new();
    }
    let offsets = p.offsets();
    let byte = |position: Position| offsets.byte_at(offsets.index_of(position));
    let keywords = p.keywords.iter();
    keywords
        .map(|(start, end)| byte(*start)..byte(*end))
        .collect()
}

/// [`parse_to_output`], on the heap stack `stk`.
async fn parse_to_output_on(p: &mut Parser, stk: &mut Stk) -> DetailedParse {
    let root = p.read_script_file(stk).await;
    // A production that failed after consuming input means the script does not
    // parse, even if backtracking found some other way to read the rest of it:
    // Parsec's `<|>` offers no alternative once input has been consumed. Input
    // simply left over at the end is not this — `verifyEof` reports it and the
    // tree survives.
    let committed_failure = p.has_committed_failure();
    if root.is_none() && p.failure.is_none() {
        p.fail_implicitly();
    }
    if root.is_none() || committed_failure {
        p.outcome = Outcome::Refused;
        // Haskell `parseShell`'s `Left err` branch: prRoot = Nothing, so no
        // analysis runs at all. Retain notes only from completed top-level
        // statements; speculative notes from the failing statement are discarded.
        let mut notes = p.problems.clone();
        notes.extend(p.notes.iter().take(p.completed_notes).cloned());
        notes.extend(p.failure_notes());
        let syntax_error = p.fatal_syntax_error(stk).await;
        return DetailedParse {
            output: ParseOutput {
                root: None,
                notes,
                positions: BTreeMap::new(),
                sources: std::mem::take(&mut p.sources),
            },
            syntax_error,
            dialect: p.parse_dialect,
            keywords: keywords_of(p),
            refused_by_the_shell: None,
            misread: Vec::new(),
        };
    }
    // Reattach here-doc bodies collected during parsing.
    let root = root.map(|r| p.reattach_heredocs(r, 0));
    // Reparse array indices as arithmetic / index words (reparseIndices).
    let root = match root {
        Some(r) => {
            let assoc = crate::analyzer_lib::get_associative_arrays(&r);
            Some(p.reparse_indices_root(stk, r, &assoc).await)
        }
        None => None,
    };
    // An index that is not an expression fails `reparseIndices`, and that
    // failure is the file's: `mapM` in the parser monad has nothing to recover
    // with, so there is no tree to analyse after it.
    if p.has_committed_failure() {
        p.outcome = Outcome::Refused;
        let mut notes = p.problems.clone();
        notes.extend(p.failure_notes());
        let syntax_error = p.fatal_syntax_error(stk).await;
        return DetailedParse {
            output: ParseOutput {
                root: None,
                notes,
                positions: BTreeMap::new(),
                sources: std::mem::take(&mut p.sources),
            },
            syntax_error,
            dialect: p.parse_dialect,
            keywords: keywords_of(p),
            refused_by_the_shell: None,
            misread: Vec::new(),
        };
    }
    // Parse succeeded (we always return a tree in the slice); emit notes+problems.
    let mut notes = p.problems.clone();
    notes.extend(p.notes.clone());
    let mut misread = std::mem::take(&mut p.hidden_misreads);
    let is_misread = |note: &&ParseNote| READ_AS_MEANT.contains(&note.code);
    misread.extend(
        notes
            .iter()
            .filter(is_misread)
            .map(|note| note.start.clone()),
    );
    notes.append(&mut p.rc_notes);
    if let Some(root) = &root {
        drop_spaces_before_another_assignment(p, root, &mut notes);
    }
    // `isScriptLevelDisabled`: a script-level directive also covers what was
    // reported before it was read, such as a problem with the shebang.
    if let Some(r) = root.as_ref().filter(|_| p.disables == Disables::Applied) {
        notes.retain(|n| !ast_lib::is_annotation_ignoring_code(n.code, r));
        // An error in unread text asked this directive when it was found.
        let hides_failures = ast_lib::is_annotation_ignoring_code(1072, r);
        p.syntax_errors
            .retain(|error| error.unread_rest.is_some() || !hides_failures);
    }
    let mut positions: BTreeMap<Id, (FilePosition, FilePosition)> =
        std::mem::take(&mut p.positions)
            .into_iter()
            .map(|(id, (start, end))| (id, (p.file_pos(start), p.file_pos(end))))
            .collect();
    for (id, span) in std::mem::take(&mut p.sourced_positions) {
        positions.entry(id).or_insert(span);
    }
    let syntax_error = p.syntax_errors.first().cloned();
    let syntax_error = syntax_error.map(|error| p.published(error));
    DetailedParse {
        output: ParseOutput {
            root,
            notes,
            positions,
            sources: std::mem::take(&mut p.sources),
        },
        syntax_error,
        dialect: p.parse_dialect,
        keywords: keywords_of(p),
        refused_by_the_shell: None,
        misread,
    }
}

/// Take out each SC1007 for a space that ends where the parser read another assignment or a
/// redirection, as in `a= b=1`. Neither can be meant as the value of `a`.
fn drop_spaces_before_another_assignment(p: &Parser, root: &Token, notes: &mut Vec<ParseNote>) {
    if !notes.iter().any(|note| note.code == 1007) {
        return;
    }
    let mut starts = Vec::new();
    root.visit_preorder(&mut |token| {
        if matches!(
            &*token.inner,
            InnerToken::T_Assignment { .. } | InnerToken::T_FdRedirect { .. }
        ) && let Some((start, _)) = p.positions.get(&token.id())
        {
            starts.push(p.file_pos(*start));
        }
    });
    notes.retain(|note| note.code != 1007 || !starts.contains(&note.end));
}

/// `unEscape` from `readBackTicked`: process backslash escapes in backtick
/// command-substitution content before sub-parsing.
/// Each character comes with the range of `raw` that writes it.
fn unescape_backtick(raw: &str, quoted: bool) -> Vec<(char, std::ops::Range<usize>)> {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let x = chars[i + 1];
            if quoted && x == '"' {
                out.push(('"', i..i + 2));
                i += 2;
                continue;
            }
            if x == '$' || x == '`' || x == '\\' {
                out.push((x, i..i + 2));
                i += 2;
                continue;
            }
            if x == '\n' {
                i += 2;
                continue;
            }
            // Other escapes keep the backslash (process the next char normally).
            out.push(('\\', i..i + 1));
            i += 1;
            continue;
        }
        out.push((c, i..i + 1));
        i += 1;
    }
    out
}

impl Parser {
    /// `reattachHereDocs`, with the bodies read so far from the one at index `first` on.
    ///
    /// Upstream leaves out the here documents in the body of another one, where the port has them.
    /// See PARITY-NOTES.md, `late-here-document`.
    fn reattach_heredocs(&self, mut root: Token, first: usize) -> Token {
        let bodies: BTreeMap<Id, &HereDocBody> = self.heredoc_bodies[first..]
            .iter()
            .map(|body| (body.id, body))
            .collect();
        let mut pending: Vec<&mut Token> = vec![&mut root];
        while let Some(t) = pending.pop() {
            let read = bodies.get(&t.id());
            if let InnerToken::T_HereDoc { body, .. } = &*t.inner
                && body.is_empty()
                && let Some(read) = read
            {
                if let InnerToken::T_HereDoc {
                    quoted,
                    delim,
                    body,
                    ..
                } = t.inner_mut()
                {
                    *quoted = read.quoted;
                    delim.clone_from(&read.delim);
                    body.extend_from_slice(&read.tokens);
                }
                if self.drops_late_heredocs() {
                    continue;
                }
            }
            t.inner_mut().for_each_child_mut(|c| pending.push(c));
        }
        root
    }

    /// Whether a here document in an array index or in the body of another one stays without its
    /// body, as in the script that upstream checks. In a file that the script sources upstream has
    /// it, but for more than two here documents in each other.
    fn drops_late_heredocs(&self) -> bool {
        self.reading_of_the_shell == ReadingOfTheShell::Upstream
            && self.script_file == ScriptFile::Checked
    }
}
