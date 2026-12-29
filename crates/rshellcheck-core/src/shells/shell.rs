//! What a shell answers about itself.
use crate::shells::builtins::Builtins;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;

/// One shell in all its versions. Nothing here has a default, so that each shell answers for itself.
pub trait Shell: Sync {
    /// Which versions have `feature`.
    fn support(&self, feature: Feature) -> Support;

    /// Its commands, flags, options and variables. bash and ksh93 have no such lists: they have what
    /// the checks for a missing one are about.
    fn builtins(&self) -> Option<&'static Builtins>;

    /// Whether it sets the array `name` that bash sets.
    fn sets_the_array(&self, name: &str) -> bool;

    /// The variables that it sets or reads itself, without those that `known_variables.rs` has for every
    /// shell.
    fn own_variables(&self) -> &'static [&'static str];

    /// The names of `set -o name`, in a shell that also takes the start of one.
    fn options_by_their_start(&self) -> Option<&'static [&'static str]>;

    /// Whether it does not have what the `SC30xx` code `code` is about. `None` leaves that to the runs in
    /// `recorded_outcomes.rs`.
    fn lacks(&self, code: i64) -> Option<bool>;

    /// What it makes of a here document that is still open where the construct around it closes, as in
    /// `x=$(cat <<E)`, or in the same between backticks.
    fn left_open(&self, in_backticks: bool) -> LeftOpen;
}

/// What a here document is whose construct closes before its text starts, as in `x=$(cat <<E)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOpen {
    /// Its text is on the lines below. It comes before that of a document that waits outside.
    TextBelow,
    /// Shells that go by the same name disagree. It has the lines below if one of them can be its
    /// end, and is empty otherwise.
    TextBelowIfItEnds,
    /// It is empty, and the lines below are commands.
    Empty,
    /// It is empty, and the shell reports an error.
    EmptyWithAnError,
    /// The shell refuses the script.
    Refused,
}
