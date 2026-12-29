//! What bash has and does.
use crate::shells::builtins::Builtins;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// bash.
pub struct Bash;

impl Shell for Bash {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::AnyCharacterInAFunctionName
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::TestRefusesLargeNumbers
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::OctalInArithmetic
            | Feature::SmallestNumber
            | Feature::QuotesInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::Arrays
            | Feature::ArrayIsItsFirstElement
            | Feature::BashArgv0
            | Feature::LocalOnlyInAFunction
            | Feature::LocalvarInherit
            | Feature::AnsiCQuotes
            | Feature::ControlCharactersInQuotes
            | Feature::BraceRanges
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::ReplacementAtTheEnds
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::KeywordAsAFunction
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::GoesOnAfterAFailedReturn
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SeveralNegations
            | Feature::CoprocKeyword
            | Feature::TimeKeyword
            | Feature::RedirectionsExpandInTheChild
            | Feature::RedirectionTakesTheStatus
            | Feature::ArgumentsForASourcedFile
            | Feature::TrapOptions
            | Feature::Shopt
            | Feature::OptionBehindSetO
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::RefusalsAreKnown
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument
            | Feature::HereDocumentEndsAtAnOuterSubstitution
            | Feature::MadeForBashScripts => Support::Yes,
            Feature::BreaksOnAnIndexInAnIndex => Support::Between("5.2", "5.3.2"),
            Feature::HereDocumentEndsAtASubstitution => Support::Since("4.2"),
            Feature::ReadSubstitutionTakesTheStatus => Support::Since("5.0"),
            Feature::CommandSubstitutionInBraces => Support::Since("5.3"),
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
            | Feature::AssignmentToParentheses
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::StringReplacesAnArray
            | Feature::ReadWithACapitalA
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ArrayAssignmentReturnsZero
            | Feature::AssignmentToANumber
            | Feature::ZeroIsTheFunction
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalStartsWithTheOuterValue
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::VariablesInABraceRange
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::FunctionsWithoutAName
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyGroup
            | Feature::EmptyBranch
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::OnlyPosixLoops
            | Feature::NegationAfterAPipe
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocessWithAPipe
            | Feature::TimeProgramForOptions
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::EscapesInEcho
            | Feature::SetWithLongOptions
            | Feature::LettersForNamesOfOptions
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAFailedExec
            | Feature::SkipsTheRestOfBackticks
            | Feature::HereDocumentEndsAtASubshell => Support::No,
        }
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        None
    }

    fn sets_the_array(&self, _: &str) -> bool {
        true
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &[]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, _: i64) -> Option<bool> {
        Some(false)
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        if in_backticks {
            LeftOpen::Empty
        } else {
            LeftOpen::TextBelow
        }
    }
}
