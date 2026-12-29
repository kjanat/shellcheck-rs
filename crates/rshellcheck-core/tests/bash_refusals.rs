//! SC9003: text that ShellCheck's grammar accepts and bash refuses, through the public API.

use rshellcheck_core::CheckSpec;
use rshellcheck_core::ParsedScript;
use rshellcheck_core::PositionedComment;
use rshellcheck_core::Shell;
use rshellcheck_core::SyntaxError;
use rshellcheck_core::check_script;
use rshellcheck_core::script::syntax_error::ErrorKind;

fn spec(script: &str) -> CheckSpec {
    CheckSpec {
        script: script.to_string(),
        shell_type_override: Some(Shell::Bash),
        ..CheckSpec::default()
    }
}

fn refusals(spec: &CheckSpec) -> Vec<(i64, i64, String)> {
    check_script(spec)
        .comments
        .into_iter()
        .filter(|comment| comment.comment.code == 9003)
        .map(|comment| {
            (
                comment.start.line,
                comment.start.column,
                comment.comment.message,
            )
        })
        .collect()
}

fn syntax_error_in(script: &str) -> Option<SyntaxError> {
    ParsedScript::parse(&spec(script)).syntax_error().cloned()
}

/// Scripts that bash refuses, with the column and the message of SC9003.
const REFUSED: &[(&str, i64, &str)] = &[
    (
        "git[ \"$a\"",
        4,
        "Bash can't read this script: `git[` starts an array index without a closing `]`.",
    ),
    (
        "x=1 a[1; b \"]\"",
        6,
        "Bash can't read this script: `a[` starts an array index without a closing `]`.",
    ),
    (
        "a=(1 [b)",
        6,
        "Bash can't read this script: `[` starts an array index without a closing `]`.",
    ),
    (
        "a=(1 [2]=(3 4))",
        10,
        "Bash refuses this assignment: an array can't hold another array.",
    ),
    (
        "a=(1 (2 3))",
        6,
        "Bash refuses this assignment: an array can't hold another array.",
    ),
    (
        "for x { a; }",
        7,
        "Bash can't read this script: a `{` after the name in a loop needs a `;` or a line feed before it.",
    ),
    (
        "select x  { a; }",
        11,
        "Bash can't read this script: a `{` after the name in a loop needs a `;` or a line feed before it.",
    ),
    (
        "a |then b",
        4,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "x=$(a | done)",
        9,
        "Bash can't read this script: `done` can't start a command.",
    ),
    (
        "let x=$(a | then)",
        13,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "let 'x=1' a[$(a | then)]",
        19,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "let \"x=$(a | then)\"",
        14,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "time time || a",
        6,
        "Bash can't read this script: `time` needs a command before `||`.",
    ),
    (
        "time a | then",
        10,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a[ $(b | then) ]",
        10,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a[ | $(b | then) ]",
        12,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a | time b | then",
        14,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a | time [[ -y $(b | then) ]]",
        22,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        ">f x=1 a[",
        9,
        "Bash can't read this script: `a[` starts an array index without a closing `]`.",
    ),
    (
        "x=(1) a[",
        8,
        "Bash can't read this script: `a[` starts an array index without a closing `]`.",
    ),
    (
        "!let \"a[$(b | then)]\"",
        15,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a | th\\\nen",
        5,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "ti\\\nme && a",
        1,
        "Bash can't read this script: `time` needs a command before `&&`.",
    ),
    (
        "time -p -- [[ -y b ]]",
        15,
        "Bash can't read this script: `-y` is not an operator in `[[ .. ]]`.",
    ),
    (
        "time [[ -y b ]]",
        9,
        "Bash can't read this script: `-y` is not an operator in `[[ .. ]]`.",
    ),
    (
        "a | time b $(c | then)",
        18,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a[$((1+1))",
        2,
        "Bash can't read this script: `a[` starts an array index without a closing `]`.",
    ),
    (
        "!a $(b | then)",
        10,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "(( a[$i + $(b | then) ))",
        17,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "[[[ -n $(a | then) ]]",
        14,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a[ $(case x in x) echo 1;; esac) ]; a | then",
        41,
        "Bash can't read this script: `then` can't start a command.",
    ),
    (
        "a[$(case x in x) echo 1;; esac)",
        2,
        "Bash can't read this script: `a[` starts an array index without a closing `]`.",
    ),
    (
        "! fi",
        3,
        "Bash can't read this script: `fi` can't start a command.",
    ),
    (
        "a | in",
        5,
        "Bash can't read this script: `in` can't start a command.",
    ),
    (
        "[[ $a -xz b ]]",
        7,
        "Bash can't read this script: `-xz` is not an operator in `[[ .. ]]`.",
    ),
    (
        "[[ -y $a ]]",
        4,
        "Bash can't read this script: `-y` is not an operator in `[[ .. ]]`.",
    ),
    (
        "time || a",
        1,
        "Bash can't read this script: `time` needs a command before `||`.",
    ),
    (
        "! time \\\n | a",
        3,
        "Bash can't read this script: `time` needs a command before `|`.",
    ),
    (
        "x=$(time)",
        5,
        "Bash can't read this script: `time` needs a command before `)`.",
    ),
];

