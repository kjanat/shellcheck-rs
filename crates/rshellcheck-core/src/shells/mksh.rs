//! What mksh has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// mksh.
pub struct Mksh;

const BUILTINS: Builtins = Builtins {
    commands: &["builtin", "let", "local", "source", "suspend", "typeset"],
    flags: &[
        ("cd", "LPe"),
        ("exec", "ac"),
        ("export", "p"),
        ("readonly", "p"),
        ("hash", "Udprtx"),
        ("jobs", "lnpz"),
        ("read", "ANadnprstu"),
        ("type", "pv"),
        ("ulimit", "HSacdefilnpqrstvx"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::AnyOf("neE"),
    set_flags: "CUXabefhkmnopsuvx",
    set_options: Options::Only(&[
        "allexport",
        "bgnice",
        "braceexpand",
        "emacs",
        "errexit",
        "gmacs",
        "ignoreeof",
        "inherit-xtrace",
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
        "utf8-mode",
        "verbose",
        "vi",
        "vi-esccomplete",
        "vi-tabcomplete",
        "viraw",
        "xtrace",
    ]),
    variables: &[
        "BASHPID",
        "EPOCHREALTIME",
        "PIPESTATUS",
        "RANDOM",
        "SECONDS",
    ],
    traps: &["ERR", "SIG", "lowercase"],
    single_brackets: &["-v", "-a", "-o", "-k", "-G", "-O", "<", ">", "=="],
    double_brackets: &["-v", "-a", "-o", "-k", "-G", "-O", "<", ">", "=="],
};

impl Shell for Mksh {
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
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::ArithmeticCommands
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::AssignmentToParentheses
            | Feature::Arrays
            | Feature::ArrayIsItsFirstElement
            | Feature::ReadWithACapitalA
            | Feature::ArrayAssignmentReturnsZero
            | Feature::ZeroIsTheFunction
            | Feature::AnsiCQuotes
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::ReplacementAtTheEnds
            | Feature::CommandSubstitutionInBraces
            | Feature::ExtendedPatternsWithoutAnOption
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::KeywordAsAFunction
            | Feature::DoubleBracketsAsAFunction
            | Feature::PlainCommandAsAFunction
            | Feature::RedirectedCommandAsAFunction
            | Feature::NegationAsAFunction
            | Feature::ReturnedStatusWraps
            | Feature::NegativeReturn
            | Feature::NegativeExit
            | Feature::EmptyGroup
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::SelectKeyword
            | Feature::SeveralNegations
            | Feature::NegationAfterAPipe
            | Feature::CoprocessWithAPipe
            | Feature::TimeKeyword
            | Feature::ArgumentsForASourcedFile
            | Feature::EscapesInEcho
            | Feature::TrapOptions
            | Feature::LettersForNamesOfOptions
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInAHereDocument
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument
            | Feature::HereDocumentEndsAtASubstitution
            | Feature::HereDocumentEndsAtASubshell => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus => Support::Unknown,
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
            | Feature::OldArithmeticExpansion
            | Feature::Fractions
            | Feature::OctalInArithmetic
            | Feature::SmallestNumber
            | Feature::QuotesInArithmetic
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::StringReplacesAnArray
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::AssignmentToANumber
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
            | Feature::LocalStartsWithTheOuterValue
            | Feature::LocalvarInherit
            | Feature::TypesetIsGlobalInAPlainFunction
            | Feature::BraceRanges
            | Feature::VariablesInABraceRange
            | Feature::GoesOnAfterAFailedExpansion
            | Feature::FunctionsWithoutAName
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::GoesOnAfterAFailedReturn
            | Feature::GroupStartsWithoutASpace
            | Feature::GroupEndsWithoutASemicolon
            | Feature::AlwaysBlocks
            | Feature::SemicolonBeforeABody
            | Feature::EmptyBranch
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
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::SkipsTheRestOfBackticks
            | Feature::RefusalsAreKnown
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
        &[
            "KSHEGID",
            "KSHGID",
            "KSHUID",
            "KSH_VERSION",
            "PATHSEP",
            "PGRP",
            "USER_ID",
        ]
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
