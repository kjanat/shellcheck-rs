//! Which codes an added dialect keeps, decided by what the validity matrix
//! recorded for it in `dialect_rules.rs`.

use crate::ast_lib::basename;
use crate::ast_lib::oversimplify;
use crate::ast_lib::script_shebang;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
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

/// The codes one script keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Every code of the floor dialect.
    Floor,
    /// The codes the matrix recorded for an added dialect under its default options.
    Measured(Dialect),
}

impl Policy {
    /// `Measured` for an added dialect whose script keeps the default options.
    #[must_use]
    pub fn of(dialect: Dialect, root: &Token) -> Self {
        if dialect.is_added() && keeps_default_options(dialect, root) {
            Self::Measured(dialect)
        } else {
            Self::Floor
        }
    }

    /// Whether to show a finding with `code`. The checks of the `SC30xx` codes ask the shell
    /// themselves. The options of zsh change what they are about, so with other options than the
    /// default ones nothing is known. SC3040 is about the name of an option, and no option adds one.
    pub(crate) fn shows(self, dialect: Dialect, code: i64) -> bool {
        match code {
            3040 => true,
            3001..=3099 => dialect != Dialect::Zsh || self != Self::Floor,
            _ => self.keeps(code),
        }
    }

    /// Whether the script keeps `code`.
    #[must_use]
    pub fn keeps(self, code: i64) -> bool {
        match self {
            Self::Floor => true,
            Self::Measured(dialect) => applies_by(RULES, code, dialect),
        }
    }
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

fn keeps_default_options(dialect: Dialect, root: &Token) -> bool {
    let mut keeps = !script_shebang(root).is_some_and(shebang_sets_options);
    root.visit_preorder(&mut |t| {
        let changes = match &*t.inner {
            InnerToken::T_SimpleCommand { .. } => sets_options(dialect, &oversimplify(t)),
            InnerToken::T_Assignment { var, .. } => {
                dialect == Dialect::Zsh
                    && matches!(
                        var.as_str(),
                        "options"
                            | "functions"
                            | "dis_functions"
                            | "aliases"
                            | "dis_aliases"
                            | "galiases"
                            | "dis_galiases"
                            | "saliases"
                            | "dis_saliases"
                    )
            }
            _ => false,
        };
        if changes {
            keeps = false;
        }
    });
    keeps
}

fn shebang_sets_options(shebang: &str) -> bool {
    let (first, rest) = shebang
        .trim_start()
        .split_once(char::is_whitespace)
        .unwrap_or_else(|| (shebang.trim(), ""));
    if basename(first) != "env" {
        return has_option_flag(&rest.split_whitespace().collect::<Vec<_>>());
    }
    env_shebang_sets_options(rest)
}

fn env_shebang_sets_options(mut rest: &str) -> bool {
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let split = rest
            .strip_prefix("-S")
            .or_else(|| rest.strip_prefix("--split-string="))
            .or_else(|| (word == "--split-string").then_some(tail));
        if let Some(payload) = split {
            return crate::script::env_split::split(payload)
                .is_none_or(|words| env_words_set_options(&words));
        }
        if !env_prefix_word(word) {
            return word.starts_with('-')
                || has_option_flag(&tail.split_whitespace().collect::<Vec<_>>());
        }
        rest = tail;
    }
    true
}

fn env_words_set_options(words: &[String]) -> bool {
    for (index, word) in words.iter().enumerate() {
        if !env_prefix_word(word) {
            // Unknown env options, including nested -S, cannot establish
            // the interpreter's default options without more evaluation.
            return word.is_empty()
                || word.starts_with('-')
                || has_option_flag(&words[index + 1..]);
        }
    }
    true
}

fn env_prefix_word(word: &str) -> bool {
    matches!(word, "-" | "--")
        || crate::ast_lib::ENV_FLAGS.contains(&word)
        || (!word.starts_with('-') && word.contains('='))
}

const PRECOMMAND_MODIFIERS: [&str; 6] = ["-", "builtin", "command", "exec", "nocorrect", "noglob"];

fn sets_options(dialect: Dialect, words: &[String]) -> bool {
    let start = words
        .iter()
        .take_while(|w| PRECOMMAND_MODIFIERS.contains(&w.as_str()))
        .count();
    match words[start..].split_first() {
        Some((name, _))
            if matches!(
                name.as_str(),
                "setopt" | "unsetopt" | "emulate" | "eval" | "." | "source" | "alias"
            ) =>
        {
            true
        }
        Some((name, args)) if name == "set" => has_option_flag(args),
        Some((name, args)) if dialect == Dialect::Zsh => autoloads(name, args),
        _ => false,
    }
}