#[test]
fn each_form_that_bash_refuses_gets_one_error_at_its_text() {
    for (script, column, message) in REFUSED {
        assert_eq!(
            refusals(&spec(script)),
            [(1, *column, message.to_string())],
            "{script}"
        );
    }
}

/// Bash runs the first four, and stops at the `done` or the second `then` in the others.
#[test]
fn a_keyword_that_a_line_continuation_splits_is_no_command() {
    let places = |script: &str| -> Vec<(i64, i64)> {
        let refusals = refusals(&spec(script)).into_iter();
        refusals.map(|(line, column, _)| (line, column)).collect()
    };
    for script in [
        "i\\\nf true; th\\\nen echo ok; fi",
        "true && i\\\nf true; th\\\nen echo ok; f\\\ni",
        "whi\\\nle false; d\\\no echo ok; do\\\nne",
        "time i\\\nf true; th\\\nen echo ok; fi",
    ] {
        assert_eq!(places(script), [], "{script}");
        assert_eq!(syntax_error_in(script), None, "{script}");
    }
    for (script, stop) in [
        ("i\\\nf true; th\\\nen echo ok; fi; done", 31..35),
        ("i\\\nf true; th\\\nen echo ok; fi\ntrue; then a", 36..40),
    ] {
        assert_eq!(places(script), [], "{script}");
        assert_eq!(syntax_error_in(script).unwrap().byte_range, stop);
    }
    // Bash reads each of these keywords, and stops at a later word or at the end.
    for (script, blamed) in [
        ("if true; then echo a; e\\\nlif false; echo b; fi", "elif"),
        ("i\\\nf true; th\\\nen echo a", "if"),
        ("whi\\\nle true; d\\\no echo a; }", "do"),
        ("i\\\nf true; th\\\nen echo a; e\\\nlse echo b", "if"),
        ("fo\\\nr x\nin a; do b; done; }", "}"),
        ("echo $(i\\\nf true; th\\\nen echo a)", "if"),
    ] {
        assert_eq!(places(script), [], "{script}");
        let range = syntax_error_in(script).unwrap().byte_range;
        assert_eq!(script[range].replace("\\\n", ""), blamed, "{script}");
    }
    // Each `then` belongs to nothing, and the parser stops there as at a whole one.
    for script in [
        "true; th\\\nen echo ok",
        "echo i\\\nf; th\\\nen echo ok",
        "x=1 i\\\nf true; th\\\nen echo ok",
    ] {
        assert_eq!(places(script), [], "{script}");
        let range = syntax_error_in(script).unwrap().byte_range;
        assert_eq!(&script[range], "th\\\nen", "{script}");
    }
    let error = syntax_error_in("i\\\nf true; th\\\nen fi").unwrap();
    assert_eq!(error.byte_range, 11..17);
}

