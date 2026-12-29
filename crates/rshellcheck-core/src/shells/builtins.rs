//! What each shell has of the commands, flags, options and variables that differ between them.
//!
//! Each entry was run in that shell, in every version that `validity/matrix.toml` pins. What one of
//! the versions lacks is not in the list, but for `pipefail` in dash.

/// What one shell has.
pub struct Builtins {
    /// Of the commands that are not in POSIX.
    pub commands: &'static [&'static str],
    /// The letters that a command takes. A command that is not here takes none.
    pub flags: &'static [(&'static str, &'static str)],
    pub echo_flags: EchoFlags,
    /// The letters of `set -x`.
    pub set_flags: &'static str,
    /// The names of `set -o name`.
    pub set_options: Options,
    /// Of the variables that bash sets and POSIX does not have.
    pub variables: &'static [&'static str],
    /// Of `ERR`, `DEBUG` and `RETURN` for `trap`. `SIG` is for names as `SIGINT`, and `lowercase`
    /// for names as `int`.
    pub traps: &'static [&'static str],
    /// The operators of `[ .. ]` that are not in POSIX.
    pub single_brackets: &'static [&'static str],
    /// Those of `[[ .. ]]`.
    pub double_brackets: &'static [&'static str],
}

/// What `echo` takes for a flag and does not print.
#[derive(Clone, Copy)]
pub enum EchoFlags {
    /// It prints them all.
    None,
    /// One of these letters. It prints `-ne`.
    OneOf(&'static str),
    /// These letters, also in one word as `-ne`.
    AnyOf(&'static str),
}

impl EchoFlags {
    /// Whether `echo` takes `-letters`.
    pub fn take(self, letters: &str) -> bool {
        match self {
            Self::None => false,
            Self::OneOf(taken) => letters.len() == 1 && taken.contains(letters),
            Self::AnyOf(taken) => letters.chars().all(|letter| taken.contains(letter)),
        }
    }
}

/// Names of `set -o name`.
pub enum Options {
    /// The shell has these.
    Only(&'static [&'static str]),
    /// The shell has some two hundred, in several spellings, and refuses these of bash.
    AllBut(&'static [&'static str]),
}

impl Options {
    pub fn contains(&self, name: &str) -> bool {
        match self {
            Self::Only(names) => names.contains(&name),
            Self::AllBut(names) => !names.contains(&name),
        }
    }
}

impl Builtins {
    /// The letters that `command` takes, or `None` for a command that no list has.
    pub fn flags_of(&self, command: &str) -> Option<&'static str> {
        const COMMANDS: &[&str] = &[
            "cd", "exec", "export", "hash", "jobs", "printf", "read", "readonly", "trap", "type",
            "ulimit", "umask", "unset", "wait",
        ];
        let listed = self.flags.iter().find(|(name, _)| *name == command);
        COMMANDS
            .contains(&command)
            .then(|| listed.map_or("", |(_, letters)| letters))
    }
}
