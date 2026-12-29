//! The options that a script sets with `set` and `shopt`.
use crate::script::commands::command_name_and_token;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_all_flags;
use crate::script::literals::oversimplify;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::script::which_shell::script_shebang;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

/// A shell option that `Parameters` records for the whole script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellOption {
    /// `set -e`.
    SetE,
    /// `set -o pipefail`.
    Pipefail,
    /// `shopt -s inherit_errexit`, or a shell that works like that.
    InheritErrexit,
    /// `set -f` or `set -o noglob`.
    Noglob,
    /// `shopt -s execfail`, or a shell that works like that.
    Execfail,
    /// `set -a` or `set -o allexport`.
    Allexport,
}

/// The set of `ShellOption`s that hold for a script.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellOptions(u8);

impl ShellOptions {
    const fn bit(option: ShellOption) -> u8 {
        1 << option as u8
    }

    /// Whether `option` holds.
    #[must_use]
    pub const fn has(self, option: ShellOption) -> bool {
        self.0 & Self::bit(option) != 0
    }

    /// This set, with `option` added when `on` holds.
    #[must_use]
    pub const fn with(self, option: ShellOption, on: bool) -> Self {
        if on {
            Self(self.0 | Self::bit(option))
        } else {
            self
        }
    }
}

/// `isOptionSet`: Detect shell option (`set -o errexit`, `shopt -o -s errexit`,
/// `set -e`, `#!/bin/sh -e`).
///
/// This is a hack that does not account for flow control, but helps disable
/// certain warnings.
#[must_use]
pub fn is_option_set(
    dialect: Dialect,
    long_opt: &str,
    short_opt: Option<char>,
    root: &Token,
) -> bool {
    let mut found = short_opt.is_some_and(|flag| {
        script_shebang(root).is_some_and(|line| shebang_has_short_flag(line, flag))
    });
    root.visit_preorder(&mut |t| {
        found = found
            || matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
                && option_switch(dialect, t, long_opt, short_opt) == Some(true);
    });
    found
}

/// Whether a command turns a shell option on (`set -o errexit`, `set -e`, `shopt -s lastpipe`) or off
/// (`set +o errexit`, `set +e`, `shopt -u lastpipe`).
pub(crate) fn option_switch(
    dialect: Dialect,
    t: &Token,
    long_opt: &str,
    short_opt: Option<char>,
) -> Option<bool> {
    match command_name_and_token(false, t).0.as_deref() {
        Some("set") => {
            let (options, _) = read_set(dialect, effective_arguments(t));
            let switched = |option: &SetOption| {
                let is_it = match &option.name {
                    Some(name) => dialect.names_an_option(name, long_opt)?,
                    None => (short_opt == Some(option.letter)).then_some(true)?,
                };
                Some(is_it == option.is_on)
            };
            options.iter().rev().find_map(switched)
        }
        Some("shopt") if oversimplify(t).iter().any(|word| word == long_opt) => {
            let flags = get_all_flags(t);
            let has = |flag: &str| flags.iter().any(|(_, f)| f == flag);
            if has("s") {
                Some(true)
            } else {
                has("u").then_some(false)
            }
        }
        _ => None,
    }
}

/// `shebangRegex c`, the pattern `[[:space:]]-[^-]*c`: a whitespace
/// character, a dash, and `flag` before the next dash.
pub(crate) fn shebang_has_short_flag(shebang: &str, flag: char) -> bool {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c');
    let mut chars = shebang.chars();
    while let Some(c) = chars.next() {
        let mut rest = chars.clone();
        if is_space(c)
            && rest.next() == Some('-')
            && rest.take_while(|&c| c != '-').any(|c| c == flag)
        {
            return true;
        }
    }
    false
}

/// `containsNoglob`.
#[must_use]
pub fn contains_noglob(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "noglob", Some('f'), root)
}

/// `containsPipefail`.
#[must_use]
pub fn contains_pipefail(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "pipefail", None, root)
}

/// `containsExecfail`.
#[must_use]
pub fn contains_execfail(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "execfail", None, root)
}

/// `containsInheritErrexit`.
#[must_use]
pub fn contains_inherit_errexit(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "inherit_errexit", None, root)
}

/// `containsPosix`.
#[must_use]
pub fn contains_posix(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "posix", None, root)
}

/// `containsErrexit`: does the script enable errexit anywhere?
#[must_use]
pub fn contains_set_e(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "errexit", Some('e'), root)
}

