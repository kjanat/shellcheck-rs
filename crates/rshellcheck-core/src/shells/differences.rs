//! How the shells differ in what they do with a script.
//!
//! Each answer comes from a run in every version that `validity/matrix.toml` pins, and is that of the
//! newest one where they differ. `sh` can be any of these shells, and gets the answer that is safe
//! for all.

use crate::script::tree::ConditionType;
use crate::shells::builtins::KSH_OPTIONS;
use crate::shells::builtins::Options;
use crate::shells::dialect::Dialect;
use crate::shells::known_commands::COMMON_COMMANDS;

impl Dialect {
    /// Whether this is `sh`, and not the name of one shell. FreeBSD and NetBSD `sh` were not run.
    #[must_use]
    pub const fn is_any_sh(self) -> bool {
        matches!(self, Self::Sh | Self::FreebsdSh | Self::NetbsdSh)
    }

    /// Whether the shell has a command that is not in POSIX.
    #[must_use]
    pub(crate) fn has_command(self, name: &str) -> bool {
        self.builtins()
            .is_none_or(|builtins| builtins.commands.contains(&name))
    }

    /// Whether some shell has the command itself, or POSIX does.
    pub(crate) fn is_a_known_command(name: &str) -> bool {
        let mut builtins = Self::ALL.into_iter().filter_map(Self::builtins);
        COMMON_COMMANDS.contains(&name)
            || builtins.any(|builtins| builtins.commands.contains(&name))
    }

    /// Whether the shell has `[[ .. ]]`.
    #[must_use]
    pub const fn has_double_brackets(self) -> bool {
        !self.is_any_sh() && !matches!(self, Self::Dash | Self::Posh | Self::Bosh)
    }

    /// Whether `[[ $a = b* ]]` matches a pattern.
    #[must_use]
    pub const fn matches_patterns_in_double_brackets(self) -> bool {
        self.has_double_brackets() && !matches!(self, Self::BusyboxSh)
    }

    /// Whether `[ 1+1 -eq 2 ]` calculates.
    #[must_use]
    pub const fn calculates_in_single_brackets(self) -> bool {
        matches!(
            self,
            Self::Ksh | Self::Mksh | Self::Oksh | Self::Loksh | Self::Posh
        )
    }

    /// Whether `$((1.5 * 2))` is 3.
    #[must_use]
    pub const fn calculates_with_fractions(self) -> bool {
        matches!(self, Self::Ksh | Self::Zsh | Self::Yash)
    }

    /// Whether `[ 1.5 -lt 2 ]`, or `[[ 1.5 -lt 2 ]]`, compares the numbers.
    #[must_use]
    pub const fn compares_fractions(self, brackets: ConditionType) -> bool {
        match brackets {
            ConditionType::SingleBracket => matches!(self, Self::Ksh),
            ConditionType::DoubleBracket => matches!(self, Self::Ksh | Self::Zsh),
        }
    }

    /// Whether `[ -f a* ]` tests the first file, and says nothing about the others.
    #[must_use]
    pub const fn tests_the_first_word_only(self) -> bool {
        matches!(self, Self::Ksh | Self::Bosh)
    }