/// ShellCheck reads the split keyword as a command, and the script around it as valid. bash and dash
/// stop, as at the same script without the line continuation.
#[test]
fn a_script_that_only_shellcheck_accepts_gets_the_errors_of_the_shell() {
    for script in [
        "while a; do b; d\\\none; done",
        "if true; then a; e\\\nlif b; fi",
        "if a; then b; f\\\ni; fi",
        "f() { while a; do b; do\\\nne; done; }",
    ] {
        for shell in [Shell::Bash, Shell::Dash] {
            let codes = |script: &str| -> Vec<i64> {
                let spec = CheckSpec {
                    shell_type_override: Some(shell),
                    ..spec(script)
                };
                let comments = check_script(&spec).comments.into_iter();
                comments.map(|comment| comment.comment.code).collect()
            };
            let codes_of_the_split_script = codes(script);
            assert!(
                [1072, 1089]
                    .iter()
                    .any(|code| codes_of_the_split_script.contains(code)),
                "{script} {codes_of_the_split_script:?}"
            );
            assert_eq!(
                codes_of_the_split_script,
                codes(&script.replace("\\\n", "")),
                "{script}"
            );
        }
    }
    let places = |script: &str| -> Vec<(i64, i64)> {
        let refusals = refusals(&spec(script)).into_iter();
        refusals.map(|(line, column, _)| (line, column)).collect()
    };
    assert_eq!(places("{ a; d\\\none; }"), []);
    assert_eq!(places("while a; do b; d\\\none; done; a | then b"), []);
    // A directive hides the errors, as in every script.
    let hidden = "# shellcheck disable=SC1089\nwhile a; do b; d\\\none; done";
    let is_1089 = |comment: &PositionedComment| comment.comment.code == 1089;
    assert!(!check_script(&spec(hidden)).comments.iter().any(is_1089));
}

/// The parser reads the text of the trap without its quotes and escapes. There the `then` stands
/// where the script has the one that bash refuses.
#[test]
fn a_keyword_in_the_text_of_a_trap_hides_no_refusal() {
    for script in [
        "trap $'if true;\\n    then :; fi' EXIT\na | then b",
        "trap $'i\\\nf true;\\n    then :; fi' EXIT\na | then b",
    ] {
        let start = script.rfind("then").unwrap();
        let line = i64::try_from(script.lines().count()).unwrap();
        let message = "Bash can't read this script: `then` can't start a command.";
        assert_eq!(refusals(&spec(script)), [(line, 5, message.to_string())]);
        let error = syntax_error_in(script).unwrap();
        assert_eq!(error.byte_range, start..start + "then".len());
    }
}

#[test]
fn nothing_after_an_unclosed_index_gets_an_error() {
    let places = |script: &str| -> Vec<(i64, i64)> {
        refusals(&spec(script))
            .into_iter()
            .map(|(line, column, _)| (line, column))
            .collect()
    };
    assert_eq!(places("a | then\nb[1\nc[2\na | then\n"), [(1, 5), (2, 2)]);
    assert_eq!(places("a | then\na | fi\n"), [(1, 5), (2, 5)]);
    assert_eq!(places("a\\\nb[1"), [(2, 2)]);
    assert_eq!(places("a[ ; if:; ]\na | then"), [(2, 5)]);
    assert_eq!(places("a[ $(if[[ b ]] then [[ -y c ]] fi) ]\na | then"), []);
    assert_eq!(places("a=($\\\n(b) (1 2))"), [(2, 5)]);
    assert_eq!(places("a=($\\\n(( 1 )) [[ )"), [(2, 9)]);
    let error = syntax_error_in("a=(\\$(b))").unwrap();
    assert_eq!((error.code, error.byte_range), (9003, 5..6));
    assert_eq!(places("a[$\\\n{v:-[}"), [(1, 2)]);
    assert_eq!(places("[[ -y == ]\\\n]"), [(1, 4)]);
    assert_eq!(
        places("x\n# shellcheck disable=SC9003\na | then\nb | then"),
        [(4, 5)]
    );
    assert_eq!(places("x\n# shellcheck disable=SC9003\na[\nb | then"), []);
    assert_eq!(places("time -\\\np [[ -y b ]]"), [(2, 6)]);
    assert_eq!(places("echo `[[ a ]`\na | then"), [(2, 5)]);
    assert_eq!(
        places("cat <<E\n$(if[[ a ]]; then b; fi)\nE\na | then"),
        [(4, 5)]
    );
    assert_eq!(places("[[ -y == # a\n]]"), [(1, 4)]);
    assert_eq!(places("a \\\\\nb[1"), [(2, 2)]);
    assert_eq!(
        places("a[ # $(case x in x) b;; esac) ]\na | then\n"),
        [(2, 5)]
    );
}

