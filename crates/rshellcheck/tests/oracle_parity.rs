//! Each case runs through the oracle at `.cache/shellcheck-oracle` and through
//! `rshellcheck`, and both must print the same stdout and stderr and exit alike.

use std::io;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

struct Case {
    args: &'static [&'static str],
    stdin: &'static [u8],
    files: &'static [(&'static str, &'static [u8])],
    #[cfg(unix)]
    unreadable: &'static [&'static str],
    #[cfg(target_os = "linux")]
    full_stdout: bool,
    /// The port's json1 `sources`: the oracle's document is expected to carry
    /// exactly this list appended.
    sources: &'static [&'static str],
    /// `(line, code)` of each comment the port adds to the oracle's json1
    /// document. The documents are compared as JSON without them.
    port_only: &'static [(i64, i64)],
    /// What the oracle's one message calls the shell, and its own name in the port's.
    shell_names: Option<(&'static str, &'static str)>,
}

const fn script(stdin: &'static [u8]) -> Case {
    Case {
        args: &["-f", "json1", "-"],
        stdin,
        files: &[],
        #[cfg(unix)]
        unreadable: &[],
        #[cfg(target_os = "linux")]
        full_stdout: false,
        sources: &[],
        port_only: &[],
        shell_names: None,
    }
}

const fn files(
    args: &'static [&'static str],
    files: &'static [(&'static str, &'static [u8])],
) -> Case {
    piped(args, b"", files)
}

/// A script on stdin with files beside it. `{dir}` in an argument is the
/// working directory of the run.
const fn piped(
    args: &'static [&'static str],
    stdin: &'static [u8],
    files: &'static [(&'static str, &'static [u8])],
) -> Case {
    Case {
        args,
        stdin,
        files,
        #[cfg(unix)]
        unreadable: &[],
        #[cfg(target_os = "linux")]
        full_stdout: false,
        sources: &[],
        port_only: &[],
        shell_names: None,
    }
}

const ACTIONLINT_EXCLUDES: &str = "SC1091,SC2194,SC2050,SC2153,SC2154,SC2157,SC2043";

#[derive(Debug, PartialEq, Eq)]
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn oracle() -> io::Result<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.cache/shellcheck-oracle");
    if path.is_file() {
        Ok(path)
    } else {
        Err(io::Error::other(format!(
            "no oracle at {}; build it with `tools/oracle.sh`",
            path.display()
        )))
    }
}

fn run(binary: &Path, dir: &Path, case: &Case) -> io::Result<Run> {
    #[cfg(target_os = "linux")]
    let stdout = if case.full_stdout {
        Stdio::from(std::fs::OpenOptions::new().write(true).open("/dev/full")?)
    } else {
        Stdio::piped()
    };
    #[cfg(not(target_os = "linux"))]
    let stdout = Stdio::piped();
    let args = case
        .args
        .iter()
        .map(|arg| arg.replace("{dir}", &dir.to_string_lossy()));
    let mut child = Command::new(binary)
        .args(args)
        .current_dir(dir)
        .env_remove("SHELLCHECK_OPTS")
        // ShellCheck writes the text of a script in the encoding of the locale.
        .env("LC_ALL", "C.UTF-8")
        .env("HOME", dir.join(".home"))
        .env("XDG_CONFIG_HOME", dir.join(".xdg"))
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("stdin is not piped"))?;
    // A run that rejects its flags exits with stdin unread, and the write
    // then reports a broken pipe.
    input
        .write_all(case.stdin)
        .or_else(|error| match error.kind() {
            io::ErrorKind::BrokenPipe => Ok(()),
            _ => Err(error),
        })?;
    drop(input);
    let out = child.wait_with_output()?;
    Ok(Run {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// The run with the port's name for the shell in the one message that the oracle gives another.
fn with_the_name_of_the_shell(run: Run, names: Option<(&str, &str)>) -> Run {
    let Some((theirs, ours)) = names else {
        return run;
    };
    let message = |name| format!("\"message\":\"In {name}, ");
    assert_eq!(run.stdout.matches(&message(theirs)).count(), 1, "{theirs}");
    Run {
        stdout: run.stdout.replace(&message(theirs), &message(ours)),
        ..run
    }
}

fn assert_parity(name: &str, case: &Case) -> io::Result<()> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("parity-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(dir.join(".home"))?;
    std::fs::create_dir_all(dir.join(".xdg"))?;
    for (path, contents) in case.files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, contents)?;
    }
    #[cfg(unix)]
    for path in case.unreadable {
        std::fs::set_permissions(dir.join(path), std::fs::Permissions::from_mode(0o000))?;
    }
    let oracle = run(&oracle()?, &dir, case)
        .map(|run| with_sources(run, case.sources))
        .map(|run| with_the_name_of_the_shell(run, case.shell_names));
    let port = run(Path::new(env!("CARGO_BIN_EXE_rshellcheck")), &dir, case);
    #[cfg(unix)]
    for path in case.unreadable {
        std::fs::set_permissions(dir.join(path), std::fs::Permissions::from_mode(0o644))?;
    }
    std::fs::remove_dir_all(&dir)?;
    let (port, oracle) = (port?, oracle?);
    if case.port_only.is_empty() {
        assert_eq!(
            port, oracle,
            "{name}: port (left) and oracle (right) differ"
        );
    } else {
        assert_parity_without_port_codes(name, &port, &oracle, case.port_only);
    }
    Ok(())
}

fn with_sources(mut run: Run, sources: &[&str]) -> Run {
    if let Some(doc) = run.stdout.strip_suffix("}\n") {
        run.stdout = format!("{doc},\"sources\":{}}}\n", serde_json::json!(sources));
    }
    run
}

