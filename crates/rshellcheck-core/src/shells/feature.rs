//! What a shell can have, and how the versions of one differ in that.
//!
//! Each answer comes from a run in every version that `validity/matrix.toml` pins.

/// Something that one shell has and another does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feature {
    // Names.
    /// The shell takes a letter outside ASCII in the name of a variable, in a UTF-8 locale and
    /// with its default options. ksh93, zsh and yash do.
    LettersOutsideAsciiInNames,
    /// The shell takes such a letter in `$é` too. yash takes it in `${é}`, and prints `$é` as it
    /// stands.
    LettersOutsideAsciiWithoutBraces,
    /// A mark with a width of its own, which some scripts put behind a letter, can be in the name
    /// of a variable.
    MarksInNames,
    /// `${a.b}` is a variable.
    DotsInNames,
    /// The name of a function can have any character outside ASCII. The others take letters or
    /// nothing.
    AnyCharacterInAFunctionName,

    // Tests.
    /// The shell has `[[ .. ]]`.
    DoubleBrackets,
    /// `[[ $a = b* ]]` matches a pattern.
    PatternsInDoubleBrackets,
    /// `[[ a < b ]]` compares the order of the texts. The others open the file `b`.
    TextOrderInDoubleBrackets,
    /// `[ a \< b ]` compares the order of the texts.
    TextOrderInSingleBrackets,
    /// `[ a <= b ]` is a comparison, with a backslash before the `<`.
    OrEqualInATest,
    /// `[ a =~ b ]` matches a regular expression.
    RegexInSingleBrackets,
    /// `[ 1+1 -eq 2 ]` calculates.
    ArithmeticInSingleBrackets,
    /// `[ 1.5 -lt 2 ]` compares the numbers.
    FractionsInSingleBrackets,
    /// `[[ 1.5 -lt 2 ]]` compares the numbers.
    FractionsInDoubleBrackets,
    /// `[ 010 -eq 8 ]` is true.
    OctalInSingleBrackets,
    /// `[[ 010 -eq 8 ]]` is true.
    OctalInDoubleBrackets,
    /// `[ '' -eq 0 ]` is true. The others refuse the empty text.
    EmptyIsZeroInSingleBrackets,
    /// `[[ '' -eq 0 ]]` is true. The others refuse the empty text.
    EmptyIsZeroInDoubleBrackets,
    /// `[ ]` refuses a number outside -2^63 to 2^63 - 1.
    TestRefusesLargeNumbers,
    /// `[ -f a* ]` tests the first file, and says nothing about the others.
    TestOfOnlyTheFirstWord,
    /// `[ -f -a b ]` tests the word `-f`. The others want a file.
    OperatorAsAWordInATest,
    /// `[ ! -o option ]` is true, since the `-o` joins two words there.
    NegatedOptionIsAnOr,

    // Arithmetic.
    /// The shell has `(( .. ))`. The others read two subshells.
    ArithmeticCommands,
    /// The shell calculates `$[1 + 1]`.
    OldArithmeticExpansion,
    /// `$((1.5 * 2))` is 3.
    Fractions,
    /// `$((010))` is 8.
    OctalInArithmetic,
    /// `$((-2**63))` is that number. dash gives -2^63 + 1, and mksh has fewer bits.
    SmallestNumber,
    /// The shell takes quotes around a name in arithmetic, as in `$(("a" + 1))`.
    QuotesInArithmetic,
    /// The shell takes `$((a ? b, c : d))`.
    CommaInAChoice,
    /// `$((${name}_list[1]))` reads an array.
    IndexAfterAnExpansion,
    /// `$((a[b[0]] + $i))` stops with an error.
    BreaksOnAnIndexInAnIndex,
    /// `$(((a) = 2))` assigns to `a`.
    AssignmentToParentheses,
    /// `$((a ? 1 : c = 2))` assigns to `c`.
    AssignmentAfterAChoice,
    /// `$((a + b = 2))` assigns to `b`.
    AssignmentAfterAnOperator,
    /// `$((` goes on to the next `))` where its parentheses close apart. The others read commands
    /// then. Of the shells that go by the name `sh`, only dash was run.
    ReadsOnInArithmetic,
    /// An error in `(( ))` ends the script.
    ErrorInAnArithmeticCommandEndsTheShell,

    // Variables and arrays.
    /// The shell has `a=(1 2)`.
    Arrays,
    /// `a=(1 2); a=5` leaves no array. In the others, only the first element becomes 5.
    StringReplacesAnArray,
    /// `$a` is the first element of an array `a`, `${a[0]}`. In zsh and yash it is every element, and
    /// the first one is `${a[1]}`.
    ArrayIsItsFirstElement,
    /// `read -A` reads an array. bash, osh and brush have `read -a` and `mapfile`.
    ReadWithACapitalA,
    /// `${a[1][2]}` reads an array in an array.
    SeveralIndices,
    /// `a[$(b)]=$(c)` runs `b` first. The others start with the value.
    IndexExpandsBeforeTheValue,
    /// `a=($(false))` returns 0.
    ArrayAssignmentReturnsZero,
    /// `0=a` and `1=a` set `$0` and `$1`.
    AssignmentToANumber,
    /// `BASH_ARGV0=a` sets `$0`.
    BashArgv0,
    /// `$0` is the name of the function that runs.
    ZeroIsTheFunction,
    /// `export v=$x` splits the value into words.
    SplitsAssignmentsOfACommand,
    /// `local` fails outside a function. ksh93 has no `local`.
    LocalOnlyInAFunction,
    /// `local x` leaves `x` as it was outside the function.
    LocalStartsWithTheOuterValue,
    /// `shopt -s localvar_inherit` gives a local variable the value from outside.
    LocalvarInherit,
    /// `f() { typeset x; }` changes the `x` outside. In `function f { typeset x; }` it is local.
    TypesetIsGlobalInAPlainFunction,

    // Words and expansions.
    /// `$'a'` is a quoted word.
    AnsiCQuotes,
    /// `$'\cA'` is the byte 1.
    ControlCharactersInQuotes,
    /// `{1..3}` is three words.
    BraceRanges,
    /// `{1..$x}` is a range.
    VariablesInABraceRange,
    /// `${##a}` takes `a` from the start of `$#`.
    CountWithARemoval,
    /// `${#-a}` and `${#?a}` are `$#` with an operator.
    CountWithADefault,
    /// `${name/#x/y}` and `${name/%x/y}` replace an `x` at the start and at the end, also where
    /// that is no text at all. For busybox, `#x` is what it looks for.
    ReplacementAtTheEnds,
    /// The shell has `${ command; }`.
    CommandSubstitutionInBraces,
    /// `@(a|b)` is a pattern without an option. In bash it takes `shopt -s extglob`.
    ExtendedPatternsWithoutAnOption,
    /// The shell goes on with the next line after an error in arithmetic, or in the name of a
    /// loop. POSIX 2.8.1 ends the shell at an expansion error.
    GoesOnAfterAFailedExpansion,

    // Functions.
    /// The shell has `function f { ..; }`.
    FunctionKeyword,
    /// The shell takes `function f() { ..; }` too.
    FunctionKeywordWithParentheses,
    /// `() { ..; } a b` and `function { ..; } a b` run a function without a name.
    FunctionsWithoutAName,
    /// The body of `f()` can be an `if` or another keyword than `{`.
    KeywordAsAFunction,
    /// The body of `function f` can be an `if` or another keyword than `{`.
    KeywordAfterTheFunctionKeyword,
    /// The body of a function can be `[[ .. ]]`.
    DoubleBracketsAsAFunction,
    /// The shell takes `f() echo a`.
    PlainCommandAsAFunction,
    /// The shell takes `f() echo a >b`.
    RedirectedCommandAsAFunction,
    /// The shell takes `f() ! a`. Mksh does, and nobody ran it in oksh and loksh.
    NegationAsAFunction,
    /// `return 256` returns 0.
    ReturnedStatusWraps,
    /// The shell takes `return -1`.
    NegativeReturn,
    /// The shell takes `exit -1`.
    NegativeExit,
    /// A `return` with nothing to return from is an error, and the script goes on. The others end
    /// there.
    GoesOnAfterAFailedReturn,

    // Groups, conditions and loops.
    /// `{}` is an empty group and `{echo a;}` a group. To the others the first word is the name
    /// of a command.
    GroupStartsWithoutASpace,
    /// `{ echo a }` and `{ echo a}` are groups. To the others that `}` is part of the command.
    GroupEndsWithoutASemicolon,
    /// The shell has `{ ..; } always { ..; }`.
    AlwaysBlocks,
    /// The shell takes `then ; echo a`, and an empty body with only a `;`.
    SemicolonBeforeABody,
    /// `{ }` and `( )` are groups.
    EmptyGroup,
    /// `then` and `else` can have no command behind them.
    EmptyBranch,
    /// `do done` is a loop.
    EmptyLoop,
    /// The shell takes `if then`.
    EmptyIfCondition,
    /// The shell takes `while do`.
    EmptyLoopCondition,
    /// The shell has `;&` between the branches of a `case`.
    CaseFallsThrough,
    /// The shell has `;;&` there.
    CaseGoesOnMatching,
    /// The shell has only the loops of POSIX, without `for i in a; { ..; }`, `for ((;;))` and
    /// `select`.
    OnlyPosixLoops,
    /// `select` is a keyword.
    SelectKeyword,

    // Pipelines and lists.
    /// `!` can stand without a command, as in `! ; echo $?`.
    NegationOfNothing,
    /// `! ! a` runs `a`.
    SeveralNegations,
    /// The shell takes `a | ! b`.
    NegationAfterAPipe,
    /// The shell takes `a &; b`.
    SemicolonAfterAnAmpersand,
    /// `a |& b` starts `a` as a coprocess.
    CoprocessWithAPipe,
    /// `coproc` is a keyword.
    CoprocKeyword,
    /// `time` is a word of the shell, and not the program that times one command.
    TimeKeyword,
    /// `time -x` runs the program `time` after all.
    TimeProgramForOptions,
    /// The last command of a pipeline runs in the shell itself, so that `a | read x` sets `x`.
    /// bash and brush do it with `shopt -s lastpipe`.
    LastCommandOfAPipelineInTheShell,
    /// A redirection of a command that is no part of the shell expands in the child process, so
    /// that `cmd > $((i++))` leaves `i` as it was.
    RedirectionsExpandInTheChild,
    /// `x=$(a) >$(b)`, a command without a name, returns the status of `b` and not the one of
    /// `a`. PARITY-NOTES.md has the versions.
    RedirectionTakesTheStatus,
    /// `x=$(a) < <(b)` returns something else than the status of `a`: 0, whatever `b` does.
    ReadSubstitutionTakesTheStatus,
    /// `x=$(a) > >(b)` returns something else than the status of `a`: 0, whatever `b` does.
    WriteSubstitutionTakesTheStatus,

    // Commands and options.
    /// `. file a` runs the file with `a` as `$1`.
    ArgumentsForASourcedFile,
    /// `echo '\t'` prints a tab.
    EscapesInEcho,
    /// `trap -p EXIT` shows the trap. zsh would run `-p`.
    TrapOptions,
    /// The shell has the options that `shopt` sets.
    Shopt,
    /// `set --errexit` is `set -o errexit`. The others refuse it, or take it for `set --`.
    SetWithLongOptions,
    /// `set -o -e` lists the options and then switches on `e`. The others take `-e` for the name
    /// of an option.
    OptionBehindSetO,
    /// `set -o -e` and `set -o +e` are `set -e`, and `set +o -e` is `set +e`.
    LettersForNamesOfOptions,
    /// `set -o noerrexit` switches `errexit` off.
    OptionsWithNo,
    /// Options such as `sh_word_split` change what the script means.
    OptionsChangeTheSyntax,
    /// `$( )` has `set -e` when the script has. bash, osh and brush do it with `shopt -s
    /// inherit_errexit`, and bash also in POSIX mode.
    ErrexitInASubstitution,
    /// `set -o posix` gives `$( )` the `set -e` of the script.
    ErrexitInASubstitutionInPosixMode,
    /// With `shopt -s execfail`, the script goes on after an `exec` that fails.
    Execfail,
    /// The script goes on after an `exec` that fails, without an option.
    GoesOnAfterAFailedExec,

    // Errors and here documents.
    /// A syntax error between backticks fails that one command. The others refuse the script.
    GoesOnAfterAnErrorInBackticks,
    /// A syntax error in a here document fails that one command. The others refuse the script.
    GoesOnAfterAnErrorInAHereDocument,
    /// What no command starts with is skipped between backticks.
    SkipsTheRestOfBackticks,
    /// The parser reads some scripts that a shell refuses, and the port knows which ones this
    /// shell does.
    RefusalsAreKnown,
    /// The shell reads all of `<(..)` before the text of a here document that waits outside.
    ReadsProcessSubstitutionBeforeAHereDocument,
    /// A here document in `$(..)` can end at the `)` right behind its end token. bash warns.
    HereDocumentEndsAtASubstitution,
    /// A here document in `(..)` can end at the `)` right behind its end token.
    HereDocumentEndsAtASubshell,
    /// That `)` can also be the one of a `(..)` inside a `$(..)`.
    HereDocumentEndsAtAnOuterSubstitution,

    // More than one of these.
    /// The shell is bash, or made to run the scripts of bash.
    MadeForBashScripts,
}