const ACCEPTED: &[&str] = &[
    "a[1]=2",
    "a[1 + 2]",
    "a[$(b \"]\" ')')]=1",
    "a[$(case x in x) b;; esac)]=1",
    "a[$(cat <<EOF\n)[\nEOF\n)]",
    "a[$(# \"\nb)]",
    "a[$(b; # ]\n)]",
    "a[$(b#\"]\")]",
    "a[<(echo [)]",
    "a[>(echo ])]",
    "a[b[1]]=1",
    "let 'a[$(a | then)]'",
    "let 'x=1' 'a[$(a | then)]'",
    "let ' a[$(a | then)]'",
    "let '1 + a[$(a | then)]'",
    "let 'x=$(a | then)' 'y=1'",
    "a['$(a | then)']=1",
    "a[']']",
    "a[1 # ]",
    "echo a[1",
    "declare a[1",
    "1a[1",
    "a-b[1",
    "x=(b[1 c)",
    "x=([1]=a [2]='(b c)')",
    "case x in a[1) b;; esac",
    "a | \\then",
    "a | 'then'",
    "a | \\time",
    "\\a[1",
    ">f then",
    "x=1 then",
    "echo then",
    "time",
    "time; a",
    "time & a",
    "time # || a",
    "a | time || b",
    "a | time time || b",
    "a | time then",
    "a | time ! time || b",
    "a | time b[1",
    "!let 'a[$(b | then)]'",
    "[[ a && ! ! -a b ]]",
    "[[ ( ! ! -a b ) ]]",
    "[[ (! ! -a b) ]]",
    "[[ ] >=\n]]",
    "x=1 >f y=2 a[",
    "a=($\\\n(b))",
    "a=($\\\n(b)[[ )",
    "a=($\\\n(( 1 )) [ ])",
    "a=([[ ][2]=(3) ])",
    "a[$\\\n{v:-[}]",
    "[\\\n[[ -y b ]]",
    "[[ -y\\\n=a ]]",
    "true\n# shellcheck disable=SC9003\na[ ; b | then ]",
    "[[ a && ! # b\n! -a c ]]",
    "[[ a || ! ! ! -a b ]]",
    "a | th\\\\\nen",
    "a[ # $(cat <<E\n)]\nE\n) ]",
    "a[$((a) b)]",
    "[[ ! ! -y = b ]]",
    "time -v [[ -y b ]]",
    "time -p -p [[ -y b ]]",
    "{[[ a ]] } [[ -y b ]]",
    "if[[ a ]] then [[ -y b ]] fi",
    "if a; then b; elif[[ c ]] then [[ -y d ]]; fi",
    "[[ a &&! \\\n! -a b ]]",
    "x=1 >f a[",
    "x=(1)a[",
    "x=(1)\\\na[",
    "a | time [[ -y b ]] || c",
    "x=1 time [[ -y b ]]",
    "coproc time || b",
    ">f | time coproc in b",
    "a[$($${)]",
    "[[ -y =~ ||a ]]",
    "[[ ! ! -a b ]]",
    "coproc time time || b",
    "x=1 time time || b",
    ">f time time || b",
    "\\time time || b",
    "[[ -y=a ]]",
    "[[ -y == a ]]",
    "[[ -abc == -abc ]]",
    "a[$$((==2]",
    "a[\n]]",
    "a[ | }\n]",
    "a[($((#));$((#))]",
    "a[$(echo \\ #)]",
    "a[(; a | then$[ case x in x) b;; esac${]]",
    "a[ | $[ <( ]]",
    "a[ | $[ $[ 1 ] ]]",
    "a[ # $(echo \\ #)\n]",
    "a[ # $(echo b\\\n#)\n]",
    "a[(\n$((${b)))]",
    "a[ )$(()${)b]",
    "let \"x=$(echo \"'\" )\" 'a[$(a | then)]'",
    "a=([ $(b)(1) ] 1)",
    "a=([$'\\'' [2]=(3) ])",
    "!! time && a",
    "a=([\\$'\\'])",
    "a[$$'\\']",
    "!then",
    "!a[ b",
    "a | !fi",
    "[[[ -x a ]]",
    "[[+= -x a ]]",
    "[[ $a >=$b ]]",
    "[[ $a <=b ]]",
    "echo $((a) b[)",
    "time a || b",
    "time >f || b",
    "[ a -xz b ]",
    "[[ ! -e a && a -nt b || -v c ]]",
    "[[ -R a ]]",
    "(( a[$i ))",
    "echo `a | then`",
    "cat <<EOF\n$(a | then)\nEOF",
    "[[ ! ! -v b ]]",
];