fn assert_parity_without_port_codes(name: &str, port: &Run, oracle: &Run, expected: &[(i64, i64)]) {
    let mut port_doc: serde_json::Value = serde_json::from_str(&port.stdout)
        .unwrap_or_else(|e| panic!("{name}: port stdout is not json1: {e}\n{}", port.stdout));
    let oracle_doc: serde_json::Value = serde_json::from_str(&oracle.stdout)
        .unwrap_or_else(|e| panic!("{name}: oracle stdout is not json1: {e}\n{}", oracle.stdout));
    let comments = port_doc["comments"]
        .as_array_mut()
        .unwrap_or_else(|| panic!("{name}: port document has no comments array"));
    let found = oracle_doc["comments"]
        .as_array()
        .unwrap_or_else(|| panic!("{name}: oracle document has no comments array"));
    let mut added = Vec::new();
    comments.retain(|c| {
        let code = c["code"].as_i64().unwrap_or(0);
        let place = (c["line"].as_i64().unwrap_or(0), code);
        if (9000..=9999).contains(&code) || expected.contains(&place) && !found.contains(c) {
            added.push(place);
            false
        } else {
            true
        }
    });
    assert_eq!(
        added, expected,
        "{name}: port diagnostics added to the oracle's"
    );
    assert_eq!(
        port_doc, oracle_doc,
        "{name}: port (left) and oracle (right) differ apart from port diagnostics"
    );
    // A comment that only the port has makes the status 1.
    let has_no_comments = oracle_doc["comments"] == serde_json::json!([]);
    let code = if has_no_comments {
        Some(1)
    } else {
        oracle.code
    };
    assert_eq!(port.code, code, "{name}: exit status");
    assert_eq!(port.stderr, oracle.stderr, "{name}: stderr");
}

/// Every `--format`, with both answers to `--color` where the format has colours.
const FORMATS: [&[&str]; 9] = [
    &["--format=checkstyle"],
    &["--format=diff", "--color=never"],
    &["--format=diff", "--color=always"],
    &["--format=gcc"],
    &["--format=json"],
    &["--format=json1"],
    &["--format=quiet"],
    &["--format=tty", "--color=never"],
    &["--format=tty", "--color=always"],
];

#[test]
fn every_format_of_the_command_is_compared() {
    let compared: std::collections::BTreeSet<&str> = FORMATS
        .iter()
        .filter_map(|args| args.first()?.strip_prefix("--format="))
        .collect();
    assert!(
        compared
            .iter()
            .eq(rshellcheck::options::SUPPORTED_FORMATS.iter())
    );
}

