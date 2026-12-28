//! What the real runs of the validity matrix showed for each shell. The table itself is
//! in `recorded_outcomes.rs`.
use crate::shells::dialect::Dialect;
use crate::shells::recorded_outcomes::RULES;

/// What the validity matrix recorded for one diagnostic in one cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The snippet shows the bug and the fix removes it.
    Reproduces,
    /// Both scripts behave like the fix: the shell lacks the bug.
    Absent,
    /// Some other output.
    Differs,
    /// The shell rejects the snippet or the fix.
    Unparsable,
    /// The run exceeded its limit.
    Timeout,
    /// The port disagreed with the shell about the snippet or the fix.
    PortMiss,
}

/// One recorded cell: the diagnostic's code, the cell's dialect and version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// The diagnostic the spec claims.
    pub code: i64,
    /// The cell's shell.
    pub dialect: Dialect,
    /// The cell's version.
    pub version: &'static str,
    /// What the cell recorded.
    pub outcome: Outcome,
}

impl Dialect {
    /// Whether the shell does not have what the `SC30xx` code `code` is about. For `sh`, that is whatever
    /// POSIX does not have.
    #[must_use]
    pub fn lacks(self, code: i64) -> bool {
        match self {
            Self::Bash => false,
            // ksh93 refuses the whole script for `${a^}`.
            Self::Ksh => code == 3059,
            // Process substitution came with 1.34.
            Self::BusyboxSh => !matches!(
                code,
                3001 | 3010 | 3018..=3021 | 3023 | 3026 | 3057 | 3058 | 3060 | 3061
            ),
            // Its `${a[0]}` works on an array, and not on the plain variable of the recorded run.
            Self::Zsh if code == 3054 => false,
            Self::Osh if matches!(code, 3054 | 3055) => false,
            // `select` there fails at the end of its input, which was all that the recorded run gave it.
            Self::Bosh if code == 3008 => false,
            // It only quotes in another way than bash does.
            _ if code == 3050 => !RULES.iter().any(|rule| {
                rule.code == code
                    && rule.dialect == self
                    && matches!(rule.outcome, Outcome::Absent | Outcome::Differs)
            }),
            _ => applies_by(RULES, code, self),
        }
    }
}

/// Every code the recorded table drops for an added dialect, by dialect and code.
#[must_use]
pub fn dropped() -> Vec<(Dialect, i64)> {
    dropped_by(RULES)
}

fn dropped_by(rules: &[Rule]) -> Vec<(Dialect, i64)> {
    let mut pairs: Vec<(Dialect, i64)> = rules
        .iter()
        .map(|r| (r.dialect, r.code))
        .filter(|&(dialect, code)| !applies_by(rules, code, dialect))
        .collect();
    pairs.sort_unstable_by_key(|&(dialect, code)| (dialect.name(), code));
    pairs.dedup();
    pairs
}

pub(crate) fn applies_by(rules: &[Rule], code: i64, dialect: Dialect) -> bool {
    let mut absent = false;
    for rule in rules
        .iter()
        .filter(|r| r.code == code && r.dialect == dialect)
    {
        match rule.outcome {
            Outcome::Reproduces => return true,
            Outcome::Absent => absent = true,
            Outcome::Differs | Outcome::Unparsable | Outcome::Timeout | Outcome::PortMiss => {}
        }
    }
    !absent
}

#[cfg(test)]
mod tests {
    use super::Outcome;
    use super::Rule;
    use super::applies_by;
    use super::dropped;
    use super::dropped_by;
    use crate::shells::dialect::Dialect;

    const fn rule(code: i64, dialect: Dialect, version: &'static str, outcome: Outcome) -> Rule {
        Rule {
            code,
            dialect,
            version,
            outcome,
        }
    }

    #[test]
    fn a_code_with_no_row_for_the_dialect_applies() {
        let rules = [rule(2086, Dialect::Zsh, "5.9", Outcome::Absent)];
        assert!(applies_by(&rules, 2086, Dialect::Mksh));
        assert!(applies_by(&rules, 2164, Dialect::Zsh));
        assert!(applies_by(&[], 2086, Dialect::Zsh));
    }

    #[test]
    fn one_reproducing_version_keeps_the_code_despite_absent_ones() {
        let rules = [
            rule(2086, Dialect::Zsh, "5.8.1", Outcome::Absent),
            rule(2086, Dialect::Zsh, "5.9", Outcome::Reproduces),
            rule(2086, Dialect::Zsh, "5.9.1", Outcome::Absent),
        ];
        assert!(applies_by(&rules, 2086, Dialect::Zsh));
    }

    #[test]
    fn a_code_absent_in_every_version_is_dropped() {
        let rules = [
            rule(2086, Dialect::Zsh, "5.8.1", Outcome::Absent),
            rule(2086, Dialect::Zsh, "5.9", Outcome::Absent),
            rule(2086, Dialect::Zsh, "5.9.1", Outcome::Differs),
        ];
        assert!(!applies_by(&rules, 2086, Dialect::Zsh));
    }

    #[test]
    fn rows_without_a_verdict_carry_no_weight() {
        for outcome in [
            Outcome::Differs,
            Outcome::Unparsable,
            Outcome::Timeout,
            Outcome::PortMiss,
        ] {
            let rules = [rule(2086, Dialect::Osh, "0.38.0", outcome)];
            assert!(applies_by(&rules, 2086, Dialect::Osh), "{outcome:?}");
        }
    }

    #[test]
    fn dropped_lists_each_dialect_code_pair_once_when_no_version_reproduces() {
        let rules = [
            rule(2086, Dialect::Zsh, "5.8.1", Outcome::Absent),
            rule(2086, Dialect::Zsh, "5.9", Outcome::Absent),
            rule(2046, Dialect::Zsh, "5.9", Outcome::Absent),
            rule(2046, Dialect::Zsh, "5.8.1", Outcome::Reproduces),
            rule(2016, Dialect::Mksh, "R59c", Outcome::Absent),
            rule(2016, Dialect::Osh, "0.38.0", Outcome::Differs),
        ];
        assert_eq!(
            dropped_by(&rules),
            [(Dialect::Mksh, 2016), (Dialect::Zsh, 2086)]
        );
    }

    #[test]
    fn the_recorded_table_drops_sc2086_for_zsh() {
        assert!(dropped().contains(&(Dialect::Zsh, 2086)));
        assert!(!dropped().iter().any(|&(dialect, _)| !dialect.is_added()));
    }
}
