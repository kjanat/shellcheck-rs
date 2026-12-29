//! What yash has and does.
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::builtins::Options;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// yash.
pub struct Yash;

/// The names that `set -o` of yash lists.
const OPTIONS: &[&str] = &[
    "allexport",
    "braceexpand",
    "caseglob",
    "clobber",
    "cmdline",
    "curasync",
    "curbg",
    "curstop",
    "dotglob",
    "emacs",
    "emptylastfield",
    "errexit",
    "errreturn",
    "exec",
    "extendedglob",
    "forlocal",
    "glob",
    "hashondef",
    "histspace",
    "ignoreeof",
    "interactive",
    "lealwaysrp",
    "lecompdebug",
    "leconvmeta",
    "lenoconvmeta",
    "lepredict",
    "lepredictempty",
    "lepromptsp",
    "letrimright",
    "levisiblebell",
    "log",
    "login",
    "markdirs",
    "monitor",
    "notify",
    "notifyle",
    "nullglob",
    "pipefail",
    "posixlycorrect",
    "stdin",
    "traceall",
    "unset",
    "verbose",
    "vi",
    "xtrace",
];

const BUILTINS: Builtins = Builtins {
    commands: &[
        "dirs", "disown", "local", "popd", "pushd", "suspend", "typeset",
    ],
    flags: &[
        ("cd", "LPde"),
        ("exec", "acf"),
        ("trap", "p"),
        ("export", "Xgprx"),
        ("readonly", "Xfgprx"),
        ("hash", "dr"),
        ("jobs", "lnprs"),
        ("read", "APdepr"),
        ("type", "Vepv"),
        ("ulimit", "HSacdefilmnqrstuvx"),
        ("umask", "S"),
        ("unset", "fv"),
    ],
    echo_flags: EchoFlags::None,
    set_flags: "Cabcefhilmnosuvx",
    set_options: Options::Only(OPTIONS),
    variables: &["RANDOM"],
    traps: &["SIG", "lowercase"],
    single_brackets: &[
        "-o", "-N", "-k", "-G", "-O", "<", ">", "==", "=~", "<=", ">=",
    ],
    double_brackets: &["-o", "-N", "-k", "-G", "-O", "<", ">", "==", "=~"],
};

impl Shell for Yash {
    fn support(&self, feature: Feature) -> Support {
        match feature {
            Feature::LettersOutsideAsciiInNames
            | Feature::MarksInNames
            | Feature::DoubleBrackets
            | Feature::PatternsInDoubleBrackets
            | Feature::TextOrderInDoubleBrackets
            | Feature::TextOrderInSingleBrackets
            | Feature::OrEqualInATest
            | Feature::RegexInSingleBrackets
            | Feature::OperatorAsAWordInATest
            | Feature::NegatedOptionIsAnOr
            | Feature::Fractions
            | Feature::OctalInArithmetic
            | Feature::AssignmentToParentheses
            | Feature::Arrays
            | Feature::StringReplacesAnArray
            | Feature::ReadWithACapitalA
            | Feature::AnsiCQuotes
            | Feature::CountWithARemoval
            | Feature::CountWithADefault
            | Feature::FunctionKeyword
            | Feature::FunctionKeywordWithParentheses
            | Feature::KeywordAsAFunction
            | Feature::KeywordAfterTheFunctionKeyword
            | Feature::DoubleBracketsAsAFunction
            | Feature::EmptyGroup
            | Feature::EmptyBranch
            | Feature::EmptyLoop
            | Feature::EmptyIfCondition
            | Feature::EmptyLoopCondition
            | Feature::CaseFallsThrough
            | Feature::CaseGoesOnMatching
            | Feature::OnlyPosixLoops
            | Feature::TimeProgramForOptions
            | Feature::RedirectionTakesTheStatus
            | Feature::ArgumentsForASourcedFile
            | Feature::EscapesInEcho
            | Feature::TrapOptions
            | Feature::SetWithLongOptions
            | Feature::ErrexitInASubstitution
            | Feature::GoesOnAfterAnErrorInBackticks
            | Feature::ReadsProcessSubstitutionBeforeAHereDocument => Support::Yes,
            Feature::TestRefusesLargeNumbers
            | Feature::SmallestNumber
            | Feature::BashArgv0
            | Feature::ControlCharactersInQuotes
            | Feature::ReadSubstitutionTakesTheStatus
            | Feature::WriteSubstitutionTakesTheStatus => Support::Unknown,
            Feature::LettersOutsideAsciiWithoutBraces
            | Feature::DotsInNames
            | Feature::AnyCharacterInAFunctionName
            | Feature::ArithmeticInSingleBrackets
            | Feature::FractionsInSingleBrackets
            | Feature::FractionsInDoubleBrackets
            | Feature::OctalInSingleBrackets
            | Feature::OctalInDoubleBrackets
            | Feature::EmptyIsZeroInSingleBrackets
            | Feature::EmptyIsZeroInDoubleBrackets
            | Feature::TestOfOnlyTheFirstWord
            | Feature::ArithmeticCommands
            | Feature::OldArithmeticExpansion
            | Feature::QuotesInArithmetic
            | Feature::CommaInAChoice
            | Feature::IndexAfterAnExpansion
            | Feature::BreaksOnAnIndexInAnIndex
            | Feature::AssignmentAfterAChoice
            | Feature::AssignmentAfterAnOperator
            | Feature::ReadsOnInArithmetic
            | Feature::ErrorInAnArithmeticCommandEndsTheShell
            | Feature::SeveralIndices
            | Feature::IndexExpandsBeforeTheValue
            | Feature::ArrayAssignmentReturnsZero
            | Feature::ArrayIsItsFirstElement
            | Feature::AssignmentToANumber
            | Feature::ZeroIsTheFunction
            | Feature::SplitsAssignmentsOfACommand
            | Feature::LocalOnlyInAFunction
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
            | Feature::Shopt
            | Feature::OptionBehindSetO
            | Feature::LettersForNamesOfOptions
            | Feature::OptionsWithNo
            | Feature::OptionsChangeTheSyntax
            | Feature::ErrexitInASubstitutionInPosixMode
            | Feature::Execfail
            | Feature::GoesOnAfterAFailedExec
            | Feature::GoesOnAfterAnErrorInAHereDocument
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
        &["YASH_LOADPATH", "YASH_VERSION"]
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        Some(OPTIONS)
    }

    fn lacks(&self, _: i64) -> Option<bool> {
        None
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        if in_backticks {
            LeftOpen::EmptyWithAnError
        } else {
            LeftOpen::Empty
        }
    }
}