impl Feature {
    /// Every feature.
    pub const ALL: [Self; 122] = [
        Self::LettersOutsideAsciiInNames,
        Self::LettersOutsideAsciiWithoutBraces,
        Self::MarksInNames,
        Self::DotsInNames,
        Self::AnyCharacterInAFunctionName,
        Self::DoubleBrackets,
        Self::PatternsInDoubleBrackets,
        Self::TextOrderInDoubleBrackets,
        Self::TextOrderInSingleBrackets,
        Self::OrEqualInATest,
        Self::RegexInSingleBrackets,
        Self::ArithmeticInSingleBrackets,
        Self::FractionsInSingleBrackets,
        Self::FractionsInDoubleBrackets,
        Self::OctalInSingleBrackets,
        Self::OctalInDoubleBrackets,
        Self::EmptyIsZeroInSingleBrackets,
        Self::EmptyIsZeroInDoubleBrackets,
        Self::TestRefusesLargeNumbers,
        Self::TestOfOnlyTheFirstWord,
        Self::OperatorAsAWordInATest,
        Self::NegatedOptionIsAnOr,
        Self::ArithmeticCommands,
        Self::OldArithmeticExpansion,
        Self::Fractions,
        Self::OctalInArithmetic,
        Self::SmallestNumber,
        Self::QuotesInArithmetic,
        Self::CommaInAChoice,
        Self::IndexAfterAnExpansion,
        Self::BreaksOnAnIndexInAnIndex,
        Self::AssignmentToParentheses,
        Self::AssignmentAfterAChoice,
        Self::AssignmentAfterAnOperator,
        Self::ReadsOnInArithmetic,
        Self::ErrorInAnArithmeticCommandEndsTheShell,
        Self::Arrays,
        Self::StringReplacesAnArray,
        Self::ArrayIsItsFirstElement,
        Self::ReadWithACapitalA,
        Self::SeveralIndices,
        Self::IndexExpandsBeforeTheValue,
        Self::ArrayAssignmentReturnsZero,
        Self::AssignmentToANumber,
        Self::BashArgv0,
        Self::ZeroIsTheFunction,
        Self::SplitsAssignmentsOfACommand,
        Self::LocalOnlyInAFunction,
        Self::LocalStartsWithTheOuterValue,
        Self::LocalvarInherit,
        Self::TypesetIsGlobalInAPlainFunction,
        Self::AnsiCQuotes,
        Self::ControlCharactersInQuotes,
        Self::BraceRanges,
        Self::VariablesInABraceRange,
        Self::CountWithARemoval,
        Self::CountWithADefault,
        Self::ReplacementAtTheEnds,
        Self::CommandSubstitutionInBraces,
        Self::ExtendedPatternsWithoutAnOption,
        Self::GoesOnAfterAFailedExpansion,
        Self::FunctionKeyword,
        Self::FunctionKeywordWithParentheses,
        Self::FunctionsWithoutAName,
        Self::KeywordAsAFunction,
        Self::KeywordAfterTheFunctionKeyword,
        Self::DoubleBracketsAsAFunction,
        Self::PlainCommandAsAFunction,
        Self::RedirectedCommandAsAFunction,
        Self::NegationAsAFunction,
        Self::ReturnedStatusWraps,
        Self::NegativeReturn,
        Self::NegativeExit,
        Self::GoesOnAfterAFailedReturn,
        Self::GroupStartsWithoutASpace,
        Self::GroupEndsWithoutASemicolon,
        Self::AlwaysBlocks,
        Self::SemicolonBeforeABody,
        Self::EmptyGroup,
        Self::EmptyBranch,
        Self::EmptyLoop,
        Self::EmptyIfCondition,
        Self::EmptyLoopCondition,
        Self::CaseFallsThrough,
        Self::CaseGoesOnMatching,
        Self::OnlyPosixLoops,
        Self::SelectKeyword,
        Self::NegationOfNothing,
        Self::SeveralNegations,
        Self::NegationAfterAPipe,
        Self::SemicolonAfterAnAmpersand,
        Self::CoprocessWithAPipe,
        Self::CoprocKeyword,
        Self::TimeKeyword,
        Self::TimeProgramForOptions,
        Self::LastCommandOfAPipelineInTheShell,
        Self::RedirectionsExpandInTheChild,
        Self::RedirectionTakesTheStatus,
        Self::ReadSubstitutionTakesTheStatus,
        Self::WriteSubstitutionTakesTheStatus,
        Self::ArgumentsForASourcedFile,
        Self::EscapesInEcho,
        Self::TrapOptions,
        Self::Shopt,
        Self::SetWithLongOptions,
        Self::OptionBehindSetO,
        Self::LettersForNamesOfOptions,
        Self::OptionsWithNo,
        Self::OptionsChangeTheSyntax,
        Self::ErrexitInASubstitution,
        Self::ErrexitInASubstitutionInPosixMode,
        Self::Execfail,
        Self::GoesOnAfterAFailedExec,
        Self::GoesOnAfterAnErrorInBackticks,
        Self::GoesOnAfterAnErrorInAHereDocument,
        Self::SkipsTheRestOfBackticks,
        Self::RefusalsAreKnown,
        Self::ReadsProcessSubstitutionBeforeAHereDocument,
        Self::HereDocumentEndsAtASubstitution,
        Self::HereDocumentEndsAtASubshell,
        Self::HereDocumentEndsAtAnOuterSubstitution,
        Self::MadeForBashScripts,
    ];
}

