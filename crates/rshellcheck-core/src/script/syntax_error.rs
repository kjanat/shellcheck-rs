//! A syntax error as data: what is wrong, where, and what the parser was reading.
//!
//! ShellCheck describes one syntax error in up to six SC1xxx comments. A [`SyntaxError`] holds the
//! same failure as values, so that a language server, a linter or a formatter can write its own
//! message, place it, and point at related text.
//!
//! [`parse_script_detailed`] returns it next to the tree and the parse notes, and
//! [`ParsedScript`](crate::ParsedScript) also checks the script.
//!
//! ```
//! use rshellcheck_core::script::syntax_error::ErrorKind;
//! use rshellcheck_core::script::parser::{ParseSpec, parse_script_detailed};
//!
//! let script = "if true; then\n  echo hi\n";
//! let error = parse_script_detailed(&ParseSpec {
//!     script: script.to_string(),
//!     ..ParseSpec::default()
//! })
//! .syntax_error
//! .unwrap();
//!
//! assert_eq!(
//!     error.kind,
//!     ErrorKind::Unclosed { opening: "if", closing: "fi" }
//! );
//! assert_eq!(&script[error.byte_range], "if");
//! ```
//!
//! [`parse_script_detailed`]: crate::script::parser::parse_script_detailed

use std::fmt;
use std::ops::Range;

use crate::interface::Code;

/// Why the parser stopped before the end of a script, or bash does. With SC9003 the parser read on,
/// and there is a tree: ShellCheck's grammar accepts the text, and bash refuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyntaxError {
    /// What is wrong.
    pub kind: ErrorKind,
    /// The opening, the keyword or the token to blame, as bytes of the script.
    pub byte_range: Range<usize>,
    /// The byte of the script where the parser gave up. An unclosed quote is blamed at the quote
    /// and stops the parser at the end of the script. With SC9003 it is the byte where bash gives up.
    pub stopped_at: usize,
    /// What the parser was reading, outermost first. It is empty with SC9003.
    pub open_constructs: Vec<OpenConstruct>,
    /// The code that names the problem most precisely: one of ShellCheck, or SC9003. Where a
    /// `disable=` directive disables that one, it is the code of the comment that the parse stopped:
    /// SC1072, or SC1070, SC1088 or SC1089 for text that no command starts with.
    pub code: Code,
    /// Whether the shell refuses to run the script past this point. It is `false` where the shell
    /// only warns, where it drops one command with the list or compound command around it and goes
    /// on with the next line, and where this parser reads less than the shell.
    ///
    /// It judges this error alone. A later error in the script can still stop the shell.
    pub stops_the_shell: bool,
}

/// A construct that was open when the parser stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpenConstruct {
    /// What it is.
    pub construct: Construct,
    /// The byte of the script where it starts.
    pub start: usize,
}

/// What is wrong at a [`SyntaxError`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A quote, bracket or keyword without its closing, such as `"`, `$(` or `if`.
    Unclosed {
        /// The text that opens it.
        opening: &'static str,
        /// The text that would close it.
        closing: &'static str,
    },
    /// A closing without its opening, such as `fi` or `}`.
    Unopened {
        /// The text that closes nothing.
        closing: &'static str,
        /// The openings that it could belong to.
        openings: &'static [&'static str],
    },
    /// A part that the blamed text needs, such as the `then` of an `if`.
    Missing {
        /// The missing text.
        expected: &'static str,
    },
    /// A body that holds no command, such as `then` right before `fi`.
    EmptyBody {
        /// The keyword or bracket before the body.
        opening: &'static str,
    },
    /// An operator that no command follows, such as `|` at the end of a script.
    MissingCommand {
        /// The operator.
        operator: &'static str,
    },
    /// A redirection without the file name or word that belongs after it.
    MissingRedirectionTarget {
        /// The redirection operator, as the script writes it.
        operator: String,
    },
    /// A line that starts with an operator that belongs at the end of the line before.
    LeadingOperator {
        /// The operator.
        operator: &'static str,
    },
    /// An `else if`, which opens a second `if`, without the `fi` of that `if`.
    ElseIf,
    /// A here document that no line ends. The shell takes the rest of the script as its text.
    UnterminatedHereDocument {
        /// The line that would end it, without the quotes of the `<<` word. In a script with CRLF
        /// lines it ends with the carriage return.
        end_token: String,
        /// The first line that resembles the end, as bytes of the script.
        near_miss: Option<Range<usize>>,
    },
    /// A `# shellcheck` directive that does not parse. The shell reads it as a comment.
    UnreadableDirective,
    /// A `# shellcheck` directive that no command follows, such as one right before `fi`. The shell
    /// reads it as a comment.
    DirectiveWithoutCommand,
    /// A test that has its closing bracket and that this parser cannot read, such as
    /// `[ "$a" eq "$b" ]`. The shell may accept it.
    UnreadableTest,
    /// A problem that a ShellCheck comment of its own explains.
    Explained {
        /// The text of that comment.
        message: String,
    },
    /// A construct that ends too early, such as the `if` in `$(if)`.
    Incomplete,
    /// Text that is not valid where it stands.
    Unexpected {
        /// The operator or word.
        text: String,
    },
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unclosed { opening, closing } => {
                write!(f, "missing `{closing}` to close this `{opening}`")
            }
            Self::Unopened { closing, openings } => {
                write!(
                    f,
                    "`{closing}` without a matching `{}`",
                    openings.join("`, `")
                )
            }
            Self::Missing { expected } => write!(f, "missing `{expected}`"),
            Self::EmptyBody { opening } => write!(f, "missing command after `{opening}`"),
            Self::MissingCommand { operator } => write!(f, "missing command after `{operator}`"),
            Self::MissingRedirectionTarget { operator } if operator.starts_with("<<") => {
                write!(f, "missing word after `{operator}`")
            }
            Self::MissingRedirectionTarget { operator } => {
                write!(f, "missing file name after `{operator}`")
            }
            Self::LeadingOperator { operator } => {
                write!(f, "`{operator}` at the start of a line")
            }
            Self::ElseIf => f.write_str("missing `fi` for the `if` that `else if` opens"),
            Self::UnterminatedHereDocument { end_token, .. } => {
                write!(
                    f,
                    "missing here-document end `{}`",
                    end_token.replace('\r', "\\r")
                )
            }
            Self::UnreadableDirective => f.write_str("invalid ShellCheck directive"),
            Self::DirectiveWithoutCommand => f.write_str("no command after this directive"),
            Self::UnreadableTest => f.write_str("unsupported test expression"),
            Self::Explained { message } => f.write_str(message),
            Self::Incomplete => f.write_str("incomplete command"),
            Self::Unexpected { text } => write!(f, "unexpected `{}`", text.escape_debug()),
        }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(f)
    }
}