/// `containsAllexport`.
#[must_use]
pub fn contains_allexport(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "allexport", Some('a'), root)
}

/// An option that `set` turns on or off: `e`, or `errexit` behind an `o`.
struct SetOption {
    is_on: bool,
    letter: char,
    name: Option<String>,
}

/// The options in the arguments of `set`, and then the words that become `$1`, `$2` and so on. Those
/// stay as they are for none.
fn read_set(dialect: Dialect, mut words: &[Token]) -> (Vec<SetOption>, Option<&[Token]>) {
    let mut options = Vec::new();
    while let Some((word, rest)) = words.split_first() {
        let text = oversimplify_concat(word);
        let Some(letters) = text.strip_prefix(['-', '+']) else {
            return (options, Some(words));
        };
        words = rest;
        if text == "--" {
            return (options, Some(words));
        }
        if letters.is_empty() {
            return (options, Some(words).filter(|words| !words.is_empty()));
        }
        if let Some(name) = letters.strip_prefix('-') {
            if !dialect.has(Feature::SetWithLongOptions) {
                break;
            }
            options.push(SetOption {
                is_on: text.starts_with('-'),
                letter: 'o',
                name: Some(name.to_string()),
            });
            continue;
        }
        for letter in letters.chars() {
            let behind = words.split_first().filter(|_| letter == 'o');
            let mut name = behind.map(|(name, _)| oversimplify_concat(name));
            let is_an_option = |name: &String| name.starts_with(['-', '+']);
            if dialect.has(Feature::OptionBehindSetO) {
                name = name.filter(|name| !is_an_option(name));
            }
            if let Some((_, rest)) = behind.filter(|_| name.is_some()) {
                words = rest;
            }
            let of_a_name = name.as_ref().and_then(|name| {
                let mut letters = name.strip_prefix(['-', '+'])?.chars();
                letters.next().filter(|_| letters.next().is_none())
            });
            let of_a_name = of_a_name.filter(|_| dialect.has(Feature::LettersForNamesOfOptions));
            options.push(SetOption {
                is_on: text.starts_with('-'),
                letter: of_a_name.unwrap_or(letter),
                name: name.filter(|_| of_a_name.is_none()),
            });
        }
        // `set -A a x` fills the array `a` in ksh and zsh.
        if letters.contains('A') {
            return (options, None);
        }
    }
    (options, None)
}

/// The words that a `set` with these arguments makes the positional parameters, if it does.
pub(crate) fn get_set_params(dialect: Dialect, arguments: &[Token]) -> Option<&[Token]> {
    read_set(dialect, arguments).1
}

#[cfg(test)]
mod tests {
    use super::contains_execfail;
    use super::contains_noglob;
    use super::contains_pipefail;
    use super::contains_set_e;
    use super::is_option_set;
    use super::shebang_has_short_flag;
    use crate::facts::context::make_parameters;
    use crate::interface::PositionMap;
    use crate::script::tree::Token;
    use crate::shells::dialect::Dialect;

    fn root(script: &str) -> Token {
        crate::script::parser::parse_script("test", script)
            .root
            .expect("test script parses")
    }

