//! The shell that a script is for, by its directive, its first line or its file name.
use crate::interface::Shell;
use crate::regex_lib::mk_regex;
use crate::script::literals::basename;
use crate::script::tree::Annotation;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

// context construction

/// `determineShell`: derive the shell from the shebang / shell override, else
/// the fallback, else Bash.
#[must_use]
pub fn determine_shell(fallback: Option<Shell>, root: &Token) -> Shell {
    determine_dialect(fallback, root).floor()
}

/// `determineShell` over every [`Dialect`]: the `shell=` directive or shebang
/// names one, else the fallback, else Bash.
#[must_use]
pub fn determine_dialect(fallback: Option<Shell>, root: &Token) -> Dialect {
    named_dialect(root)
        .or_else(|| fallback.map(Dialect::from))
        .unwrap_or(Dialect::Bash)
}

/// The dialect the script's first `shell=` directive, else its shebang, names.
#[must_use]
pub fn named_dialect(root: &Token) -> Option<Dialect> {
    Dialect::from_name(&get_candidate(root))
}

/// The shell that the script's first `shell=` directive, else its shebang, names. Empty where
/// neither names one.
#[must_use]
pub fn get_candidate(mut t: &Token) -> String {
    loop {
        t = match &*t.inner {
            InnerToken::T_Script { shebang, .. } => return from_shebang(shebang),
            InnerToken::T_Annotation { annotations, token } => {
                for a in annotations {
                    if let Annotation::ShellOverride(s) = a {
                        return s.clone();
                    }
                }
                token
            }
            _ => return String::new(),
        };
    }
}

fn from_shebang(shebang: &Token) -> String {
    if let InnerToken::T_Literal(s) = &*shebang.inner {
        executable_from_shebang(s)
    } else {
        String::new()
    }
}

/// `executableFromShebang`: extract the interpreter name from a shebang string.
pub fn executable_from_shebang(sb: &str) -> String {
    use std::sync::OnceLock;
    static ENV_RE: OnceLock<regex::Regex> = OnceLock::new();
    if let Some((first, rest)) = sb.trim_start().split_once(char::is_whitespace)
        && basename(first) == "env"
        && let Some(executable) = from_split_env(rest)
    {
        return executable;
    }
    // `re = mkRegex "/env +(-S|--split-string=?)? *(.*)"`, unanchored and
    // applied to the whole string, so it is the *path* `/env` that selects the
    // env form -- not the word `env` appearing anywhere. `#!n\tenv bash` is an
    // interpreter called `n`, not bash.
    let env_re = ENV_RE.get_or_init(|| mk_regex(r"/env +(-S|--split-string=?)? *(.*)"));
    if let Some(caps) = env_re.captures(sb) {
        let rest = caps.get(2).map_or("", |m| m.as_str());
        let args: Vec<&str> = rest.split_whitespace().collect();
        return from_env_args(&args);
    }
    let words: Vec<&str> = sb.split_whitespace().collect();
    match words.as_slice() {
        [] => String::new(),
        [x] => basename(x),
        [first, second, ..] if basename(first) == "busybox" => match basename(second).as_str() {
            "sh" => "busybox sh".to_string(),
            "ash" => "busybox ash".to_string(),
            other => other.to_string(),
        },
        // `(first:args) | basename first == "env" -> fromEnvArgs args`: only
        // the leading word counts, and only once the regex above has declined.
        [first, args @ ..] if basename(first) == "env" => from_env_args(args),
        [first, ..] => basename(first),
    }
}

/// Decode an explicit split-string payload before selecting its interpreter.
/// Other env invocations retain the upstream interpretation below.
fn from_split_env(mut rest: &str) -> Option<String> {
    loop {
        rest = rest.trim_start();
        let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        // `-S` can end a group of flags, as in `-iS`.
        let flags = rest
            .strip_prefix('-')
            .map(|flags| flags.trim_start_matches(['i', 'v', '0']));
        let payload = flags
            .and_then(|flags| flags.strip_prefix('S'))
            .or_else(|| rest.strip_prefix("--split-string="))
            .or_else(|| (word == "--split-string").then_some(tail));
        if let Some(payload) = payload {
            let words = crate::script::env_split::split_prefix(payload);
            if let Some(program) = program_of_env(&words) {
                return Some(basename(program)).filter(|name| !name.is_empty());
            }
            // The program comes from a variable, so its name is unknown. Otherwise `env` starts no
            // shell: the text is as upstream reads it, and no name of an interpreter.
            return crate::script::env_split::stops_at_an_expansion(payload).then(String::new);
        }
        if !ENV_FLAGS.contains(&word) {
            return None;
        }
        rest = tail;
    }
}