/// Any two lines of an rc file, with each way that a line can end between them.
#[test]
fn an_rc_file_of_any_two_lines_reads_as_the_oracle_reads_it() -> io::Result<()> {
    const LINES: [&str; 12] = [
        "",
        "disable=SC2086",
        "disable=\"SC2086\" # why",
        "disable=\u{201c}SC2086\u{201d}",
        "\u{a0}disable=all",
        "enable=caf\u{e9}",
        "caf\u{e9}=1",
        "1=2",
        "shell=fish extended-analysis=maybe",
        "external-sources=true",
        "source=\"a",
        "# comment",
    ];
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("parity-rc-lines-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("x.sh"), "#!/bin/sh\necho $1\n")?;
    let case = files(&["--rcfile", "rc", "-f", "gcc", "x.sh"], &[]);
    let (oracle, port) = (oracle()?, Path::new(env!("CARGO_BIN_EXE_rshellcheck")));
    for first in LINES {
        for second in LINES {
            for end in ["\n", "\r\n", "\r", "\\\n"] {
                let rc = format!("{first}{end}{second}\n");
                std::fs::write(dir.join("rc"), &rc)?;
                assert_eq!(
                    run(port, &dir, &case)?,
                    run(&oracle, &dir, &case)?,
                    "{rc:?}"
                );
            }
        }
    }
    std::fs::remove_dir_all(&dir)
}

/// Run `case` once in every format, with its arguments after those of the format.
fn assert_parity_in_every_format(name: &str, case: &Case) -> io::Result<()> {
    for format in FORMATS {
        let args: Vec<&str> = [format, case.args].concat();
        let shape = args.join(" ").replace(['-', '=', ' ', '.', '/'], "");
        let case = Case {
            args: args.leak(),
            ..*case
        };
        assert_parity(&format!("{name}-{shape}"), &case)?;
    }
    Ok(())
}

macro_rules! parity_in_every_format {
    ($($name:ident = $case:expr;)*) => {$(
        #[test]
        fn $name() -> io::Result<()> {
            assert_parity_in_every_format(stringify!($name), &$case)
        }
    )*};
}

const CLEAN: &[u8] = b"#!/bin/sh\necho hi\n";
const FIXABLE: &[u8] = b"#!/bin/sh\n\techo $b `ls $1` # caf\xc3\xa9\necho \"$a\"\ncd /tmp\n";
const NOT_FIXABLE: &[u8] = b"#!/bin/sh\necho \"$b\"\nx=1\n";
const BROKEN: &[u8] = b"#!/bin/sh\nif true; then echo $1\n";

parity_in_every_format! {
    every_format_of_a_clean_script = files(&["a.sh"], &[("a.sh", CLEAN)]);
    every_format_of_a_script_with_fixes = files(&["a.sh"], &[("a.sh", FIXABLE)]);
    every_format_of_a_script_without_fixes = files(&["a.sh"], &[("a.sh", NOT_FIXABLE)]);
    every_format_of_a_script_that_does_not_parse = files(&["a.sh"], &[("a.sh", BROKEN)]);
    every_format_of_carriage_returns =
        files(&["a.sh"], &[("a.sh", b"#!/bin/sh\r\necho $1 $2\r\necho $3\r\n")]);
    every_format_without_a_final_line_feed =
        files(&["a.sh"], &[("a.sh", b"#!/bin/sh\necho $1\necho $2")]);
    every_format_of_several_files = files(
        &["a.sh", "clean.sh", "dir/b.sh", "c.sh", "a.sh"],
        &[
            ("a.sh", NOT_FIXABLE),
            ("clean.sh", CLEAN),
            ("dir/b.sh", FIXABLE),
            ("c.sh", BROKEN),
        ],
    );
    every_format_with_a_missing_file = files(
        &["clean.sh", "absent.sh", "a.sh"],
        &[("clean.sh", CLEAN), ("a.sh", FIXABLE)],
    );
    every_format_of_a_missing_file_alone = files(&["absent.sh"], &[]);
    every_format_of_standard_input = piped(&["-"], FIXABLE, &[]);
    every_format_of_clean_standard_input = piped(&["-"], CLEAN, &[]);
}

macro_rules! parity {
    ($($(#[$attr:meta])* $name:ident = $case:expr;)*) => {$(
        $(#[$attr])*
        #[test]
        fn $name() -> io::Result<()> {
            assert_parity(stringify!($name), &$case)
        }
    )*};
}

parity! {
    errexit_in_combined_set_flags = script(b"#!/bin/bash\nset -xe\ncd foo\n! true\necho ok\n");
    errexit_ignored_after_double_dash = script(b"#!/bin/bash\nset -- -e\n! true\nrest\n");
    errexit_in_the_shebang = script(b"#!/bin/bash -e\n! true\necho ok\n");
    noglob_in_the_shebang = script(b"#!/bin/bash -f\nrm *\nls *.txt\n");
    carriage_returns = script(b"#!/bin/sh\necho hi\r\necho there\r\n");
    crlf_heredoc_terminator = script(b"#!/bin/sh\ncat <<EOF\r\nbody\r\nEOF\r\necho $x\r\n");
    leading_byte_order_mark = script(b"\xef\xbb\xbf#!/bin/sh\necho hi\n");
    leading_byte_order_mark_without_a_shebang = script(b"\xef\xbb\xbfecho $1\n");
    leading_byte_order_mark_disabled_file_wide = script(b"\xef\xbb\xbf#!/bin/sh\n# shellcheck disable=SC1082\necho hi\n");
    disable_applies_to_parser_notes = script(b"#!/bin/sh\n# shellcheck disable=SC1037\necho \"$12\"\n");
    disable_applies_to_a_parser_note_on_a_nbsp = script(b"#!/bin/sh\n# shellcheck disable=SC1018\necho\xc2\xa0hi\n");
    unterminated_heredoc = script(b"#!/bin/sh\ncat <<EOF\nbody\n");
    extended_analysis_flag_false = Case {
        args: &["--extended-analysis=false", "-f", "json1", "-"],
        ..script(b"#!/bin/sh\nf() { return; echo hi; }\nexit; foo;\n")
    };
    extended_analysis_flag_beats_the_directive = Case {
        args: &["--extended-analysis=true", "-f", "json1", "-"],
        ..script(b"#!/bin/sh\n# shellcheck extended-analysis=false\nf() { return; echo hi; }\n")
    };
    first_extended_analysis_directive_wins = script(b"#!/bin/sh\n# shellcheck extended-analysis=false\n# shellcheck extended-analysis=true\nexit; foo;\n");
    extended_analysis_directive_false = script(b"#!/bin/sh\n# shellcheck extended-analysis=false\nf() { return; echo hi; }\n");
    extended_analysis_bad_value = script(b"# shellcheck extended-analysis=tru\ntrue\n");
    extended_analysis_directive_none = script(b"#!/bin/sh\n# shellcheck extended-analysis=none\nexit; foo;\n");
    extended_analysis_directive_full = script(b"#!/bin/sh\n# shellcheck extended-analysis=full\nexit; foo;\n");
    extended_analysis_directive_local = script(b"#!/bin/sh\n# shellcheck extended-analysis=local\nexit; foo;\n");
    extended_analysis_flag_bad_value = Case {
        args: &["--extended-analysis=maybe", "-f", "json1", "-"],
        ..script(b"#!/bin/sh\nexit; foo;\n")
    };
    extended_analysis_flag_local_stops_at_a_source = Case {
        sources: &["./lib.sh"],
        ..files(
            &["--extended-analysis=local", "-x", "-f", "json1", "x.sh"],
            &[("lib.sh", b"f() { exit 1; }\n"), ("x.sh", b"#!/bin/sh\n. ./lib.sh\nf\nfoo\n")],
        )
    };
    extended_analysis_flag_full_follows_a_source = Case {
        sources: &["./lib.sh"],
        ..files(
            &["--extended-analysis=full", "-x", "-f", "json1", "x.sh"],
            &[("lib.sh", b"f() { exit 1; }\n"), ("x.sh", b"#!/bin/sh\n. ./lib.sh\nf\nfoo\n")],
        )
    };
    shellcheckrc_extended_analysis_local_stops_at_a_source = Case {
        sources: &["./lib.sh"],
        ..files(
            &["-x", "-f", "json1", "x.sh"],
            &[
                (".shellcheckrc", b"extended-analysis=local\n"),
                ("lib.sh", b"f() { exit 1; }\n"),
                ("x.sh", b"#!/bin/sh\n. ./lib.sh\nf\nfoo\n"),
            ],
        )
    };
    linefeed_in_single_bracket_test = script(b"#!/bin/sh\n[ \n foo ]\n");
    linefeed_before_single_bracket_close = script(b"#!/bin/sh\n[ foo = bar\n]\n");
    external_sources_directive_in_a_script = script(b"#!/bin/sh\n# shellcheck external-sources=true\necho hi\n");
    no_analysis_after_an_unterminated_quote = script(b"#!/bin/sh\necho $foo; echo \"");
    no_analysis_after_a_stray_paren = script(b"#!/bin/sh\necho \"$x\"; )\n");
    no_analysis_after_a_paren_line = script(b"#!/bin/sh\necho $x\n)\n");
    no_analysis_after_an_unfinished_if = script(b"#!/bin/sh\necho $foo\nif true\n");
    associative_index_with_spaces = script(b"#!/bin/bash\ndeclare -A a; a[foo $bar]=x\n");
    index_parser_notes_are_kept = script(b"#!/bin/bash\na[1 -lt 2]=x\n");
    index_parser_problems_are_kept = script(b"#!/bin/bash\na[(1]=x\n");
    enable_flag_runs_the_optional_check = Case {
        args: &["--enable=quote-safe-variables", "-f", "json1", "-"],
        ..script(b"#!/bin/bash\nvar=hello; echo $var\n")
    };
    enable_flag_rejects_unknown_checks = Case {
        args: &["--enable=foo,,bar,all", "-f", "json1", "-"],
        ..script(b"#!/bin/bash\nvar=hello; echo $var\n")
    };
    enable_flag_rejects_an_unknown_check_after_a_known_one = Case {
        args: &["-o", "quote-safe-variables", "-o", "foo", "-f", "json1", "-"],
        ..script(b"#!/bin/bash\nvar=hello; echo $var\n")
    };
    enable_flag_skips_empty_names = Case {
        args: &["--enable=,quote-safe-variables,", "-f", "json1", "-"],
        ..script(b"#!/bin/bash\nvar=hello; echo $var\n")
    };
    enable_directive_runs_the_optional_check = script(b"#!/bin/bash\n# shellcheck enable=quote-safe-variables\nvar=hello; echo $var\n");
    unterminated_quoted_directive_value = script(b"#!/bin/sh\n# shellcheck shell=\"bash\necho hi\n");
    arithmetic_for_with_a_brace_body = script(b"#!/bin/bash\nfor ((;;)) { true; }\n");
    for_in_with_a_brace_body = script(b"#!/bin/bash\nfor f in a; { echo \"$f\"; }\nfor i in 1 2; { echo $i; }\n");
    reserved_word_prefix_in_a_command_name = script(b"#!/bin/sh\ndo-release-upgrade\n");
    operators_right_after_a_closing_brace = script(b"#!/bin/sh\n{ echo hi; }>output\n{ false; }|true\n");
    directive_without_equals = script(b"#!/bin/sh\n# shellcheck disable SC2086\necho $1\n");
    shebang_bang_hash = script(b"!# /bin/sh\necho hi\n");
    shebang_bang_space = script(b"! /bin/sh\necho hi\n");
    shebang_hash_space = script(b"# /bin/sh\necho hi\n");
    escapes_in_double_quotes = script(b"#!/bin/sh\n[ \"\\$a\" = '$a' ]\nx=\"\\$HOME\"\ncase \"\\$x\" in '$x') :;; esac\necho \"$x\"\n");
    unicode_quotes = script("#!/bin/sh\necho \u{201c}$HOME\u{201d}\necho \u{2018}hi\u{2019}\n".as_bytes());
    sourced_file_with_check_sourced = Case {
        sources: &["./lib.sh"],
        ..files(
            &["-x", "-a", "-f", "json1", "main.sh"],
            &[
                ("main.sh", b"#!/bin/sh\n. ./lib.sh\necho \"$v\"\n"),
                ("lib.sh", b"v=$1\necho $v\n"),
            ],
        )
    };
    sourced_file_named_by_a_directive = Case {
        sources: &["lib.sh"],
        ..files(
            &["-x", "-f", "json1", "main.sh"],
            &[
                ("main.sh", b"#!/bin/sh\n# shellcheck source=lib.sh\n. \"$dir/lib.sh\"\necho \"$v\"\n"),
                ("lib.sh", b"v=1\n"),
            ],
        )
    };
    nested_sources_are_listed_once_each_in_read_order = Case {
        sources: &["./a.sh", "./b.sh", "./c.sh"],
        ..files(
            &["-x", "-f", "json1", "main.sh"],
            &[
                ("main.sh", b"#!/bin/sh\n. ./a.sh\n. ./c.sh\necho \"$v\"\n"),
                ("a.sh", b". ./b.sh\n. ./c.sh\n"),
                ("b.sh", b"v=1\n"),
                ("c.sh", b"w=2\n"),
            ],
        )
    };
    a_sourced_file_that_does_not_parse_is_still_listed = Case {
        sources: &["./broken.sh"],
        ..files(
            &["-x", "-f", "json1", "main.sh"],
            &[
                ("main.sh", b"#!/bin/sh\n. ./broken.sh\n"),
                ("broken.sh", b"if true\n"),
            ],
        )
    };
    sources_read_before_a_syntax_error_are_listed = Case {
        sources: &["./lib.sh"],
        ..files(
            &["-x", "-f", "json1", "main.sh"],
            &[
                ("main.sh", b"#!/bin/bash\n. ./lib.sh\nfi\n"),
                ("lib.sh", b"v=1\n"),
            ],
        )
    };
    actionlint_flags_bash = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
        ..script(b"echo $GITHUB_REF\ncd \"$dir\"\n[[ $x == 1 ]]\n")
    };
    actionlint_flags_sh = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "sh", "-e", ACTIONLINT_EXCLUDES, "-"],
        ..script(b"echo $GITHUB_REF\ncd \"$dir\"\n[[ $x == 1 ]]\n")
    };
    actionlint_flags_dash = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "dash", "-e", ACTIONLINT_EXCLUDES, "-"],
        ..script(b"echo $GITHUB_REF\ncd \"$dir\"\n[[ $x == 1 ]]\n")
    };
    actionlint_flags_ksh = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "ksh", "-e", ACTIONLINT_EXCLUDES, "-"],
        ..script(b"echo $GITHUB_REF\ncd \"$dir\"\n[[ $x == 1 ]]\n")
    };
    actionlint_directive_prefix_on_stdin = Case {
        args: &["--norc", "-x", "-f", "json1", "-e", ACTIONLINT_EXCLUDES, "-"],
        ..script(b"# shellcheck shell=sh\n# shellcheck disable=SC2086\necho $x\n[[ $x ]]\n")
    };
    actionlint_user_excludes_join_the_fixed_list = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "bash", "-e", "SC1091,SC2194,SC2050,SC2153,SC2154,SC2157,SC2043,SC2086,SC2164", "-"],
        ..script(b"echo $x\ncd \"$d\"\n")
    };
    actionlint_rcfile_with_an_absolute_path = piped(
        &["--rcfile", "{dir}/rc", "-x", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
        b"echo $x\ncd \"$d\"\n",
        &[("rc", b"disable=SC2086\n")],
    );
    actionlint_external_source_present = Case {
        sources: &["./lib.sh"],
        ..piped(
            &["--norc", "-x", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
            b". ./lib.sh\necho \"$v\"\n",
            &[("lib.sh", b"v=1\n")],
        )
    };
    actionlint_external_source_missing = piped(
        &["--norc", "-x", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
        b". ./missing.sh\necho \"$v\"\n",
        &[],
    );
    actionlint_external_sources_off = piped(
        &["--norc", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
        b"# shellcheck external-sources=false\n. ./lib.sh\necho \"$v\"\n",
        &[("lib.sh", b"v=1\n")],
    );
    actionlint_port_diagnostics_pass_through = Case {
        args: &["--norc", "-x", "-f", "json1", "--shell", "bash", "-e", ACTIONLINT_EXCLUDES, "-"],
        port_only: &[(2, 9002)],
        ..script(b"tmp=$(mktemp)\ntrap 'rm -f \"$tmp\"' INT\necho $tmp\n")
    };
    sourced_file_without_external_sources = files(
        &["-f", "json1", "main.sh"],
        &[
            ("main.sh", b"#!/bin/sh\n. ./lib.sh\necho \"$v\"\n"),
            ("lib.sh", b"v=1\n"),
        ],
    );
    shellcheckrc_is_read_by_default = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=SC2086\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
    ansi_c_strings_are_decoded = script(b"#!/bin/bash\necho $'\\x65cho' *\nprintf $'\\x25s' value\n");
    quoted_brace_inside_a_parameter_expansion = script(b"#!/bin/bash\necho \"${x:-'}'}\"\necho \"${foo#\\}}\"\n");
    heredoc_delimiter_with_a_plus = script(b"#!/bin/sh\ncat <<END+TAG\nbody\nEND+TAG\necho $x\n");
    unterminated_quote_after_a_literal = script(b"#!/bin/sh\necho prefix'unterminated\n");
    bang_joined_to_its_command = script(b"#!/bin/sh\n!cat file\n");
    if_without_then = script(b"#!/bin/sh\nif true\n");
    brace_expansion_in_sh = script(b"#!/bin/sh\necho {a,b}\n");
    single_bracket_joined_to_its_operand = script(b"#!/bin/bash\n[foo ]\n");
    double_bracket_joined_to_its_operand = script(b"#!/bin/bash\n[[foo ]]\n");
    apostrophe_closes_a_single_quote = script(b"#!/bin/sh\necho 'it's'\n");
    extglob_with_spaces = script(b"#!/bin/bash\nshopt -s extglob\nls +(foo \\) bar)\n");
    cp_ln_and_sudo_arguments = script(b"#!/bin/sh\ncp source\nln source\nsudo cd /root\n");
    unsupported_interpreter = script(b"#!/usr/bin/python\ntrue $1\n");
    env_with_a_flag_in_the_shebang = script(b"#!/usr/bin/env -i bash\necho hi\n");
    double_bracket_closed_by_single = script(b"#!/bin/bash\n[[ x ]\n");
    single_bracket_closed_by_double = script(b"#!/bin/bash\n[ x ]]\n");
    comment_ending_in_a_backslash_after_a_continuation = script(b"#!/bin/sh\necho foo \\\n # this does not continue \\\necho bar\n");
    quoted_literal_with_spaces_in_a_for_loop = script(b"#!/bin/sh\nfor f in \"literal with spaces\"; do echo \"$f\"; done\n");
    #[cfg(unix)]
    an_unreadable_input_among_others = Case {
        unreadable: &["b.sh"],
        ..files(
            &["-f", "json1", "a.sh", "b.sh", "c.sh"],
            &[
                ("a.sh", b"#!/bin/sh\necho $1\n"),
                ("b.sh", b"#!/bin/sh\necho $3\n"),
                ("c.sh", b"#!/bin/sh\necho $2\n"),
            ],
        )
    };
    several_messages_of_one_code_in_two_files = files(
        &["-f", "tty", "a.sh", "b.sh"],
        &[
            ("a.sh", b"#!/bin/sh\necho \"$c\"\necho \"$b\"\n"),
            ("b.sh", b"#!/bin/sh\necho \"$a\"\nd=1\nC=2\n"),
        ],
    );
    checkstyle_lists_clean_files_among_others = files(
        &["-f", "checkstyle", "clean.sh", "a.sh", "clean.sh"],
        &[("clean.sh", b"#!/bin/sh\necho hi\n"), ("a.sh", b"#!/bin/sh\necho $1\n")],
    );
    checkstyle_lists_clean_standard_input = Case {
        args: &["-f", "checkstyle", "-"],
        ..script(b"#!/bin/sh\necho hi\n")
    };
    checkstyle_lists_a_file_with_every_finding_excluded = files(
        &["-f", "checkstyle", "-e", "SC2086", "a.sh"],
        &[("a.sh", b"#!/bin/sh\necho $1\n")],
    );
    #[cfg(unix)]
    an_input_below_a_file = files(
        &["-f", "json1", "a.sh/b.sh"],
        &[("a.sh", b"#!/bin/sh\necho $1\n")],
    );
    #[cfg(unix)]
    a_sourced_file_below_a_file = files(
        &["-x", "-f", "gcc", "a.sh"],
        &[("a.sh", b"#!/bin/sh\n. ./a.sh/b.sh\n")],
    );
    latin1_bytes_in_a_script = script(b"#!/bin/sh\n# caf\xe9\necho \"\xe9\" $1\n");
    shellcheckrc_key_without_equals = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable SC2086\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
    shellcheckrc_quoted_values = files(
        &["-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"disable='SC2086,SC2181'\nshell=\"bash\"\n"),
            ("x.sh", b"echo $1 $'x'\nfalse; [ $? = 0 ]\n"),
        ],
    );
    stdin_named_twice = Case {
        args: &["-f", "json1", "-", "-"],
        ..script(b"#!/bin/sh\necho $1\n")
    };
    shellcheckrc_first_shell_wins = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"shell=sh\nshell=bash\n"), ("x.sh", b"echo $'x'\n")],
    );
    #[cfg(unix)]
    shellcheckrc_unreadable_stops_the_search = Case {
        unreadable: &["sub/.shellcheckrc"],
        ..files(
            &["-f", "json1", "sub/x.sh"],
            &[
                (".shellcheckrc", b"disable=SC2086\n"),
                ("sub/.shellcheckrc", b"disable=SC2154\n"),
                ("sub/x.sh", b"#!/bin/sh\necho $x\n"),
            ],
        )
    };
    shell_ash = Case { args: &["--shell=ash", "-f", "json1", "-"], ..script(b"echo $'x' $1\n") };
    shell_bats = Case { args: &["--shell=bats", "-f", "json1", "-"], ..script(b"echo $'x' $1\n") };
    shell_ksh88 = Case { args: &["--shell=ksh88", "-f", "json1", "-"], ..script(b"echo $'x' $1\n") };
    shell_ksh93 = Case { args: &["--shell=ksh93", "-f", "json1", "-"], ..script(b"echo $'x' $1\n") };
    shellcheckrc_first_extended_analysis_wins = files(
        &["-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"extended-analysis=false\nextended-analysis=true\n"),
            ("x.sh", b"#!/bin/sh\nf() { return; echo hi; }\n"),
        ],
    );
    shell_flag_skips_shebang_validation = Case {
        args: &["--shell=bash", "-f", "json1", "-"],
        ..script(b"#!/usr/bin/foo\necho $1\n")
    };
    #[cfg(target_os = "linux")]
    output_write_failure = Case { full_stdout: true, ..script(b"#!/bin/sh\necho $1\n") };
    #[cfg(target_os = "linux")]
    output_write_failure_on_a_clean_script = Case { full_stdout: true, ..script(b"#!/bin/sh\ntrue\n") };
    shellcheckrc_two_directives_on_a_line = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=SC2086 shell=sh\n"), ("x.sh", b"echo $1 $'x'\n")],
    );
    shellcheckrc_broken = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"rofl\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
    norc_skips_the_shellcheckrc = files(
        &["--norc", "-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=2086\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
    shellcheckrc_enables_an_optional_check = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"enable=avoid-nullary-conditions\n"), ("x.sh", b"#!/bin/sh\n[ \"$1\" ]\n")],
    );
    shellcheckrc_disables_an_unsupported_shell = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=1071\n"), ("x.sh", b"#!/usr/bin/python\necho $1\n")],
    );
    shellcheckrc_disables_a_malformed_shebang = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=1104\n"), ("x.sh", b"!/bin/bash\necho 'hello world'\n")],
    );
    shellcheckrc_unknown_directive_gets_a_warning = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"foo=bar\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
    shellcheckrc_notes_are_positioned_in_the_rc_file = files(
        &["-f", "gcc", "x.sh"],
        &[
            (".shellcheckrc", b"foo=bar\nshell=zzz extended-analysis=maybe external-sources=x\ndisable=SC2154 !!!\n"),
            ("x.sh", b"#!/bin/sh\necho $1\n"),
        ],
    );
    shellcheckrc_notes_are_dropped_when_the_script_fails = files(
        &["-f", "gcc", "x.sh"],
        &[(".shellcheckrc", b"foo=bar\n"), ("x.sh", b"#!/bin/sh\necho $1\nif\n")],
    );
    shellcheckrc_carriage_return_is_a_problem = files(
        &["-f", "gcc", "x.sh"],
        &[(".shellcheckrc", b"disable=SC2086\r\nfoo=bar\rjunk\n"), ("x.sh", b"#!/bin/sh\necho $1\nif\n")],
    );
    script_disable_covers_shellcheckrc_notes = files(
        &["-f", "gcc", "x.sh"],
        &[(".shellcheckrc", b"foo=bar\nshell=zzz\n"), ("x.sh", b"#!/bin/sh\n# shellcheck disable=SC1107,SC1103\necho $1\n")],
    );
    shellcheckrc_suppresses_dataflow = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"extended-analysis=false\n"), ("x.sh", b"#!/bin/sh\nexit; foo;\n")],
    );
    file_directive_beats_the_shellcheckrc_when_suppressing_dataflow = files(
        &["-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"extended-analysis=true\n"),
            ("x.sh", b"#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;\n"),
        ],
    );
    file_directive_beats_the_shellcheckrc_when_enabling_dataflow = files(
        &["-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"extended-analysis=false\n"),
            ("x.sh", b"#!/bin/sh\n# shellcheck extended-analysis=true\nexit; foo;\n"),
        ],
    );
    flag_beats_the_file_directive_when_enabling_dataflow = files(
        &["--extended-analysis=true", "-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"extended-analysis=false\n"),
            ("x.sh", b"#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;\n"),
        ],
    );
    flag_beats_the_file_directive_when_suppressing_dataflow = files(
        &["--extended-analysis=false", "-f", "json1", "x.sh"],
        &[
            (".shellcheckrc", b"extended-analysis=true\n"),
            ("x.sh", b"#!/bin/sh\n# shellcheck extended-analysis=true\nexit; foo;\n"),
        ],
    );
    file_shell_directive_beats_the_shellcheckrc = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"shell=bash\n"), ("x.sh", b"# shellcheck shell=sh\necho $'x' $1\n")],
    );
    shellcheckrc_shell_beats_the_shebang = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"shell=bash\n"), ("x.sh", b"#!/bin/sh\necho $'x' $1\n")],
    );
    shellcheckrc_allows_external_sources = Case {
        sources: &["./lib.sh"],
        ..files(
            &["-f", "json1", "main.sh"],
            &[
                (".shellcheckrc", b"external-sources=true\n"),
                ("main.sh", b"#!/bin/bash\nsource ./lib.sh\necho \"$v\"\n"),
                ("lib.sh", b"v=$1\n"),
            ],
        )
    };
    file_can_disable_external_sources = Case {
        sources: &["./a.sh"],
        ..files(
            &["-f", "json1", "main.sh"],
            &[
                (".shellcheckrc", b"external-sources=true\n"),
                ("main.sh", b"#!/bin/bash\ntrue\nsource ./a.sh\n# shellcheck external-sources=false\nsource ./b.sh\n"),
                ("a.sh", b"echo $1\n"),
                ("b.sh", b"_=`foo`\n"),
            ],
        )
    };
    file_cannot_enable_external_sources = files(
        &["-f", "json1", "main.sh"],
        &[
            (".shellcheckrc", b"external-sources=false\n"),
            ("main.sh", b"#!/bin/bash\n# shellcheck external-sources=true\nsource ./a.sh\n"),
            ("a.sh", b"true\n"),
        ],
    );
    fuzz_seed_168_backslash_in_a_parameter_expansion = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        ..script(b"${\\v}")
    };
    heredoc_delimiter_with_a_middle_dot = script("#!/bin/sh\ncat <<E\u{b7}F\nx\nE\u{b7}F\ncat <<\"E\u{b7}F\nx\n".as_bytes());
    // ShellCheck calls busybox dash here.
    fuzz_seed_6_heredoc_on_a_coproc = Case {
        shell_names: Some(("dash", "busybox")),
        args: &["-s", "busybox", "-f", "json1", "-"],
        ..script(b"coproc <<EOF\n$r\nEOF")
    };
    fuzz_seed_171_heredoc_on_a_coproc = Case {
        args: &["-s", "ksh", "-f", "json1", "-"],
        ..script(b"coproc <<EOF\n`d`\nEOF")
    };
    fuzz_seed_2_carriage_return_after_a_single_quote = Case {
        args: &["-s", "bash", "-f", "json1", "-"],
        ..script(b"o '$('\r")
    };
    carriage_return_between_words = script(b"#!/bin/sh\necho a\rb\n");
    carriage_return_at_the_end = script(b"#!/bin/sh\necho a\r");
    carriage_return_before_a_blank_line = script(b"#!/bin/sh\necho a\r\r\necho b\n");
    fuzz_seed_172_function_keyword_before_a_paren = Case {
        args: &["-s", "busybox", "-f", "json1", "-"],
        ..script(b"function (")
    };
    fuzz_seed_12_word_after_a_subshell = Case {
        args: &["-s", "sh", "-f", "json1", "-"],
        ..script(b"(x){,}")
    };
    fuzz_seed_13_double_semicolon_after_arithmetic_for = script(b"for((;;i++));;");
    fuzz_seed_15_backtick_after_a_recovered_arithmetic = script(b"`((+))``");
    fuzz_seed_17_backtick_after_a_coproc = Case {
        args: &["-s", "sh", "-f", "json1", "-"],
        ..script(b"`coproc {`${")
    };
    fuzz_seed_20_line_continuation_after_an_assignment = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        ..script(b"o+=\\\nb")
    };
    fuzz_seed_24_index_across_a_line = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        // Dash refuses an index with a line in it too.
        port_only: &[(1, 3054)],
        ..script(b"${arr[]}\"${arr[\n]}\"\nx=(?())var=($var$())")
    };
    fuzz_seed_25_index_across_a_line_in_quotes = Case {
        args: &["-s", "sh", "-f", "json1", "-"],
        // Dash refuses an index with a line in it too.
        port_only: &[(1, 3054)],
        ..script(b"\"${a[\n]}\"\"\"")
    };
    fuzz_seed_26_space_after_a_duplication_operator = Case {
        args: &["-s", "busybox", "-f", "json1", "-"],
        ..script(b">&\t2")
    };
    fuzz_seed_24_arithmetic_or_nested_subshells = Case {
        args: &["-s", "busybox", "-f", "json1", "-"],
        ..script(b"((a=2>))")
    };
    fuzz_seed_185_array_in_a_coproc_brace_group = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        ..script(b"(coproc { x=('")
    };
    unclosed_array_in_a_coproc_brace_group = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        ..script(b"(coproc { x=(a")
    };
    fuzz_seed_185_empty_negation_in_a_backtick = Case {
        args: &["-s", "dash", "-f", "json1", "-"],
        ..script(b"\"`!;done\n`")
    };
    fuzz_seed_185_unterminated_heredoc_before_esac = Case {
        args: &["-s", "sh", "-f", "json1", "-"],
        ..script(b"case ${} in *)<<'h';;esac\nr")
    };
    fuzz_seed_188_brace_after_a_test = Case {
        args: &["-s", "busybox", "-f", "json1", "-"],
        ..script(b"if[$() ]{")
    };
    fuzz_seed_181_line_continuation_ending_a_heredoc_line = script(b"!/h\nt<<EOF\n`d`\\\nEOF");
    line_continuation_ending_a_double_quoted_string = script(b"#!/bin/bash\necho \"$x\\\n\"\n");
    fuzz_seed_12000_unclosed_character_class_in_a_glob = script(b"*[[:ii]");
    duplication_onto_an_fd_variable = script(b"#!/bin/bash\nexec {fd}>/dev/null\necho hi >& {fd}\n");
    escape_sequences_in_echo = script(b"#!/bin/sh\necho 'a\\\\b' \"\\\\x41\" 'c\\x1' 'd\\'\n");
    escape_regex_across_lines = script(b"#!/bin/bash\nPS1='\\[\n\\]'\necho \"$PS1\"\n");
    line_continuation_before_an_assignment_operator = script(b"#!/bin/sh\no\\\n=b\necho \"$o\"\n");
    subshell_followed_by_a_brace_group_word = script(b"#!/bin/bash\n(x){ y; }\n");
    subshell_glued_to_a_bracket = script(b"#!/bin/bash\n(x){[\n");
    arithmetic_for_with_a_newline_before_do = script(b"#!/bin/bash\nfor ((;;))\n\ndo :; done\n");
    arithmetic_for_with_a_semicolon_and_comment = script(b"#!/bin/bash\nfor ((;;)); # c\ndo :; done\n");
    function_named_function = script(b"#!/bin/bash\nfunction(){ :; }\n");
    function_keyword_with_parameters = script(b"#!/bin/bash\nfunction foo (x) { :; }\n");
    // The shell expands `$y`. See PARITY-NOTES.md, `late-here-document`.
    heredoc_inside_a_heredoc_body = Case {
        port_only: &[(4, 2154)],
        ..script(b"#!/bin/bash\ncat <<A\n$(cat <<B\nx $y\nB\n)\nA\n")
    };
    heredoc_on_a_named_coproc = script(b"#!/bin/bash\ncoproc foo { cat <<EOF\n$r\nEOF\n}\n");
    heredoc_in_a_dollar_brace_command = script(b"#!/bin/bash\necho ${ cat <<EOF\n$r\nEOF\n}\n");
    directive_after_an_assignment = script(b"#!/bin/sh\nfoo=$1 # shellcheck disable=SC2034\necho $foo\n");
    directive_before_a_command = script(b"#!/bin/sh\n# shellcheck disable=SC2086\necho $1\n");
    directive_text_in_double_quotes = script(b"#!/bin/sh\necho \"# shellcheck disable=SC2086\" $1\n");
    directive_text_in_single_quotes = script(b"#!/bin/sh\necho '# shellcheck disable=SC2086' $1\n");
    directive_text_in_a_heredoc = script(b"#!/bin/sh\ncat <<EOF\n# shellcheck disable=SC2086\nEOF\necho $1\n");
    directive_text_inside_an_ordinary_comment = script(b"#!/bin/sh\n# not a directive # shellcheck disable=SC2086\necho $1\n");
    directive_after_then = script(b"#!/bin/sh\nif true; then # shellcheck disable=SC2086\n  echo $1\nfi\n");
    directive_after_a_function_brace = script(b"#!/bin/sh\nfoo() { # shellcheck disable=SC2086\n  echo $1\n}\n");
    directive_after_case_in = script(b"#!/bin/sh\ncase $1 in # shellcheck disable=SC2086\n  *) echo $1;;\nesac\n");
    directive_in_an_array = script(b"#!/bin/bash\nx=( # shellcheck disable=SC2086\n)\n");
    directive_capitalized = script(b"#!/bin/sh\necho $1 # ShellCheck disable=SC2086\n");
    directive_after_for_in = script(b"#!/bin/sh\nfor x in # shellcheck disable=SC2086\ndo echo $x; done\n");
    directive_glued_to_a_redirection = script(b"#!/bin/sh\necho $1 2>&1# shellcheck disable=SC2086\n");
    shellcheckrc_huge_disable_range = files(
        &["-f", "json1", "x.sh"],
        &[(".shellcheckrc", b"disable=SC1000-SC1000000000\n"), ("x.sh", b"#!/bin/sh\necho $1\n")],
    );
}
