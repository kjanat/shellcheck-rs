//! What zsh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// zsh.
pub struct Zsh;

const BUILTINS: Builtins = Builtins {
    commands: &[
        "builtin", "declare", "dirs", "disown", "enable", "let", "local", "popd", "pushd",
        "source", "suspend", "typeset",
    ],
    flags: &[
        ("cd", "0123456789LPqs"),
        ("exec", "acl"),
        ("printf", "v"),
        ("trap", "lp"),
        ("export", "EFHLRTUZahilprtu"),
        ("readonly", "AEFHLRTUZafghilptux"),
        ("hash", "Ldmv"),
        ("jobs", "Zdlprs"),
        // It takes `-c`, `-l` and `-n` only inside a completion function.
        ("read", "AEdekpqrstuz"),
        ("type", "Safmpsw"),
        ("ulimit", "HNSTacdfiklmnpqrstuvwx"),
        ("umask", "S"),
        ("unset", "fmv"),
    ],
    echo_flags: EchoFlags::AnyOf("neE"),
    set_flags: "ABCDEFGHIJKLMNOPQRSTUVWXYadefghklnoprsuvwxy",
    set_options: Options::AllBut(&[
        "errtrace",
        "functrace",
        "history",
        "interactive-comments",
        "keyword",
        "onecmd",
        "posix",
    ]),
    variables: &[
        "SHLVL",
        "EPOCHREALTIME",
        "EPOCHSECONDS",
        "EUID",
        "HISTCMD",
        "MACHTYPE",
        "OSTYPE",
        "RANDOM",
        "SECONDS",
        "UID",
        "_",
    ],
    traps: &["ERR", "DEBUG", "SIG"],
    single_brackets: &["-v", "-N", "-k", "-G", "-O"],
    double_brackets: &[
        "-v", "-a", "-o", "-N", "-k", "-G", "-O", "<", ">", "==", "=~",
    ],
};

/// The variables of `print -l ${(k)parameters}` in an empty environment, those that a match, a
/// completion or a widget fills in, and those that zshparam says it reads.
const OWN_VARIABLES: &[&str] = &[
    "ARGC",
    "ARGV0",
    "BAUD",
    "BUFFER",
    "CORRECT_IGNORE",
    "CORRECT_IGNORE_FILE",
    "CPUTYPE",
    "CURRENT",
    "CURSOR",
    "DIRSTACKSIZE",
    "EGID",
    "FPATH",
    "GID",
    "HISTCHARS",
    "HISTORY_IGNORE",
    "HOST",
    "IPREFIX",
    "ISUFFIX",
    "KEYBOARD_HACK",
    "KEYTIMEOUT",
    "LBUFFER",
    "LISTMAX",
    "LOGCHECK",
    "MANPATH",
    "MATCH",
    "MBEGIN",
    "MEND",
    "MODULE_PATH",
    "NULLCMD",
    "PERIOD",
    "POSTEDIT",
    "PREFIX",
    "PROMPT",
    "PROMPT2",
    "PROMPT3",
    "PROMPT4",
    "PROMPT_EOL_MARK",
    "PSVAR",
    "QIPREFIX",
    "QISUFFIX",
    "RBUFFER",
    "READNULLCMD",
    "REPORTMEMORY",
    "REPORTTIME",
    "RPROMPT",
    "RPROMPT2",
    "RPS1",
    "RPS2",
    "SAVEHIST",
    "SPROMPT",
    "STTY",
    "SUFFIX",
    "TIMEFMT",
    "TMPPREFIX",
    "TMPSUFFIX",
    "TRY_BLOCK_ERROR",
    "TRY_BLOCK_INTERRUPT",
    "TTY",
    "TTYIDLE",
    "USERNAME",
    "VENDOR",
    "WATCH",
    "WATCHFMT",
    "WORDCHARS",
    "ZBEEP",
    "ZDOTDIR",
    "ZLE_LINE_ABORTED",
    "ZLE_REMOVE_SUFFIX_CHARS",
    "ZLE_RPROMPT_INDENT",
    "ZLE_SPACE_SUFFIX_CHARS",
    "ZSH_ARGZERO",
    "ZSH_EVAL_CONTEXT",
    "ZSH_EXECUTION_STRING",
    "ZSH_NAME",
    "ZSH_PATCHLEVEL",
    "ZSH_SUBSHELL",
    "ZSH_VERSION",
    "aliases",
    "argv",
    "builtins",
    "cdpath",
    "chpwd_functions",
    "commands",
    "compstate",
    "dirstack",
    "dis_aliases",
    "dis_builtins",
    "dis_functions",
    "dis_functions_source",
    "dis_galiases",
    "dis_patchars",
    "dis_reswords",
    "dis_saliases",
    "fignore",
    "fpath",
    "funcfiletrace",
    "funcsourcetrace",
    "funcstack",
    "functions",
    "functions_source",
    "functrace",
    "galiases",
    "history",
    "historywords",
    "jobdirs",
    "jobstates",
    "jobtexts",
    "keymaps",
    "mailpath",
    "manpath",
    "match",
    "mbegin",
    "mend",
    "module_path",
    "modules",
    "nameddirs",
    "options",
    "parameters",
    "patchars",
    "path",
    "periodic_functions",
    "pipestatus",
    "precmd_functions",
    "preexec_functions",
    "prompt",
    "psvar",
    "reply",
    "reswords",
    "saliases",
    "signals",
    "status",
    "termcap",
    "terminfo",
    "userdirs",
    "usergroups",
    "watch",
    "widgets",
    "words",
    "zle_highlight",
    "zsh_eval_context",
    "zsh_scheduled_events",
    "zshaddhistory_functions",
    "zshexit_functions",
];