    /// Whether the shell has `a=(1 2)`.
    #[must_use]
    pub const fn has_arrays(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Zsh | Self::Osh | Self::Brush | Self::Ksh | Self::Mksh | Self::Yash
        )
    }

    /// Whether `a=(1 2); a=5` leaves no array. In the others, only the first element becomes 5.
    #[must_use]
    pub const fn replaces_an_array_by_a_string(self) -> bool {
        matches!(self, Self::Zsh | Self::Osh | Self::Yash)
    }

    /// Whether `read -A` reads an array. bash, osh and brush have `read -a` and `mapfile`.
    #[must_use]
    pub const fn reads_arrays_with_a_capital_a(self) -> bool {
        matches!(self, Self::Zsh | Self::Ksh | Self::Mksh | Self::Yash)
    }

    /// Whether the shell has `;&` between the branches of a `case`.
    #[must_use]
    pub const fn falls_through_in_a_case(self) -> bool {
        matches!(self, Self::Zsh | Self::Ksh) || self.goes_on_matching_in_a_case()
    }

    /// Whether the shell has `;;&` there.
    #[must_use]
    pub const fn goes_on_matching_in_a_case(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Osh | Self::Brush | Self::Mksh | Self::Yash | Self::Bosh
        )
    }

    /// Whether the shell has `${ command; }`.
    #[must_use]
    pub const fn has_command_substitution_in_braces(self) -> bool {
        matches!(self, Self::Bash | Self::Ksh | Self::Mksh)
    }

    /// Whether the shell has `function f { ..; }`.
    #[must_use]
    pub const fn has_the_function_keyword(self) -> bool {
        !self.is_any_sh() && !matches!(self, Self::Dash | Self::Posh | Self::Bosh)
    }

    /// Whether the shell takes `function f() { ..; }` too.
    #[must_use]
    pub const fn takes_parentheses_with_the_function_keyword(self) -> bool {
        self.has_the_function_keyword() && !matches!(self, Self::Ksh | Self::Oksh | Self::Loksh)
    }

    /// Whether `local` fails outside a function. ksh93 has no `local`.
    #[must_use]
    pub const fn wants_local_in_a_function(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Brush | Self::Dash | Self::BusyboxSh | Self::Bosh
        )
    }

    /// Whether `local x` leaves `x` as it was outside the function.
    #[must_use]
    pub const fn keeps_the_value_of_a_local(self) -> bool {
        matches!(self, Self::Dash | Self::Bosh)
    }

    /// Whether `. file a` runs the file with `a` as `$1`.
    #[must_use]
    pub const fn passes_arguments_to_a_sourced_file(self) -> bool {
        !self.is_any_sh() && !matches!(self, Self::Dash | Self::Bosh)
    }

    /// Whether `return 256` returns 0.
    #[must_use]
    pub const fn wraps_a_returned_status(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Osh | Self::Brush | Self::Mksh | Self::BusyboxSh
        )
    }

    /// Whether the shell takes `return -1`, or `exit -1`.
    #[must_use]
    pub const fn takes_a_negative_status(self, is_exit: bool) -> bool {
        match self {
            Self::Bash | Self::Zsh | Self::Osh | Self::Ksh | Self::Mksh => true,
            Self::Brush | Self::Bosh => is_exit,
            _ => false,
        }
    }

    /// Whether `echo '\t'` prints a tab.
    #[must_use]
    pub const fn reads_escapes_in_echo(self) -> bool {
        matches!(
            self,
            Self::Zsh
                | Self::Mksh
                | Self::Oksh
                | Self::Loksh
                | Self::Dash
                | Self::Yash
                | Self::Posh
                | Self::Bosh
        )
    }

    /// Whether `time` is a word of the shell, and not the program that times one command.
    #[must_use]
    pub const fn has_the_time_keyword(self) -> bool {
        !self.is_any_sh() && !matches!(self, Self::Dash | Self::BusyboxSh | Self::Yash | Self::Posh)
    }

    /// Whether `time -x` runs the program `time` after all.
    #[must_use]
    pub const fn leaves_options_to_the_time_program(self) -> bool {
        matches!(self, Self::Ksh | Self::Bosh) || !self.has_the_time_keyword() && !self.is_any_sh()
    }

    /// Whether a redirection of a command that is no part of the shell expands in the child process,
    /// so that `cmd > $((i++))` leaves `i` as it was.
    #[must_use]
    pub const fn expands_redirections_in_the_child(self) -> bool {
        self.is_any_sh() || matches!(self, Self::Bash | Self::Zsh)
    }

    /// Whether `export v=$x` splits the value into words. dash did until 0.5.10.
    #[must_use]
    pub const fn splits_the_assignments_of_a_command(self) -> bool {
        self.is_any_sh() || matches!(self, Self::Posh | Self::Bosh)
    }

    /// Whether the shell takes quotes around a name in arithmetic, as in `$(("a" + 1))`.
    #[must_use]
    pub const fn takes_quotes_in_arithmetic(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Zsh | Self::Osh | Self::Brush | Self::Ksh
        )
    }

    /// Whether the last command of a pipeline runs in the shell itself, so that `a | read x` sets
    /// `x`. bash and brush do it with `shopt -s lastpipe`.
    #[must_use]
    pub const fn runs_the_last_command_of_a_pipeline_itself(self) -> bool {
        matches!(self, Self::Ksh | Self::Zsh | Self::Osh | Self::Bosh)
    }

    /// Whether the shell has the options that `shopt` sets.
    #[must_use]
    pub const fn has_shopt(self) -> bool {
        matches!(self, Self::Bash | Self::Osh | Self::Brush)
    }

    /// Whether `$( )` has `set -e` when the script has. bash, osh and brush do it with
    /// `shopt -s inherit_errexit`, and bash also in POSIX mode.
    #[must_use]
    pub const fn keeps_errexit_in_a_substitution(self) -> bool {
        !self.has_shopt() && !matches!(self, Self::BusyboxSh)
    }

    /// The variables that need an index from the start. Without one, `$BASH_SOURCE` and `$FUNCNAME`
    /// are the file and the function that run now.
    pub(crate) fn arrays_that_need_an_index(self) -> impl Iterator<Item = &'static str> {
        self.array_variables()
            .filter(|name| !["BASH_SOURCE", "FUNCNAME"].contains(name))
    }

    /// The variables that are an array from the start.
    pub(crate) fn array_variables(self) -> impl Iterator<Item = &'static str> {
        crate::shells::known_variables::ARRAY_VARIABLES
            .iter()
            .copied()
            .filter(move |name| match self {
                Self::Bash => true,
                Self::Ksh => false,
                _ => {
                    let lists = self.builtins();
                    lists.is_some_and(|lists| lists.variables.contains(name))
                }
            })
    }

    /// Whether the shell has `(( .. ))`. The others read two subshells.
    #[must_use]
    pub const fn has_arithmetic_commands(self) -> bool {
        matches!(
            self,
            Self::Bash
                | Self::Zsh
                | Self::Osh
                | Self::Brush
                | Self::Ksh
                | Self::Mksh
                | Self::Oksh
                | Self::Loksh
        )
    }

    /// Whether the shell calculates `$[1 + 1]`.
    #[must_use]
    pub const fn has_the_old_arithmetic_expansion(self) -> bool {
        matches!(self, Self::Bash | Self::Zsh | Self::Osh | Self::Brush)
    }

    /// Whether `$((${name}_list[1]))` reads an array.
    #[must_use]
    pub const fn takes_an_index_after_an_expansion(self) -> bool {
        self.has_arithmetic_commands() || matches!(self, Self::Posh)
    }

    /// Whether the shell takes `$((a ? b, c : d))`.
    #[must_use]
    pub const fn takes_a_comma_in_the_middle_of_a_choice(self) -> bool {
        self.has_arithmetic_commands() && !matches!(self, Self::Zsh)
            || matches!(self, Self::BusyboxSh | Self::Posh)
    }

    /// Whether `!` can stand without a command, as in `! ; echo $?`.
    #[must_use]
    pub const fn takes_a_negation_of_nothing(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Zsh | Self::Brush | Self::Ksh | Self::Bosh
        )
    }

    /// Whether the shell takes `a &; b`.
    #[must_use]
    pub const fn takes_a_semicolon_after_an_ampersand(self) -> bool {
        matches!(self, Self::Zsh | Self::Ksh | Self::Bosh)
    }

    /// Whether `a |& b` starts `a` as a coprocess.
    #[must_use]
    pub const fn starts_a_coprocess_with_a_pipe(self) -> bool {
        matches!(self, Self::Ksh | Self::Mksh | Self::Oksh | Self::Loksh)
    }

    /// Whether `coproc` is a keyword.
    #[must_use]
    pub const fn has_the_coproc_keyword(self) -> bool {
        matches!(self, Self::Bash | Self::Zsh | Self::Brush)
    }

    /// Whether `select` is a keyword.
    #[must_use]
    pub const fn has_the_select_keyword(self) -> bool {
        matches!(
            self,
            Self::Bash | Self::Zsh | Self::Ksh | Self::Mksh | Self::Oksh | Self::Loksh | Self::Bosh
        )
    }

    /// Whether the shell takes this command as the body of a function: a `keyword` such as `if`,
    /// `[[` or `((`. `after_function` is for `function f` with or without parentheses. See
    /// PARITY-NOTES.md, `upstream-false-parse-error`.
    #[must_use]
    pub fn takes_as_the_body_of_a_function(self, keyword: &str, after_function: bool) -> bool {
        let takes_any = if after_function {
            self.takes_parentheses_with_the_function_keyword()
                && !matches!(self, Self::Zsh | Self::Mksh)
        } else {
            !matches!(self, Self::Posh)
        };
        takes_any
            && match keyword {
                "((" => self.has_arithmetic_commands(),
                // Without `[[ ]]` it is a plain command, and SC3010 is about that.
                "[[" if !self.has_double_brackets() => {
                    !after_function && self.takes_a_plain_command_as_a_function()
                }
                "[[" => !matches!(self, Self::Brush),
                "select" => self.has_the_select_keyword(),
                _ => true,
            }
    }

    /// Whether `@(a|b)` is a pattern without an option. In bash it takes `shopt -s extglob`.
    pub(crate) const fn always_has_extended_patterns(self) -> bool {
        matches!(self, Self::Ksh | Self::Mksh | Self::Oksh | Self::Loksh)
    }

    /// Whether the shell takes `f() ! a`. Mksh does, and nobody ran it in oksh and loksh.
    pub(crate) const fn takes_a_negation_as_a_function(self) -> bool {
        matches!(self, Self::Mksh | Self::Oksh | Self::Loksh)
    }

    /// Whether the shell takes `f() echo a >b`.
    pub(crate) const fn takes_a_redirected_command_as_a_function(self) -> bool {
        self.takes_a_plain_command_as_a_function() && !matches!(self, Self::Ksh | Self::Bosh)
    }

    /// Whether the shell takes `f() echo a`.
    #[must_use]
    pub const fn takes_a_plain_command_as_a_function(self) -> bool {
        matches!(
            self,
            Self::Zsh
                | Self::Ksh
                | Self::Mksh
                | Self::Oksh
                | Self::Loksh
                | Self::Dash
                | Self::BusyboxSh
                | Self::Bosh
        )
    }

    /// Whether `opening` can have no command behind it: `{ }`, `( )`, `do done` or `then fi`.
    #[must_use]
    pub fn takes_an_empty_body(self, opening: &str) -> bool {
        match opening {
            "then" | "else" => matches!(self, Self::Zsh | Self::Osh | Self::Yash),
            "do" if self == Self::Osh => true,
            _ => matches!(
                self,
                Self::Zsh | Self::Mksh | Self::Oksh | Self::Loksh | Self::Yash | Self::Posh
            ),
        }
    }

    /// Whether a condition can have no command before `end`: `if then` or `while do`.
    #[must_use]
    pub fn takes_an_empty_condition(self, end: &str) -> bool {
        self.takes_an_empty_body("{") && !(end == "do" && matches!(self, Self::Oksh | Self::Loksh))
    }

    /// Whether the shell takes `then ; echo a`, and an empty body with only a `;`.
    #[must_use]
    pub const fn takes_a_semicolon_before_a_body(self) -> bool {
        matches!(self, Self::Zsh | Self::Ksh)
    }

    /// Whether `{}` is an empty group and `{echo a;}` a group. To the others the first word is the name
    /// of a command.
    #[must_use]
    pub const fn starts_a_group_without_a_space(self) -> bool {
        matches!(self, Self::Zsh)
    }

    /// Whether `{ echo a }` and `{ echo a}` are groups. To the others that `}` is part of the command.
    #[must_use]
    pub const fn ends_a_group_without_a_semicolon(self) -> bool {
        matches!(self, Self::Zsh)
    }

    /// Whether `() { ..; } a b` and `function { ..; } a b` run a function without a name.
    #[must_use]
    pub const fn has_functions_without_a_name(self) -> bool {
        matches!(self, Self::Zsh)
    }

    /// Whether `set --errexit` is `set -o errexit`. The others refuse it, or take it for `set --`.
    #[must_use]
    pub const fn has_set_with_long_options(self) -> bool {
        matches!(self, Self::Ksh | Self::Yash)
    }

    /// Whether `${name/#x/y}` and `${name/%x/y}` replace an `x` at the start and at the end, also where
    /// that is no text at all. For busybox, `#x` is what it looks for.
    #[must_use]
    pub const fn replaces_at_the_ends_of_a_text(self) -> bool {
        !matches!(self, Self::BusyboxSh | Self::Yash)
    }

    /// Whether `set -o -e` lists the options and then switches on `e`. The others take `-e` for the
    /// name of an option.
    #[must_use]
    pub const fn reads_an_option_behind_set_o(self) -> bool {
        matches!(self, Self::Bash | Self::Ksh)
    }

    /// Whether `set -o -e` and `set -o +e` are `set -e`, and `set +o -e` is `set +e`.
    #[must_use]
    pub const fn has_letters_for_names_of_options(self) -> bool {
        matches!(self, Self::Mksh)
    }

    /// Whether `name` in `set -o name` stands for `option`, or with `Some(false)` for its opposite, as
    /// `noerrexit` does.
    pub(crate) fn names_an_option(self, name: &str, option: &str) -> Option<bool> {
        if self.has_set_with_long_options() {
            // `noglob` is `glob` switched off.
            let (named, is_on) = self.option_with_the_start(name)?;
            let (wanted, is_on_there) = self.option_with_the_start(option)?;
            return (named == wanted).then_some(is_on == is_on_there);
        }
        if name == option {
            return Some(true);
        }
        let opposite = name.strip_prefix("no").filter(|_| self == Self::Zsh)?;
        (opposite == option).then_some(false)
    }

    /// The option that `name` in `set -o name` stands for, and whether it switches that on. Ksh and
    /// yash take the start of a name, and refuse one that fits two options.
    pub(crate) fn option_with_the_start(self, name: &str) -> Option<(&'static str, bool)> {
        let options = match self {
            Self::Ksh => KSH_OPTIONS,
            Self::Yash => match self.builtins()?.set_options {
                Options::Only(options) => options,
                Options::AllBut(_) => return None,
            },
            _ => return None,
        };
        let candidates: Vec<_> = [(Some(name), true), (name.strip_prefix("no"), false)]
            .into_iter()
            .filter_map(|(name, is_on)| Some((name?, is_on)))
            .flat_map(|(name, is_on)| options.iter().map(move |option| (name, *option, is_on)))
            .filter(|(name, option, _)| option.starts_with(name))
            .collect();
        let exact = candidates.iter().find(|(name, option, _)| name == option);
        let only = (candidates.len() == 1).then(|| &candidates[0]);
        exact.or(only).map(|(_, option, is_on)| (*option, *is_on))
    }

    /// Whether the shell has `{ ..; } always { ..; }`.
    #[must_use]
    pub const fn has_always_blocks(self) -> bool {
        matches!(self, Self::Zsh)
    }

    /// Whether the shell has only the loops of POSIX, without `for i in a; { ..; }`,
    /// `for ((;;))` and `select`.
    #[must_use]
    pub const fn has_only_posix_loops(self) -> bool {
        self.is_any_sh() || matches!(self, Self::Dash | Self::BusyboxSh | Self::Yash)
    }

    /// Whether `[ -f -a b ]` tests the word `-f`. The others want a file.
    #[must_use]
    pub const fn takes_an_operator_for_a_word_before_a_joining_one(self) -> bool {
        !matches!(
            self,
            Self::Dash | Self::BusyboxSh | Self::Oksh | Self::Loksh | Self::Posh
        )
    }

    /// Whether the shell goes on with the next line after an error in arithmetic, or in the name of
    /// a loop. POSIX 2.8.1 ends the shell at an expansion error.
    #[must_use]
    pub const fn goes_on_after_a_failed_expansion(self) -> bool {
        matches!(self, Self::Bash | Self::Brush)
    }

    /// Whether `$'a'` is a quoted word.
    #[must_use]
    pub(crate) fn has_ansi_c_quotes(self) -> bool {
        let lists = self.builtins();
        !self.is_any_sh() && lists.is_none_or(|lists| lists.ansi_c_quotes)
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
