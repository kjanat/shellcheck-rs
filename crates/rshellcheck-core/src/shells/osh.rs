//! What osh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// osh.
pub struct Osh;

const BUILTINS: Builtins = Builtins {
    commands: &[
        "builtin",
        "compgen",
        "complete",
        "declare",
        "dirs",
        "local",
        "mapfile",
        "popd",
        "pushd",
        "readarray",
        "shopt",
        "source",
        "typeset",
    ],
    flags: &[
        ("cd", "LP"),
        ("exec", "a"),
        ("printf", "v"),
        ("trap", "lp"),
        ("wait", "n"),
        ("export", "fnp"),
        ("readonly", "Aap"),
        ("hash", "r"),
        ("jobs", "lp"),
        ("read", "NZadnprsu"),
        ("type", "Pafpt"),
        ("ulimit", "HSacdfnstv"),
        ("umask", "Sp"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::AnyOf("ne"),
    set_flags: "CEOaefhnouvx",
    set_options: Options::Only(&[
        "allexport",
        "emacs",
        "errexit",
        "errtrace",
        "hashall",
        "noclobber",
        "noexec",
        "noglob",
        "nounset",
        "pipefail",
        "posix",
        "verbose",
        "vi",
        "xtrace",
    ]),
    variables: &[
        "BASHPID",
        "BASH_LINENO",
        "BASH_REMATCH",
        "BASH_SOURCE",
        "COMP_CWORD",
        "COMP_KEY",
        "COMP_LINE",
        "COMP_POINT",
        "COMP_TYPE",
        "COMP_WORDBREAKS",
        "COMP_WORDS",
        "EUID",
        "FUNCNAME",
        "HOSTNAME",
        "MAPFILE",
        "OSTYPE",
        "PIPESTATUS",
        "SECONDS",
        "SHELLOPTS",
        "UID",
        "_",
    ],
    traps: &["ERR", "DEBUG", "SIG", "lowercase"],
    single_brackets: &["-v", "-a", "-o", "-k", "-G", "-O", "<", ">", "=="],
    double_brackets: &["-v", "-a", "-o", "-k", "-G", "-O", "<", ">", "==", "=~"],
};

impl Shell for Osh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::AnyCharacterInAFunctionName
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::OctalInArithmetic
            | Feature::QuotesInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::Arrays
            | Feature::StringReplacesAnArray
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::ReplacementAtTheEnds
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::KeywordAsAFunction
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::EmptyBranch
            | Feature::EmptyLoop
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::SeveralNegations
            | Feature::TimeKeyword
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::ArgumentsForASourcedFile
            | Feature::TrapOptions
            | Feature::Shopt
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument
            | Feature::MadeForBashScripts => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes
            | Feature::RedirectionTakesTheStatus
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::ArrayIsItsFirstElement => Support::Unknown,
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::MarksInNames
            | Feature::DotsInNames
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::Fractions
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentToParentheses
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::ReadWithACapitalA
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ArrayAssignmentReturnsZero
            | Feature::AssignmentToANumber
            | Feature::ZeroIsTheFunction
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::VariablesInABraceRange
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionsWithoutAName
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::GoesOnAfterAFailedReturn
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyGroup
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::OnlyPosixLoops
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::NegationAfterAPipe
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocessWithAPipe
            | Feature::CoprocKeyword
            | Feature::TimeProgramForOptions
            | Feature::RedirectionsExpandInTheChild
            | Feature::EscapesInEcho
            | Feature::SetWithLongOptions
            | Feature::OptionBehindSetO
            | Feature::LettersForNamesOfOptions
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitution
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::SkipsTheRestOfBackticks
            | Feature::RefusalsAreKnown
            | Feature::HereDocumentEndsAtASubstitution
            | Feature::HereDocumentEndsAtASubshell
            | Feature::HereDocumentEndsAtAnOuterSubstitution => Support::No,
        }
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        Some(&BUILTINS)
    }

    fn sets_the_array(&self, name: &str) -> bool {
        BUILTINS.variables.contains(&name)
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &[]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        matches!(code, 3054 | 3055).then_some(false)
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        if in_backticks {
            LeftOpen::Empty
        } else {
            LeftOpen::TextBelow
        }
    }
}