#[test]
fn text_after_a_keyword_without_a_space_gets_no_error() {
    let script = "a | then\nif[[ a ]] then [[ -y b ]] fi\n";
    let places: Vec<i64> = refusals(&spec(script))
        .iter()
        .map(|(line, ..)| *line)
        .collect();
    assert_eq!(places, [1]);
}

#[test]
fn text_that_bash_accepts_gets_no_sc9003() {
    for script in ACCEPTED {
        assert_eq!(refusals(&spec(script)), [], "{script}");
        let error = syntax_error_in(script);
        assert_ne!(error.map(|error| error.code), Some(9003), "{script}");
    }
}

/// Scripts that `bash -O extglob -n` accepts and this parser reads in another way than bash.
const READ_IN_ANOTHER_WAY: &[(&str, &[&str])] = &[
    (
        "bash ends a word at a space, a tab, a line feed and an operator, and nowhere else",
        &[
            ": | !\u{a0}then",
            ": | then\u{a0}b",
            ":|\u{2003}then",
            ": | then\r",
            "time\u{a0}a[",
            "[[ -y\u{a0}! ]]",
            "[[ -i\u{a0}y ]]",
            "[[ -E\u{c} ]]",
            "[[\u{b} -Q = ]",
            "[[ -y`b` ]]",
            "[[ -y == ]]x ]]",
            "[[ -y == ]]\"\" ]]",
            "[[ -y == ]][ ]]",
            "[[ -y == ]]#x ]]",
            "[[ -y == ]]\u{a0}x ]]",
            "\r\n]]\r",
        ],
    ),
    (
        "a line continuation joins the start of a word",
        &[
            "$\\\n{ a | then b; }",
            "$\\\n[1 | then ]",
            "a $\\\n{ b | then; }",
        ],
    ),
    (
        "a compound command after `coproc`",
        &[
            "coproc [[\nx == b\n]]; ]]=",
            "coproc for i\nin; do \"$[a#]\"; done",
        ],
    ),
    (
        "arithmetic, an extended glob and an argument in quotes are text",
        &[
            "echo $(( { <(a | then b); } ))",
            "echo $(( ${ <(a | then b); } }))",
            "cat <(( a | then b ))",
            "cat <(( { <(a | then b); } ))",
            "!(a | then b)",
            "x | time !(a | then)",
            "echo ${x:-$<(( ${ { a; } | then b; } ))}",
            "let \" ${ { a; } | then b; }\"",
            "let 'a' \" ${ { a; } | then; }\"",
            "let >\"x=$(echo \"'\" )\u{a0}\" 'a[$(a | then)]'",
        ],
    ),
    (
        "an index ends in another place",
        &["a=(1)b x[$c | ]] ]", "a[1 # ]|| $[ <(\n ]]"],
    ),
    (
        "a backslash at the end of a comment joins no lines",
        &["#\\\na[ | then ]", "x # y\\\na[ | then ]"],
    ),
    (
        "a `#` behind a `=` starts a value and no comment",
        &["a[1]=#b\\\n ]]", "export a+=\\\n#b\\\n ]]"],
    ),
    (
        "a directive hides that the parser reads on in another way",
        &[
            "# shellcheck disable=SC1018\na |\u{a0}b; c |\u{a0}then",
            "# shellcheck disable=SC1018\necho a; \u{a0}x[ b",
        ],
    ),
];