/// Which versions of a shell have a feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// All of them.
    Yes,
    /// None of them.
    No,
    /// This version and later ones.
    Since(&'static str),
    /// Those before this version.
    Until(&'static str),
    /// Those from the first version up to and with the second one.
    Between(&'static str, &'static str),
    /// No run settles it. Several shells go by the name `sh`, and they disagree.
    Unknown,
}

impl Support {
    /// Whether the newest version has it.
    #[must_use]
    pub const fn is_there_now(self) -> bool {
        matches!(self, Self::Yes | Self::Since(_))
    }

    /// Whether some version has it.
    #[must_use]
    pub const fn was_ever_there(self) -> bool {
        !matches!(self, Self::No | Self::Unknown)
    }

    /// The answer of all versions. `None` where they differ or where nobody knows.
    #[must_use]
    pub const fn in_every_version(self) -> Option<bool> {
        match self {
            Self::Yes => Some(true),
            Self::No => Some(false),
            Self::Since(_) | Self::Until(_) | Self::Between(..) | Self::Unknown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::shells_with;

    const SHELLS: &str = "sh dash busybox yash posh bosh ksh mksh oksh loksh zsh osh brush bash";

    /// Each row was run in every shell. The third column has those that get the warning.
    fn assert_rows(rows: &[(i64, &str, &str)]) {
        for (code, script, shells) in rows {
            let found = shells_with(SHELLS, *code, script);
            assert_eq!(found, *shells, "SC{code}: {script}");
        }
    }

    #[test]
    fn each_shell_has_its_own_functions() {
        const REFUSED: &str = "function f case a in a) :;; esac";
        const EVERY: &str = SHELLS;
        assert_rows(&[
            (2111, "function f() { :; }", "ksh oksh loksh"),
            (2112, "function f() { :; }", "sh dash posh bosh"),
            (2113, "function f { :; }", "sh dash posh bosh"),
            (2168, "local x=1", "dash busybox bosh brush bash"),
            (2240, ". ./file a", "sh dash bosh"),
            (1064, "f() echo a", "sh yash posh osh brush bash"),
            (1064, "f() [[ a = a ]]", "sh posh brush"),
            (1064, "f() if true; then :; fi", "posh"),
            (3010, "f() [[ a = a ]]", "dash bosh"),
            (1064, "f() done", EVERY),
            (2211, "@(a) b", "ksh mksh oksh loksh"),
            (1089, "f+() { :; }", "ksh mksh oksh loksh"),
            (1089, "f+ () { :; }", ""),
            (
                1064,
                "f() ! a",
                "sh dash busybox yash posh bosh ksh zsh osh brush bash",
            ),
            (1064, REFUSED, "sh dash posh bosh ksh mksh oksh loksh zsh"),
        ]);
    }

    #[test]
    fn each_shell_ends_a_group_its_own_way() {
        const EVERY: &str = "sh dash busybox yash posh bosh ksh mksh oksh loksh osh brush bash";
        assert_rows(&[
            (1056, "f() { echo hi }", EVERY),
            (1056, "{ echo a}", EVERY),
            (1056, "{ { echo {a}} } | cat", EVERY),
            (1056, "{ echo a}b }", EVERY),
            (
                1056,
                "{ x=1}",
                "sh dash busybox yash posh bosh ksh mksh oksh loksh zsh osh brush bash",
            ),
            (1089, "echo a}", "zsh"),
            (1070, "{ echo a; } always { echo b; }", EVERY),
            (1141, "{ echo a; } always { echo b; }", EVERY),
            (1070, "() { echo a; }", "yash posh mksh oksh loksh"),
            (
                1064,
                "f() >a echo b",
                "sh yash posh bosh ksh osh brush bash",
            ),
            (
                1064,
                "f() echo b >a",
                "sh yash posh bosh ksh osh brush bash",
            ),
            (1064, "f() echo b", "sh yash posh osh brush bash"),
            (1064, "()", "zsh"),
            (1064, "() | a", "zsh"),
            (1070, "function { echo $1; } b", ""),
            (2168, "() { local a=1; echo $a; }", ""),
            (2317, "f() { { return; } always { echo b; } }; f", ""),
        ]);
    }

    #[test]
    fn each_shell_has_its_own_status_of_a_function() {
        assert_rows(&[
            (2341, "f() { return 256; }", "busybox mksh osh brush bash"),
            (
                2339,
                "f() { return -1; }",
                "dash busybox yash posh bosh oksh loksh brush",
            ),
            (2339, "exit -1", "dash busybox yash posh oksh loksh"),
            (3426, "exit -1", "sh"),
        ]);
    }

    #[test]
    fn each_shell_has_its_own_tests() {
        assert_rows(&[
            (
                2074,
                "[ \"$1\" =~ a ]",
                "mksh oksh loksh zsh osh brush bash",
            ),
            (
                2255,
                "[ a* -eq 2 ]",
                "sh dash busybox yash bosh zsh osh brush bash",
            ),
            (2245, "[ -f a* ]", "bosh ksh"),
            (
                2072,
                "[ \"$1\" -lt 1.5 ]",
                "sh dash busybox yash posh bosh mksh oksh loksh zsh osh brush bash",
            ),
            (
                2072,
                "[[ $1 -lt 1.5 ]]",
                "sh dash busybox yash posh bosh mksh oksh loksh osh brush bash",
            ),
            (
                2122,
                "[ \"$1\" \\<= b ]",
                "dash busybox ksh mksh oksh loksh zsh osh brush bash",
            ),
            (
                2073,
                "[ \"$1\" < b ]",
                "dash busybox yash ksh mksh oksh loksh zsh osh brush bash",
            ),
        ]);
    }

    #[test]
    fn each_shell_has_its_own_pipelines() {
        assert_rows(&[
            (
                2031,
                "echo a | read -r x; echo \"$x\"",
                "sh dash busybox yash posh mksh oksh loksh brush bash",
            ),
            (
                2023,
                "time -x true",
                "sh mksh oksh loksh zsh osh brush bash",
            ),
            (2176, "time true | cat", "sh dash busybox yash posh"),
            (
                1045,
                "true &; true",
                "sh dash busybox yash posh mksh oksh loksh osh brush bash",
            ),
            (
                1072,
                "! ; echo $?",
                "sh dash busybox yash posh mksh oksh loksh osh",
            ),
        ]);
    }

    #[test]
    fn each_shell_has_its_own_empty_bodies() {
        let all = "sh dash busybox yash posh bosh ksh mksh oksh loksh zsh osh brush bash";
        let group = "sh dash busybox bosh ksh osh brush bash";
        let branch = "sh dash busybox posh bosh ksh mksh oksh loksh brush bash";
        let semicolon = "sh dash busybox yash posh bosh mksh oksh loksh osh brush bash";
        assert_rows(&[
            (1055, "{ }", group),
            (1072, "f() { }; f", group),
            (1072, "f() ( ); f", group),
            (1072, "( )", group),
            (
                1060,
                "for i in 1; do done",
                "sh dash busybox bosh ksh brush bash",
            ),
            (1048, "if true; then fi", branch),
            (1048, "if true; then :; else fi", branch),
            (1048, "if false; then :; elif true; then fi", branch),
            (1051, "if true; then ; :; fi", semicolon),
            (1051, "if true; then ; fi", semicolon),
            (1053, "if true; then :; else ; :; fi", semicolon),
            (1059, "for i in 1; do ; :; done", semicolon),
            (1072, "( ; :)", semicolon),
            (1072, "{ ; :; }", semicolon),
            (1072, "{}", ""),
            (1072, "{} >f | cat", ""),
            (1072, "{}a", ""),
            (1070, "{echo,a} b", "zsh"),
            (1072, "{e,}cho a", "zsh"),
            (1072, "{echo,{a,b}} | cat", ""),
            (1072, "{echo,'(',\\;}", ""),
            (1072, "{(,a}", all),
            (1072, "{echo,{b;}}", ""),
            (
                1072,
                "{>f,b}",
                "sh dash busybox yash posh bosh ksh mksh oksh loksh osh brush bash",
            ),
            (
                1072,
                "if then :; fi",
                "sh dash busybox bosh ksh osh brush bash",
            ),
            (
                1072,
                "while do break; done",
                "sh dash busybox bosh ksh oksh loksh osh brush bash",
            ),
            (1054, "{echo a;}", &all.replace(" zsh", "")),
            (1072, "{;a;}", &all.replace(" ksh", "").replace(" zsh", "")),
            (1072, "f() {}; f", "sh yash posh osh brush bash"),
        ]);
    }

    #[test]
    fn each_shell_has_its_own_expansions() {
        assert_rows(&[
            (9005, "echo \"${##$x}\"", "posh"),
            (9005, "echo \"${#-$x}\"", "posh ksh zsh"),
            (9005, "echo \"${#a$x}\"", SHELLS),
            (2028, "echo 'a\\tb'", "sh busybox ksh osh brush bash"),
            (
                2034,
                "set --allexport; a=1",
                "sh dash busybox posh bosh mksh oksh loksh zsh osh brush bash",
            ),
            (2086, "v=$1; export v=$v", "sh posh bosh"),
            (2257, "ls > $((i++))", "sh zsh bash"),
            (
                2270,
                "1=foo",
                "sh dash busybox yash posh bosh ksh mksh oksh loksh osh brush bash",
            ),
            (2277, "0=foo", "bash"),
            (2278, "0=foo", "ksh mksh oksh loksh"),
            (2279, "0=foo", "dash busybox yash posh bosh osh brush"),
            (2280, "0=foo", "sh"),
        ]);
    }
}
