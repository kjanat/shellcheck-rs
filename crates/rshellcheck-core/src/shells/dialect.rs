//! The shells a script is checked as: upstream's five and the ones the validity matrix runs. What
//! they have is in `builtins_by_shell`, and what they do in `shell_differences`.

use crate::interface::Shell;
use regex::Regex;
use std::sync::LazyLock;

/// A shell the port can check a script as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// `sh`.
    Sh,
    /// `bash`.
    Bash,
    /// `dash`.
    Dash,
    /// `ksh`.
    Ksh,
    /// `busybox sh`.
    BusyboxSh,
    /// `zsh`.
    Zsh,
    /// `mksh`.
    Mksh,
    /// `oksh`.
    Oksh,
    /// `loksh`.
    Loksh,
    /// `yash`.
    Yash,
    /// `posh`.
    Posh,
    /// `bosh`.
    Bosh,
    /// `osh`.
    Osh,
    /// `brush`.
    Brush,
    /// FreeBSD `sh`.
    FreebsdSh,
    /// NetBSD `sh`.
    NetbsdSh,
}

impl Dialect {
    /// Every dialect, in declaration order.
    pub const ALL: [Self; 16] = [
        Self::Sh,
        Self::Bash,
        Self::Dash,
        Self::Ksh,
        Self::BusyboxSh,
        Self::Zsh,
        Self::Mksh,
        Self::Oksh,
        Self::Loksh,
        Self::Yash,
        Self::Posh,
        Self::Bosh,
        Self::Osh,
        Self::Brush,
        Self::FreebsdSh,
        Self::NetbsdSh,
    ];