impl std::error::Error for SyntaxError {}

macro_rules! constructs {
    ($($(#[$documentation:meta])* $construct:ident => $name:literal,)+) => {
        /// A production of the shell grammar, as ShellCheck divides it.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Construct {
            $($(#[$documentation])* $construct,)+
        }

        impl Construct {
            /// The name that ShellCheck uses in SC1073 and SC1009.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$construct => $name,)+
                }
            }
        }
    };
}

constructs! {
    /// `$'..'`
    AnsiCQuotedString => "$'..' expression",
    /// `$((..))`
    ArithmeticExpansion => "$((..)) expression",
    /// `((..))`
    ArithmeticCommand => "((..)) command",
    /// The `((..;..;..))` of a `for` loop.
    ArithmeticForCondition => "arithmetic for condition",
    /// `$[..]`
    LegacyArithmeticExpansion => "$[..] expression",
    /// `name=(..)`
    ArrayAssignment => "array assignment",
    /// The index of an indexed array.
    ArithmeticArrayIndex => "arithmetic array index expression",
    /// The key of an associative array.
    AssociativeArrayIndex => "associative array index",
    /// `` `..` ``
    BacktickExpansion => "backtick expansion",
    /// A `@test` block of Bats.
    BatsTest => "bats @test",
    /// `{ ..; }`
    BraceGroup => "brace group",
    /// `case .. esac`
    CaseExpression => "case expression",
    /// One `pattern) .. ;;` of a `case`.
    CaseItem => "case item",
    /// `$(..)`
    CommandSubstitution => "command expansion",
    /// `${ ..; }`
    CommandSubstitutionInBraces => "ksh-style ${ ..; } command expansion",
    /// `coproc ..`
    Coprocess => "coproc",
    /// `".."`
    DoubleQuotedString => "double quoted string",
    /// `elif ..; then ..`
    ElifClause => "elif clause",
    /// `else ..`
    ElseClause => "else clause",
    /// A backslash and the character after it.
    EscapedCharacter => "escaped char",
    /// `@(..)`, `?(..)`, `*(..)`, `+(..)` and `!(..)`
    ExtendedGlob => "extglob",
    /// `for .. do .. done`
    ForLoop => "for loop",
    /// `name() ..` and `function name ..`
    Function => "function",
    /// `<<` and `<<-`
    HereDocument => "here document",
    /// `<<<`
    HereString => "here string",
    /// `if .. fi`
    IfExpression => "if expression",
    /// `${..}`
    ParameterExpansion => "parameter expansion",
    /// `<(..)` and `>(..)`
    ProcessSubstitution => "process substitution",
    /// A redirection other than a here document or here string.
    Redirection => "redirection",
    /// The right side of `=~`.
    RegularExpression => "regex",
    /// `(..)` in the right side of `=~`.
    RegularExpressionGroup => "regex grouping",
    /// `select .. do .. done`
    SelectLoop => "select loop",
    /// `# shellcheck ..`
    ShellCheckDirective => "shellcheck directive",
    /// A command with its assignments, arguments and redirections.
    SimpleCommand => "simple command",
    /// `'..'`
    SingleQuotedString => "single quoted string",
    /// `(..)`
    Subshell => "explicit subshell",
    /// `[ .. ]` and `[[ .. ]]`
    TestExpression => "test expression",
    /// The `then ..` of an `if`.
    ThenClause => "then clause",
    /// `until .. do .. done`
    UntilLoop => "until loop",
    /// `name=..`
    VariableAssignment => "variable assignment",
    /// `while .. do .. done`
    WhileLoop => "while loop",
}
