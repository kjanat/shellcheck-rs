//! The variables that shells set or read themselves (`ShellCheck.Data`).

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

/// The variables whose value the shell expands when it prints a prompt.
pub(crate) const PROMPT_VARIABLES: &[&str] = &["PS1", "PS2", "PS3", "PS4", "PROMPT_COMMAND"];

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