    /// The names of upstream's `shellForExecutable` that are no [`Dialect::name`].
    const ALIASES: [(&'static str, Self); 6] = [
        ("bats", Self::Bash),
        ("ash", Self::Dash),
        ("ksh88", Self::Ksh),
        ("ksh93", Self::Ksh),
        ("busybox sh", Self::BusyboxSh),
        ("busybox ash", Self::BusyboxSh),
    ];

    /// Every name [`Dialect::from_name`] accepts: each [`Dialect::name`], then
    /// upstream's aliases.
    pub const NAMES: [&'static str; Self::ALL.len() + Self::ALIASES.len()] = {
        let mut names = [""; Self::ALL.len() + Self::ALIASES.len()];
        let mut index = 0;
        while index < names.len() {
            names[index] = if index < Self::ALL.len() {
                Self::ALL[index].name()
            } else {
                Self::ALIASES[index - Self::ALL.len()].0
            };
            index += 1;
        }
        names
    };

    /// The nearest of upstream's five shells, for a caller that knows no others. No check asks for it.
    #[must_use]
    pub const fn floor(self) -> Shell {
        match self {
            Self::Sh | Self::Yash | Self::Posh | Self::Bosh | Self::FreebsdSh | Self::NetbsdSh => {
                Shell::Sh
            }
            Self::Bash | Self::Zsh | Self::Osh | Self::Brush => Shell::Bash,
            Self::Dash => Shell::Dash,
            Self::Ksh | Self::Mksh | Self::Oksh | Self::Loksh => Shell::Ksh,
            Self::BusyboxSh => Shell::BusyboxSh,
        }
    }

    /// The key naming this dialect in `validity/sources.toml`, `--shell` and
    /// `shell=`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sh => "sh",
            Self::Bash => "bash",
            Self::Dash => "dash",
            Self::Ksh => "ksh",
            Self::BusyboxSh => "busybox",
            Self::Zsh => "zsh",
            Self::Mksh => "mksh",
            Self::Oksh => "oksh",
            Self::Loksh => "loksh",
            Self::Yash => "yash",
            Self::Posh => "posh",
            Self::Bosh => "bosh",
            Self::Osh => "osh",
            Self::Brush => "brush",
            Self::FreebsdSh => "freebsd-sh",
            Self::NetbsdSh => "netbsd-sh",
        }
    }

    /// Whether the port adds this dialect to upstream's five shells.
    #[must_use]
    pub const fn is_added(self) -> bool {
        !matches!(
            self,
            Self::Sh | Self::Bash | Self::Dash | Self::Ksh | Self::BusyboxSh
        )
    }

    /// Whether the shell takes a letter outside ASCII in the name of a variable, in a UTF-8 locale
    /// and with its default options. ksh93, zsh and yash do.
    #[must_use]
    pub const fn takes_letters_outside_ascii_in_names(self) -> bool {
        matches!(self, Self::Ksh | Self::Zsh | Self::Yash)
    }

    /// Whether this character outside ASCII is a letter of a name to the shells that take one
    /// there: a letter or a digit of any script. zsh and yash also take the marks that have a width.
    #[must_use]
    pub fn is_letter_outside_ascii(self, c: char) -> bool {
        static LETTER: LazyLock<Option<Regex>> =
            LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nd}\p{Nl}]$").ok());
        static MARK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{Mc}$").ok());
        let is_a = |class: &LazyLock<Option<Regex>>| {
            let class = class.as_ref();
            class.is_some_and(|class| class.is_match(c.encode_utf8(&mut [0; 4])))
        };
        !c.is_ascii() && (is_a(&LETTER) || matches!(self, Self::Zsh | Self::Yash) && is_a(&MARK))
    }

    /// Whether this character outside ASCII can be in the name of a function. ksh93 and yash take
    /// letters. bash, zsh, mksh, oksh and loksh take any character, and the port leaves blanks and
    /// quotes to the checks that say so. dash, busybox and posh take none, but `sh` can be a shell
    /// that does, so that a letter with a case stays one for all of them.
    pub(crate) fn takes_in_a_function_name(self, c: char) -> bool {
        match self {
            Self::Bash
            | Self::Osh
            | Self::Brush
            | Self::Zsh
            | Self::Mksh
            | Self::Oksh
            | Self::Loksh => {
                !c.is_ascii() && !c.is_whitespace() && !crate::script::parser::is_unicode_quote(c)
            }
            Self::Ksh | Self::Yash => self.is_letter_outside_ascii(c),
            _ => crate::script::parser::is_cased_letter_outside_ascii(c),
        }
    }

    /// Whether the shell takes such a letter in `$é` too. yash takes it in `${é}`, and prints `$é` as
    /// it stands.
    #[must_use]
    pub const fn takes_letters_outside_ascii_without_braces(self) -> bool {
        self.takes_letters_outside_ascii_in_names() && !matches!(self, Self::Yash)
    }

    /// Whether `x=$(a) >$(b)`, a command without a name, returns the status of `b` and not the
    /// one of `a`. Each shell with an answer was run. Bash, ksh93 and yash return the one of `b`;
    /// dash, busybox, mksh, oksh, loksh, zsh and posh the one of `a`. PARITY-NOTES has the versions.
    ///
    /// `None` where no run settles it. `sh` is one of these: bash and dash both go by that name.
    #[must_use]
    pub const fn redirection_takes_the_status(self) -> Option<bool> {
        match self {
            Self::Bash | Self::Ksh | Self::Yash => Some(true),
            Self::Dash
            | Self::BusyboxSh
            | Self::Mksh
            | Self::Oksh
            | Self::Loksh
            | Self::Zsh
            | Self::Posh => Some(false),
            Self::Sh | Self::Bosh | Self::Osh | Self::Brush | Self::FreebsdSh | Self::NetbsdSh => {
                None
            }
        }
    }

    /// Whether `x=$(a) < <(b)`, or `x=$(a) > >(b)` with `op` as `>`, returns something else than
    /// the status of `a`. Ksh93 returns 0 for both, whatever `b` does. Busybox and zsh return the
    /// status of `a`, and so does bash for `>`.
    ///
    /// `None` where no run settles it. For `<`, bash returns the status of `a` up to 4.4 and 0
    /// from 5.0 on. The other shells that were run have no process substitution there.
    #[must_use]
    pub fn process_substitution_takes_the_status(self, op: &str) -> Option<bool> {
        match self {
            Self::Ksh => Some(true),
            Self::BusyboxSh | Self::Zsh => Some(false),
            Self::Bash if op == ">" => Some(false),
            _ => None,
        }
    }

    /// The name at the start of a sentence.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Bash => "Bash",
            Self::Dash => "Dash",
            Self::Ksh => "Ksh",
            Self::BusyboxSh => "Busybox",
            _ => self.name(),
        }
    }

    /// Resolves the name in a `shell=` directive or a shebang. Accepts every
    /// [`Dialect::name`] and upstream's `shellForExecutable` aliases.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let named = Self::ALL.into_iter().find(|dialect| dialect.name() == name);
        named.or_else(|| {
            let alias = Self::ALIASES.into_iter().find(|(alias, _)| *alias == name);
            alias.map(|(_, dialect)| dialect)
        })
    }
}

