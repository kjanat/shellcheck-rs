//! Which shell reads a script, and the dialects that the port has and the oracle lacks.

use super::CARRIAGE_RETURN;
use super::carriage_returns::carriage_return_at;
use super::lines::Lines;
use super::oracle_on_a_twin;
use crate::CommentKey;
use crate::oracle::Oracle;
use crate::recent::Recent;
use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::facts::context::Parameters;
use rshellcheck_core::script::which_shell::shell_from_filename;
use std::rc::Rc;

/// The codes upstream emits for an unknown interpreter: SC1071 for a shell on
/// its refusal list, SC1008 for any other shebang, SC1103 for a `shell=`
/// directive.
pub const UNKNOWN_INTERPRETER_CODES: [i64; 3] = [1071, 1008, 1103];

/// The shell the parser assumes before it reads the script: the one `--shell`
/// names, else the one the file name's extension implies, as
/// `checker::check_script_as` decides it for the port's own run.
pub fn shell_hint(filename: &str, shell: Option<&str>) -> Option<Shell> {
    shell
        .and_then(rshellcheck_core::Dialect::from_name)
        .map(Dialect::floor)
        .or_else(|| shell_from_filename(filename))
}

pub fn parsed_root(script: &str, filename: &str) -> Option<rshellcheck_core::script::tree::Token> {
    let hint = shell_from_filename(filename);
    rshellcheck_core::script::parser::parse_script_with(filename, script, false, hint)
        .root
        .or_else(|| {
            let first = script.lines().next()?;
            rshellcheck_core::script::parser::parse_script_with(
                filename,
                &format!("{first}\n"),
                false,
                hint,
            )
            .root
        })
}

/// The lines of a script up to its shebang, which can stand below comments and blank lines. The
/// first line where the script has no shebang.
fn up_to_the_shebang(script: &str, filename: &str) -> Option<String> {
    use rshellcheck_core::script::tree::InnerToken;
    let hint = shell_from_filename(filename);
    let end_of_shebang = |text: &str| {
        let parsed =
            rshellcheck_core::script::parser::parse_script_with(filename, text, false, hint);
        let mut shebang_id = None;
        parsed.root?.visit_preorder(&mut |token| {
            if let InnerToken::T_Script { shebang, .. } = &*token.inner {
                shebang_id = Some(shebang.id());
            }
        });
        let (_, end) = parsed.positions.get(&shebang_id?)?;
        usize::try_from(end.line).ok()
    };
    let first = script.lines().next()?;
    // The first line of a script that does not parse is enough, as in `parsed_root`.
    let lines = end_of_shebang(script).or_else(|| end_of_shebang(&format!("{first}\n")))?;
    let lines: Vec<_> = script.lines().take(lines).collect();
    Some(format!("{}\n", lines.join("\n")))
}

fn upstream_refuses_body(root: &rshellcheck_core::script::tree::Token) -> bool {
    use rshellcheck_core::script::tree::Annotation;
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_Annotation { annotations, token } = &*root.inner else {
        return false;
    };
    if annotations
        .iter()
        .any(|a| matches!(a, Annotation::ShellOverride(_)))
    {
        return false;
    }
    let InnerToken::T_Script { shebang, .. } = &*token.inner else {
        return false;
    };
    let InnerToken::T_Literal(sb) = &*shebang.inner else {
        return false;
    };
    rshellcheck_core::script::parser::is_valid_shell(
        &rshellcheck_core::script::which_shell::executable_from_shebang(sb),
    ) == Some(false)
}

