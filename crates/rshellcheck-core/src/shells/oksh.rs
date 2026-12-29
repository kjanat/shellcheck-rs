//! What oksh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// oksh, and loksh, which is the same shell for Linux. Both were run, and gave the same answers.
pub struct Oksh;

const BUILTINS: Builtins = Builtins {
    commands: &["builtin", "let", "local", "suspend", "typeset"],
    flags: &[
        ("cd", "LP"),
        ("export", "p"),
        ("readonly", "p"),
        ("hash", "Udprtx"),
        ("jobs", "lnpz"),
        ("read", "prsu"),
        ("type", "pv"),
        ("ulimit", "HSacdflmnpst"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::AnyOf("neE"),
    set_flags: "CXabefhkmnopsuvx",
    set_options: Options::Only(&[
        "allexport",
        "bgnice",
        "braceexpand",
        "csh-history",
        "emacs",
        "errexit",
        "gmacs",
        "ignoreeof",
        "interactive",
        "keyword",
        "login",
        "markdirs",
        "monitor",
        "noclobber",
        "noexec",
        "noglob",
        "nohup",
        "nolog",
        "notify",
        "nounset",
        "physical",
        "pipefail",
        "posix",
        "privileged",
        "restricted",
        "sh",
        "stdin",
        "trackall",
        "verbose",
        "vi",
        "vi-esccomplete",
        "vi-show8",
        "vi-tabcomplete",
        "viraw",
        "xtrace",
    ]),
    variables: &["RANDOM", "SECONDS"],
    traps: &["ERR", "SIG", "lowercase"],
    single_brackets: &["-a", "-o", "-k", "-G", "-O", "<", ">", "=="],
    double_brackets: &["-a", "-o", "-k", "-G", "-O", "<", ">", "=="],
};

impl Shell for Oksh {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::AnyCharacterInAFunctionName
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::ArithmeticInSingleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::ArithmeticCommands
            | Feature::OctalInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::AssignmentToParentheses
            | Feature::ArrayAssignmentReturnsZero
            | Feature::ZeroIsTheFunction
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::ReplacementAtTheEnds
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::FunctionKeyword
            | Feature::KeywordAsAFunction
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::EmptyGroup
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::SelectKeyword
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::CoprocessWithAPipe
            | Feature::TimeKeyword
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
            | Feature::WriteSubstitutionTakesTheStatus
            | Feature::ArrayIsItsFirstElement => Support::Unknown,
            Feature::LettersOutsideAsciiInNames
            | Feature::LettersOutsideAsciiWithoutBraces
            | Feature::MarksInNames
            | Feature::DotsInNames
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::QuotesInArithmetic
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::Arrays
            | Feature::StringReplacesAnArray
            | Feature::ReadWithACapitalA
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::AssignmentToANumber
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::AnsiCQuotes
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::CommandSubstitutionInBraces
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionKeywordWithParentheses
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::GoesOnAfterAFailedReturn
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyBranch
            | Feature::EmptyLoopCondition
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::OnlyPosixLoops
            | Feature::NegationOfNothing
            | Feature::SemicolonAfterAnAmpersand
            | Feature::CoprocKeyword
            | Feature::TimeProgramForOptions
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

    fn sets_the_array(&self, name: &str) -> bool {
        BUILTINS.variables.contains(&name)
    }

    fn own_variables(&self) -> &'static [&'static str] {
        &[]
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
