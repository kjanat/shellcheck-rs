//! Port of `ShellCheck.Data`: the shared word lists and small tables the
//! parser, the analyzer library and the checks all consult.

use crate::interface::Shell;
use crate::script::tree::Annotation;
use crate::shells::dialect::Dialect;

/// `internalVariables`: the variables that a shell or a tool sets or reads.
pub(crate) fn internal_variables() -> impl Iterator<Item = &'static str> {
    let of_bash = BASH_VARIABLES.iter().chain(BASH_DYNAMIC_VARIABLES);
    of_bash
        .chain(PROMPT_VARIABLES)
        .chain(OTHER_INTERNAL_VARIABLES)
        .copied()
}

/// The variables that bash sets, and a POSIX shell does not.
pub(crate) const BASH_VARIABLES: &[&str] = &[
    "OSTYPE",
    "MACHTYPE",
    "HOSTTYPE",
    "HOSTNAME",
    "DIRSTACK",
    "EUID",
    "UID",
    "SHLVL",
    "PIPESTATUS",
    "SHELLOPTS",
    "_",
    "BASH",
    "BASHOPTS",
    "BASHPID",
    "BASH_ALIASES",
    "BASH_ARGC",
    "BASH_ARGV",
    "BASH_ARGV0",
    "BASH_CMDS",
    "BASH_COMMAND",
    "BASH_EXECUTION_STRING",
    "BASH_LINENO",
    "BASH_LOADABLES_PATH",
    "BASH_REMATCH",
    "BASH_SOURCE",
    "BASH_SUBSHELL",
    "BASH_VERSINFO",
    "COMP_CWORD",
    "COMP_KEY",
    "COMP_LINE",
    "COMP_POINT",
    "COMP_TYPE",
    "COMP_WORDBREAKS",
    "COMP_WORDS",
    "COPROC",
    "FUNCNAME",
    "GROUPS",
    "HISTCMD",
    "MAPFILE",
];

/// The variables of bash with another number at each use.
pub(crate) const BASH_DYNAMIC_VARIABLES: &[&str] = &[
    "BASH_MONOSECONDS",
    "EPOCHREALTIME",
    "EPOCHSECONDS",
    "RANDOM",
    "SECONDS",
    "SRANDOM",
];

const OTHER_INTERNAL_VARIABLES: &[&str] = &[
    "",
    "rest",
    "REST",
    "CDPATH",
    "ENV",
    "FCEDIT",
    "HISTFILE",
    "HISTSIZE",
    "HOME",
    "IFS",
    "LANG",
    "LC_ALL",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NUMERIC",
    "LC_TIME",
    "MAIL",
    "MAILCHECK",
    "MAILPATH",
    "OLDPWD",
    "OPTARG",
    "OPTIND",
    "PATH",
    "PWD",
    "BASH_VERSION",
    "READLINE_ARGUMENT",
    "READLINE_LINE",
    "READLINE_MARK",
    "READLINE_POINT",
    "REPLY",
    "BASH_COMPAT",
    "BASH_ENV",
    "BASH_XTRACEFD",
    "CHILD_MAX",
    "COLUMNS",
    "COMPREPLY",
    "EMACS",
    "EXECIGNORE",
    "FIGNORE",
    "FUNCNEST",
    "GLOBIGNORE",
    "HISTCONTROL",
    "HISTFILESIZE",
    "HISTIGNORE",
    "HISTTIMEFORMAT",
    "HOSTFILE",
    "IGNOREEOF",
    "INPUTRC",
    "INSIDE_EMACS",
    "LINES",
    "OPTERR",
    "POSIXLY_CORRECT",
    "PROMPT_DIRTRIM",
    "PS0",
    "SHELL",
    "TIMEFORMAT",
    "TMOUT",
    "BASH_TRAPSIG",
    "GLOBSORT",
    "auto_resume",
    "histchars",
    "USER",
    "TZ",
    "TERM",
    "LOGNAME",
    "LD_LIBRARY_PATH",
    "LANGUAGE",
    "DISPLAY",
    "KRB5CCNAME",
    "LINENO",
    "PPID",
    "TMPDIR",
    "XAUTHORITY",
    ".sh.version",
    "FLAGS_ARGC",
    "FLAGS_ARGV",
    "FLAGS_ERROR",
    "FLAGS_FALSE",
    "FLAGS_HELP",
    "FLAGS_PARENT",
    "FLAGS_RESERVED",
    "FLAGS_TRUE",
    "FLAGS_VERSION",
    "flags_error",
    "flags_return",
];