/// The options of `env` that only change how it runs the program.
pub(crate) const ENV_FLAGS: [&str; 4] = ["-i", "--ignore-environment", "-v", "--debug"];

/// The program that `env` runs for these words: the first one that is no option, no operand of one
/// and no `VAR=val`. ShellCheck takes the `X` in `env -S -u X bash` for it.
fn program_of_env(words: &[String]) -> Option<&str> {
    let mut words = words.iter().map(String::as_str).peekable();
    while let Some(option) = words.next_if(|word| word.starts_with('-')) {
        // The operand can also follow in the same word, as in `-uX` and `--unset=X`.
        let takes_the_next_word = matches!(option, "--unset" | "--chdir" | "--argv0")
            || (!option.starts_with("--")
                && option.find(['u', 'C', 'a']) == Some(option.len() - 1));
        if takes_the_next_word {
            words.next();
        }
    }
    words.find(|word| !word.contains('='))
}

/// `fromEnvArgs args = fromMaybe "" $ find (notElem '=') $ skipFlags args`.
///
/// Drop the leading flags, then take the first argument that is not a `VAR=val`
/// assignment. The word is returned as written -- upstream applies no
/// `basename` here, so `env /bin/bash` yields `/bin/bash` and is unrecognized.
fn from_env_args(args: &[&str]) -> String {
    args.iter()
        .skip_while(|a| a.starts_with('-'))
        .find(|a| !a.contains('='))
        .map_or_else(String::new, |a| (*a).to_string())
}

/// The `#!` line of the script. The shell doesn't read the one of a sourced file.
pub(crate) fn script_shebang(mut root: &Token) -> Option<&str> {
    loop {
        root = match &*root.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Script { shebang, .. } => {
                return match &*shebang.inner {
                    InnerToken::T_Literal(line) => Some(line),
                    _ => None,
                };
            }
            _ => return None,
        };
    }
}

/// `shellFromAnnotations`: the shell the first `shell=` directive names,
/// else the one the shebang's executable names. A dialect the port adds
/// resolves to its upstream floor.
#[must_use]
pub fn shell_from_annotations(annotations: &[Annotation], executable: &str) -> Option<Shell> {
    dialect_from_annotations(annotations, executable).map(Dialect::floor)
}

/// [`shell_from_annotations`], with the dialect itself for one that the port adds.
pub(crate) fn dialect_from_annotations(
    annotations: &[Annotation],
    executable: &str,
) -> Option<Dialect> {
    let name = annotations
        .iter()
        .find_map(|a| match a {
            Annotation::ShellOverride(s) => Some(s.as_str()),
            _ => None,
        })
        .unwrap_or(executable);
    Dialect::from_name(name)
}