#[test]
fn text_that_bash_reads_in_another_way_gets_no_sc9003() {
    for (reason, scripts) in READ_IN_ANOTHER_WAY {
        for script in *scripts {
            let found = refusals(&spec(&format!("{script}\n")));
            assert!(found.is_empty(), "{reason}: {script:?}: {found:?}");
        }
    }
}

/// Bash 5.2 reads `${ ..; }` as the text of a parameter expansion: `bash -n` accepts each of
/// these, and the expansion fails when it runs. A `$(..)` in that text is still a command.
#[test]
fn text_in_a_brace_command_expansion_gets_no_sc9003() {
    for script in [
        "echo ${ a | then b; }",
        "echo \"${ a | then b; }\"",
        "echo ${| a | then b; }",
        "echo ${\nl[\n}",
        "echo ${ a=(1 (2 3)); }",
        "echo ${ echo $(echo ${ a | then b; }); }",
        // None of these `}` ends the text.
        "echo ${ a '}' | then b; }",
        "echo ${ a \\} | then b; }",
        "echo ${ a \"${b}\" \"}\" | then b; }",
        "echo ${ a $(b '}') | then b; }",
        "echo ${ $(( ${ a; } )); b | then c; }",
        "echo ${ x[$[${ a; }]]=1; b | then c; }",
        // The first `}` does, and the rest is text in the quotes.
        "echo \"${ { a; } | then b; }\"",
        // The same in arithmetic, `${..}`, an index and an argument of `let`.
        "echo $(( ${ { a; } | then b; } ))",
        "echo \"$(( ${ { a; } | then b; } ))\"",
        "(( x = (${ { a; } | then b; }) ))",
        "for (( ; ; ${ { a\n} | then b\n} )); do c; done",
        "echo $[ ${ { a; } | then b; } ]",
        "echo ${x:-${ { a; } | then b; }}",
        "echo \"${x:-${ { a; } | then b; }}\"",
        "echo ${x:${ { a; } | then b; }}",
        "echo ${x[${ { a; } | then b; }]}",
        "echo ${x:-$(( ${ { a; } | then b; } ))}",
        "x[${ { a; } | then b; }]=1",
        "y=1 x[${ { a; } | then b; }]=1",
        ">f x[${ { a; } | then b; }]",
        "x=([${ { a; } | then b; }]=1)",
        "let \"x = ${ { a; } | then b; }\"",
        "let \"y=1\"+\"${ { a; } | then b; }\"",
        "[[ a =~ (${ { a; } | then b; }) ]]",
        "[[ a == @(${ { a; } | then b; }) ]]",
        "echo $(( ${ $(( ${ a; } )); { b; } | then c; } ))",
        "echo ${x:-${ $(( ${ a; } )); { b; } | then c; }}",
        "x[${ $(( ${ a; } )); { b; } | then c; }]=1",
        "let \"x = ${ $(( ${ a; } )); { b; } | then c; }\"",
        // The second quote ends the text, and the third one starts another.
        "echo \"${x:-\"${ { a; }; \"${y}\"; z=\"$x\" | then b\n}\"}\"",
        // The `]` in the test ends the index, and the `}]=1` starts no command.
        "x[${ [[ ${ { a; }; { b; } | then c; } ]]; }]=1",
        // In arithmetic `<(` is text, and in a group `$(` is too.
        "echo $(( ${ <(a | then b); } ))",
        "[[ a =~ (x$(a | then b)) ]]",
    ] {
        assert_eq!(refusals(&spec(script)), [], "{script:?}");
    }
    assert_eq!(
        refusals(&spec("echo ${ $(a | then b); }")),
        [(
            1,
            15,
            "Bash can't read this script: `then` can't start a command.".to_string()
        )]
    );
}

