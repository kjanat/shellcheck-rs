//! The classes of deviations: what each one is called and why it is there.

pub struct Deviation {
    /// Stable id, quoted in gate/fuzz output and in `PARITY-NOTES.md`.
    pub id: &'static str,
    /// What the port does instead, in one line.
    pub what: &'static str,
}

pub const FALSE_PARSE_ERROR: Deviation = Deviation {
    id: "upstream-false-parse-error",
    what: "the shell accepts this script, so the port analyses it instead of \
           rejecting the whole file",
};

pub const INTERPRETER_PATH_TYPO: Deviation = Deviation {
    id: "interpreter-path-typo",
    what: "the port diagnoses a likely misspelling in the interpreter directory",
};

pub const FUNCTION_TAIL_CD: Deviation = Deviation {
    id: "upstream-function-tail-cd",
    what: "upstream exempts a directory change by its place in a function, the port by \
           whether its status reaches the end",
};

pub const COMPLETED_PARSE_NOTES: Deviation = Deviation {
    id: "completed-statement-notes",
    what: "parse notes from complete top-level statements survive a later fatal parse",
};

pub const UNCLOSED_TEST_QUOTE: Deviation = Deviation {
    id: "unclosed-test-quote",
    what: "the port identifies an unterminated quote instead of a missing test operator",
};

pub const ADDED_DIALECT: Deviation = Deviation {
    id: "added-dialect",
    what: "the shebang or shell= directive names a dialect upstream lacks, so the port \
           checks the script as that dialect's upstream floor",
};

pub const SIGNAL_ONLY_CLEANUP_TRAP: Deviation = Deviation {
    id: "signal-only-cleanup-trap",
    what: "the port warns that a cleanup trap handles signals without EXIT",
};

pub const REFUSED_BY_BASH: Deviation = Deviation {
    id: "refused-by-bash",
    what: "bash refuses this script, and the port says so where upstream has no error",
};

pub const STABLE_TRAP_VARIABLES: Deviation = Deviation {
    id: "stable-trap-variables",
    what: "the port withholds SC2064 for trap variables assigned before the trap and never \
           written after it",
};

pub const VARIABLES_OF_RC_COMMON: Deviation = Deviation {
    id: "variables-of-rc-common",
    what: "with the shebang `#!/bin/sh /etc/rc.common`, the port withholds SC2034, SC2153 and SC2154 \
           for the variables that this file of OpenWrt reads or sets",
};

pub const VARIABLES_BY_NAME: Deviation = Deviation {
    id: "variables-by-name",
    what: "the script reads or sets the variable through its name, as `eval`, a nameref and `${!name}` do, \
           and upstream only sees the names that stand in the script as variables",
};

pub const MISSPELLED_NAME: Deviation = Deviation {
    id: "misspelled-name",
    what: "the port gives SC2153 for a name with a typo, and upstream for any two names that differ in \
           one or two letters",
};

pub const VARIABLES_OF_COMMANDS: Deviation = Deviation {
    id: "variables-of-commands",
    what: "the port knows more of the variables that a command sets or uses: behind `command`, in quotes, \
           with an index, and behind `read -d` and `test -v`",
};

pub const EQUAL_CONSTANTS: Deviation = Deviation {
    id: "equal-constants",
    what: "the port withholds \"always true\" and \"always false\" where the value can equal both \
           constants",
};

pub const SPLIT_KEYWORD: Deviation = Deviation {
    id: "split-keyword",
    what: "the port reads a keyword that a line continuation splits, as the shell does",
};

pub const LATER_STOP: Deviation = Deviation {
    id: "later-parse-stop",
    what: "the shell refuses this script too, but reads past the place where upstream stops, and the \
           port stops where the shell does",
};

pub const READ_ON_AFTER_A_TEST: Deviation = Deviation {
    id: "read-on-after-a-test",
    what: "both tools find the test wrong, and the port reads on where upstream stops: for the shell \
           it is a command with the name `[`",
};

pub const BACKTICKS_OVER_LINES: Deviation = Deviation {
    id: "backticks-over-lines",
    what: "the port gives SC2016 for a command in backticks over several lines, as upstream does \
           for the same text on one line",
};

pub const GUARD_AFTER_LINE_FEED: Deviation = Deviation {
    id: "guard-after-line-feed",
    what: "the port gives SC2154 where a `-` or a `?` after a line feed in an expansion is no \
           default",
};

pub const BATS_TEST_WITHOUT_NAME: Deviation = Deviation {
    id: "bats-test-without-name",
    what: "bats reads no test without a name and bash refuses the text, so the port rejects the \
           file",
};

pub const LETTERS_OUTSIDE_ASCII: Deviation = Deviation {
    id: "letters-outside-ascii",
    what: "the port takes a letter outside ASCII in the name of a variable where the shell does; \
           upstream takes one that has a case for every shell, and calls its expansion wrong",
};

pub const HERE_DOCUMENT_TEXT: Deviation = Deviation {
    id: "here-document-text",
    what: "the port starts and ends the text of a here document where the shell does, and upstream \
           starts it at the next line feed and wants an end token on a line of its own",
};