pub fn added_dialect(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    if shell.is_some() {
        return None;
    }
    let root = parsed_root(script, filename)?;
    let dialect =
        rshellcheck_core::script::which_shell::named_dialect(&root).filter(|d| d.is_added())?;
    let flagged: Vec<_> = oracle
        .iter()
        .filter(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
        .collect();
    if flagged.len() > 1
        || port
            .iter()
            .any(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
    {
        return None;
    }
    // Upstream checks the body where it takes another word of the shebang for the shell.
    let refused = upstream_refuses_body(&root) && !flagged.iter().any(|flag| flag.code == 1008);
    let consistent = flagged.first().is_none_or(|flag| match flag.code {
        1071 => refused && (flag.line, flag.column) == (1, 1),
        1008 => !refused && (flag.line, flag.column) == (1, 1),
        _ => !refused,
    });
    if !consistent {
        return None;
    }
    let floor_name = Dialect::from(dialect.floor()).name();
    let floor = oracle_on_a_twin(runner?, script, filename, Some(floor_name))?;
    // The oracle gives SC1103 for the floor too, and the others for the script up to the shebang.
    if let Some(flag) = flagged.first() {
        let is_given = if flag.code == 1103 {
            floor.contains(flag)
        } else {
            let shebang = up_to_the_shebang(script, filename)?;
            oracle_on_a_twin(runner?, &shebang, filename, None)?.contains(flag)
        };
        if !is_given {
            return None;
        }
    }
    // Upstream still checks the shebang of a body it refuses, and the comments before the
    // first command. It must find there what it finds for the floor, and nothing else.
    let header = 1 + script
        .lines()
        .skip(1)
        .take_while(|line| line.trim_start().is_empty() || line.trim_start().starts_with('#'))
        .count();
    let is_in_header = |k: &CommentKey| usize::try_from(k.line).is_ok_and(|line| line <= header);
    // It also reports the carriage returns there where the script disables SC1017.
    let is_silenced = |k: &CommentKey| is_a_silenced_carriage_return(script, &root, k);
    let given = oracle
        .iter()
        .filter(|k| !flagged.contains(k) && !is_silenced(k));
    let expected = floor.iter().filter(|k| is_in_header(k) && !is_silenced(k));
    if refused && !given.eq(expected) {
        return None;
    }
    let policy = rshellcheck_core::report::codes_per_shell::Policy::of(dialect, &root);
    Some(
        floor
            .into_iter()
            .filter(|k| k.code != 1103 && policy.includes(k.code))
            .collect(),
    )
}

/// The oracle's findings for the shell that the port reads in a shebang with `env -S`, where only the
/// oracle calls it unrecognized. The evidence is that it does so for the shebang alone, and that the
/// port takes the words behind `env` for a shell that both tools know, or for a variable.
pub fn env_split_shebang(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_unrecognized = |k: &&CommentKey| k.code == 1008 && (k.line, k.column) == (1, 1);
    let flag = oracle.iter().find(is_unrecognized)?;
    if shell.is_some() || port.iter().any(|k| k.code == flag.code) {
        return None;
    }
    let header = up_to_the_shebang(script, filename)?;
    let shebang = header.lines().last()?.trim_start().strip_prefix("#!")?;
    let (program, _) = shebang.trim_start().split_once(char::is_whitespace)?;
    let name = rshellcheck_core::script::which_shell::executable_from_shebang(shebang);
    let is_a_shell = rshellcheck_core::script::parser::is_valid_shell(&name) == Some(true);
    if program.rsplit('/').next() != Some("env") || !(is_a_shell || name.is_empty()) {
        return None;
    }
    if !oracle_on_a_twin(runner?, &header, filename, None)?.contains(flag) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    oracle_on_a_twin(runner?, script, filename, Some(floor))
}

/// Whether a directive for the whole script disables this code, also in the oracle's parse error.
pub fn is_disabled(code: i64, root: &rshellcheck_core::script::tree::Token) -> bool {
    rshellcheck_core::script::ignored_codes::is_annotation_ignoring_code(code, root)
}

/// Whether a finding is the SC1017 of a carriage return in a script that disables SC1017. The oracle
/// gives those above the directive unless the whole script parses.
pub fn is_a_silenced_carriage_return(
    script: &str,
    root: &rshellcheck_core::script::tree::Token,
    k: &CommentKey,
) -> bool {
    let lines = Lines::of(script);
    *k == carriage_return_at((k.line, k.column))
        && is_disabled(CARRIAGE_RETURN, root)
        && lines
            .byte_at(k.line, k.column)
            .is_some_and(|at| script[at..].starts_with('\r'))
}

/// The dialect that the port reads a script as, also where it stops in it.
pub fn port_dialect(script: &str, filename: &str, shell: Option<&str>) -> Dialect {
    let spec = rshellcheck_core::script::parser::ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_hint: shell_from_filename(filename),
        ..rshellcheck_core::script::parser::ParseSpec::default()
    };
    rshellcheck_core::script::parser::parse_script_as(
        &spec,
        shell.and_then(rshellcheck_core::Dialect::from_name),
    )
    .dialect
}

pub fn port_parameters(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Rc<Parameters>> {
    // One can take megabytes.
    thread_local! {
        static LATEST: Recent<Rc<Parameters>, 4> = const { Recent::new() };
    }
    let read = || {
        let dialect = shell.and_then(rshellcheck_core::Dialect::from_name);
        let parsed = rshellcheck_core::script::parser::parse_script_with(
            filename,
            script,
            shell.is_some(),
            shell_hint(filename, shell),
        );
        Some(Rc::new(
            rshellcheck_core::facts::context::make_parameters_as(
                parsed.root?,
                parsed.positions,
                dialect,
                shell_from_filename(filename),
                None,
            ),
        ))
    };
    LATEST.with(|latest| latest.answer(script, filename, shell, read))
}

/// Whether the rules of the dialect that a script names keep a code of the floor.
pub fn named_dialect_includes(script: &str, filename: &str, code: i64) -> bool {
    parsed_root(script, filename).is_none_or(|root| {
        rshellcheck_core::script::which_shell::named_dialect(&root).is_none_or(|dialect| {
            rshellcheck_core::report::codes_per_shell::Policy::of(dialect, &root).includes(code)
        })
    })
}

/// The interpreter to ask about a script: the one for the shell that the port checks it as, so
/// that `--shell`, a `shell=` directive, the shebang and the extension count as they do there.
/// `None` for a dialect beyond upstream's, whose shell this harness does not ask, for a shell that
/// the port does not know, and for a script that the port can't parse.
pub fn interpreter(script: &str, filename: &str, shell: Option<&str>) -> Option<&'static str> {
    let parameters = port_parameters(script, filename, shell)?;
    if parameters.dialect.is_added() || names_an_unknown_shell(script, filename, shell) {
        return None;
    }
    Some(match parameters.shell {
        Shell::Bash => "bash",
        Shell::Sh | Shell::Dash => "dash",
        Shell::Ksh => "ksh",
        Shell::BusyboxSh => "busybox",
    })
}

/// The shell that reads a script as its own. For zsh the oracle's answer is that for bash.
pub fn reader_of(script: &str, filename: &str, shell: Option<&str>) -> Option<&'static str> {
    if port_dialect(script, filename, shell) == Dialect::Zsh {
        return Some("zsh");
    }
    interpreter(script, filename, shell)
}

