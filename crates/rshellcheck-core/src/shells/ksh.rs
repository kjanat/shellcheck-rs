//! What ksh93 has and does.
use crate::shells::builtins::Builtins;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// ksh93.
pub struct Ksh;

/// The names that `set -o` of ksh93 lists.
const OPTIONS: &[&str] = &[
    "allexport",
    "backslashctrl",
    "bgnice",
    "braceexpand",
    "clobber",
    "emacs",
    "errexit",
    "exec",
    "functrace",
    "glob",
    "globcasedetect",
    "globstar",
    "gmacs",
    "histexpand",
    "histreedit",
    "histverify",
    "ignoreeof",
    "interactive",
    "keyword",
    "letoctal",
    "log",
    "login_shell",
    "markdirs",
    "monitor",
    "multiline",
    "notify",
    "pipefail",
    "posix",
    "privileged",
    "rc",
    "restricted",
    "showme",
    "trackall",
    "unset",
    "verbose",
    "vi",
    "viraw",
    "xtrace",
];

impl Shell for Ksh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::DotsInNames
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::RegexInSingleBrackets
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OperatorAsAWordInATest
            | Feature::ArithmeticCommands
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::AssignmentAfterAChoice
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::Arrays
            | Feature::ArrayIsItsFirstElement
            | Feature::ReadWithACapitalA
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ZeroIsTheFunction
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::CountWithARemoval
            | Feature::ReplacementAtTheEnds
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::FunctionKeyword
            | Feature::KeywordAsAFunction
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::SemicolonBeforeABody
            | Feature::CaseFallsThrough
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocessWithAPipe
            | Feature::TimeKeyword
            | Feature::TimeProgramForOptions
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::RedirectionTakesTheStatus
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::ArgumentsForASourcedFile
            | Feature::TrapOptions
            | Feature::SetWithLongOptions
            | Feature::OptionBehindSetO
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::HereDocumentEndsAtASubstitution
            | Feature::HereDocumentEndsAtASubshell => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes => Support::Unknown,
            Feature::MarksInNames
            | Feature::AnyCharacterInAFunctionName
            | Feature::OrEqualInATest
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::NegatedOptionIsAnOr
            | Feature::OldArithmeticExpansion
            | Feature::OctalInArithmetic
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentToParentheses
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::StringReplacesAnArray
            | Feature::ArrayAssignmentReturnsZero
            | Feature::AssignmentToANumber
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::CountWithADefault
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionKeywordWithParentheses
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::GoesOnAfterAFailedReturn
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::EmptyGroup
            | Feature::EmptyBranch
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::CaseGoesOnMatching
            | Feature::OnlyPosixLoops
            | Feature::CoprocKeyword
            | Feature::RedirectionsExpandInTheChild
            | Feature::EscapesInEcho
            | Feature::Shopt
            | Feature::LettersForNamesOfOptions
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::SkipsTheRestOfBackticks
            | Feature::RefusalsAreKnown
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument
            | Feature::HereDocumentEndsAtAnOuterSubstitution
            | Feature::MadeForBashScripts => Support::No,
        }
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        None
    }

    fn sets_the_array(&self, _: &str) -> bool {
        false
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &["JOBMAX", "KSH_VERSION"]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        Some(OPTIONS)
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        // It refuses the whole script for `${a^}`.
        Some(code == 3059)
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        if in_backticks {
            LeftOpen::Empty
        } else {
            LeftOpen::Refused
        }
    }
}
