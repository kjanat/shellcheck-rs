//! What posh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// posh.
pub struct Posh;

const BUILTINS: Builtins = Builtins {
    commands: &["builtin", "local"],
    flags: &[
        ("cd", "LP"),
        ("export", "p"),
        ("readonly", "p"),
        ("read", "r"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::AnyOf("n"),
    set_flags: "Caefnouvx",
    set_options: Options::Only(&[
        "allexport",
        "errexit",
        "ignoreeof",
        "interactive",
        "login",
        "noclobber",
        "noexec",
        "noglob",
        "nounset",
        "verbose",
        "xtrace",
    ]),
    variables: &[],
    traps: &[],
    single_brackets: &[],
    double_brackets: &[],
};

impl Shell for Posh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::ArithmeticInSingleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::OctalInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::AssignmentToParentheses
            | Feature::SplitsAssignmentsOfACommand
            | Feature::ReplacementAtTheEnds
            | Feature::EmptyGroup
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::TimeProgramForOptions
            | Feature::ArgumentsForASourcedFile
            | Feature::EscapesInEcho
            | Feature::TrapOptions
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument
            | Feature::HereDocumentEndsAtASubstitution => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus => Support::Unknown,
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::MarksInNames
            | Feature::DotsInNames
            | Feature::AnyCharacterInAFunctionName
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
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
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAsAFunction
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::GoesOnAfterAFailedReturn
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyBranch
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::OnlyPosixLoops
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocessWithAPipe
            | Feature::CoprocKeyword
            | Feature::TimeKeyword
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::RedirectionsExpandInTheChild
            | Feature::RedirectionTakesTheStatus
            | Feature::Shopt
            | Feature::SetWithLongOptions
            | Feature::OptionBehindSetO
            | Feature::LettersForNamesOfOptions
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::SkipsTheRestOfBackticks
            | Feature::RefusalsAreKnown
            | Feature::HereDocumentEndsAtASubshell
            | Feature::HereDocumentEndsAtAnOuterSubstitution
            | Feature::MadeForBashScripts => Support::No,
        }
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        Some(&BUILTINS)
    }

    fn sets_the_array(&self, _: &str) -> bool {
        false
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["POSH_VERSION"]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, _: i64) -> Option<bool> {
        None
    }

    fn left_open(&self, _: bool) -> LeftOpen {
        LeftOpen::EmptyWithAnError
    }
}