/// Bash 5.2 refuses this: the inner `${ ..; }` ends the text of the outer one, so the `then` and the
/// `))` are read as commands. The check takes the arithmetic for one and gives nothing, a limit
/// that `docs/diagnostics.md` names.
#[test]
fn arithmetic_in_the_text_of_a_command_expansion_gets_no_sc9003() {
    let script = "${ (( x = (${ { a; } | then b; }) )); }";
    assert_eq!(refusals(&spec(script)), []);
}

/// Bash 5.2 ends `${ ..; }` at the first `}` and reads the rest as commands. `bash -n` names the
/// reported token for each of these.
#[test]
fn text_after_the_first_brace_of_a_command_expansion_gets_sc9003() {
    let then = "Bash can't read this script: `then` can't start a command.";
    let array = "Bash refuses this assignment: an array can't hold another array.";
    for (script, column, message) in [
        ("echo ${ { a; } | then b; }", 18, then),
        ("echo ${ a {b,c} | then b; }", 19, then),
        ("echo ${ { a | then b; } | then b; }", 27, then),
        ("echo ${ { a; }; a=(1 (2)); }", 22, array),
        ("echo ${ a() { b; }; a=(1 (2 3)); }", 26, array),
        // The `}` in the arithmetic is not the first one of the text.
        ("echo ${ $(( ${ a; } )); { b; } | then c; }", 34, then),
        ("echo ${ $[ ${ a; } ]; { b; } | then c; }", 32, then),
        ("echo ${ x[$(( ${ a; } ))]=1; { b; } | then c; }", 39, then),
        // Next to or in what bash reads as text, commands start again.
        ("echo \"$x\"${ { a; } | then b; }\"$y\"", 22, then),
        ("echo $((1))${ { a; } | then b; }", 24, then),
        ("x[1]=${ { a; } | then b; }", 18, then),
        ("declare x[${ { a; } | then b; }]=1", 23, then),
        ("y=1 >f x[${ { a; } | then b; }]=1", 22, then),
        ("let x=${ { a; } | then b; }", 19, then),
        ("let \"y=1\"+${ { a; } | then b; }+\"z\"", 23, then),
        ("for (( ; ; )); do ${ { a; } | then b; }; done", 31, then),
        ("echo $(( $(echo ${ { a; } | then b; }) ))", 29, then),
        ("echo \"$(echo ${ { a; } | then b; })\"", 26, then),
        ("x[$(echo ${ { a; } | then b; })]=1", 22, then),
        ("echo ${x:-<(echo ${ { a; } | then b; })}", 30, then),
        ("[[ a =~ (\"$(a | then b)\") ]]", 17, then),
        // Bash finds no `))` after the `)` of the pattern, and reads subshells.
        (
            "(( ${ case a in a) b;; esac; { c; } | then d; } ))",
            39,
            then,
        ),
        // Bash looks for the end of the `$(` in the comment too, and finds none.
        ("echo ${ a | then b; # $((\n }", 13, then),
        ("echo ${ a | then b; # $(if)\n }", 13, then),
    ] {
        assert_eq!(
            refusals(&spec(script)),
            [(1, column, message.to_string())],
            "{script:?}"
        );
    }
}

#[test]
fn only_a_bash_script_gets_sc9003() {
    let script = "a=(1 [2]=(3 4))\n";
    for shell in [Shell::Ksh, Shell::Dash, Shell::Sh, Shell::BusyboxSh] {
        let spec = CheckSpec {
            shell_type_override: Some(shell),
            ..spec(script)
        };
        assert_eq!(refusals(&spec), [], "{shell:?}");
    }
    let without_a_shell = |script: &str| CheckSpec {
        shell_type_override: None,
        ..spec(script)
    };
    assert_eq!(refusals(&without_a_shell(script)).len(), 1);
    assert_eq!(
        refusals(&without_a_shell(&format!("#!/bin/zsh\n{script}"))),
        []
    );
    assert_eq!(
        refusals(&without_a_shell(&format!("#!/bin/bash\n{script}"))).len(),
        1
    );
}

#[test]
fn a_directive_hides_the_comment_and_the_syntax_error() {
    for script in [
        "# shellcheck disable=SC9003\na | then\n",
        "b\n# shellcheck disable=SC9003\na | then\n",
    ] {
        assert_eq!(refusals(&spec(script)), [], "{script}");
        assert_eq!(syntax_error_in(script), None, "{script}");
    }
}