/// `specialIntegerVariables`.
pub(crate) const SPECIAL_INTEGER_VARIABLES: &[&str] = &["$", "?", "!", "#"];

/// `specialVariablesWithoutSpaces`: `"-" : specialIntegerVariables`.
pub(crate) fn is_special_variable_without_spaces(name: &str) -> bool {
    name == "-" || SPECIAL_INTEGER_VARIABLES.contains(&name)
}

/// `variablesWithoutSpaces`: `specialVariablesWithoutSpaces ++ [..]`.
pub(crate) fn variables_without_spaces() -> impl Iterator<Item = &'static str> {
    let special = std::iter::once(&"-").chain(SPECIAL_INTEGER_VARIABLES);
    special
        .chain(BASH_DYNAMIC_VARIABLES)
        .chain(NAMED_VARIABLES_WITHOUT_SPACES)
        .copied()
}

const NAMED_VARIABLES_WITHOUT_SPACES: &[&str] = &[
    "BASHPID",
    "BASH_ARGC",
    "BASH_LINENO",
    "BASH_SUBSHELL",
    "EUID",
    "LINENO",
    "OPTIND",
    "PPID",
    "READLINE_ARGUMENT",
    "READLINE_MARK",
    "READLINE_POINT",
    "SHELLOPTS",
    "SHLVL",
    "UID",
    "COLUMNS",
    "HISTFILESIZE",
    "HISTSIZE",
    "LINES",
    "BASH_TRAPSIG",
    "FLAGS_ERROR",
    "FLAGS_FALSE",
    "FLAGS_TRUE",
];

/// The commands of shFlags that define a variable `FLAGS_<name>`.
pub(crate) const FLAG_DEFINITIONS: [&str; 4] = [
    "DEFINE_boolean",
    "DEFINE_float",
    "DEFINE_integer",
    "DEFINE_string",
];

/// `commonCommands`.
pub(crate) const COMMON_COMMANDS: &[&str] = &[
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

/// `sampleWords`.
pub(crate) const SAMPLE_WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliett",
    "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
    "uniform", "victor", "whiskey", "xray", "yankee", "zulu",
];

/// The binary operators of `[[ .. ]]` in bash. An operator stands before the ones that it ends with.
pub(crate) const BINARY_OPERATORS: [&str; 15] = [
    "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef", "==", "!=", "=~", ">", "<", "=",
];

/// `arithmeticBinaryTestOps`.
pub const ARITHMETIC_BINARY_TEST_OPS: &[&str] = BINARY_OPERATORS.split_at(6).0;

/// `ShellCheck.Data.binaryTestOps`: also the operators that no shell has, and those of `[ .. ]`
/// behind a backslash.
pub(crate) fn binary_test_ops() -> impl Iterator<Item = &'static str> {
    let of_no_shell = ["<=", ">="].into_iter();
    of_no_shell
        .chain(BINARY_OPERATORS)
        .chain(["\\<", "\\>", "\\<=", "\\>="])
}

pub(crate) fn is_binary_test_op(op: &str) -> bool {
    binary_test_ops().any(|known| known == op)
}

/// `ShellCheck.Data.unaryTestOps`.
pub(crate) const UNARY_TEST_OPS: &[&str] = &[
    "!", "-a", "-b", "-c", "-d", "-e", "-f", "-g", "-h", "-L", "-k", "-p", "-r", "-s", "-S", "-t",
    "-u", "-w", "-x", "-O", "-G", "-N", "-z", "-n", "-o", "-v", "-R",
];