/// `shellFromFilename`: infer a fallback shell from the file extension.
#[must_use]
pub fn shell_from_filename(filename: &str) -> Option<Shell> {
    let shell_extensions = [
        (".ksh", Shell::Ksh),
        (".bash", Shell::Bash),
        (".bats", Shell::Bash),
        (".dash", Shell::Dash),
        (".envrc", Shell::Bash),
        // The `.sh` is too generic to determine the shell:
        // We fallback to Bash in this case and emit SC2148 if there is no shebang
    ];
    shell_extensions
        .into_iter()
        .find(|(ext, _)| filename.ends_with(ext))
        .map(|(_, sh)| sh)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::determine_shell;
    use super::executable_from_shebang;
    use crate::interface::Shell;
    use crate::shells::dialect::Dialect;

    fn determine_shell_test_with(fallback: Option<Shell>, script: &str) -> Shell {
        let root = crate::script::parser::parse_script("script", script)
            .root
            .expect("test script parses");
        determine_shell(fallback, &root)
    }

    fn determine_shell_test(script: &str) -> Shell {
        determine_shell_test_with(None, script)
    }

    // Make sure all shells in supportedShellDialects resolve with shellForExecutable
    #[test]
    fn prop_supportedShellsResolve() {
        assert!(
            ["sh", "bash", "dash", "ksh", "busybox"]
                .iter()
                .all(|name| Dialect::from_name(name).is_some_and(|dialect| !dialect.is_added()))
        );
    }

    #[test]
    fn prop_determineShell0() {
        assert_eq!(determine_shell_test("#!/bin/sh"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell1() {
        assert_eq!(determine_shell_test("#!/usr/bin/env ksh"), Shell::Ksh);
    }

    #[test]
    fn prop_determineShell2() {
        assert_eq!(determine_shell_test(""), Shell::Bash);
    }

    #[test]
    fn prop_determineShell3() {
        assert_eq!(determine_shell_test("#!/bin/sh -e"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell4() {
        assert_eq!(
            determine_shell_test("#!/bin/ksh\n#shellcheck shell=sh\nfoo"),
            Shell::Sh
        );
    }

    #[test]
    fn prop_determineShell5() {
        assert_eq!(determine_shell_test("#shellcheck shell=sh\nfoo"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell6() {
        assert_eq!(determine_shell_test("#! /bin/sh"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell7() {
        assert_eq!(determine_shell_test("#! /bin/ash"), Shell::Dash);
    }

    #[test]
    fn prop_determineShell8() {
        assert_eq!(
            determine_shell_test_with(Some(Shell::Ksh), "#!/bin/sh"),
            Shell::Sh
        );
    }

    #[test]
    fn prop_determineShell9() {
        assert_eq!(determine_shell_test("#!/bin/env -S dash -x"), Shell::Dash);
    }

    #[test]
    fn prop_determineShell10() {
        assert_eq!(
            determine_shell_test("#!/bin/env --split-string= dash -x"),
            Shell::Dash
        );
    }

    #[test]
    fn prop_determineShell11() {
        assert_eq!(determine_shell_test("#!/bin/busybox sh"), Shell::BusyboxSh);
    }

    #[test]
    fn prop_determineShell12() {
        assert_eq!(determine_shell_test("#!/bin/busybox ash"), Shell::BusyboxSh);
    }

    fn determine_dialect_test_with(fallback: Option<Shell>, script: &str) -> Dialect {
        let root = crate::script::parser::parse_script("script", script)
            .root
            .expect("test script parses");
        crate::script::which_shell::determine_dialect(fallback, &root)
    }

    #[test]
    fn determine_dialect_names_an_added_dialect_and_determine_shell_its_floor() {
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/zsh"),
            Dialect::Zsh
        );
        assert_eq!(determine_shell_test("#!/bin/zsh"), Shell::Bash);
        assert_eq!(
            determine_dialect_test_with(None, "#shellcheck shell=mksh\nfoo"),
            Dialect::Mksh
        );
        assert_eq!(
            determine_shell_test("#shellcheck shell=mksh\nfoo"),
            Shell::Ksh
        );
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/zsh\n#shellcheck shell=yash\nfoo"),
            Dialect::Yash
        );
        assert_eq!(determine_dialect_test_with(None, "#!/bin/sh"), Dialect::Sh);
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/oksh"),
            Dialect::Oksh
        );
        assert_eq!(
            determine_dialect_test_with(Some(Shell::Ksh), ""),
            Dialect::Ksh
        );
        assert_eq!(determine_dialect_test_with(None, ""), Dialect::Bash);
    }

    #[test]
    fn a_quoted_env_interpreter_sets_the_parser_and_analyzer_dialect() {
        for (interpreter, dialect) in [("'zsh'", Dialect::Zsh), ("\"dash\"", Dialect::Dash)] {
            let script = format!("#!/usr/bin/env -S {interpreter}\necho hi\n");
            let parsed = crate::script::parser::parse_script("script", &script);
            assert!(
                parsed.notes.iter().all(|note| note.code != 1008),
                "{script}"
            );
            let root = parsed.root.expect("quoted interpreter script parses");
            assert_eq!(
                crate::script::which_shell::named_dialect(&root),
                Some(dialect),
                "{script}"
            );
            assert_eq!(
                crate::script::which_shell::determine_shell(None, &root),
                dialect.floor()
            );
        }
    }

    #[test]
    fn prop_executableFromShebang1() {
        assert_eq!(executable_from_shebang("/bin/sh"), "sh");
    }

    #[test]
    fn prop_executableFromShebang2() {
        assert_eq!(executable_from_shebang("/bin/bash"), "bash");
    }

    #[test]
    fn prop_executableFromShebang3() {
        assert_eq!(executable_from_shebang("/usr/bin/env ksh"), "ksh");
    }

    #[test]
    fn prop_executableFromShebang4() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env -S foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang5() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string=bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang6() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string=foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang7() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang8() {
        assert_eq!(
            executable_from_shebang("/usr/bin/env --split-string foo=bar bash -x"),
            "bash"
        );
    }

    #[test]
    fn prop_executableFromShebang9() {
        assert_eq!(executable_from_shebang("/usr/bin/env foo=bar dash"), "dash");
    }

    #[test]
    fn prop_executableFromShebang10() {
        assert_eq!(executable_from_shebang("/bin/busybox sh"), "busybox sh");
    }

    #[test]
    fn prop_executableFromShebang11() {
        assert_eq!(executable_from_shebang("/bin/busybox ash"), "busybox ash");
    }

    #[test]
    fn env_split_decodes_a_quoted_interpreter() {
        for shebang in [
            "/usr/bin/env -S 'zsh' -y",
            "/usr/bin/env -S \"zsh\"",
            "/usr/bin/env -Sz'sh'",
            "/usr/bin/env --split-string='zsh' -y",
            "/usr/bin/env --split-string 'zsh' -y",
            "env -S LC_ALL=C 'zsh'",
            "/usr/bin/env -v -S 'zsh'",
            "/usr/bin/env -S 'zsh' ${FLAGS}",
            "/usr/bin/env -S zsh\\_-y",
            "/usr/bin/env -S '/bin/zsh' -y",
        ] {
            assert_eq!(executable_from_shebang(shebang), "zsh", "{shebang}");
        }
    }

    /// GNU `env` runs the shell for each of these. `-a` is from version 9.5, the rest was run with
    /// 9.4.
    #[test]
    fn an_operand_of_an_env_option_is_not_the_program() {
        for options in [
            "-S -u X",
            "-S -uX",
            "-S -iu X",
            "-S -C /",
            "-S --unset X",
            "-S --unset=X",
            "-S --chdir /",
            "-S -a ''",
            "-S -u X -i A=''",
            "-iS -u X",
            "-vS",
        ] {
            let shebang = |program| format!("/usr/bin/env {options} {program}");
            assert_eq!(
                executable_from_shebang(&shebang("bash")),
                "bash",
                "{options}"
            );
            assert_eq!(
                executable_from_shebang(&shebang("${SHELL}")),
                "",
                "{options}"
            );
        }
        // The operand is unknown, and so is where it ends.
        assert_eq!(executable_from_shebang("/usr/bin/env -S -u ${X} bash"), "");
        // `env` refuses the open quote.
        assert_eq!(
            executable_from_shebang("/usr/bin/env -S ${SHELL} \""),
            "${SHELL}"
        );
    }

    #[test]
    fn env_interpreter_decoding_requires_split_syntax_and_complete_words() {
        assert_eq!(executable_from_shebang("/usr/bin/env 'zsh'"), "'zsh'");
        // `env` starts no shell for these: it stops at the quote, looks for a program
        // without a name, or runs nothing. The text is no name of a shell, so SC1008 follows.
        for (shebang, text) in [
            ("/usr/bin/env -S 'zsh", "'zsh"),
            ("/usr/bin/env -S $SHELL", "$SHELL"),
            ("/usr/bin/env -S '' ${SHELL}", "''"),
            ("/usr/bin/env -S # zsh", "#"),
            ("/usr/bin/env -S '' zsh", "''"),
            ("/usr/bin/env -S'", "'"),
        ] {
            assert_eq!(executable_from_shebang(shebang), text, "{shebang}");
        }
        assert_eq!(executable_from_shebang("/usr/bin/env -S"), "");
        // `env` runs these with the value of the variable, and nothing here knows it.
        for shebang in [
            "/usr/bin/env -S z${SHELL}",
            "/usr/bin/env -S ${SHELL} -e",
            "/usr/bin/env -S -i ${B}/bash",
            "/usr/bin/env -S A=1 ${SHELL}",
        ] {
            assert!(executable_from_shebang(shebang).is_empty(), "{shebang}");
        }
    }

    // It is the path `/env` that makes a shebang an env shebang. A word `env`
    // that is not the interpreter (here the argument of an interpreter called
    // `n`) must not be mistaken for one, or the script looks like bash and the
    // unrecognized-shebang warning never fires.
    #[test]
    fn executable_from_shebang_only_treats_leading_env_as_env() {
        assert_eq!(executable_from_shebang("n\tenv bash"), "n");
        assert_eq!(executable_from_shebang("/usr/bin/foo env bash"), "foo");
        assert_eq!(executable_from_shebang("env bash"), "bash");
        assert_eq!(executable_from_shebang("env"), "env");
        assert_eq!(executable_from_shebang(""), "");
    }
}