#[test]
fn another_error_on_the_same_operator_replaces_the_comment() {
    let codes = |script: &str| -> Vec<i64> {
        check_script(&spec(script))
            .comments
            .iter()
            .map(|comment| comment.comment.code)
            .collect()
    };
    for (script, code) in [
        ("[[ $a -a $b ]]", 2108),
        ("[[ $a == ! -a $b ]]", 2108),
        ("[[ -n ! -o $b ]]", 2110),
        ("[[ !\\\n! -a $b ]]", 2108),
        ("[[ $a <= $b ]]", 2122),
    ] {
        let codes = codes(script);
        assert!(codes.contains(&code), "{script} {codes:?}");
        assert!(!codes.contains(&9003), "{script} {codes:?}");
        assert_eq!(syntax_error_in(script).map(|error| error.code), Some(9003));
    }
}

#[test]
fn the_syntax_error_holds_the_kind_and_the_bytes() {
    let error = syntax_error_in("é; git[ a\n").unwrap();
    let bracket = ErrorKind::Unclosed {
        opening: "[",
        closing: "]",
    };
    assert_eq!(error.kind, bracket);
    assert_eq!((error.byte_range, error.stopped_at), (7..8, 11));
    assert!(error.stops_the_shell);

    let error = syntax_error_in("a=(1 (2))\na | fi\n").unwrap();
    assert_eq!(error.kind.to_string(), "unexpected `(`");
    assert_eq!(error.byte_range, 5..6);
    assert!(!error.stops_the_shell);

    let error = syntax_error_in("a | fi\n").unwrap();
    assert_eq!(error.kind.to_string(), "`fi` without a matching `if`");

    let error = syntax_error_in("time && a\n").unwrap();
    assert_eq!(error.kind.to_string(), "missing command after `time`");
}

#[test]
fn the_first_of_two_syntax_errors_wins() {
    let script = "a | then\n(`fi`)\n";
    assert_eq!(syntax_error_in(script).unwrap().byte_range, 4..8);
    let script = "(`fi`)\na | then\n";
    assert_eq!(syntax_error_in(script).unwrap().byte_range, 2..4);
}

#[test]
fn a_test_can_break_its_line_only_where_bash_reads_on() {
    let place = |script: &str| -> Vec<(i64, i64)> {
        let refusals = refusals(&spec(script)).into_iter();
        refusals.map(|(line, column, _)| (line, column)).collect()
    };
    for refused in [
        "[[ -f\n$1 ]]",
        "[[ -f #c\n$1 ]]",
        "[[ $1\n]]",
        "[[ $1 #c\n]]",
        "[[ $1\n\n]]",
        "[[ $1\n&& y ]]",
        "[[ $1\n|| y\n]]",
    ] {
        assert_eq!(place(refused), [(1, 4)], "{refused}");
    }
    for refused in [
        "[[ a =\nb ]]",
        "[[ a = #c\nb ]]",
        "[[ a <\nb ]]",
        "[[ a =~\nb ]]",
        "[[ ! -f\nx ]]",
        "[[ ! $1\n]]",
        "[[ ( $1\n) ]]",
    ] {
        assert_eq!(place(refused), [(1, 6)], "{refused}");
    }
    for accepted in [
        "[[ -f \\\n$1 ]]",
        "[[ x \\\n]]",
        "[[ a ]\\\n]",
        "[[ x && #c\ny ]]",
        "[[ !\nx ]]",
        "[[ (\nx ) ]]",
        "[[ ( -f x\n) ]]",
        "[[ ( x )\n&& y ]]",
        "[[ -f x\n&& y ]]",
        "[[ a = b\n#c\n|| y ]]",
        "[[ -n 'a\nb' ]]",
        "[[ 'a\nb' ]]",
        "[[ \n-f x ]]",
        "[ -f \\\nx ]",
    ] {
        assert_eq!(place(accepted), [], "{accepted}");
        assert!(syntax_error_in(accepted).is_none(), "{accepted}");
    }
}