    #[test]
    fn set_e_flag_forms() {
        for s in [
            "set -e",
            "set -ue",
            "set -xe",
            "set -eu",
            "set -o errexit",
            "shopt -s errexit",
            "builtin set -e",
        ] {
            assert!(contains_set_e(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn set_with_the_name_of_an_option() {
        use Dialect::Bash;
        use Dialect::Dash;
        use Dialect::Ksh;
        use Dialect::Mksh;
        use Dialect::Yash;
        use Dialect::Zsh;
        for (dialect, script, is_on) in [
            (Ksh, "set --errexit", true),
            (Yash, "set --errexit a", true),
            (Ksh, "set --errex -u", true),
            (Yash, "set -o errex", true),
            (Ksh, "set -o noerrexit", false),
            (Ksh, "set --noerrexit", false),
            (Ksh, "set +o noerrexit", true),
            (Zsh, "set +o noerrexit", true),
            (Bash, "set -o errex", false),
            (Zsh, "set --errexit", false),
            (Zsh, "set -o errex", false),
            // The option behind `-o` is no name in the first two.
            (Bash, "set -o -e", true),
            (Bash, "set +o -e", true),
            (Bash, "set -eo +e", false),
            (Bash, "set -o -o errexit", true),
            (Bash, "set -oo errexit nounset", true),
            (Bash, "set -o -- -e", false),
            (Ksh, "set -o -e", true),
            (Mksh, "set -o +e", true),
            (Mksh, "set +o -e", false),
            (Dash, "set -o -e", false),
            (Yash, "set -o -e", false),
            (Zsh, "set -o -e", false),
        ] {
            assert_eq!(
                contains_set_e(dialect, &root(script)),
                is_on,
                "{dialect:?} {script}"
            );
        }
    }

    #[test]
    fn set_e_shebang() {
        assert!(contains_set_e(Dialect::Bash, &root("#!/bin/bash -e\ntrue")));
        assert!(contains_set_e(
            Dialect::Bash,
            &root("#!/bin/bash -xe\ntrue")
        ));
        assert!(!contains_set_e(
            Dialect::Bash,
            &root("#!/bin/bash --posix\ntrue")
        ));
        assert!(!contains_set_e(
            Dialect::Bash,
            &root("#!/usr/bin/env bash\ntrue")
        ));
    }

    #[test]
    fn set_e_negatives() {
        for s in [
            "true",
            "set -u",
            "set -- -e",
            "set --errexit",
            "echo set -e",
            "set errexit",
            "set +o errexit",
            "shopt -u errexit",
        ] {
            assert!(!contains_set_e(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn noglob_forms() {
        for s in [
            "set -f",
            "set -xf",
            "set -o noglob",
            "#!/bin/sh -f\ntrue",
            "builtin set -f",
            "command set -o noglob",
        ] {
            assert!(contains_noglob(Dialect::Bash, &root(s)), "{s}");
        }
        for s in [
            "true",
            "set -- -f",
            "set -- set -f",
            "builtin set -- set -f",
            "set -e",
            "echo set -f",
            "set noglob",
        ] {
            assert!(!contains_noglob(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn option_set_shopt_and_set_o() {
        assert!(is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -s lastpipe")
        ));
        assert!(contains_pipefail(Dialect::Bash, &root("set -o pipefail")));
        assert!(contains_pipefail(Dialect::Bash, &root("set -euo pipefail")));
        assert!(contains_pipefail(Dialect::Bash, &root("shopt -s pipefail")));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -- -s lastpipe")
        ));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -u lastpipe")
        ));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("set -- -o pipefail")
        ));
        assert!(!contains_pipefail(Dialect::Bash, &root("set +o pipefail")));
        assert!(!contains_pipefail(Dialect::Bash, &root("true")));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("set -e")
        ));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("echo set -o pipefail")
        ));
    }

    #[test]
    fn option_set_names_the_option() {
        assert!(!contains_pipefail(Dialect::Bash, &root("set -o vi")));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("#!/bin/bash -e\ntrue")
        ));
    }

    #[test]
    fn shebang_short_flag_matches_upstream_regex() {
        assert!(shebang_has_short_flag("/bin/sh -e", 'e'));
        assert!(shebang_has_short_flag("/bin/sh -xe", 'e'));
        assert!(shebang_has_short_flag("/bin/sh\t-ue", 'e'));
        assert!(shebang_has_short_flag("/bin/sh -x -e", 'e'));
        assert!(shebang_has_short_flag("/usr/bin/env -S bash -e", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh -x-e", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh --posix", 'e'));
        assert!(!shebang_has_short_flag("/bin/she -x", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh-e", 'e'));
    }

    /// `hasExecfail` is a `Parameters` field upstream, computed once from the
    /// root — bash only. `checkSpuriousExec` reads it on every node, so it
    /// must not be recomputed per node.
    #[test]
    fn has_execfail_is_precomputed_and_bash_only() {
        let params = |script: &str| {
            let r = root(script);
            make_parameters(r, PositionMap::new(), None, None)
        };
        assert!(params("#!/bin/bash\nshopt -s execfail; exec foo; bar").has_execfail());
        assert!(!params("#!/bin/bash\nexec foo; bar").has_execfail());
        assert!(!params("#!/bin/dash\nshopt -s execfail; exec foo; bar").has_execfail());
        // And the value the check reads is the field, not a fresh tree walk.
        let p = params("#!/bin/bash\nshopt -s execfail; exec foo; bar");
        assert_eq!(p.has_execfail(), contains_execfail(Dialect::Bash, &p.root));
    }
}