impl From<Shell> for Dialect {
    fn from(shell: Shell) -> Self {
        match shell {
            Shell::Sh => Self::Sh,
            Shell::Bash => Self::Bash,
            Shell::Dash => Self::Dash,
            Shell::Ksh => Self::Ksh,
            Shell::BusyboxSh => Self::BusyboxSh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_name_round_trips_every_name() {
        for dialect in Dialect::ALL {
            assert_eq!(Dialect::from_name(dialect.name()), Some(dialect));
        }
    }

    #[test]
    fn each_added_dialect_floors_to_its_upstream_shell() {
        for (dialect, floor) in [
            (Dialect::Zsh, Shell::Bash),
            (Dialect::Osh, Shell::Bash),
            (Dialect::Brush, Shell::Bash),
            (Dialect::Mksh, Shell::Ksh),
            (Dialect::Oksh, Shell::Ksh),
            (Dialect::Loksh, Shell::Ksh),
            (Dialect::Yash, Shell::Sh),
            (Dialect::Posh, Shell::Sh),
            (Dialect::Bosh, Shell::Sh),
            (Dialect::FreebsdSh, Shell::Sh),
            (Dialect::NetbsdSh, Shell::Sh),
        ] {
            assert_eq!(dialect.floor(), floor, "{}", dialect.name());
            assert!(dialect.is_added(), "{}", dialect.name());
        }
    }

    #[test]
    fn upstream_dialects_floor_to_themselves() {
        for shell in [
            Shell::Sh,
            Shell::Bash,
            Shell::Dash,
            Shell::Ksh,
            Shell::BusyboxSh,
        ] {
            let dialect = Dialect::from(shell);
            assert_eq!(dialect.floor(), shell);
            assert!(!dialect.is_added());
        }
    }

    #[test]
    fn is_added_means_the_floor_names_another_dialect() {
        for dialect in Dialect::ALL {
            assert_eq!(
                dialect.is_added(),
                Dialect::from(dialect.floor()) != dialect
            );
        }
    }

    /// `shellForExecutable`.
    #[test]
    fn upstreams_names_resolve_as_upstream_resolves_them() {
        for (names, shell) in [
            (&["sh"][..], Shell::Sh),
            (&["bash", "bats"], Shell::Bash),
            (&["busybox", "busybox sh", "busybox ash"], Shell::BusyboxSh),
            (&["dash", "ash"], Shell::Dash),
            (&["ksh", "ksh88", "ksh93", "oksh"], Shell::Ksh),
        ] {
            for name in names {
                assert_eq!(
                    Dialect::from_name(name).map(Dialect::floor),
                    Some(shell),
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn each_listed_name_is_accepted() {
        for name in Dialect::NAMES {
            assert!(Dialect::from_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn tcsh_and_unknown_names_are_rejected() {
        for name in ["tcsh", "csh", "fish", "zsh5", "", "Bash"] {
            assert_eq!(Dialect::from_name(name), None, "{name}");
        }
    }
}
