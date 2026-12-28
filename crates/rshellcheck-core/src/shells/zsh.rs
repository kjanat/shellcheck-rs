//! What zsh has and does.
use crate::shells::builtins::Builtins;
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
    echo_flags: "neE",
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