/// Whether the script names a shell that the port does not know. Both tools read it as bash then,
/// and what bash does is no evidence for that shell.
pub fn names_an_unknown_shell(script: &str, filename: &str, shell: Option<&str>) -> bool {
    if let Some(name) = shell {
        return rshellcheck_core::Dialect::from_name(name).is_none();
    }
    parsed_root(script, filename).is_some_and(|root| {
        let name = rshellcheck_core::script::which_shell::get_candidate(&root);
        !name.is_empty() && Dialect::from_name(&name).is_none()
    })
}

/// Does `interpreter` consider `script` syntactically valid? `-n` reads and
/// parses without running anything.
///
/// `None` means no answer is available — the interpreter is not installed, or
/// could not be run — which callers must treat as "not sanctioned".
pub fn shell_accepts(script: &str, interpreter: &str) -> Option<bool> {
    crate::shells::shell_parses(interpreter, arguments_to_parse(interpreter), script)
}

pub fn arguments_to_parse(interpreter: &str) -> &'static [&'static str] {
    if interpreter == "busybox" {
        &["sh", "-n"]
    } else {
        &["-n"]
    }
}

/// Whether `interpreter` runs a script and ends with 0. `None` as in [`shell_accepts`].
pub fn runs_in(interpreter: &str, script: &str) -> Option<bool> {
    let args: &[&str] = if interpreter == "busybox" {
        &["sh"]
    } else {
        &[]
    };
    crate::shells::shell_parses(interpreter, args, script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::codes;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::CLEANUP_TRAP;
    use crate::deviations::testing::STABLE_TRAP;
    use crate::deviations::testing::both;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctions_with_answers;
    use crate::deviations::testing::sc2064;

    /// The floor of an added dialect is the oracle's answer, and so is the refusal of its shebang
    /// alone. A run that failed gives neither.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_gives_no_floor_for_an_added_dialect() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let sanctions = |floor_fails, shebang_fails| {
            let answers: [(&str, &[CommentKey], bool); 2] =
                [("echo", &port, floor_fails), ("", &oracle, shebang_fails)];
            sanctions_with_answers("probe-floor", (script, "-", None), &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false, false), ["added-dialect"]);
        assert_eq!(sanctions(true, false), [""; 0]);
        assert_eq!(sanctions(false, true), [""; 0]);
    }

    #[test]
    fn interpreter_path_extension_does_not_hide_other_differences() {
        let script = "#!/usr/bni/env bash\necho ok";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9001).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", Some("bash"), &port, &oracle, None)),
            ["interpreter-path-typo"]
        );
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(sanctioned(script, "-", Some("bash"), &unrelated, &oracle, None).is_empty());
        let mut shifted = port;
        for k in &mut shifted {
            if k.code == 9001 {
                k.line += 1;
            }
        }
        assert!(sanctioned(script, "-", Some("bash"), &shifted, &oracle, None).is_empty());
    }

    fn unsupported(code: i64, message: &str) -> CommentKey {
        CommentKey {
            message: message.to_string(),
            ..key(code)
        }
    }

    const SC1071: &str = "ShellCheck only supports sh/bash/dash/ksh/'busybox sh' scripts. Sorry!";

    #[test]
    fn a_zsh_shebang_the_oracle_refuses_is_checked_as_bash() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        assert!(sanctioned(script, "-", None, &port, &oracle, None).is_empty());
        assert!(sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_twin_of_a_zsh_script_is_checked_as_bash_too() {
        let script = "#!/bin/zsh\ncat <<'a'b\nx\nab\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 2154), "{port:?}");
        let oracle = [unsupported(1071, SC1071)];
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)));
        assert_eq!(
            classes(&port),
            ["added-dialect", "upstream-false-parse-error"]
        );
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&unrelated), [""; 0]);
        let mut shifted = port;
        shifted[0].column += 1;
        assert_eq!(classes(&shifted), [""; 0]);
    }

    #[test]
    fn a_code_the_matrix_drops_for_zsh_is_sanctioned_against_the_bash_floor() {
        let script = "#!/bin/zsh\nx=\"a b\"; echo $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(port, Vec::<CommentKey>::new());
        let bash = "#!/bin/bash\nx=\"a b\"; echo $x\n";
        let bash_port = crate::port_keys(bash, "-", None).expect("port");
        assert!(bash_port.iter().any(|k| k.code == 2086), "{bash_port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(
            oracle.iter().any(|k| k.code == 1071 && k.message == SC1071),
            "{oracle:?}"
        );
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
        let floor = crate::oracle_keys(&comments);
        assert!(floor.iter().any(|k| k.code == 2086), "{floor:?}");
        let mut extra = port;
        extra.push(key(9999));
        assert!(sanctioned(script, "-", None, &extra, &oracle, Some(&runner)).is_empty());
        let (comments, _) = runner.check_one(bash, None).expect("oracle runs");
        let bash_oracle = crate::oracle_keys(&comments);
        assert_eq!(bash_oracle, bash_port);
        let without: Vec<_> = bash_port
            .iter()
            .filter(|k| k.code != 2086)
            .cloned()
            .collect();
        assert!(sanctioned(bash, "-", None, &without, &bash_oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn a_mksh_directive_the_oracle_rejects_is_checked_as_ksh() {
        let script = "# shellcheck shell=mksh\n[[ -n $1 ]]\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().all(|k| k.code != 1103), "{port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert!(oracle.iter().any(|k| k.code == 1103), "{oracle:?}");
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
    }

    #[test]
    fn a_finding_on_the_shebang_of_a_refused_zsh_body_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let codes: Vec<_> = oracle.iter().map(|k| k.code).collect();
        assert_eq!(codes, [1071, 2239]);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["added-dialect"]
        );
        let without: Vec<_> = port.into_iter().filter(|k| k.code != 2239).collect();
        assert!(sanctioned(script, "-", None, &without, &oracle, Some(&runner)).is_empty());
    }

    /// The oracle gives SC1008 or SC1071 at 1:1 for a shebang below comments and blank lines too.
    /// The first line alone draws neither.
    #[test]
    fn a_shebang_below_the_first_line_needs_the_oracles_refusal_of_the_lines_up_to_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "# a comment\n#!/bin/mksh\necho $x\n",
            "\n#!/bin/yash\necho $x\n",
            "# a\n\n# b\n #!/bin/posh\necho $x\n",
            "# shellcheck disable=all\n#!/bin/mksh\necho $x\n",
            "# shellcheck shell=zsh\n#!/bin/mksh\necho $x\n",
            "# a comment\n#!/bin/zsh\necho $x\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert!(codes(&port).contains(&1128), "{script}: {port:?}");
            let refusal = oracle
                .iter()
                .position(|k| UNKNOWN_INTERPRETER_CODES.contains(&k.code))
                .expect("a refusal");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            assert_eq!(sanctions(&port, &oracle), ["added-dialect"], "{script}");
            for port in changed(&port, &[1128]) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}");
            }
            // Only the refusal that the oracle gives for those lines counts.
            let mut another = oracle;
            another[refusal].message.push('.');
            assert_eq!(sanctions(&port, &another), [""; 0], "{script}");
        }
    }

    #[test]
    fn the_lines_up_to_the_shebang_leave_out_the_script() {
        for (script, lines) in [
            ("#!/bin/mksh\necho a\n", "#!/bin/mksh\n"),
            ("# a\n\n#!/bin/mksh\n# b\necho a\n", "# a\n\n#!/bin/mksh\n"),
            ("# a\n#!/bin/mksh", "# a\n#!/bin/mksh\n"),
            // The first line of a script that does not parse.
            ("#!/bin/mksh\nif\n", "#!/bin/mksh\n"),
        ] {
            assert_eq!(
                up_to_the_shebang(script, "-").as_deref(),
                Some(lines),
                "{script}"
            );
        }
    }

    #[test]
    fn added_dialect_requires_the_oracle_to_have_said_only_that_it_refused() {
        let script = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let runner = crate::oracle::test_oracle();
        let mut extra = vec![unsupported(1071, SC1071)];
        extra.push(key(9999));
        assert!(sanctioned(script, "-", None, &port, &extra, runner.as_ref()).is_empty());
        let shifted = [CommentKey {
            column: 2,
            ..unsupported(1071, SC1071)
        }];
        assert!(sanctioned(script, "-", None, &port, &shifted, runner.as_ref()).is_empty());
        let mut unrelated = port;
        unrelated.push(key(9999));
        let oracle = [unsupported(1071, SC1071)];
        assert!(sanctioned(script, "-", None, &unrelated, &oracle, runner.as_ref()).is_empty());
    }

    #[test]
    fn a_zsh_body_the_oracle_never_parsed_is_sanctioned_even_with_sc1071_disabled() {
        let script = "#!/bin/zsh\n# shellcheck disable=SC1071\nfor f (a b); echo $f\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert!(port.iter().any(|k| k.code == 1073), "{port:?}");
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        assert_eq!(
            ids(&sanctioned(script, "-", None, &port, &[], Some(&runner))),
            ["added-dialect"]
        );
    }

    #[test]
    fn added_dialect_requires_the_oracle_code_to_match_upstreams_verdict() {
        let runner = crate::oracle::test_oracle();
        let zsh = "#!/bin/zsh\necho $x\n";
        let port = crate::port_keys(zsh, "-", None).expect("port");
        assert!(sanctioned(zsh, "-", None, &port, &[key(1008)], runner.as_ref()).is_empty());
        assert!(sanctioned(zsh, "-", None, &port, &[key(1103)], runner.as_ref()).is_empty());
        let mksh = "#!/bin/mksh\necho $x\n";
        let port = crate::port_keys(mksh, "-", None).expect("port");
        assert!(sanctioned(mksh, "-", None, &port, &[key(1071)], runner.as_ref()).is_empty());
    }

    #[test]
    fn added_dialect_requires_the_shebang_to_name_an_added_dialect() {
        let runner = crate::oracle::test_oracle();
        let oracle = [unsupported(1071, SC1071)];
        for script in [
            "#!/bin/bash\necho $x\n",
            "#!/usr/bin/python\necho $x\n",
            "echo $x\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(
                sanctioned(script, "-", None, &port, &oracle, runner.as_ref()).is_empty(),
                "{script}"
            );
        }
    }

    #[test]
    fn interpreter_comes_from_shell_then_shebang_then_bash() {
        assert_eq!(interpreter("echo hi", "-", Some("dash")), Some("dash"));
        assert_eq!(interpreter("#!/bin/sh\necho hi", "-", None), Some("dash"));
        assert_eq!(
            interpreter("#!/usr/bin/env bash\necho hi", "-", None),
            Some("bash")
        );
        assert_eq!(interpreter("echo hi", "-", None), Some("bash"));
    }

    #[test]
    fn a_shell_directive_selects_the_interpreter_before_the_shebang() {
        let script = "#!/bin/sh\n# shellcheck shell=bash\n! # c\n";
        assert_eq!(interpreter(script, "-", None), Some("bash"));
        assert_eq!(
            interpreter("#!/bin/bash\n# shellcheck shell=dash\necho hi", "-", None),
            Some("dash")
        );
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error"]
        );
    }

    /// Bash accepts `! # c`. That says nothing about a shell beyond upstream's, nor about one that
    /// the port does not know and that both tools read as bash.
    #[test]
    fn no_interpreter_answers_for_a_dialect_beyond_upstreams() {
        assert_eq!(interpreter("echo hi", "-", Some("zsh")), None);
        let directive = "#!/bin/bash\n# shellcheck shell=lksh\necho hi";
        assert_eq!(interpreter(directive, "-", None), None);
        let runner = crate::oracle::test_oracle();
        for name in ["zsh", "osh", "brush", "lksh", "xyz"] {
            let script = format!("#!/bin/{name}\n! # c\n");
            assert_eq!(interpreter(&script, "-", None), None, "{name}");
            let Some(runner) = &runner else {
                continue;
            };
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{name}");
            // Neither tool reads it for osh, which refuses it. They differ over the shebang alone.
            let classes: &[&str] = if name == "osh" {
                assert_eq!(codes(&port), [1072]);
                &["added-dialect"]
            } else {
                &[]
            };
            let found = sanctioned(&script, "-", None, &port, &oracle, Some(runner));
            assert_eq!(ids(&found), classes, "{name}");
        }
    }

    #[test]
    fn an_extension_picks_the_interpreter_after_the_shell_and_the_shebang() {
        assert_eq!(interpreter("echo hi", "dir/x.ksh", None), Some("ksh"));
        assert_eq!(
            interpreter("#!/bin/bash\necho hi", "dir/x.ksh", None),
            Some("bash")
        );
        assert_eq!(
            interpreter("echo hi", "dir/x.ksh", Some("dash")),
            Some("dash")
        );
    }

    /// A `.ksh` file without a shebang is judged the way `--shell=ksh` judges
    /// the same script, whichever shells are installed to ask.
    #[test]
    fn an_extension_selects_the_dialect_of_the_evidence() {
        let oracle = [key(1072)];
        assert_eq!(
            ids(&sanctioned("! # c", "dir/x.ksh", None, &[], &oracle, None)),
            ids(&sanctioned("! # c", "-", Some("ksh"), &[], &oracle, None)),
        );
        let as_ksh = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            (
                ids(&sanctioned(script, "dir/x.ksh", None, port, oracle, None)),
                ids(&sanctioned(script, "-", Some("ksh"), port, oracle, None)),
            )
        };
        let port = crate::port_keys(STABLE_TRAP, "dir/x.ksh", None).expect("port");
        let mut flagged = port.clone();
        flagged.push(sc2064(22, 29));
        let (by_extension, by_shell) = as_ksh(STABLE_TRAP, &port, &flagged);
        assert_eq!(by_extension, ["stable-trap-variables"]);
        assert_eq!(by_extension, by_shell);
        let port = crate::port_keys(CLEANUP_TRAP, "dir/x.ksh", None).expect("port");
        let ignored: Vec<_> = port.iter().filter(|k| k.code != 9002).cloned().collect();
        let (by_extension, by_shell) = as_ksh(CLEANUP_TRAP, &port, &ignored);
        assert_eq!(by_extension, ["signal-only-cleanup-trap"]);
        assert_eq!(by_extension, by_shell);
    }

    #[test]
    fn a_finding_in_the_comments_before_a_refused_zsh_body_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/zsh\n\n#shellcheck e=\n # a\necho $x\n";
        let (port, oracle) = both(script, None, &runner);
        assert_eq!(codes(&oracle), [1071, 1107]);
        let sanctions = |oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&oracle), ["added-dialect"]);
        // The oracle never read the body.
        let in_the_body = port
            .iter()
            .find(|k| k.code == 2154)
            .expect("SC2154")
            .clone();
        assert_eq!(in_the_body.line, 5);
        let mut with_the_body = oracle.clone();
        with_the_body.push(in_the_body);
        assert_eq!(sanctions(&with_the_body), [""; 0]);
        for oracle in changed(&oracle, &[1107]) {
            assert_eq!(sanctions(&oracle), [""; 0]);
        }
    }

    #[test]
    fn a_shebang_with_env_needs_the_oracles_answer_for_the_shell_in_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (shebang, classes) in [
            ("-S -u X bash", vec!["env-split-shebang"]),
            ("-S -C / dash", vec!["env-split-shebang"]),
            ("-S ${PROG}", vec!["env-split-shebang"]),
            ("-S A=\"\" ${PROG} -e", vec!["env-split-shebang"]),
            ("-S -u X zsh", vec!["added-dialect"]),
        ] {
            let script = format!("#!/usr/bin/env {shebang}\necho $1 ${{a[0]}}\n");
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(&script, "-", None, port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                classes,
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle, Some(&runner)), [""; 0]);
            let mut shifted = port.clone();
            if let Some(first) = shifted.first_mut() {
                first.column += 1;
                assert_eq!(sanctions(&shifted, &oracle, Some(&runner)), [""; 0]);
            }
            let mut elsewhere = oracle;
            for k in elsewhere.iter_mut().filter(|k| k.code == 1008) {
                k.column += 1;
            }
            assert_eq!(sanctions(&port, &elsewhere, Some(&runner)), [""; 0]);
        }
        // `env` refuses the open quote, and both tools say so.
        let script = "#!/usr/bin/env -S ${PROG} \"\necho hi\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        assert_eq!(port, crate::oracle_keys(&comments));
    }
}