/// The operators that assign in arithmetic.
pub(crate) const ARITHMETIC_ASSIGNMENT_OPS: &[&str] = &[
    "=", "*=", "/=", "%=", "+=", "-=", "<<=", ">>=", "&=", "^=", "|=",
];

/// The variables whose value the shell expands when it prints a prompt.
pub(crate) const PROMPT_VARIABLES: &[&str] = &["PS1", "PS2", "PS3", "PS4", "PROMPT_COMMAND"];

/// The words that start a compound command.
pub(crate) const COMPOUND_KEYWORDS: [&str; 6] = ["if", "case", "for", "while", "until", "select"];

/// Those that start a loop.
pub(crate) const LOOP_KEYWORDS: &[&str] = COMPOUND_KEYWORDS.split_at(2).1;

/// The words that end a part of a compound command.
pub(crate) const CLOSING_KEYWORDS: [&str; 7] = ["then", "else", "elif", "fi", "do", "done", "esac"];

/// The actions of `find` that run a command.
pub(crate) const FIND_ACTIONS_WITH_A_COMMAND: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];

/// `flagsForRead`.
pub(crate) const FLAGS_FOR_READ: &str = "sreu:n:N:i:p:a:t:";

/// `flagsForMapfile`.
pub(crate) const FLAGS_FOR_MAPFILE: &str = "d:n:O:s:u:C:c:t";

/// The commands whose arguments can be assignments.
pub const DECLARATION_COMMANDS: [&str; 5] = ["local", "declare", "export", "readonly", "typeset"];

/// `declaringCommands`.
pub(crate) fn declaring_commands() -> impl Iterator<Item = &'static str> {
    DECLARATION_COMMANDS.into_iter().chain(["let"])
}

/// The commands that end a list with a message or a status, and do no work.
pub(crate) const STATUS_COMMANDS: [&str; 5] = [":", "echo", "exit", "printf", "return"];

/// `privilegeElevationCommands`.
pub(crate) const PRIVILEGE_ELEVATION_COMMANDS: &[&str] = &["sudo", "doas", "run0"];

/// `shellFromAnnotations`: the shell the first `shell=` directive names,
/// else the one the shebang's executable names. A dialect the port adds
/// resolves to its upstream floor.
#[must_use]
pub fn shell_from_annotations(annotations: &[Annotation], executable: &str) -> Option<Shell> {
    dialect_from_annotations(annotations, executable).map(Dialect::floor)
}

/// [`shell_from_annotations`], with the dialect itself for one that the port adds.
pub(crate) fn dialect_from_annotations(
    annotations: &[Annotation],
    executable: &str,
) -> Option<Dialect> {
    let name = annotations
        .iter()
        .find_map(|a| match a {
            Annotation::ShellOverride(s) => Some(s.as_str()),
            _ => None,
        })
        .unwrap_or(executable);
    Dialect::from_name(name)
}

/// `shellFromFilename`: infer a fallback shell from the file extension.
#[must_use]
pub fn shell_from_filename(filename: &str) -> Option<Shell> {
    let shell_extensions = [
        (".ksh", Shell::Ksh),
        (".bash", Shell::Bash),
        (".bats", Shell::Bash),
        (".dash", Shell::Dash),
        (".envrc", Shell::Bash),
        // The `.sh` is too generic to determine the shell:
        // We fallback to Bash in this case and emit SC2148 if there is no shebang
    ];
    shell_extensions
        .into_iter()
        .find(|(ext, _)| filename.ends_with(ext))
        .map(|(_, sh)| sh)
}

/// The variables of bash that are arrays (`arrayVariables`).
pub const ARRAY_VARIABLES: &[&str] = &[
    "BASH_ALIASES",
    "BASH_ARGC",
    "BASH_ARGV",
    "BASH_CMDS",
    "BASH_LINENO",
    "BASH_REMATCH",
    "BASH_SOURCE",
    "BASH_VERSINFO",
    "COMP_WORDS",
    "COPROC",
    "DIRSTACK",
    "FUNCNAME",
    "GROUPS",
    "MAPFILE",
    "PIPESTATUS",
    "COMPREPLY",
];
