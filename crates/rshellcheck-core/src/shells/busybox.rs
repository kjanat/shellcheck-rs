//! What busybox `sh` has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// busybox `sh`.
pub struct Busybox;

const BUILTINS: Builtins = Builtins {
    commands: &["let", "local", "source"],
    flags: &[
        ("cd", "LP"),
        ("exec", "a"),
        ("export", "np"),
        ("readonly", "np"),
        ("hash", "r"),
        ("jobs", "lp"),
        ("read", "dnprstu"),
        ("type", "Pafpt"),
        ("ulimit", "HSacdeflmnrstv"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::AnyOf("neE"),
    set_flags: "CIabefmnouvx",
    set_options: Options::Only(&[
        "allexport",
        "errexit",
        "ignoreeof",
        "monitor",
        "noclobber",
        "noexec",
        "noglob",
        "notify",
        "nounset",
        "pipefail",
        "verbose",
        "vi",
        "xtrace",
    ]),
    variables: &["SHLVL", "HOSTNAME", "RANDOM", "_"],
    traps: &["SIG", "lowercase"],
    single_brackets: &["-k", "-G", "-O", "<", ">", "=="],
    double_brackets: &["-k", "-G", "-O", ">", "=="],
};

impl Shell for Busybox {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::DoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::OctalInArithmetic
            | Feature::CommaInAChoice
            | Feature::ReadsOnInArithmetic
            | Feature::LocalOnlyInAFunction
            | Feature::AnsiCQuotes
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::KeywordAsAFunction
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::OnlyPosixLoops
            | Feature::TimeProgramForOptions
            | Feature::ArgumentsForASourcedFile
            | Feature::TrapOptions
            | Feature::SkipsTheRestOfBackticks
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument => Support::Yes,
            Feature::AssignmentToParentheses => Support::Until("1.35"),
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes => Support::Unknown,
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::MarksInNames
            | Feature::DotsInNames
            | Feature::AnyCharacterInAFunctionName
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::IndexAfterAnExpansion
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::Arrays
            | Feature::ArrayIsItsFirstElement
            | Feature::StringReplacesAnArray
            | Feature::ReadWithACapitalA
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ArrayAssignmentReturnsZero
            | Feature::AssignmentToANumber
            | Feature::ZeroIsTheFunction
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::ReplacementAtTheEnds
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionsWithoutAName
            | Feature::NegationAsAFunction
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::GoesOnAfterAFailedReturn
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
            | Feature::CaseGoesOnMatching
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocessWithAPipe
            | Feature::CoprocKeyword
            | Feature::TimeKeyword
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::RedirectionsExpandInTheChild
            | Feature::RedirectionTakesTheStatus
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::EscapesInEcho
            | Feature::Shopt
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
        &[]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        // Process substitution came with 1.34.
        Some(!matches!(
            code,
            3001 | 3010 | 3018..=3021 | 3023 | 3026 | 3057 | 3058 | 3060 | 3061
        ))
    }

    fn left_open(&self, _: bool) -> LeftOpen {
        LeftOpen::Empty
    }
}
