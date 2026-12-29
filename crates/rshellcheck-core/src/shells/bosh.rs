//! What bosh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// bosh, the Bourne shell of schily tools.
pub struct Bosh;

const BUILTINS: Builtins = Builtins {
    commands: &["builtin", "dirs", "local", "popd", "pushd", "suspend"],
    flags: &[
        ("cd", "LP"),
        ("exec", "a"),
        ("trap", "p"),
        ("export", "p"),
        ("readonly", "p"),
        ("hash", "r"),
        ("jobs", "lp"),
        ("read", "r"),
        ("ulimit", "HLMPRSacdefilmnqrstuvx"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::None,
    set_flags: "CPVabefhkmnotuvx",
    set_options: Options::Only(&[
        "allexport",
        "bgnice",
        "errexit",
        "fdpipe",
        "fullexitcode",
        "globalaliases",
        "globskipdot",
        "hashall",
        "hashcmds",
        "hostprompt",
        "ignoreeof",
        "interactive",
        "keyword",
        "localaliases",
        "monitor",
        "noclobber",
        "noexec",
        "noglob",
        "notify",
        "nounset",
        "onecmd",
        "pfsh",
        "posix",
        "privileged",
        "promptcmdsubst",
        "restricted",
        "stdin",
        "time",
        "ved",
        "verbose",
        "vi",
        "xtrace",
    ]),
    variables: &[],
    traps: &["ERR"],
    single_brackets: &["-o", "-N", "-k", "-G", "-O"],
    double_brackets: &[],
};

impl Shell for Bosh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::EmptyIsZeroInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::OctalInArithmetic
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::ReplacementAtTheEnds
            | Feature::KeywordAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::NegativeExit
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::SelectKeyword
            | Feature::NegationOfNothing
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::SemicolonAfterAnAmpersand
            | Feature::TimeKeyword
            | Feature::TimeProgramForOptions
            | Feature::LastCommandOfAPipelineInTheShell
            | Feature::EscapesInEcho
            | Feature::TrapOptions
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes
            | Feature::RedirectionTakesTheStatus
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
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentToParentheses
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
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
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
            | Feature::OnlyPosixLoops
            | Feature::CoprocessWithAPipe
            | Feature::CoprocKeyword
            | Feature::RedirectionsExpandInTheChild
            | Feature::ArgumentsForASourcedFile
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
            | Feature::HereDocumentEndsAtASubstitution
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
        &[]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        None
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        // `select` there fails at the end of its input, which was all that the recorded run gave it.
        (code == 3008).then_some(false)
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        if in_backticks {
            LeftOpen::Empty
        } else {
            LeftOpen::Refused
        }
    }
}