impl Shell for Zsh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::MarksInNames
            | Feature::AnyCharacterInAFunctionName
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::IndexAfterAnExpansion
            | Feature::AssignmentToParentheses
            | Feature::Arrays
            | Feature::StringReplacesAnArray
            | Feature::ReadWithACapitalA
            | Feature::AssignmentToANumber
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::CountWithARemoval
            | Feature::ReplacementAtTheEnds
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAsAFunction
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyGroup
            | Feature::EmptyBranch
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::CaseFallsThrough
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocKeyword
            | Feature::TimeKeyword
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::RedirectionsExpandInTheChild
            | Feature::ArgumentsForASourcedFile
            | Feature::EscapesInEcho
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes => Support::Unknown,
            Feature::DotsInNames
            | Feature::TextOrderInSingleBrackets
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OctalInArithmetic
            | Feature::CommaInAChoice
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ArrayAssignmentReturnsZero
            | Feature::ArrayIsItsFirstElement
            | Feature::ZeroIsTheFunction
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::CountWithADefault
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::NegationAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::GoesOnAfterAFailedReturn
            | Feature::CaseGoesOnMatching
            | Feature::OnlyPosixLoops
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::CoprocessWithAPipe
            | Feature::TimeProgramForOptions
            | Feature::RedirectionTakesTheStatus
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::TrapOptions
            | Feature::Shopt
            | Feature::SetWithLongOptions
            | Feature::OptionBehindSetO
            | Feature::LettersForNamesOfOptions
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::SkipsTheRestOfBackticks
            | Feature::RefusalsAreKnown
            | Feature::HereDocumentEndsAtASubstitution
            | Feature::HereDocumentEndsAtASubshell
            | Feature::HereDocumentEndsAtAnOuterSubstitution
            | Feature::MadeForBashScripts => Support::No,
        }
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        Some(&BUILTINS)
    }

    fn sets_the_array(&self, name: &str) -> bool {
        BUILTINS.variables.contains(&name)
    }

    fn own_variables(&self) -> &'static [&'static str] {
        OWN_VARIABLES
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        // Its `${a[0]}` works on an array, and not on the plain variable of the recorded run.
        (code == 3054).then_some(false)
    }

    fn left_open(&self, _: bool) -> LeftOpen {
        LeftOpen::Empty
    }
}