pub const TEXT_OVER_LINES: Deviation = Deviation {
    id: "text-over-lines",
    what: "the port reads a text over several lines as one text, and upstream takes one of its \
           lines for all of it",
};

pub const ARRAYS_BY_FLOW: Deviation = Deviation {
    id: "arrays-by-flow",
    what: "the port follows the data flow to the arrays, and for upstream a variable is one from an \
           assignment to the end of the script",
};

pub const BRACE_LIST_WITH_A_DOLLAR: Deviation = Deviation {
    id: "brace-list-with-a-dollar",
    what: "the port withholds SC2051 and SC2175 where the `$` next to `..` is text in one of several \
           elements in braces, which are no range",
};

pub const SHORT_ESCAPE: Deviation = Deviation {
    id: "short-escape",
    what: "the port reads the escape after a short one in $'..', as the shell does, and upstream \
           leaves its backslash",
};

pub const RETURN_OUTSIDE_A_FUNCTION: Deviation = Deviation {
    id: "return-outside-a-function",
    what: "bash goes on after a `return` that has nothing to return from, so the port calls \
           the command behind it reachable",
};

pub const EMPTY_BEFORE_ANOTHER: Deviation = Deviation {
    id: "empty-assignment-before-another",
    what: "in `a= b=1` and `a= 2>/dev/null` nothing behind the space can be the value of `a`, \
           so the port has no SC1007",
};

pub const BRACES_OF_A_REVISION: Deviation = Deviation {
    id: "braces-of-a-revision",
    what: "the port withholds SC1083 for the braces of a Git revision such as `HEAD^{tree}` or \
           `stash@{0}`",
};

pub const ENV_SPLIT_SHEBANG: Deviation = Deviation {
    id: "env-split-shebang",
    what: "the port reads the options, quotes and variables of `env -S` in a shebang as env does; \
           upstream takes the operand of an option or a variable for the program",
};

pub const UNICODE_MINUS: Deviation = Deviation {
    id: "unicode-minus",
    what: "the port names a Unicode dash in arithmetic, where upstream reads a command or stops",
};

pub const WORDS_OF_FIND: Deviation = Deviation {
    id: "words-of-find",
    what: "the port knows every shell behind `-exec` and every test of a name in `find`",
};

pub const LATE_HERE_DOCUMENT: Deviation = Deviation {
    id: "late-here-document",
    what: "the port reads the body of a here document in an array index or in another here \
           document, and upstream drops it",
};

pub const LOCALS_OF_A_CALLER: Deviation = Deviation {
    id: "locals-of-a-caller",
    what: "a function writes a number to the `local` of the function that called it, and upstream then \
           asks for quotes around it",
};

pub const REFUSED_WHEN_IT_RUNS: Deviation = Deviation {
    id: "refused-when-it-runs",
    what: "the shell reads this expansion or arithmetic and stops when the command runs, and the port \
           says so",
};

pub const BY_SHELL: Deviation = Deviation {
    id: "by-shell",
    what: "the port asks the shell itself what it has, and upstream takes busybox for dash and has \
           some of its differences wrong",
};

pub const CLASSES: &[&Deviation] = &[
    &LETTERS_OUTSIDE_ASCII,
    &HERE_DOCUMENT_TEXT,
    &SPLIT_KEYWORD,
    &TEXT_OVER_LINES,
    &SHORT_ESCAPE,
    &UNICODE_MINUS,
    &RETURN_OUTSIDE_A_FUNCTION,
    &EMPTY_BEFORE_ANOTHER,
    &BRACES_OF_A_REVISION,
    &LOCALS_OF_A_CALLER,
    &INTERPRETER_PATH_TYPO,
    &SIGNAL_ONLY_CLEANUP_TRAP,
    &REFUSED_BY_BASH,
    &REFUSED_WHEN_IT_RUNS,
    &BACKTICKS_OVER_LINES,
    &GUARD_AFTER_LINE_FEED,
    &WORDS_OF_FIND,
    &LATE_HERE_DOCUMENT,
    &BY_SHELL,
    &VARIABLES_OF_RC_COMMON,
    &VARIABLES_BY_NAME,
    &VARIABLES_OF_COMMANDS,
    &MISSPELLED_NAME,
    &STABLE_TRAP_VARIABLES,
    &BRACE_LIST_WITH_A_DOLLAR,
    &ARRAYS_BY_FLOW,
    &EQUAL_CONSTANTS,
    &ADDED_DIALECT,
    &COMPLETED_PARSE_NOTES,
    &ENV_SPLIT_SHEBANG,
    &UNCLOSED_TEST_QUOTE,
    &FUNCTION_TAIL_CD,
    &BATS_TEST_WITHOUT_NAME,
    &LATER_STOP,
    &READ_ON_AFTER_A_TEST,
    &FALSE_PARSE_ERROR,
];

/// The id of the class that has this one, for an id that another process printed.
pub fn id_of(id: &str) -> Option<&'static str> {
    CLASSES
        .iter()
        .map(|class| class.id)
        .find(|class| *class == id)
}
