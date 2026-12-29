//! The names of the shells a script is checked as: upstream's five and the ones the validity matrix
//! runs. Each has its answers in a file of its own.

use crate::interface::Shell;
use crate::shells::any_sh::AnySh;
use crate::shells::bash::Bash;
use crate::shells::bosh::Bosh;
use crate::shells::brush::Brush;
use crate::shells::builtins::Builtins;
use crate::shells::busybox::Busybox;
use crate::shells::dash::Dash;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::known_commands::COMMON_COMMANDS;
use crate::shells::known_variables::ARRAY_VARIABLES;
use crate::shells::ksh::Ksh;
use crate::shells::mksh::Mksh;
use crate::shells::oksh::Oksh;
use crate::shells::osh::Osh;
use crate::shells::posh::Posh;
use crate::shells::shell;
use crate::shells::yash::Yash;
use crate::shells::zsh::Zsh;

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

    /// What a script is read as that names no shell.
    pub const DEFAULT: Self = Self::Bash;

    /// Of the names of files. `.sh` says too little: such a script is read as the default, with SC2148 if
    /// it has no shebang either.
    const EXTENSIONS: [(&str, Self); 5] = [
        (".ksh", Self::Ksh),
        (".bash", Self::Bash),
        (".bats", Self::Bash),
        (".dash", Self::Dash),
        (".envrc", Self::Bash),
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

    /// The answers of this shell.
    pub(crate) fn shell(self) -> &'static dyn shell::Shell {
        match self {
            Self::Sh | Self::FreebsdSh | Self::NetbsdSh => &AnySh,
            Self::Bash => &Bash,
            Self::Dash => &Dash,
            Self::Ksh => &Ksh,
            Self::BusyboxSh => &Busybox,
            Self::Zsh => &Zsh,
            Self::Mksh => &Mksh,
            Self::Oksh | Self::Loksh => &Oksh,
            Self::Yash => &Yash,
            Self::Posh => &Posh,
            Self::Bosh => &Bosh,
            Self::Osh => &Osh,
            Self::Brush => &Brush,
        }
    }

    /// Which versions of the shell have `feature`.
    #[must_use]
    pub fn support(self, feature: Feature) -> Support {
        self.shell().support(feature)
    }

    /// Whether the newest version of the shell has `feature`.
    #[must_use]
    pub fn has(self, feature: Feature) -> bool {
        self.support(feature).is_there_now()
    }

    /// Whether this is `sh`, and not the name of one shell. FreeBSD and NetBSD `sh` were not run.
    #[must_use]
    pub const fn is_any_sh(self) -> bool {
        matches!(self, Self::Sh | Self::FreebsdSh | Self::NetbsdSh)
    }

    /// Its commands, flags, options and variables. `None` for bash and ksh93.
    pub(crate) fn builtins(self) -> Option<&'static Builtins> {
        self.shell().builtins()
    }

    /// Whether `echo` takes `-letters` where POSIX has no flags. FreeBSD and NetBSD `sh` take one
    /// `-n` or `-e`, and print `-E` and `-ne`.
    pub(crate) fn takes_echo_flag(self, letters: &str) -> bool {
        matches!(self, Self::FreebsdSh | Self::NetbsdSh) && matches!(letters, "n" | "e")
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

    /// The variables that need an index from the start. Without one, `$BASH_SOURCE` and `$FUNCNAME`
    /// are the file and the function that run now.
    pub(crate) fn arrays_that_need_an_index(self) -> impl Iterator<Item = &'static str> {
        self.array_variables()
            .filter(|name| !["BASH_SOURCE", "FUNCNAME"].contains(name))
    }

    /// The variables that this shell sets or reads itself, and that `internalVariables` lacks.
    pub(crate) fn own_variables(self) -> &'static [&'static str] {
        self.shell().own_variables()
    }

    /// The variables that are an array from the start.
    pub fn array_variables(self) -> impl Iterator<Item = &'static str> {
        let shell = self.shell();
        let names = ARRAY_VARIABLES.iter().copied();
        names.filter(move |name| shell.sets_the_array(name))
    }

    /// Whether `name` in `set -o name` stands for `option`, or with `Some(false)` for its opposite, as
    /// `noerrexit` does.
    pub(crate) fn names_an_option(self, name: &str, option: &str) -> Option<bool> {
        if self.has(Feature::SetWithLongOptions) {
            // `noglob` is `glob` switched off.
            let (named, is_on) = self.option_with_the_start(name)?;
            let (wanted, is_on_there) = self.option_with_the_start(option)?;
            return (named == wanted).then_some(is_on == is_on_there);
        }
        if name == option {
            return Some(true);
        }
        let opposite = name
            .strip_prefix("no")
            .filter(|_| self.has(Feature::OptionsWithNo))?;
        (opposite == option).then_some(false)
    }

    /// The option that `name` in `set -o name` stands for, and whether it switches that on. Ksh and
    /// yash take the start of a name, and refuse one that fits two options.
    pub(crate) fn option_with_the_start(self, name: &str) -> Option<(&'static str, bool)> {
        let options = self.shell().options_by_their_start()?;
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

    /// The title with the family of the shell, where upstream says that too.
    #[must_use]
    pub const fn long_title(self) -> &'static str {
        match self {
            Self::BusyboxSh => "Busybox Ash",
            _ => self.title(),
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

    /// `shellFromFilename`: the shell that the name of a file ends in.
    #[must_use]
    pub fn from_file_name(name: &str) -> Option<Self> {
        let mut extensions = Self::EXTENSIONS.into_iter();
        extensions
            .find(|(extension, _)| name.ends_with(extension))
            .map(|(_, dialect)| dialect)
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