fn autoloads(name: &str, args: &[String]) -> bool {
    if name == "autoload" {
        return true;
    }
    let mut function = name == "functions";
    if !function && !matches!(name, "typeset" | "declare" | "readonly") {
        return false;
    }
    let mut lower_u = false;
    let mut upper_u = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if matches!(arg.as_str(), "--" | "-" | "+") {
            return function && (lower_u || upper_u) && !args.as_slice().is_empty();
        }
        let enabled = arg.starts_with('-');
        if !enabled && !arg.starts_with('+') {
            return arg.starts_with("${VAR}") || (function && (lower_u || upper_u));
        }
        // An expansion in an option word can supply unknown flags.
        if arg.contains("${VAR}") {
            return true;
        }
        let mut flags = arg[1..].chars();
        while let Some(flag) = flags.next() {
            match flag {
                'f' => function = true,
                'u' => lower_u = enabled,
                'U' => upper_u = enabled,
                'x' if name == "functions" => {
                    if flags.as_str().is_empty()
                        && args.next().is_some_and(|value| value.contains("${VAR}"))
                    {
                        return true;
                    }
                    break;
                }
                'E' | 'F' | 'L' | 'R' | 'Z' | 'i' | 'p'
                    if name != "functions" && (flag != 'p' || name != "readonly") =>
                {
                    // zsh consumes the entire attached value, or a following
                    // word beginning with a digit, even with flags remaining.
                    if starts_with_digit(flags.as_str()) {
                        break;
                    }
                    if args
                        .as_slice()
                        .first()
                        .is_some_and(|value| starts_with_digit(value))
                    {
                        args.next();
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

fn starts_with_digit(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

/// Whether the arguments of `set`, or of the shell itself, change what a word means. `-euxv` and
/// `-o pipefail` do not.
fn has_option_flag<S: AsRef<str>>(args: &[S]) -> bool {
    let mut args = args
        .iter()
        .map(AsRef::as_ref)
        .take_while(|a| *a != "--" && *a != "-");
    while let Some(arg) = args.next() {
        let Some(letters) = arg.strip_prefix(['-', '+']).filter(|l| !l.is_empty()) else {
            continue;
        };
        if !letters.chars().all(|letter| "euxvo".contains(letter)) {
            return true;
        }
        let named = letters.ends_with('o').then(|| args.next());
        if letters.contains('o')
            && !matches!(
                named,
                Some(Some(
                    "errexit" | "nounset" | "xtrace" | "verbose" | "pipefail"
                ))
            )
        {
            return true;
        }
    }
    false
}

fn applies_by(rules: &[Rule], code: i64, dialect: Dialect) -> bool {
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
    use super::*;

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

    fn policy(dialect: Dialect, script: &str) -> Policy {
        let root = crate::script::parser::parse_script("-", script)
            .root
            .expect("script parses");
        Policy::of(dialect, &root)
    }

    #[test]
    fn the_recorded_table_drops_sc2086_for_zsh_and_keeps_it_for_bash() {
        assert!(!policy(Dialect::Zsh, "echo $x\n").keeps(2086));
        assert!(policy(Dialect::Zsh, "echo $x\n").keeps(2164));
        assert!(policy(Dialect::Bash, "echo $x\n").keeps(2086));
    }

    #[test]
    fn options_that_leave_the_words_alone_change_nothing() {
        for script in [
            "set -e\necho $x\n",
            "set -euo pipefail\necho $x\n",
            "set -o errexit -o nounset\necho $x\n",
            "#!/bin/zsh -e\necho $x\n",
        ] {
            let measured = Policy::Measured(Dialect::Zsh);
            assert_eq!(policy(Dialect::Zsh, script), measured, "{script:?}");
        }
        assert_eq!(policy(Dialect::Zsh, "set -eo\necho $x\n"), Policy::Floor);
    }

    #[test]
    fn a_script_that_changes_its_options_keeps_the_floor_codes() {
        for script in [
            "setopt SH_WORD_SPLIT\necho $x\n",
            "setopt shwordsplit; echo $x\n",
            "unsetopt NO_SH_WORD_SPLIT\necho $x\n",
            "emulate sh\necho $x\n",
            "set -o shwordsplit\necho $x\n",
            "set +o shwordsplit\necho $x\n",
            "set -y\necho $x\n",
            "set -ey\necho $x\n",
            "set +y\necho $x\n",
            "f() { setopt localoptions shwordsplit; echo $x; }\n",
            "builtin setopt SH_WORD_SPLIT\necho $x\n",
            "noglob builtin set -y\necho $x\n",
            "exec emulate sh\necho $x\n",
            "#!/bin/zsh -y\necho $x\n",
            "#!/bin/zsh -o shwordsplit\necho $x\n",
            "#!/bin/zsh --shwordsplit\necho $x\n",
            "#!/usr/bin/env -S zsh -y\necho $x\n",
            "#!/usr/bin/env -Szsh -y\necho $x\n",
            "#!/usr/bin/env -Szsh -o shwordsplit\necho $x\n",
            "#!/usr/bin/env -Szsh -S\necho $x\n",
            "#!/usr/bin/env zsh -S\necho $x\n",
            "#!/usr/bin/env -SLC_ALL=C zsh +y\necho $x\n",
            "#!/usr/bin/env --split-string=zsh -y\necho $x\n",
            "#!/usr/bin/env -S LC_ALL=C zsh +y\necho $x\n",
            "options[SH_WORD_SPLIT]=on\necho $x\n",
            "options[shwordsplit]=on\necho $x\n",
            "options[$name]=on\necho $x\n",
            "options=(shwordsplit on)\necho $x\n",
            "options+=(shwordsplit on)\necho $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Floor, "{script:?}");
            assert!(policy(Dialect::Zsh, script).keeps(2086), "{script:?}");
        }
    }

    #[test]
    fn setting_positional_parameters_keeps_the_measured_codes() {
        for script in [
            "set -- a b\necho $x\n",
            "set a b\necho $x\n",
            "set - a\necho $x\n",
            "set -- -e\necho $x\n",
            "echo setopt $x\n",
            "builtin echo setopt $x\n",
            "command printf '%s' set -e $x\n",
            "#!/bin/zsh\necho $x\n",
            "#!/bin/zsh -\necho $x\n",
            "#!/usr/bin/env zsh\necho $x\n",
            "#!/usr/bin/env -S zsh\necho $x\n",
            "#!/usr/bin/env -Szsh\necho $x\n",
            "#!/usr/bin/env -SLC_ALL=C zsh\necho $x\n",
            "#!/usr/bin/env -S LC_ALL=C zsh\necho $x\n",
            "echo \"${options[shwordsplit]}\"\necho $x\n",
            "echo 'options[shwordsplit]=on'\necho $x\n",
            "other_options[shwordsplit]=on\necho $x\n",
        ] {
            assert_eq!(
                policy(Dialect::Zsh, script),
                Policy::Measured(Dialect::Zsh),
                "{script:?}"
            );
        }
    }

    #[test]
    fn env_split_strings_decode_flags_or_conservatively_keep_the_floor() {
        for arguments in [
            "-S zsh '-y'",
            "-S zsh \"-y\"",
            "-Szsh -'y'",
            "--split-string=zsh '-y'",
            "--split-string zsh '-y'",
            r"-S zsh\_-y",
            "-S zsh ${FLAGS}",
            "-S zsh \"${FLAGS}\"",
            "-S zsh '-y",
            r"-S zsh \q",
            "-S zsh '-S'",
            "-S -u NAME zsh",
            "-S '-S zsh -y'",
            "-vS zsh '-y'",
        ] {
            let script = format!("#!/usr/bin/env {arguments}\necho $x\n");
            assert_eq!(
                policy(Dialect::Zsh, &script),
                Policy::Floor,
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn env_split_literals_and_terminators_do_not_create_flags() {
        for arguments in [
            "-S zsh # '-y'",
            r"-S zsh\c -y",
            "-S zsh '--' '-y'",
            "-S zsh '-'",
            "-S zsh ''",
            "-S LC_ALL='C' zsh",
            "-S zsh '${FLAGS}'",
            r"-S zsh '\_ -y'",
        ] {
            let script = format!("#!/usr/bin/env {arguments}\necho $x\n");
            assert_eq!(
                policy(Dialect::Zsh, &script),
                Policy::Measured(Dialect::Zsh),
                "{arguments:?}"
            );
        }
    }

    #[test]
    fn eval_may_change_options_in_the_current_shell() {
        for script in [
            "eval 'setopt SH_WORD_SPLIT'; echo $x\n",
            "builtin eval 'set -y'; echo $x\n",
            "noglob builtin eval \"$command\"; echo $x\n",
            "eval \"$command\"; echo $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Floor, "{script:?}");
        }
        for script in ["echo eval $x\n", "builtin printf '%s' eval $x\n"] {
            assert_eq!(
                policy(Dialect::Zsh, script),
                Policy::Measured(Dialect::Zsh),
                "{script:?}"
            );
        }
    }

    #[test]
    fn source_may_change_options_in_the_current_shell() {
        for script in [
            ". <(printf 'setopt SH_WORD_SPLIT\\n'); echo $x\n",
            "source \"$path\"; echo $x\n",
            "builtin source \"$path\"; echo $x\n",
            "noglob . \"$path\"; echo $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Floor, "{script:?}");
        }
        for script in ["echo source $x\n", "builtin printf '%s' . $x\n"] {
            assert_eq!(
                policy(Dialect::Zsh, script),
                Policy::Measured(Dialect::Zsh),
                "{script:?}"
            );
        }
    }

    #[test]
    fn aliases_may_change_options_in_the_current_shell() {
        for script in [
            "alias split='setopt SH_WORD_SPLIT'\nsplit\necho $x\n",
            "builtin alias split='set -y'\nsplit\necho $x\n",
            "noglob alias \"$definition\"\nsplit\necho $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Floor, "{script:?}");
        }
        for script in ["echo alias $x\n", "builtin printf '%s' alias $x\n"] {
            assert_eq!(
                policy(Dialect::Zsh, script),
                Policy::Measured(Dialect::Zsh),
                "{script:?}"
            );
        }
    }

    #[test]
    fn autoloads_may_change_zsh_options() {
        for command in [
            "autoload split",
            "builtin autoload -Uz split",
            "functions -u split",
            "functions -U split",
            "functions --u split",
            "functions -x4 -u split",
            "functions -x 4 -u split",
            "functions -ux4 split",
            "typeset -fu split",
            "typeset -f -U split",
            "typeset -u -f split",
            "typeset +f -u split",
            "declare -fu split",
            "readonly -fU split",
            "typeset --fu split",
            "functions -u -- split",
            "typeset \"$flags\" split",
            "functions -x $width split",
            "typeset -L 4 -fu split",
            "typeset -L4 -fu split",
            "typeset +L 4 -fu split",
            "declare -p 4 -fu split",
            "readonly -Z 4 -fU split",
            "typeset -Lfu split",
        ] {
            let script = format!("{command}; split; echo $x\n");
            assert_eq!(policy(Dialect::Zsh, &script), Policy::Floor, "{command}");
        }
        for command in [
            "functions",
            "functions -u",
            "functions +u split",
            "functions +U split",
            "functions -U +U split",
            "functions -- -u",
            "functions -x4 split",
            "functions -x 4 split",
            "functions split -u",
            "typeset -u value",
            "typeset value=$x",
            "typeset -u value=$x",
            "functions named${suffix}",
            "typeset -f split",
            "typeset +f split",
            "typeset -f -- -u",
            "typeset -f - -u",
            "typeset -f + -u",
            "echo autoload split",
            "typeset -L4fu split",
            "typeset -Lfu 4 split",
            "readonly -p 4 -fu split",
        ] {
            let script = format!("{command}; echo $x\n");
            assert_eq!(
                policy(Dialect::Zsh, &script),
                Policy::Measured(Dialect::Zsh),
                "{command}"
            );
        }
        assert_eq!(
            policy(Dialect::Yash, "typeset -fu split; echo $x\n"),
            Policy::Measured(Dialect::Yash)
        );
    }

    #[test]
    fn function_parameter_writes_may_change_zsh_options() {
        for script in [
            "functions[split]='setopt SH_WORD_SPLIT'; split; echo $x\n",
            "functions[$name]=$body; echo $x\n",
            "functions+=(split 'setopt SH_WORD_SPLIT'); echo $x\n",
            "dis_functions[split]='setopt SH_WORD_SPLIT'; enable -f split; split; echo $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Floor, "{script}");
        }
        for script in [
            "echo \"${functions[split]}\"; echo $x\n",
            "echo 'functions[split]=setopt'; echo $x\n",
            "other_functions[split]=body; echo $x\n",
        ] {
            assert_eq!(policy(Dialect::Zsh, script), Policy::Measured(Dialect::Zsh));
        }
        assert_eq!(
            policy(Dialect::Mksh, "functions[0]=body; echo $x\n"),
            Policy::Measured(Dialect::Mksh)
        );
    }

    #[test]
    fn alias_parameter_writes_may_change_zsh_options() {
        for name in [
            "aliases",
            "dis_aliases",
            "galiases",
            "dis_galiases",
            "saliases",
            "dis_saliases",
        ] {
            let script = format!("{name}[split]='setopt SH_WORD_SPLIT'\nsplit\necho $x\n");
            assert_eq!(policy(Dialect::Zsh, &script), Policy::Floor, "{name}");
            let read = format!("echo \"${{{name}[split]}}\"\necho $x\n");
            assert_eq!(policy(Dialect::Zsh, &read), Policy::Measured(Dialect::Zsh));
            assert_eq!(
                policy(Dialect::Mksh, &script),
                Policy::Measured(Dialect::Mksh)
            );
        }
    }

    #[test]
    fn options_is_an_ordinary_variable_in_other_added_dialects() {
        assert_eq!(
            policy(Dialect::Mksh, "options[0]=on\necho $x\n"),
            Policy::Measured(Dialect::Mksh)
        );
    }
}
