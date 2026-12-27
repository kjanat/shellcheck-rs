//! Parser unit tests (ports of the `Parser.hs` props and regression cases).
use super::*;
use reblessive::Stk;

pub(super) fn parses_cleanly<T>(
    script: &str,
    parser: impl AsyncFnOnce(&mut Parser, &mut Stk) -> PResult<T>,
) -> Option<bool> {
    let mut p = Parser::new("-", script);
    let parsed = reblessive::Stack::new()
        .enter(|stk| parser(&mut p, stk))
        .finish();
    if parsed.is_err() || p.has_committed_failure() || !p.eof() {
        return None;
    }
    Some(p.notes.is_empty() && p.problems.is_empty())
}

pub(super) fn is_ok<T>(
    script: &str,
    parser: impl AsyncFnOnce(&mut Parser, &mut Stk) -> PResult<T>,
) -> bool {
    parses_cleanly(script, parser) == Some(true)
}

pub(super) fn is_warning<T>(
    script: &str,
    parser: impl AsyncFnOnce(&mut Parser, &mut Stk) -> PResult<T>,
) -> bool {
    parses_cleanly(script, parser) == Some(false)
}

pub(super) fn is_not_ok<T>(
    script: &str,
    parser: impl AsyncFnOnce(&mut Parser, &mut Stk) -> PResult<T>,
) -> bool {
    parses_cleanly(script, parser).is_none()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod spacing_tests {
    use super::*;

    #[test]
    fn prop_spacing1() {
        assert!(is_ok("  \\\n # Comment", async |p, _stk| {
            p.spacing();
            Ok(())
        }));
    }
    #[test]
    fn prop_spacing2() {
        assert!(is_ok("# We can continue lines with \\", async |p, _stk| {
            p.spacing();
            Ok(())
        }));
    }
    #[test]
    fn prop_spacing3() {
        assert!(is_warning(
            "   \\\n #  --verbose=true \\",
            async |p, _stk| {
                p.spacing();
                Ok(())
            }
        ));
    }
    #[test]
    fn prop_allspacing() {
        assert!(is_ok("#foo", async |p, stk| {
            p.allspacing(stk).await;
            Ok(())
        }));
    }
    #[test]
    fn prop_allspacing2() {
        assert!(is_ok(" #foo\n # bar\n#baz\n", async |p, stk| {
            p.allspacing(stk).await;
            Ok(())
        }));
    }
    #[test]
    fn prop_allspacing3() {
        assert!(is_ok("#foo\n#bar\n#baz\n", async |p, stk| {
            p.allspacing(stk).await;
            Ok(())
        }));
    }
    #[test]
    fn prop_readAnyComment() {
        assert!(is_ok("# Comment", async |p, _stk| p.read_any_comment()));
    }
}

#[test]
fn lookahead_restores_context_frames_even_when_the_prefix_was_replaced() {
    let mut parser = Parser::new("-", "echo hello");
    for _ in 0..200 {
        parser.push_ctx(Some(Construct::Subshell));
    }
    let before = parser.contexts.clone();
    let answer = reblessive::Stack::new()
        .enter(|stk| {
            parser.peek_ahead(stk, async |p, _stk| {
                p.contexts.truncate(10);
                p.push_ctx(Some(Construct::BraceGroup));
                p.commit();
                Err::<(), ()>(())
            })
        })
        .finish();
    assert!(answer.is_none());
    assert_eq!(parser.contexts, before);
    assert!(!parser.committed);
    assert!(parser.frozen_contexts.is_none());
}

#[test]
fn deeply_nested_if_statements_parse_without_losing_contexts() {
    // Test threads have a smaller stack than the CLI's main thread. Parsing
    // is recursive; this test measures correctness rather than stack size.
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            let script = format!(
                "#!/bin/bash\n{}:\n{}",
                "if true; then\n".repeat(800),
                "fi\n".repeat(800)
            );
            let result = parse_script_spec(&ParseSpec {
                filename: "nested.sh".to_string(),
                script,
                ..ParseSpec::default()
            });
            assert!(result.root.is_some());
            assert!(result.notes.is_empty(), "{:?}", result.notes);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_long_statement_list_parses_in_constant_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            let script = format!("#!/bin/bash\n{}", "echo \"$a\"; echo b &\n".repeat(10_000));
            let result = parse_script_spec(&ParseSpec {
                filename: "long.sh".to_string(),
                script,
                ..ParseSpec::default()
            });
            let root = result.root.unwrap();
            let InnerToken::T_Annotation { token, .. } = &*root.inner else {
                panic!("root is not an annotation");
            };
            let InnerToken::T_Script { commands, .. } = &*token.inner else {
                panic!("annotation holds no script");
            };
            assert_eq!(commands.len(), 20_000);
            assert!(matches!(&*commands[1].inner, InnerToken::T_Backgrounded(_)));
            assert!(result.notes.is_empty(), "{:?}", result.notes);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[cfg(test)]
mod arith_tests {
    use super::*;

    /// Mirrors `isOk readArithmeticContents s`: the parser succeeds, consumes
    /// all input (`>> eof`), and produces no notes or problems.
    fn arith_ok(script: &str) -> bool {
        is_ok(script, Parser::read_arithmetic_contents)
    }

    #[test]
    fn prop_a1() {
        assert!(arith_ok(" n++ + ++c"));
    }
    #[test]
    fn prop_a2() {
        assert!(arith_ok("$N*4-(3,2)"));
    }
    #[test]
    fn prop_a3() {
        assert!(arith_ok("n|=2<<1"));
    }
    #[test]
    fn prop_a4() {
        assert!(arith_ok("n &= 2 **3"));
    }
    #[test]
    fn prop_a5() {
        assert!(arith_ok("1 |= 4 && n >>= 4"));
    }
    #[test]
    fn prop_a6() {
        assert!(arith_ok(" 1 | 2 ||3|4"));
    }
    #[test]
    fn prop_a7() {
        assert!(arith_ok("3*2**10"));
    }
    #[test]
    fn prop_a8() {
        assert!(arith_ok("3"));
    }
    #[test]
    fn prop_a9() {
        assert!(arith_ok("a^!-b"));
    }
    #[test]
    fn prop_a10() {
        assert!(arith_ok("! $?"));
    }
    #[test]
    fn prop_a11() {
        assert!(arith_ok("10#08 * 16#f"));
    }
    #[test]
    fn prop_a12() {
        assert!(arith_ok("\"$((3+2))\" + '37'"));
    }
    #[test]
    fn prop_a13() {
        assert!(arith_ok("foo[9*y+x]++"));
    }
    #[test]
    fn prop_a14() {
        assert!(arith_ok("1+`echo 2`"));
    }
    #[test]
    fn prop_a15() {
        assert!(arith_ok("foo[`echo foo | sed s/foo/4/g` * 3] + 4"));
    }
    #[test]
    fn prop_a16() {
        assert!(arith_ok("$foo$bar"));
    }
    #[test]
    fn prop_a17() {
        assert!(arith_ok("i<(0+(1+1))"));
    }
    #[test]
    fn prop_a18() {
        assert!(arith_ok("a?b:c"));
    }
    #[test]
    fn prop_a19() {
        assert!(arith_ok("\\\n3 +\\\n  2"));
    }
    #[test]
    fn prop_a20() {
        assert!(arith_ok("a ? b ? c : d : e"));
    }
    #[test]
    fn prop_a21() {
        assert!(arith_ok("a ? b : c ? d : e"));
    }
    #[test]
    fn prop_a22() {
        assert!(arith_ok("!!a"));
    }
    #[test]
    fn prop_a23() {
        assert!(arith_ok("~0"));
    }
}

#[cfg(test)]
mod redirect_heredoc_tests {
    use super::*;

    // Collect every token whose inner matches the predicate, with its span.
    fn spans_of<F>(script: &str, pred: F) -> Vec<(i64, i64, i64, i64)>
    where
        F: Fn(&InnerToken) -> bool,
    {
        let out = parse_script("-", script);
        let root = out.root.expect("parse produced a tree");
        let mut found = Vec::new();
        root.visit_preorder(&mut |t| {
            if pred(&t.inner)
                && let Some((s, e)) = out.positions.get(&t.id)
            {
                found.push((s.line, s.column, e.line, e.column));
            }
        });
        found
    }

    fn has_problem(script: &str, code: i64) -> bool {
        let out = parse_script("-", script);
        out.notes.iter().any(|n| n.code == code)
    }

    // gap 1: `&>` / `&>>` combined redirect

    #[test]
    fn ampersand_redirect_is_single_fd_redirect() {
        // `&>bar` is one T_FdRedirect (fd = "&"), not `&` + `>bar`.
        let redirs = spans_of("ls &>bar", |i| matches!(i, InnerToken::T_FdRedirect { .. }));
        assert_eq!(redirs.len(), 1, "expected one T_FdRedirect for &>");
        // fd source is "&"
        let out = parse_script("-", "ls &>bar");
        let root = out.root.unwrap();
        let mut fds = Vec::new();
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_FdRedirect { fd, .. } = &*t.inner {
                fds.push(fd.clone());
            }
        });
        assert_eq!(fds, vec!["&".to_string()]);
        // Not backgrounded.
        let bg = spans_of("ls &>bar", |i| matches!(i, InnerToken::T_Backgrounded(_)));
        assert!(bg.is_empty(), "`&>` must not parse as backgrounding");
    }

    #[test]
    fn ampersand_dgreat_redirect() {
        let out = parse_script("-", "ls &>>bar");
        let root = out.root.unwrap();
        let mut ops = Vec::new();
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_IoFile { op, .. } = &*t.inner {
                ops.push(matches!(*op.inner, InnerToken::T_DGREAT));
            }
        });
        assert_eq!(ops, vec![true], "&>> should carry a T_DGREAT operator");
    }

    // gap 3: glued fd redirect operator span (SC2210)

    #[test]
    fn glued_fd_redirect_anchors_iofile_at_operator() {
        // `foo 1>2`: T_IoFile spans the operator `>` (col 6) through `2` (col 8),
        // NOT the fd digit at col 5. This is what SC2210 reports.
        let iofiles = spans_of("foo 1>2", |i| matches!(i, InnerToken::T_IoFile { .. }));
        assert_eq!(iofiles, vec![(1, 6, 1, 8)]);
        // The whole T_FdRedirect still starts at the fd digit (col 5).
        let fds = spans_of("foo 1>2", |i| matches!(i, InnerToken::T_FdRedirect { .. }));
        assert_eq!(fds, vec![(1, 5, 1, 8)]);
    }

    // gap 2: heredoc body expansions

    #[test]
    fn unquoted_heredoc_parses_command_substitution() {
        // The body `$(rm x)` must become a T_DollarExpansion node, not a flat
        // literal, so stdin-consumer analysis sees it.
        let subs = spans_of("cat << EOF\n$(rm x)\nEOF\n", |i| {
            matches!(i, InnerToken::T_DollarExpansion(_))
        });
        assert_eq!(subs.len(), 1, "expected a command substitution in the body");
    }

    #[test]
    fn unquoted_heredoc_parses_backtick() {
        let subs = spans_of("cat << EOF\n`rm x`\nEOF\n", |i| {
            matches!(i, InnerToken::T_Backticked(_))
        });
        assert_eq!(
            subs.len(),
            1,
            "expected a backtick substitution in the body"
        );
    }

    #[test]
    fn quoted_heredoc_does_not_expand() {
        // With a quoted delimiter the body stays a single literal.
        let subs = spans_of("cat << 'EOF'\n$(rm x)\nEOF\n", |i| {
            matches!(i, InnerToken::T_DollarExpansion(_))
        });
        assert!(subs.is_empty(), "quoted heredoc body must not be expanded");
    }

    #[test]
    fn heredoc_double_quote_is_literal() {
        // A `"` in an unquoted heredoc body is literal (readHereLiteral), and it
        // must not swallow the following expansion.
        let out = parse_script("-", "cat << EOF\na\"b$c\nEOF\n");
        assert!(out.root.is_some());
        let vars = spans_of("cat << EOF\na\"b$c\nEOF\n", |i| {
            matches!(
                i,
                InnerToken::T_DollarBraced { .. } | InnerToken::T_NormalWord(_)
            )
        });
        let _ = vars;
        // The `$c` variable is present.
        let dollar = {
            let out = parse_script("-", "cat << EOF\na\"b$c\nEOF\n");
            let root = out.root.unwrap();
            let mut n = 0;
            root.visit_preorder(&mut |t| {
                if matches!(&*t.inner, InnerToken::T_DollarBraced { .. }) {
                    n += 1;
                }
            });
            n
        };
        assert_eq!(dollar, 1, "the $c variable should be parsed in the body");
    }

    #[test]
    fn heredoc_still_terminates_and_parses_ok() {
        // Regression guard: a heredoc with an expansion parses without a
        // spurious problem (e.g. SC1044 unterminated).
        assert!(!has_problem("cat << EOF\n$(date)\nEOF\n", 1044));
    }

    #[test]
    fn a_here_document_in_backticks_keeps_its_body() {
        let variables = |script: &str| {
            spans_of(script, |i| matches!(i, InnerToken::T_DollarBraced { .. })).len()
        };
        assert_eq!(variables("x=`cat <<E\n$a $b\nE`\n"), 2);
        assert_eq!(variables("x=`cat <<E; cat <<F\n$a\nE\n$b\nF`\n"), 2);
        assert_eq!(variables("x=`cat <<'E'\n$a\nE`\n"), 0);
    }

    /// dash and bash end a here document where the backticks that hold its word close, and run the
    /// lines below as commands. ShellCheck takes those lines for the body.
    #[test]
    fn a_here_document_ends_where_its_backticks_close() {
        let commands = |script: &str| {
            spans_of(script, |i| matches!(i, InnerToken::T_SimpleCommand { .. })).len()
        };
        // `x=..`, `cat`, `var=1`, `E` and `echo`.
        assert_eq!(commands("x=`cat <<E`\nvar=1\nE\necho \"$x\"\n"), 5);
        assert_eq!(commands("x=\"`cat <<-E`\"\n\tvar=1\n\tE\necho \"$x\"\n"), 5);
        for script in ["x=`cat <<E`", "echo `cat <<E` one\necho two\n"] {
            assert_eq!(parse_script("-", script).notes.len(), 0, "{script}");
        }
    }

    /// ShellCheck tries `$((` as arithmetic, then as `$( (`, then as arithmetic again for the
    /// error. `try` puts the here documents still to read back each time, so each attempt
    /// reads them at the line feed, and the body starts inside the parentheses. The port reads
    /// a script so where the shell does, and where the script parses in no other way.
    #[test]
    fn each_attempt_at_an_ambiguous_paren_reads_the_open_here_document() {
        let failure = |script: &str| -> Vec<String> {
            let mut messages: Vec<_> = parse_script("-", script)
                .notes
                .iter()
                .filter(|note| [1072, 1102].contains(&note.code))
                .map(|note| format!("{} {}", note.code, note.message))
                .collect();
            messages.dedup();
            messages
        };
        let unterminated = [
            "1072 Here document was not correctly terminated. Fix any mentioned problems and try again.",
        ];
        assert_eq!(failure("cat <<E $((\n"), unterminated);
        assert_eq!(failure("cat <<E; ((\n"), unterminated);
        // ` 2 ))` is the body, and nothing closes the `$((`.
        let unclosed = ["1072  Fix any mentioned problems and try again."];
        // dash and busybox sh read `((` as two subshells, and the body starts at the line feed in
        // them.
        for shell in ["dash", "busybox sh"] {
            let script = format!("#!/bin/{shell}\ncat <<E; (( x = 1 +\n 2 ))\nE\n");
            assert_eq!(failure(&script), unclosed);
        }
        // The `if` has no end, whatever the body is.
        assert_eq!(failure("cat <<E $(( 1 +\n 2 ))\nE\nif\n"), unclosed);
        assert_eq!(failure("cat <<E $((1+1))\n$((2\n+2))\nE\n"), [""; 0]);
    }

    /// Each here document of the script with the text and the variables of its body, in the order
    /// of the words after `<<`.
    fn documents(script: &str) -> Vec<(String, String)> {
        let out = parse_script("-", script);
        let mut found = Vec::new();
        let root = out.root.expect("parse produced a tree");
        root.visit_preorder(&mut |t| {
            let InnerToken::T_HereDoc { delim, body, .. } = &*t.inner else {
                return;
            };
            let mut text = String::new();
            for part in body {
                part.visit_preorder(&mut |t| match &*t.inner {
                    InnerToken::T_Literal(literal) => text.push_str(literal),
                    InnerToken::T_DollarBraced { .. } => text.push('$'),
                    _ => {}
                });
            }
            let start = &out.positions[&t.id].0;
            found.push(((start.line, start.column), delim.clone(), text));
        });
        found.sort();
        found
            .into_iter()
            .map(|(_, delim, text)| (delim, text))
            .collect()
    }

    /// An index is parsed again after the rest of the script, and a body can hold other documents.
    #[test]
    fn a_here_document_read_late_has_its_body() {
        for (script, expected) in [
            ("a[$(cat <<E\n$k\nE\n)]=1\n", &[("E", "$k\n")][..]),
            ("a[`cat <<E\n$k\nE\n`]=1\n", &[("E", "$k\n")]),
            ("a=([$(cat <<E\n$k\nE\n)]=1)\n", &[("E", "$k\n")]),
            ("((a[$(cat <<E\n$k\nE\n)] = 1))\n", &[("E", "$k\n")]),
            (
                "declare -A m\nm[\"$(cat <<'E'\n$k\nE\n)\"]=1\n",
                &[("E", "$k\n")],
            ),
            // An index in an index.
            ("a[$(b[$(cat <<E\n$k\nE\n)]=1)]=1\n", &[("E", "$k\n")]),
            (
                "cat <<E\n$(cat <<F\n$k\nF\n)\nE\n",
                &[("E", "$k\ncat\n"), ("F", "$k\n")],
            ),
            (
                "cat <<E\n$(a[$(cat <<'F'g\n$k\nFg\n)]=1)\nE\n",
                &[("E", "$k\ncat1\n"), ("Fg", "$k\n")],
            ),
        ] {
            let found = documents(script);
            let found: Vec<_> = found
                .iter()
                .map(|(delim, text)| (delim.as_str(), text.as_str()))
                .collect();
            assert_eq!(found, expected, "{script}");
        }
    }

    /// The search for the end token of the shell reads each line once, however many here documents
    /// start on a line.
    #[test]
    fn many_here_documents_on_a_line_take_no_time_to_end() {
        let time_of = |word: fn(usize) -> String| {
            let words: String = (0..6000).map(word).collect();
            let bodies: Vec<_> = (0..6000).map(|at| format!("x\nE{at}\n")).collect();
            let script = format!("cat{words}\n{}", bodies.concat());
            let start = std::time::Instant::now();
            assert_eq!(parse_script("-", &script).notes.len(), 0);
            start.elapsed()
        };
        let limit = time_of(|at| format!(" <<'E{at}'")) * 8;
        let partly_quoted = time_of(|at| format!(" <<'E'{at}"));
        assert!(partly_quoted < limit, "{partly_quoted:?}, {limit:?}");
    }

    /// The parser tries one reading after the other, and each one that crosses a line feed reads
    /// the here documents that wait. Every document has its body in the tree, whatever was tried
    /// after the document or across it.
    #[test]
    fn an_attempt_that_fails_leaves_every_here_document_its_body() {
        for (script, expected) in [
            // `((` is two subshells, and both readings cross the body of `E`.
            (
                "cat <<A\na$a\nA\ncat <<E; ((echo b\n$e\nE\n) )\ncat <<Z\nz\nZ\n",
                &[("A", "a$a\n"), ("E", "$e\n"), ("Z", "z\n")][..],
            ),
            // The same for `$((`, with one attempt inside the other.
            (
                "cat <<A\na\nA\ncat <<E $((echo $((echo b\n$e\nE\n) ) ) )\n",
                &[("A", "a\n"), ("E", "$e\n")],
            ),
            // The reading as arithmetic opens `F` too, and fails.
            (
                "cat <<A\na\nA\necho $((cat <<F\nf\nF\n) )\n",
                &[("A", "a\n"), ("F", "f\n")],
            ),
            (
                "cat <<E $((cat <<F\ne\nE\nf\nF\n) )\n",
                &[("E", "e\n"), ("F", "f\n")],
            ),
            (
                "cat <<E <<F; cat <<G $((echo b\ne\nE\n$f\nF\ng\nG\n) )\n",
                &[("E", "e\n"), ("F", "$f\n"), ("G", "g\n")],
            ),
            // Backticks have a parser of their own, and a document before it in the outer one.
            (
                "cat <<A\na\nA\nx=`cat <<E; ((echo b\n$e\nE\n) )`\ncat <<Z\nz\nZ\n",
                &[("A", "a\n"), ("E", "$e\n"), ("Z", "z\n")],
            ),
            (
                "cat <<A; ((x=`cat <<E\n$e\nE\n`\na\nA\n) )\n",
                &[("A", "a\n"), ("E", "$e\n")],
            ),
            // The line feed after `fi` is read once to see that the keyword ends there.
            (
                "cat <<A\na\nA\nif cat <<E; then cat <<F; fi\n$e\nE\nf\nF\n",
                &[("A", "a\n"), ("E", "$e\n"), ("F", "f\n")],
            ),
            // The word after `builtin` is read once to see which command it is.
            (
                "cat <<A\na\nA\ncat <<E; builtin \"$(echo\n$e\nE\n)\"\n",
                &[("A", "a\n"), ("E", "$e\n")],
            ),
        ] {
            let script = format!("#!/bin/dash\n{script}");
            let found = documents(&script);
            let found: Vec<_> = found
                .iter()
                .map(|(delim, text)| (delim.as_str(), text.as_str()))
                .collect();
            assert_eq!(found, expected, "{script}");
        }
    }

    /// `try` and `lookAhead` put back Parsec's state, which holds the here documents that wait and
    /// the bodies read so far.
    #[test]
    fn going_back_drops_the_bodies_of_an_attempt_and_no_other() {
        let state = |p: &Parser| {
            let waiting: Vec<_> = p.pending_heredocs.iter().map(|hd| hd.id).collect();
            (p.idx, waiting, format!("{:?}", p.heredoc_bodies))
        };
        // Reads the body of `B`, and the document `C`, which starts after it.
        let read_on = async |p: &mut Parser, stk: &mut Stk| -> PResult<()> {
            let bodies = p.heredoc_bodies.len();
            p.linefeed(stk).await?;
            assert_eq!(p.heredoc_bodies.len(), bodies + 1);
            let after_b = state(p);
            // An attempt inside the attempt keeps the body of `B`.
            let nested: PResult<()> = p
                .try_parse(stk, async |p, stk| {
                    p.read_and_or(stk).await?;
                    p.linefeed(stk).await?;
                    assert_eq!(p.heredoc_bodies.len(), bodies + 2);
                    Err(())
                })
                .await;
            assert_eq!(nested, Err(()));
            assert_eq!(state(p), after_b);
            p.read_and_or(stk).await?;
            p.linefeed(stk).await.map(|_| ())
        };
        let script = "cat <<A\na\nA\ncat <<B\nb\nB\ncat <<C\nc\nC\n";
        reblessive::Stack::new()
            .enter(async |stk| {
                let mut p = Parser::new("-", script);
                p.read_and_or(stk).await?;
                p.linefeed(stk).await?;
                p.read_and_or(stk).await?;
                let before = state(&p);
                assert_eq!((p.pending_heredocs.len(), p.heredoc_bodies.len()), (1, 1));

                let tried: PResult<()> = p
                    .try_parse(stk, async |p, stk| {
                        read_on(p, stk).await?;
                        Err(())
                    })
                    .await;
                assert_eq!(tried, Err(()));
                assert_eq!(state(&p), before);

                assert_eq!(p.peek_ahead(stk, read_on).await, Some(()));
                assert_eq!(state(&p), before);

                assert!(p.at_keyword_separator(stk, 0).await);
                assert_eq!(state(&p), before);

                // As in bash: arithmetic to its end, arithmetic, two subshells, and arithmetic for
                // the error. The first passes the line feed without a body, so it reads one that
                // starts and ends in backticks.
                let starts = std::cell::RefCell::new(Vec::new());
                let attempt = async |p: &mut Parser, stk: &mut Stk| -> PResult<Token> {
                    starts.borrow_mut().push(state(p));
                    let nested = "`cat <<D\nd\nD`";
                    let bodies = p.heredoc_bodies.len();
                    p.read_here_data(stk, nested, &p.pos()).await?;
                    assert_eq!(p.heredoc_bodies.len(), bodies + 1);
                    if p.line_feed_passed.is_none() {
                        read_on(p, stk).await?;
                    }
                    Err(())
                };
                let read = p.read_ambiguous(stk, attempt, attempt, |_, _| {}).await;
                assert!(read.is_err());
                assert_eq!(starts.into_inner(), vec![before; 4]);
                Ok::<(), ()>(())
            })
            .finish()
            .expect("the commands and the here documents are read");
    }

    /// The shells read `$((` to its `))` before the body of a here document that waits, and bash
    /// and ksh93 read `((` so too. The line `hi` is the body, and no command.
    #[test]
    fn a_here_document_waits_for_the_end_of_the_parentheses() {
        for script in [
            "cat <<E $(( 1 +\n 2 ))\nhi\nE\necho\n",
            "#!/bin/dash\ncat <<E $(( 1 +\n 2 ))\nhi\nE\necho\n",
            "#!/bin/ksh\ncat <<E $(( 1 +\n 2 ))\nhi\nE\necho\n",
            "#!/bin/busybox sh\ncat <<E $(( 1 +\n 2 ))\nhi\nE\necho\n",
            "#!/bin/ksh\ncat <<E; (( x = 1 +\n 2 ))\nhi\nE\necho\n",
            "cat <<E; (( x = 1 +\n 2 ))\nhi\nE\necho\n",
            "cat <<E; (( x = $(( 1 +\n 2 )) ))\nhi\nE\necho\n",
        ] {
            let commands = spans_of(script, |i| matches!(i, InnerToken::T_SimpleCommand { .. }));
            assert_eq!(commands.len(), 2, "{script}");
            assert_eq!(parse_script("-", script).notes.len(), 0, "{script}");
        }
        // A here document that starts inside the parentheses is read inside them.
        let inside = "cat <<E $(( $(cat <<F\nf\nF\n) +\n 2 ))\nhi\nE\necho\n";
        assert_ne!(parse_script("-", inside).notes.len(), 0);
    }

    /// A column counts a tab as 8, and a report counts it as 1. ShellCheck reports the five
    /// places below as columns 6, 5, 5, 6 and 5 of line 2, and the last one as column 5.
    #[test]
    fn a_note_on_an_end_line_counts_the_tabs_before_it() {
        let place = |script: &str| -> Vec<(i64, i64, i64)> {
            let mut places: Vec<_> = parse_script("-", script)
                .notes
                .iter()
                .filter(|note| (1118..=1122).contains(&note.code))
                .map(|note| (note.code, note.start.line, note.start.column))
                .collect();
            places.dedup();
            places
        };
        assert_eq!(place("cat <<-EOF\n\tEOF x\n\tEOF\n"), [(1122, 2, 13)]);
        assert_eq!(place("cat <<-EOF\n\tEOF \n"), [(1118, 2, 12)]);
        assert_eq!(place("cat <<-EOF\n\tEOF)\n\tEOF\n"), [(1119, 2, 12)]);
        assert_eq!(place("cat <<-EOF\n\tEOF #x\n\tEOF\n"), [(1120, 2, 13)]);
        assert_eq!(place("cat <<-EOF\n\tEOF;\n\tEOF\n"), [(1121, 2, 12)]);
        assert_eq!(place("cat <<EOF\nEOF\tx\nEOF\n"), [(1122, 2, 9)]);
        assert_eq!(place("cat <<EOF\nEOF x\nEOF\n"), [(1122, 2, 5)]);
    }

    /// dash and bash print 1 for the first script, so `KEY` is used.
    #[test]
    fn a_here_document_in_backticks_is_analysed() {
        let codes = |script: &str| -> Vec<i64> {
            let spec = crate::interface::CheckSpec {
                script: format!("#!/bin/sh\n{script}\necho \"${{x}}\"\n"),
                ..crate::interface::CheckSpec::default()
            };
            crate::check_script(&spec)
                .comments
                .iter()
                .map(|comment| comment.comment.code)
                .collect()
        };
        assert_eq!(codes("KEY=1\nx=`cat << EOD\n\"$KEY\"\nEOD`"), [2006]);
        assert_eq!(codes("x=`cat << EOD\n$undefined\nEOD`"), [2006, 2154]);
    }
}

#[cfg(test)]
mod parser_gap_tests {
    use super::*;

    fn spans_of<F>(script: &str, pred: F) -> Vec<(i64, i64, i64, i64)>
    where
        F: Fn(&InnerToken) -> bool,
    {
        let out = parse_script("-", script);
        let root = out.root.expect("parse produced a tree");
        let mut found = Vec::new();
        root.visit_preorder(&mut |t| {
            if pred(&t.inner)
                && let Some((s, e)) = out.positions.get(&t.id)
            {
                found.push((s.line, s.column, e.line, e.column));
            }
        });
        found
    }

    fn literals_of(script: &str) -> Vec<String> {
        let out = parse_script("-", script);
        let root = out.root.expect("parse produced a tree");
        let mut found = Vec::new();
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_Literal(s) = &*t.inner {
                found.push(s.clone());
            }
        });
        found
    }

    // gap 1: TC_Unary span anchors on the operator alone

    #[test]
    fn tc_unary_op_span_is_operator_only() {
        // `[ -M a ]`: the TC_Unary id must span just `-M` (cols 3-5), matching
        // ShellCheck's `readCondUnaryOp` (`endSpan` right after `readOp`), not
        // operator+operand. This is what SC2058/SC2331/... key off.
        let spans = spans_of("[ -M a ]", |i| matches!(i, InnerToken::TC_Unary { .. }));
        assert_eq!(
            spans,
            vec![(1, 3, 1, 5)],
            "TC_Unary must span the operator only"
        );
    }

    #[test]
    fn tc_unary_z_span_is_operator_only() {
        // `[ -z $(fgrep x) ]` (the SC2143 unary branch): `-z` at cols 3-5.
        let spans = spans_of("[ -z $(fgrep x) ]", |i| {
            matches!(i, InnerToken::TC_Unary { .. })
        });
        assert_eq!(spans, vec![(1, 3, 1, 5)]);
    }

    #[test]
    fn tc_unary_bang_span_is_bang_only() {
        // `[ ! x ]`: the negation TC_Unary id must span just `!` (cols 3-4),
        // matching `readCondNot` (`endSpan` right after `char '!'`).
        let spans = spans_of(
            "[ ! x ]",
            |i| matches!(i, InnerToken::TC_Unary { op, .. } if op == "!"),
        );
        assert_eq!(spans, vec![(1, 3, 1, 4)]);
    }

    #[test]
    fn tc_unary_v_span_is_operator_only() {
        // `[ -v var ]`: `-v` at cols 3-5.
        let spans = spans_of("[ -v var ]", |i| matches!(i, InnerToken::TC_Unary { .. }));
        assert_eq!(spans, vec![(1, 3, 1, 5)]);
    }

    // gap 2: regex RHS preserves backslash escapes raw

    #[test]
    fn regex_rhs_preserves_backslash_escape() {
        // `[[ $x =~ \* ]]`: the regex literal keeps the raw `\*`, not a decoded
        // `*` (Parser.hs `readLiteralForParser` reads the raw span).
        let lits = literals_of("[[ $x =~ \\* ]]");
        assert!(
            lits.iter().any(|s| s == "\\*"),
            "regex `\\*` must stay raw, got {lits:?}"
        );
        assert!(
            !lits.iter().any(|s| s == "*"),
            "regex `\\*` must not decode to `*`, got {lits:?}"
        );
    }

    #[test]
    fn regex_rhs_preserves_dotted_escapes() {
        // `[[ $1 =~ \.a\.c\. ]]`: escaped dots are kept raw.
        let lits = literals_of("[[ $1 =~ \\.a\\.c\\. ]]");
        assert!(
            lits.iter().any(|s| s.contains("\\.")),
            "escaped dots must stay raw, got {lits:?}"
        );
    }

    // gap 3: mid-pipeline `!` becomes T_Banged

    #[test]
    fn mid_pipeline_bang_is_banged() {
        // `true | ! true`: the second stage is negated (T_Banged), bang at col 8.
        let spans = spans_of("true | ! true", |i| matches!(i, InnerToken::T_Banged(_)));
        assert_eq!(
            spans,
            vec![(1, 8, 1, 9)],
            "mid-pipeline `!` must produce T_Banged"
        );
    }

    #[test]
    fn leading_bang_still_banged() {
        // Regression guard: `! cat | grep x` keeps the leading bang as T_Banged.
        let spans = spans_of("! cat | grep x", |i| matches!(i, InnerToken::T_Banged(_)));
        assert_eq!(spans, vec![(1, 1, 1, 2)]);
    }

    // gap 4: `${{var}` parses the `${...}` as an expansion

    #[test]
    fn dollar_brace_open_brace_is_expansion() {
        // `${{var}`: the `${...}` is a T_DollarBraced (cols 1-8), whose word is
        // the literal `{var`. Its op word span is used by SC2296 (cols 3-7).
        let spans = spans_of("${{var}", |i| {
            matches!(i, InnerToken::T_DollarBraced { .. })
        });
        assert_eq!(
            spans,
            vec![(1, 1, 1, 8)],
            "expected one T_DollarBraced for ${{{{var}}"
        );
    }

    // gap 5: `time` as a pipeline prefix

    #[test]
    fn time_wraps_pipeline_in_suffix() {
        // `time foo | bar`: the pipeline is a suffix word of the `time` simple
        // command (Parser.hs `readTimeSuffix`), so there is exactly one
        // top-level pipeline containing the `time` command, and a nested
        // pipeline `foo | bar` inside its suffix.
        let out = parse_script("-", "time foo | bar");
        let root = out.root.expect("parse produced a tree");
        // A T_Pipeline with two commands (foo | bar) must exist somewhere.
        let mut multi_stage = 0;
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_Pipeline { commands, .. } = &*t.inner
                && commands.len() == 2
            {
                multi_stage += 1;
            }
        });
        assert_eq!(
            multi_stage, 1,
            "the `foo | bar` pipeline must be nested under `time`"
        );
    }

    #[test]
    fn bare_time_before_a_pipe_is_a_command() {
        // `readTimeSuffix` fails here without consuming -- `readSimpleCommand`
        // bails on `|` with `fail "Expected a command"` before reading
        // anything -- so `option []` recovers and `time` stands alone as a
        // simple command. In dash it is an ordinary command name, and the
        // `||` that follows belongs to the enclosing and-or.
        for script in ["time |y", "time ||cd"] {
            let out = parse_script("-", script);
            assert!(
                !out.notes.iter().any(|n| n.code == 1072 || n.code == 1073),
                "{script} must parse: {:?}",
                out.notes
            );
        }
    }

    #[test]
    fn time_with_flag_and_compound() {
        // `time -p ( ls -l; )` parses without error.
        let out = parse_script("-", "time -p ( ls -l; )");
        assert!(out.root.is_some());
        // No fatal parse problem (SC1072/SC1073) should be reported.
        assert!(
            !out.notes.iter().any(|n| n.code == 1072 || n.code == 1073),
            "time -p (..) must parse cleanly: {:?}",
            out.notes
        );
    }
}

#[cfg(test)]
mod coproc_glob_dollar_tests {
    use super::*;

    fn count_nodes<F>(script: &str, pred: F) -> usize
    where
        F: Fn(&InnerToken) -> bool,
    {
        let out = parse_script("-", script);
        let root = out.root.expect("parse produced a tree");
        let mut n = 0;
        root.visit_preorder(&mut |t| {
            if pred(&t.inner) {
                n += 1;
            }
        });
        n
    }

    fn has_note(script: &str, code: i64) -> bool {
        parse_script("-", script)
            .notes
            .iter()
            .any(|n| n.code == code)
    }

    // P1: coproc parsing

    #[test]
    fn coproc_compound_with_name() {
        // `coproc foo { echo bar; }`: one T_CoProc whose name is Some, and a
        // T_CoProcBody wrapping the compound command. No spurious SC1072.
        let script = "coproc foo { echo bar; }";
        assert!(!has_note(script, 1072), "coproc must parse without SC1072");
        let out = parse_script("-", script);
        let root = out.root.unwrap();
        let mut named = 0;
        let mut bodies = 0;
        root.visit_preorder(&mut |t| match &*t.inner {
            InnerToken::T_CoProc { name: Some(_), .. } => named += 1,
            InnerToken::T_CoProcBody(_) => bodies += 1,
            _ => {}
        });
        assert_eq!(named, 1, "expected one named T_CoProc");
        assert_eq!(bodies, 1, "expected one T_CoProcBody");
    }

    #[test]
    fn coproc_compound_without_name() {
        // `coproc { echo bar; }`: T_CoProc with name None.
        let script = "coproc { echo bar; }";
        assert!(!has_note(script, 1072));
        let out = parse_script("-", script);
        let root = out.root.unwrap();
        let mut unnamed = 0;
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_CoProc { name: None, .. } = &*t.inner {
                unnamed += 1;
            }
        });
        assert_eq!(unnamed, 1, "expected one unnamed T_CoProc");
    }

    #[test]
    fn coproc_simple_command() {
        // `coproc echo bar`: simple form, T_CoProc name None + T_CoProcBody.
        let script = "coproc echo bar";
        assert!(!has_note(script, 1072));
        assert_eq!(
            count_nodes(script, |i| matches!(
                i,
                InnerToken::T_CoProc { name: None, .. }
            )),
            1
        );
        assert_eq!(
            count_nodes(script, |i| matches!(i, InnerToken::T_CoProcBody(_))),
            1
        );
    }

    #[test]
    fn coproc_named_while_loop() {
        // `coproc foo while true; do true; done`: compound (while) body, named.
        let script = "coproc foo while true; do true; done";
        assert!(
            !has_note(script, 1072),
            "coproc + while must parse without SC1072"
        );
        assert_eq!(
            count_nodes(script, |i| matches!(
                i,
                InnerToken::T_CoProc { name: Some(_), .. }
            )),
            1
        );
        assert_eq!(
            count_nodes(script, |i| matches!(
                i,
                InnerToken::T_WhileExpression { .. }
            )),
            1,
            "the while loop must be parsed as the coproc body"
        );
    }

    // P2: glob class no longer swallows expansions

    #[test]
    fn glob_class_stops_at_dollar() {
        // `unset foo[$i]`: `$i` must become a real T_DollarBraced expansion, and
        // no T_Glob may contain the `$` (the class body must not swallow it).
        let script = "unset foo[$i]";
        let out = parse_script("-", script);
        let root = out.root.unwrap();
        let mut dollar_i = 0;
        let mut glob_with_dollar = 0;
        root.visit_preorder(&mut |t| match &*t.inner {
            InnerToken::T_DollarBraced { op, .. } => {
                if let InnerToken::T_NormalWord(parts) = &*op.inner
                    && let [p] = &parts[..]
                    && let InnerToken::T_Literal(s) = &*p.inner
                    && s == "i"
                {
                    dollar_i += 1;
                }
            }
            InnerToken::T_Glob(g) if g.contains('$') => glob_with_dollar += 1,
            _ => {}
        });
        assert_eq!(dollar_i, 1, "`$i` must parse as a real expansion");
        assert_eq!(glob_with_dollar, 0, "no T_Glob may swallow the `$`");
    }

    #[test]
    fn glob_class_still_parses_valid_class() {
        // A real character class `[abc]` still parses to a single T_Glob("[abc]").
        assert_eq!(
            count_nodes(
                "ls f[abc]",
                |i| matches!(i, InnerToken::T_Glob(g) if g == "[abc]")
            ),
            1
        );
        // POSIX predefined class survives too.
        assert_eq!(
            count_nodes(
                "ls f[[:digit:]]",
                |i| matches!(i, InnerToken::T_Glob(g) if g == "[[:digit:]]")
            ),
            1
        );
    }

    // P3a: SC1037 note is zero-width at the `$`

    #[test]
    fn sc1037_note_is_zero_width_at_dollar() {
        // `echo "$12"`: `$` is at column 7, so SC1037 must be zero-width 1:7-1:7.
        let out = parse_script("-", "echo \"$12\"");
        let note = out
            .notes
            .iter()
            .find(|n| n.code == 1037)
            .expect("SC1037 must fire on $12");
        assert_eq!(
            (
                note.start.line,
                note.start.column,
                note.end.line,
                note.end.column
            ),
            (1, 7, 1, 7),
            "SC1037 must be zero-width at the `$`"
        );
    }

    // P3b: inner literal word of `$name` starts after the `$`

    #[test]
    fn dollar_var_inner_word_starts_after_dollar() {
        // `echo $foo`: `$` at column 6; the inner T_NormalWord/T_Literal("foo")
        // must start at column 7 (after the `$`), while the outer T_DollarBraced
        // stays anchored at the `$` (column 6).
        let out = parse_script("-", "echo $foo");
        let root = out.root.unwrap();
        let mut outer: Option<(i64, i64)> = None;
        let mut inner_word: Option<(i64, i64)> = None;
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_DollarBraced { braced: false, op } = &*t.inner
                && let InnerToken::T_NormalWord(parts) = &*op.inner
                && let [p] = &parts[..]
                && let InnerToken::T_Literal(s) = &*p.inner
                && s == "foo"
            {
                if let Some((s0, _)) = out.positions.get(&t.id) {
                    outer = Some((s0.line, s0.column));
                }
                if let Some((s1, _)) = out.positions.get(&op.id) {
                    inner_word = Some((s1.line, s1.column));
                }
            }
        });
        assert_eq!(
            outer,
            Some((1, 6)),
            "outer T_DollarBraced anchors at the `$`"
        );
        assert_eq!(inner_word, Some((1, 7)), "inner word starts after the `$`");
    }

    // SC1008: unrecognized shebang

    #[test]
    fn sc1008_unrecognized_shebang() {
        // `#!/bin/busybox ash`: interpreter "busybox ash" is neither a good nor a
        // known-bad shell, so SC1008 fires at the start of the file.
        let out = parse_script("-", "#!/bin/busybox ash\n");
        let note = out
            .notes
            .iter()
            .find(|n| n.code == 1008)
            .expect("SC1008 must fire on an unrecognized shebang");
        assert_eq!(note.severity, Severity::ErrorC);
        assert_eq!(
            (
                note.start.line,
                note.start.column,
                note.end.line,
                note.end.column
            ),
            (1, 1, 1, 1),
            "SC1008 is anchored at the start of the file"
        );
        assert_eq!(
            note.message,
            "This shebang was unrecognized. ShellCheck only supports sh/bash/dash/ksh/'busybox sh'. Add a 'shell' directive to specify."
        );
    }

    #[test]
    fn sc1008_not_for_recognized_shebang() {
        assert!(!has_note("#!/bin/sh\n", 1008));
        assert!(!has_note("#!/bin/bash\n", 1008));
        assert!(!has_note("#!/bin/busybox sh\n", 1008));
        // An empty shebang is treated as "good" (Just true), so no SC1008.
        assert!(!has_note("echo hi\n", 1008));
    }

    #[test]
    fn sc1008_suppressed_by_shell_directive() {
        // A `# shellcheck shell=...` directive overrides the shebang, so no SC1008.
        assert!(!has_note(
            "#!/bin/busybox ash\n# shellcheck shell=sh\n",
            1008
        ));
    }

    #[test]
    fn an_added_dialect_shebang_is_supported_and_its_body_parsed() {
        for script in [
            "#!/bin/zsh\necho hi\n",
            "#!/usr/bin/env zsh\necho hi\n",
            "#!/bin/mksh\necho hi\n",
            "#!/bin/yash\necho hi\n",
        ] {
            assert!(!has_note(script, 1071), "{script}");
            assert!(!has_note(script, 1008), "{script}");
            let root = parse_script("-", script).root.expect("the body is parsed");
            assert_eq!(
                count_nodes(script, |t| matches!(t, InnerToken::T_SimpleCommand { .. })),
                1,
                "{script}"
            );
            assert!(matches!(&*root.inner, InnerToken::T_Annotation { .. }));
        }
        assert!(has_note("#!/bin/tcsh\necho hi\n", 1071));
        assert!(has_note("#!/bin/zsh5\necho hi\n", 1071));
    }

    #[test]
    fn an_added_dialect_in_a_shell_directive_is_known() {
        assert!(!has_note("# shellcheck shell=mksh\necho hi\n", 1103));
        assert!(!has_note("# shellcheck shell=freebsd-sh\necho hi\n", 1103));
        assert!(has_note("# shellcheck shell=fish\necho hi\n", 1103));
    }

    #[test]
    fn an_added_dialect_shebang_hints_the_parser_with_its_floor() {
        let parses = |script: &str| parse_script("-", script).root.is_some();
        assert!(parses("#!/bin/zsh\n! # negate nothing\n"));
        assert!(!parses("#!/bin/yash\n! # negate nothing\n"));
        assert!(!parses("# shellcheck shell=mksh\n! # negate nothing\n"));
    }

    // modifier suffix: an unterminated array assignment

    #[test]
    fn unterminated_array_after_a_modifier_command_fails_the_command() {
        // `readModifierSuffix`'s assignment is inside `many1`, so a failure
        // that consumed input ends the command: `readonly f=(` is an unclosed
        // array assignment, not the word `(` after `readonly f=`.
        let out = parse_script("-", "readonly f=(");
        let codes: Vec<i64> = out.notes.iter().map(|n| n.code).collect();
        assert!(codes.contains(&1073), "expected SC1073, got {codes:?}");
        assert!(
            !codes.contains(&1036),
            "the `(` must not be re-read as a word: {codes:?}"
        );
        // A well-formed one still parses.
        assert!(!has_note("readonly f=(1 2)\n", 1073));
    }

    // SC1017: a literal carriage return

    #[test]
    fn sc1017_carriage_return_in_a_comment() {
        // `readComment` is `readAnyComment` after the annotation guard, and its
        // body is `many $ noneOf "\r\n"` -- so the CR is left for
        // `carriageReturn`, which is what reports it.
        assert!(has_note("#\r\n", 1017));
        assert!(has_note("# hello\r\necho hi\n", 1017));
        assert!(has_note("{#\r", 1017));
        assert!(!has_note("# hello\necho hi\n", 1017));
    }

    /// The findings in a bash script, each with its line and column.
    fn codes(script: &str) -> Vec<(i64, i64, i64)> {
        crate::check_script(&crate::interface::CheckSpec {
            script: script.to_string(),
            shell_type_override: Some(Shell::Bash),
            ..crate::interface::CheckSpec::default()
        })
        .comments
        .iter()
        .map(|c| (c.comment.code, c.start.line, c.start.column))
        .collect()
    }

    #[test]
    fn a_carriage_return_counts_where_the_grammar_has_whitespace() {
        // Behind a keyword, and in the lookahead for the end of a brace literal.
        assert_eq!(codes("if\r\ntrue; then x; fi"), [(1017, 1, 3)]);
        assert_eq!(codes("function\rf { x; }"), [(1017, 1, 9)]);
        let fatal_after_a_brace = [(2288, 1, 1), (1083, 1, 2), (1089, 1, 3), (1017, 1, 4)];
        assert_eq!(codes(",{)\r"), fatal_after_a_brace);
        assert_eq!(
            codes("${\r"),
            [(1073, 1, 1), (1009, 1, 1), (1017, 1, 3), (1072, 1, 4)]
        );
        // The blanks after a backslash are the last thing on their line.
        assert_eq!(codes("\\ \r\n"), [(1101, 1, 1), (1017, 1, 3)]);
        assert_eq!(
            codes("[ a -ot\r"),
            [(1073, 1, 1), (1035, 1, 7), (1017, 1, 8), (1072, 1, 9)]
        );
        assert_eq!(
            codes("echo ${a#\\\r\n}"),
            [(2154, 1, 6), (2086, 1, 6), (1017, 1, 11)]
        );
    }

    /// The shell keeps the backslash and the carriage return.
    #[test]
    fn a_carriage_return_behind_a_backslash_in_a_parameter_expansion_is_text() {
        assert_eq!(
            codes("x=1\necho \"${x#\\\r}\"\necho $y\n"),
            [(1017, 2, 12), (2154, 3, 6), (2086, 3, 6)]
        );
        assert_eq!(
            codes("x=1\necho ${x#a\\\rb\\\r}\necho $y\n"),
            [(1017, 2, 12), (1017, 2, 15), (2154, 3, 6), (2086, 3, 6)]
        );
        let literals = |text: &str| -> Vec<String> {
            let mut p = Parser::new("-", text);
            let parts = reblessive::Stack::new()
                .enter(|stk| p.read_braced_parts(stk))
                .finish();
            let parts = parts.expect("parts");
            let literal = |part: &Token| match &*part.inner {
                InnerToken::T_Literal(text) => Some(text.clone()),
                _ => None,
            };
            parts.iter().filter_map(literal).collect()
        };
        assert_eq!(literals("x#\\\r"), ["x#\\\r"]);
        assert_eq!(literals("x#\\\r\n"), ["x#"]);
    }

    /// The shell reads such a directive as a comment, so it needs no command.
    #[test]
    fn a_directive_with_a_carriage_return_in_it_can_stand_before_nothing() {
        let directive = "# shellcheck disable=2086\rz\n";
        let rest = [(2154, 9, 6), (2086, 9, 6)];
        for (before, after) in [
            ("f() {\na\n", "}"),
            ("if a; then b\n\n", "fi"),
            ("if a; then b\n\n", "else c; fi"),
            ("if a; then b\n\n", "elif c; then d; fi"),
            ("if a; then\nif b\n", "then c; fi; fi"),
            ("while a\n\n", "do b; done"),
            ("while a; do\nb\n", "done"),
            ("(a\n\n", ")"),
            ("b \"$(a\n\n", ")\""),
            ("b \"$(\n\n", ")\""),
            ("b <(a\n\n", ")"),
            ("case $1 in b) c\n\n", ";; esac"),
            ("case $1 in b) c\n\n", ";& *) d; esac"),
            ("case $1 in b) c\n\n", "esac"),
            ("case $1 in b)\n\n", ";; esac"),
            ("case $1 in b)\n\n", "esac"),
        ] {
            let script = format!("{before}{directive}{after}\n\n\n\n\necho $y\n");
            let expected = [&[(1123, 3, 1), (1017, 3, 26)], &rest[..]].concat();
            assert_eq!(codes(&script), expected, "{script:?}");
            let other = "# shellcheck disable=2086\n";
            let script = format!("{before}{directive}{other}{after}\n\n\n\necho $y\n");
            let expected = [&expected[..2], &[(1123, 4, 1)], &rest].concat();
            assert_eq!(codes(&script), expected, "{script:?}");
        }
        let in_backticks = format!("b \"`a\n{directive}`\"\necho $y\n");
        assert_eq!(
            codes(&in_backticks),
            [
                (2006, 1, 4),
                (1126, 2, 1),
                (1017, 2, 26),
                (2154, 4, 6),
                (2086, 4, 6)
            ]
        );
        let at_the_end = [(1126, 2, 1), (1017, 2, 26)];
        assert_eq!(codes(&format!("a\n{directive}")), at_the_end);
        assert_eq!(codes("a\n# shellcheck disable=2086\r"), at_the_end);
        // Also when it sets nothing.
        for (keys, code) in [
            ("foo=bar", Some((1107, 3, 14))),
            ("ignore=2086 ", Some((1107, 3, 14))),
            ("external-sources=true", Some((1144, 3, 31))),
            ("external-sources=x", Some((1145, 3, 31))),
            ("extended-analysis=no", Some((1146, 3, 32))),
            ("disable=", None),
            ("enable=", None),
        ] {
            let end = 14 + i64::try_from(keys.len()).expect("a short text");
            for (before, after, place) in [
                ("{ a\n\n", "}\n", 1123),
                ("if a; then\nb\n", "fi\n", 1123),
                ("a\n\n", "", 1126),
            ] {
                let expected: Vec<_> = std::iter::once((place, 3, 1))
                    .chain(code)
                    .chain([(1017, 3, end)])
                    .collect();
                let script = format!("{before}# shellcheck {keys}\rz\n{after}");
                assert_eq!(codes(&script), expected, "{script:?}");
            }
        }
        // It still covers the command that follows it, and no other.
        assert_eq!(
            codes(&format!("a\n{directive}echo $y\necho $y\n")),
            [(1017, 2, 26), (2154, 3, 6), (2086, 4, 6)]
        );
    }

    /// Each one is as good a reason for SC1017 as the one at the end of a line.
    #[test]
    fn each_carriage_return_behind_a_directive_is_reported() {
        for (rest, columns) in [
            ("\rx\ry", &[26, 28][..]),
            ("\r\ry", &[26, 27]),
            ("\r\r", &[26, 27]),
            // The last one belongs to the line feed here.
            ("\rx\r\n#", &[26, 28]),
            ("\r\n#", &[26]),
            (" # c\rx\ry", &[30, 32]),
        ] {
            for (before, after, place) in [
                ("", "\necho $y", None),
                ("a\n", "\necho $y", None),
                ("{ a\n", "\n}", Some(1123)),
                ("a |\n", "\nb", Some(1126)),
                ("a\n", "", Some(1126)),
                ("cat <<E;\nE\n", "\necho $y", None),
            ] {
                let script = format!("{before}# shellcheck disable=2086{rest}{after}\n");
                let line = 1 + i64::try_from(before.matches('\n').count()).expect("a short text");
                let expected: Vec<_> = place
                    .map(|code| (code, line, 1))
                    .into_iter()
                    .chain(columns.iter().map(|column| (1017, line, *column)))
                    .collect();
                let mut found = codes(&script);
                found.retain(|(code, ..)| *code != 2154);
                assert_eq!(found, expected, "{script:?}");
            }
        }
        let behind_an_operator = "cat <<E | # shellcheck disable=2086\rx\ry\nhi\nE\ncat\necho $y\n";
        let expected = [
            (1126, 1, 11),
            (1017, 1, 36),
            (1017, 1, 38),
            (2154, 5, 6),
            (2086, 5, 6),
        ];
        assert_eq!(codes(behind_an_operator), expected);
        // Here they are part of a value, and the shell of the script is not one that there is.
        let in_a_value = "a\n# shellcheck source=a\rx\ry\necho $y\n";
        assert_eq!(codes(in_a_value), [(2154, 3, 6), (2086, 3, 6)]);
        assert_eq!(codes("# shellcheck source=a\rx\ry\na\n"), [(1017, 1, 22)]);
    }

    /// The body starts below the line of the directive, as below any other comment.
    #[test]
    fn a_here_document_can_wait_at_a_directive() {
        for (end, carriage_return) in [("", None), ("\rx", Some((1017, 1, 35))), (" # c", None)] {
            let directive = format!("cat <<E; # shellcheck disable=2086{end}\n");
            let expected = |rest: &[(i64, i64, i64)]| [carriage_return.as_slice(), rest].concat();
            // The directive covers the command behind the body.
            let script = format!("{directive}It's (ok)\nE\necho $y\necho $y\n");
            let rest = expected(&[(2154, 4, 6), (2086, 5, 6)]);
            assert_eq!(codes(&script), rest, "{script:?}");
            // No command has to follow. The second `E` ends another document.
            let script = format!("if a; then {directive}(\nE\nfi\ncat <<E\n$y\nE\n");
            let rest: Vec<_> = std::iter::once((1123, 1, 10))
                .chain(expected(&[(2154, 6, 1)]))
                .map(|(code, line, column)| (code, line, column + if line == 1 { 11 } else { 0 }))
                .collect();
            assert_eq!(codes(&script), rest, "{script:?}");
        }
        // A body without an end is one here too.
        assert_eq!(
            codes("cat <<E; # shellcheck disable=2086\nhi\n"),
            [(1009, 1, 1), (1073, 1, 5), (1044, 1, 7), (1072, 3, 1)]
        );
    }

    /// A line continuation alone between two parts of the expansion was a parse error.
    #[test]
    fn a_line_continuation_beside_a_quote_in_a_parameter_expansion_is_nothing() {
        assert_eq!(codes("x=1; echo \"${x#\"a\"\\\n}\"\n"), []);
        assert_eq!(codes("x=1; echo \"${x:-$x\\\n$x}\"\n"), []);
        assert_eq!(codes("x=1; echo \"${x#\"a\"\\\r\n}\"\n"), [(1017, 1, 20)]);
        assert_eq!(codes("x=1; echo \"${x:-$x\\\r\n$x}\"\n"), [(1017, 1, 20)]);
    }

    #[test]
    fn a_carriage_return_without_a_line_feed_ends_the_parse() {
        assert_eq!(codes("echo hi \rx"), [(1017, 1, 9), (1072, 1, 10)]);
        // The directives do not cover the error, which comes before what they do cover.
        assert_eq!(
            codes("#shellcheck disable=all\n\rx"),
            [(1017, 2, 1), (1072, 2, 2)]
        );
        assert_eq!(
            codes("x\n#shellcheck disable=all\n\rx"),
            [(1017, 3, 1), (1072, 3, 2)]
        );
        // The index of an array is read a second time, and that is what fails.
        assert_eq!(
            codes("a[b\r<]=1"),
            [(1073, 1, 3), (1017, 1, 4), (1072, 1, 6)]
        );
        // A frame that the failure left open stays the one to blame.
        assert_eq!(
            codes("coproc { \rfor"),
            [(1073, 1, 1), (1083, 1, 8), (1017, 1, 10), (1072, 1, 11)]
        );
    }

    // SC1019: a unary test operator with no argument

    #[test]
    fn sc1019_missing_argument_to_a_unary_condition() {
        // `orFail = try parser <|> ..`: the argument attempt runs in a `try`,
        // so it is reported whether reading the argument failed having consumed
        // nothing (`[ -n `) or having consumed an unterminated expansion.
        for script in ["[ -n ", "[ -n $(", "[-n$(", "[-z${", "[-a$("] {
            assert!(has_note(script, 1019), "SC1019 must fire on {script:?}");
        }
        assert!(!has_note("[ -n x ]", 1019));
    }

    #[test]
    fn a_bats_test_needs_a_name_on_its_line() {
        for script in ["@test { a; }\n", "@test {\na\n}\n", "@test a\n{\nb\n}\n"] {
            assert!(has_note(script, 1072), "{script:?}");
        }
        assert!(!has_note("@test a { b; }\n", 1072));
    }

    // SC1133: a line starting with |/||/&&

    #[test]
    fn sc1133_line_starting_with_an_operator() {
        for script in ["echo a\n|| echo b\n", "echo a\n| cat\n", "echo a\n&& b\n"] {
            assert!(has_note(script, 1133), "SC1133 must fire on {script:?}");
        }
        let note = parse_script("-", "echo a\n|| echo b\n")
            .notes
            .into_iter()
            .find(|n| n.code == 1133)
            .expect("SC1133");
        assert_eq!(
            (note.start.line, note.start.column),
            (2, 1),
            "SC1133 points at the start of the offending line"
        );
    }

    #[test]
    fn sc1133_in_a_case_expression_and_a_select_loop() {
        for script in [
            "case x in\n| a) b;; esac\n",
            "case x in a)\n| b;; esac\n",
            "case x in a)\n# c\n&& b;; esac\n",
            "case x in a) b;;\n|| c) d;; esac\n",
            "case x in a)\n&",
            "select x\n| do b; done\n",
        ] {
            assert!(has_note(script, 1133), "SC1133 must fire on {script:?}");
        }
        for script in [
            "case x in\na) b;;\n\nc) d;; # e\nesac\n",
            "case x in a) b\nesac\n",
            "select x\ndo b; done\n",
            "select x # c\n\ndo b; done\n",
        ] {
            assert!(!has_note(script, 1133), "{script:?}");
        }
    }

    /// `notFollowedBy2 (string "&>")` leaves the furthest error behind the `&>`.
    #[test]
    fn a_redirection_at_the_start_of_a_line_moves_the_parse_error_past_it() {
        for script in ["case x in\n&>f a) b;; esac\n", "select x\n&>f do b; done\n"] {
            let notes = parse_script("-", script).notes;
            let end = notes.iter().find(|note| note.code == 1072).expect("SC1072");
            assert_eq!((end.start.line, end.start.column), (2, 3), "{script:?}");
        }
    }

    #[test]
    fn sc1133_not_for_redirections_or_well_formed_breaks() {
        // `&>` and `&>>` start a redirection, not an operator.
        assert!(!has_note("echo a\n&> /dev/null\n", 1133));
        assert!(!has_note("echo a\n&>> log\n", 1133));
        // The operator at the end of the previous line is the correct spelling.
        assert!(!has_note("echo a ||\necho b\n", 1133));
        assert!(!has_note("echo a\necho b\n", 1133));
    }

    // SC1014: command used as a test operand

    #[test]
    fn sc1014_command_in_single_bracket() {
        // `[ test =~ foo ]`: "test" is a common command, so SC1014 fires at the
        // start of the word (column 3).
        let out = parse_script("-", "[ test =~ foo ]");
        let note = out
            .notes
            .iter()
            .find(|n| n.code == 1014)
            .expect("SC1014 must fire on a common command in [ .. ]");
        assert_eq!(note.severity, Severity::WarningC);
        assert_eq!(
            (
                note.start.line,
                note.start.column,
                note.end.line,
                note.end.column
            ),
            (1, 3, 1, 3),
            "SC1014 is anchored at the start of the operand word"
        );
        assert_eq!(
            note.message,
            "Use 'if cmd; then ..' to check exit code, or 'if [[ $(cmd) == .. ]]' to check output."
        );
    }

    #[test]
    fn sc1014_not_for_ordinary_operand() {
        assert!(!has_note("[ x = y ]", 1014));
        assert!(!has_note("[ -n foo ]", 1014));
        // The lookahead must not consume input: the condition still parses.
        assert!(!has_note("[ test =~ foo ]", 1072));
    }

    #[test]
    fn a_comment_is_spacing_inside_a_condition() {
        // `condSpacing`'s `allspacing` ends in `optional readComment`, so the
        // `#` opens a comment rather than starting a word: the `-x` is left
        // with no argument and the test expression does not parse.
        for script in ["[[# =x ]]", "[ -x# ]"] {
            assert!(
                !parses_as(Some(Shell::Ksh), script),
                "{script} must not parse: the `#` is a comment, not a word"
            );
        }
    }

    #[test]
    fn fuzzed_lookahead_failures_preserve_context_and_commitment() {
        let regex = fatal_notes("[o =~\\");
        assert!(
            regex
                .iter()
                .any(|(code, _, message)| *code == 1073 && message.contains("test expression"))
        );
        assert!(!regex.iter().any(|(code, _, _)| *code == 1009));
        let index = parse_script("-", "a[$(e())]=");
        assert!(index.root.is_none());
        assert!(index.notes.iter().any(|note| note.code == 1072));
        let case = parse_script("-", "case o in n);;esac!");
        assert!(
            case.notes
                .iter()
                .any(|note| note.code == 1129 && note.start.column == 19)
        );
    }

    #[test]
    fn malformed_expansions_in_parameters_and_heredocs_are_fatal() {
        for script in ["coproc {${!(}$();}", "t<<foo\n$( ()\nfoo"] {
            let parsed = parse_script("-", script);
            assert!(parsed.root.is_none(), "{script}");
            assert!(
                parsed.notes.iter().any(|note| note.code == 1072),
                "{script}"
            );
        }
    }

    #[test]
    fn annotation_survives_a_failed_coproc_alternative() {
        let parsed = parse_script("-", "f(){#shellcheck disable=all\ncoproc {");
        assert!(parsed.root.is_none());
        assert_eq!(
            parsed
                .notes
                .iter()
                .map(|note| note.code)
                .collect::<Vec<_>>(),
            vec![1054]
        );
        let outside = parse_script("-", "echo first\n# shellcheck disable=all\necho ok\nif");
        assert!(outside.notes.iter().any(|note| note.code == 1072));
    }

    /// `tryWithErrors` reports with `addParseProblem`, which asks no directive. One for the
    /// whole script silences the report at the end, and only if the script parses.
    #[test]
    fn a_directive_on_a_command_does_not_silence_a_failed_sub_parse() {
        let codes = |script: &str| -> Vec<(i64, i64)> {
            let mut codes: Vec<_> = fatal_notes(script)
                .iter()
                .map(|(code, column, _)| (*code, *column))
                .collect();
            codes.sort_unstable();
            codes.dedup();
            codes
        };
        let reported = [(1009, 4), (1072, 5), (1073, 4)];
        assert_eq!(
            codes("echo hi\n# shellcheck disable=all\nx=`'`\n"),
            reported
        );
        assert_eq!(
            codes("f() {\n# shellcheck disable=SC1072\nx=`'`\n}\n"),
            reported
        );
        assert_eq!(codes("# shellcheck disable=all\necho hi\nx=`'`\n"), []);
        // The second pair of backticks never closes, so the script does not parse.
        assert_eq!(
            codes("#shellcheck disable=all\n`'``"),
            [(1009, 2), (1072, 3), (1073, 2)]
        );
        // The first argument of a `trap` is read the same way.
        let in_a_trap = [(1009, 1), (1072, 7), (1073, 6)];
        for script in [
            "echo hi\n# shellcheck disable=all\ntrap '(' INT\n",
            "echo hi\n# shellcheck disable=SC1000-SC1100\ntrap '(' INT\n",
            "# shellcheck disable=all\ntrap '(' INT\nif\n",
        ] {
            assert_eq!(codes(script), in_a_trap, "{script}");
        }
        assert_eq!(codes("# shellcheck disable=all\ntrap '(' INT\n"), []);
    }

    /// The notes on a failure ask the directives in scope where the parse failed, not those that
    /// this parser reads after it.
    #[test]
    fn a_directive_silences_a_failure_only_from_around_it() {
        let codes = |script: &str| -> Vec<i64> {
            let notes = fatal_notes(script);
            notes.iter().map(|(code, ..)| *code).collect()
        };
        let reported = [1073, 1009, 1072];
        for failing in ["cat <<E\n$(')\nE", "cat <(a |)", "x=$([ a)"] {
            for below in ["f() { echo; }", "a >", "a[$(for i in a; done)]=1"] {
                let script = format!("{failing}\n# shellcheck disable=all\n{below}\n");
                assert_eq!(codes(&script), reported, "{script}");
            }
            let script = format!("echo hi\n# shellcheck disable=all\n{failing}\necho hi\n");
            assert_eq!(codes(&script), [0; 0], "{script}");
        }
        // The directive is in a text that is parsed on its own.
        for script in [
            "cat <<E\n$(# shellcheck disable=all\n')\nE\n",
            "a[$(# shellcheck disable=all\n')]=1\n",
        ] {
            assert_eq!(codes(script), [0; 0], "{script}");
        }
    }

    fn fatal_notes(script: &str) -> Vec<(i64, i64, String)> {
        parse_script("-", script)
            .notes
            .iter()
            .filter(|n| [1072, 1073, 1009].contains(&n.code))
            .map(|n| (n.code, n.start.column, n.message.clone()))
            .collect()
    }

    #[test]
    fn a_redirection_whose_target_is_a_comment_fails_at_the_newline() {
        // `readIoFile`'s `spacing` takes the comment, and `readFilename` then
        // finds the newline: `many1` reading nothing is a failure recorded
        // there, and it is the furthest one.
        let notes = fatal_notes("echo >#\n");
        assert!(
            notes.contains(&(1072, 8, " Fix any mentioned problems and try again.".into())),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|(c, _, m)| *c == 1073 && m.contains("redirection")),
            "{notes:?}"
        );
    }

    #[test]
    fn an_unterminated_string_after_let_is_a_parse_error() {
        // `readLetSuffix = many1 (.. <|> try readLetExpression <|> readCmdWord)`:
        // only the expression is behind a `try`, so the word's failure is the
        // command's, and the frame it left behind names the string.
        for (script, frame) in [
            ("let \"", "double quoted string"),
            ("let '", "single quoted string"),
            ("let x \"", "double quoted string"),
        ] {
            let notes = fatal_notes(script);
            assert!(
                notes
                    .iter()
                    .any(|(c, _, m)| *c == 1073 && m.contains(frame)),
                "{script}: {notes:?}"
            );
            assert!(
                notes
                    .iter()
                    .any(|(c, _, m)| *c == 1009 && m.contains("simple command")),
                "{script}: {notes:?}"
            );
        }
    }

    #[test]
    fn a_test_continues_on_the_next_line_after_a_backslash() {
        for script in [
            "[[ $a \\\n  != b ]]",
            "[ \"$a\" \\\n = b ]",
            "[[ $a -nt \\\n b ]]",
            "[[ -n $a \\\n && $b \\\n || $c \\\n ]]",
            "[ -n \"$a\" \\\n -a \"$b\" ]",
            "[[ $a =~ b \\\n ]]",
        ] {
            assert_eq!(fatal_notes(script), [], "{script}");
        }
    }

    #[test]
    fn a_test_with_only_space_fails_before_asking_for_its_bracket() {
        // `readConditionContents .. <|> (guard ..; lookAhead (string "]"); ..)`:
        // with nothing where the bracket belongs, `condition <-` itself fails,
        // and the `fail "Expected test to end here"` after it is never run.
        let notes = fatal_notes("[ ");
        assert!(
            notes.contains(&(1072, 3, " Fix any mentioned problems and try again.".into())),
            "{notes:?}"
        );
    }

    #[test]
    fn a_quoted_operator_missing_its_closing_quote_reports_from_the_end() {
        // `readEscaped`'s `withQuotes` reads the quote and the operator, then
        // `char c` fails at the end of the input. The `try` rewinds the cursor,
        // not the error: nothing later gets further, so that is the failure.
        let notes = fatal_notes("[x '>");
        assert!(
            notes.contains(&(
                1072,
                6,
                "Expected end of single quoted string. Fix any mentioned problems and try again."
                    .into()
            )),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|(c, _, m)| *c == 1073 && m.contains("test expression")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_failed_escaped_paren_merges_with_the_operator_message_before_it() {
        // The unfinished quoted word takes precedence over the speculative
        // comparison-operator failure, even after an escaped-paren attempt.
        let notes = fatal_notes("[(z \"");
        assert!(
            notes.iter().any(|(c, col, m)| *c == 1072
                && *col == 6
                && m.starts_with("Expected end of double quoted string")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_command_name_that_fails_after_consuming_keeps_its_frames() {
        // `option Nothing $ Just <$> readCmdName` cannot recover from a name
        // that consumed input, and the cursor stays past it -- so the frames
        // the failure left behind stay too, innermost first.
        let notes = fatal_notes("[-z$('");
        assert!(
            notes
                .iter()
                .any(|(c, col, m)| *c == 1073 && *col == 6 && m.contains("single quoted string")),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|(c, col, m)| *c == 1009 && *col == 6 && m.contains("simple command")),
            "{notes:?}"
        );
    }

    #[test]
    fn what_a_let_expression_reports_stays_reported() {
        // `subParse` runs the arithmetic on the same parser state, so the
        // SC1090 that `readSource` notes inside `$(..)` survives the sub-parse.
        assert!(has_note("let $(source ``)", 1090));
        assert!(has_note("let \"$(source ``)\"", 1090));
    }

    #[test]
    fn a_case_item_that_ends_the_input_reports_the_missing_command() {
        // `readCompoundList = readTerm`, and `readTerm'` keeps the separator
        // it read: the `readAndOr` that fails after it, at the end of the
        // input, is what "Expected a command" comes from, and nothing later
        // reads the line feed again.
        let notes = fatal_notes("case x in *)t\n");
        assert!(
            notes
                .iter()
                .any(|(c, col, m)| *c == 1072 && *col == 1 && m.starts_with("Expected a command.")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_here_document_read_after_the_fatal_failure_reports_nothing() {
        // Parsec never gets to the `<<x`: the redirection before it already
        // ended the parse, so there is no body to find missing.
        let notes = fatal_notes("e<;<<x");
        assert!(!notes.is_empty(), "the parse must fail");
        assert!(!has_note("e<;<<x", 1044));
    }

    #[test]
    fn a_regex_reads_a_dollar_before_a_quote_as_a_literal() {
        // `readDollarExpression` has no `$".."` among its alternatives, so in
        // a regex the `$` is a glob literal and the string after it a double
        // quoted string, with its own diagnostics.
        assert!(has_note("[[ x =~ $\"e\n\"$ ]]", 1078));
        assert!(has_note("[[ x =~ $\"e\n\"$ ]]", 1079));
    }

    #[test]
    fn an_array_index_keeps_the_expansion_its_first_paren_closes() {
        // `reparseIndices` runs `optional space >> readArithmeticContents`
        // with no `eof`, so `$(echo $))` is an index with a command
        // substitution in it and an unread `)` after.
        let out = parse_script("-", "a[$(echo $))]=");
        let root = out.root.expect("parses");
        let mut expansions = 0;
        root.visit_preorder(&mut |t| {
            if matches!(&*t.inner, InnerToken::T_DollarExpansion(_)) {
                expansions += 1;
            }
        });
        assert_eq!(expansions, 1);
    }

    #[test]
    fn a_brace_literal_that_starts_on_a_terminator_fails_past_it() {
        // `reluctantlyTill1`'s `notFollowedBy2 end`: `unexpecting` runs `try
        // end`, which reads the space, and fails after it with "Unexpected ".
        let notes = fatal_notes("for((i;{ ");
        assert!(
            notes.contains(&(
                1072,
                10,
                "Unexpected . Fix any mentioned problems and try again.".into()
            )),
            "{notes:?}"
        );
        assert!(fatal_notes("for((i;{").contains(&(
            1072,
            9,
            " Fix any mentioned problems and try again.".into()
        )));
    }

    #[test]
    fn a_regex_literal_that_starts_on_a_terminator_fails_past_it() {
        // `readRegexLiteral = readGenericLiteral1 (singleQuote <|>
        // doubleQuotable <|> oneOf "()")`: `notFollowedBy2 end` reads the
        // backtick and fails after it, having consumed, so the group and the
        // regex fail with "Unexpected " one past it.
        let notes = fatal_notes("[c =~(`");
        assert!(
            notes.contains(&(
                1072,
                8,
                "Unexpected . Fix any mentioned problems and try again.".into()
            )),
            "{notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|(c, _, m)| *c == 1073 && m.contains("regex grouping")),
            "{notes:?}"
        );
    }

    #[test]
    fn a_comment_straight_after_an_opening_brace_is_not_whitespace() {
        // `allspacingOrFail` reads the comment but `allspacing` returns only
        // the whitespace, so it fails "Expected whitespace" having consumed,
        // out of reach of the `<|>` that would have reported SC1054.
        let notes = fatal_notes("{#");
        assert!(
            notes.contains(&(
                1072,
                3,
                "Expected whitespace. Fix any mentioned problems and try again.".into()
            )),
            "{notes:?}"
        );
        assert!(!has_note("{#", 1054));
        assert!(has_note("{x; }", 1054));
    }

    #[test]
    fn eval_warns_about_a_bare_paren_before_failing_on_it() {
        // `readEvalSuffix`'s `evalFallback`: SC1098, then a `fail` that
        // consumed nothing, so the suffix ends and the `(` is read as usual.
        assert!(has_note("eval(", 1098));
        assert!(has_note("eval x(", 1098));
        assert!(!has_note("eval x", 1098));
    }

    #[test]
    fn a_directive_value_that_is_missing_fails_the_directive() {
        // `shell <- quoted (many1 anyChar) <|> (many1 $ noneOf " \n")`: with
        // a space where the value should start both fail, the key has
        // consumed, and the directive is a parse error at the space.
        let notes = fatal_notes("#shellcheck shell= d");
        assert!(
            notes.contains(&(
                1072,
                19,
                " Fix any mentioned problems and try again.".into()
            )),
            "{notes:?}"
        );
        // `plainOrQuoted $ many1 letter`, then SC1146 on anything but true/false.
        assert!(has_note(
            "# shellcheck extended-analysis=maybe\necho\n",
            1146
        ));
        // `readName `sepBy` char ','`: once a comma is read the name after it
        // is required.
        assert!(!parses_as(None, "# shellcheck enable=a,,b\necho\n"));
        assert!(parses_as(None, "# shellcheck enable=a,b\necho\n"));
    }

    #[test]
    fn a_word_that_fails_inside_a_tried_coproc_body_leaves_its_frames() {
        // `readCmdSuffix` is `many1`, so the word's failure is the command's,
        // and the frames it left stay for the simple coproc's successful
        // `called`s to pop from the top -- what is left names the failure.
        let notes = fatal_notes("{coproc { for((;;))do c \"\"\"");
        assert!(
            notes
                .iter()
                .any(|(c, col, m)| *c == 1073 && *col == 23 && m.contains("simple command")),
            "{notes:?}"
        );
        assert!(
            notes.iter().any(|(c, col, m)| *c == 1009
                && *col == 14
                && m.contains("arithmetic for condition")),
            "{notes:?}"
        );
    }

    // SC1127: command word that looks like a comment

    #[test]
    fn sc1127_slash_star() {
        // `/*` as a command word: SC1127 spans the whole command word.
        let out = parse_script("-", "/*");
        let note = out
            .notes
            .iter()
            .find(|n| n.code == 1127)
            .expect("SC1127 must fire on a `/*` command word");
        assert_eq!(note.severity, Severity::ErrorC);
        assert_eq!(note.message, "Was this intended as a comment? Use # in sh.");
    }

    #[test]
    fn sc1127_double_slash() {
        assert!(has_note("// this is a comment", 1127));
    }

    #[test]
    fn sc1127_not_for_ordinary_command() {
        assert!(!has_note("echo hi", 1127));
        assert!(!has_note("/bin/sh", 1127));
    }

    #[test]
    fn function_as_a_command_name_parses() {
        // `functionSignature <- try readFunctionSignature` covers everything up
        // to the body, so a word that cannot be a function name rewinds to the
        // keyword and `function` is read as the command name it is in a POSIX
        // shell.
        assert!(parses_as(Some(Shell::Dash), "function | { x; }"));
        // The definition itself still parses as one.
        assert!(parses_as(Some(Shell::Bash), "function f { x; }"));
    }

    #[test]
    fn an_unterminated_quoted_directive_value_does_not_parse() {
        // `quoted` reads the opening quote before `many1 (noneOf (c:"\n"))`
        // and `char c`, so both failures have consumed and `plainOrQuoted`'s
        // `<|>` cannot fall back to the unquoted reading. The wiki's SC1072
        // page documents an incomplete directive as a parse error.
        assert!(!parses_as(
            None,
            "#shellcheck disable=\"\nfor f in $();do :;done\n"
        ));
        assert!(!parses_as(
            None,
            "#shellcheck disable=\"SC2086\nfor f in $();do :;done\n"
        ));
        // A properly closed one still parses.
        assert!(parses_as(
            None,
            "#shellcheck disable=\"SC2086\"\nfor f in $();do :;done\n"
        ));
    }

    // `!` with nothing to negate
    //
    // The port's one deliberate departure from upstream's parse decisions: bash
    // negates the null command, upstream rejects the file for every dialect and
    // so analyses none of it. See PARITY-NOTES.md.

    /// Parse as a named dialect, as `--shell` would.
    fn parses_as(shell: Option<Shell>, script: &str) -> bool {
        let out = parse_script_with("-", script, shell.is_some(), shell);
        out.root.is_some()
    }

    #[test]
    fn bare_bang_parses_for_bash() {
        for script in [
            "! ",
            "! # negate what, exactly",
            "! ;",
            "! ; echo hi",
            "! !",
            "if ! ; then echo a; fi",
            "f() { ! ; }",
            "a\n# shellcheck disable=2086\n!",
        ] {
            assert!(
                parses_as(Some(Shell::Bash), script),
                "bash accepts {script:?}"
            );
        }
    }

    #[test]
    fn bare_bang_still_fails_for_posix_shells() {
        // dash rejects every one of these, so upstream's error is right there.
        for shell in [Shell::Sh, Shell::Dash, Shell::Ksh, Shell::BusyboxSh] {
            assert!(
                !parses_as(Some(shell), "! # c"),
                "{shell:?} must still reject a bare `!`"
            );
        }
        // The shebang settles it when no flag does.
        assert!(!parses_as(None, "#!/bin/sh\n! # c\n"));
        assert!(parses_as(None, "#!/bin/bash\n! # c\n"));
        // Nothing said: ShellCheck assumes bash.
        assert!(parses_as(None, "! # c"));
    }

    #[test]
    fn bare_bang_fails_where_bash_itself_fails() {
        // Verified against bash 5.2: only end-of-line and a single `;` are ok.
        for script in ["! &", "! ;;", "! | true", "! && true", "(!)"] {
            assert!(
                !parses_as(Some(Shell::Bash), script),
                "bash rejects {script:?} too"
            );
        }
        // `!#` keeps upstream's reading: the `!` is the negation operator and
        // the missing space is an error. (On line 1 it is the shebang check
        // SC1084 instead, and that parses.)
        assert!(!parses_as(Some(Shell::Bash), "echo hi\n!#\n"));
    }

    #[test]
    fn a_script_that_fails_anyway_reports_upstreams_error() {
        let codes_at = |script: &str| -> Vec<(i64, i64)> {
            parse_script_with("-", script, true, Some(Shell::Bash))
                .notes
                .iter()
                .map(|n| (n.code, n.start.column))
                .collect()
        };
        assert_eq!(codes_at("!;done"), [(1035, 2), (1072, 2)]);
        assert_eq!(codes_at("! ;\nif"), [(1072, 3)]);
        assert!(codes_at("`!;done`").contains(&(1072, 3)));
        assert!(!codes_at("`!;done`").iter().any(|(c, _)| *c == 1089));
    }

    #[test]
    fn a_here_document_ends_where_the_shell_ends_it() {
        let codes = |script: &str| -> Vec<i64> {
            let spec = crate::interface::CheckSpec {
                script: format!("#!/bin/bash\n{script}\necho $undefined\n"),
                ..crate::interface::CheckSpec::default()
            };
            crate::check_script(&spec)
                .comments
                .iter()
                .map(|comment| comment.comment.code)
                .collect()
        };
        for script in [
            "cat <<'a'b\n$x\nab",
            "cat <<\"a\"'b'\n$x\nab",
            "cat <<-\"a \"\\$b\n$x\n\ta $b",
            // An escaped backslash is a backslash in the end token.
            "cat <<\\\\EOF\n$x\n\\EOF",
            "cat <<-E\\\\OF\n$x\n\tE\\OF",
        ] {
            assert_eq!(codes(script), [2154, 2086], "{script:?}");
        }
        assert_eq!(codes("cat <<'EOF'\r\n$x\nEOF\r"), [1017, 2154, 2086]);
        // A line continuation in the word leaves the body unquoted.
        assert_eq!(codes("cat <<E\\\nOF\n$x\nEOF"), [2154, 2154, 2086]);
        assert_eq!(codes("cat <<EOF\\\n\n$x\nEOF"), [2154, 2154, 2086]);
        // Upstream's end token ends no document that the shell leaves open.
        assert_eq!(codes("cat <<'a'b\nx\n'a'b"), [1009, 1073, 1044, 1072]);
    }

    #[test]
    fn a_script_that_fails_after_a_partly_quoted_word_reports_upstreams_error() {
        let parsed = parse_script_detailed(&ParseSpec {
            script: "cat <<'a'b\nab\nif".to_string(),
            ..ParseSpec::default()
        });
        let is_reported = |code: i64| parsed.output.notes.iter().any(|note| note.code == code);
        assert!(is_reported(1044) && !is_reported(1049));
        assert_eq!(parsed.syntax_error.unwrap().byte_range, 14..16);
    }

    #[test]
    fn a_parse_that_ignores_disables_shows_what_a_directive_hides() {
        for (script, code) in [
            ("# shellcheck disable=all\ntrue\n)", 1089),
            ("true\n# shellcheck disable=SC1072\nif", 1072),
            // The error is in a sub-parse, and there is a tree.
            ("# shellcheck disable=all\necho `true; fi`", 1089),
            (
                "# shellcheck disable=all\ntrue\necho \u{201c}a\u{201d}",
                1110,
            ),
        ] {
            let spec = ParseSpec {
                script: script.to_string(),
                ..ParseSpec::default()
            };
            let is_reported =
                |parsed: &DetailedParse| parsed.output.notes.iter().any(|note| note.code == code);
            let hidden = parse_script_detailed(&spec);
            assert!(
                hidden.syntax_error.is_none() && !is_reported(&hidden),
                "{script}"
            );
            let shown = parse_script_ignoring_disables(&spec, None);
            assert!(is_reported(&shown), "{script}: {:?}", shown.output.notes);
            assert_eq!(shown.syntax_error.is_some(), code != 1110, "{script}");
        }
        // The other keys of a directive stay in use.
        let spec = ParseSpec {
            script: "# shellcheck disable=all source=other\n. \"$b\"".to_string(),
            ..ParseSpec::default()
        };
        let sourced = parse_script_ignoring_disables(&spec, None);
        let notes = sourced.output.notes;
        assert!(
            notes
                .iter()
                .any(|note| note.code == 1091 && note.message.contains("other"))
        );
    }

    /// The port reads on at these, also in a script that does not parse for another reason.
    #[test]
    fn a_carriage_return_is_no_reason_to_read_as_upstream() {
        for script in [
            "x=`!\n(`\necho ${x#\\\r}\necho $u",
            "echo ${x#\\\r}\n!\nif",
            "{ :\n# shellcheck disable=2086\rz\n}\n!\nif",
        ] {
            let spec = ParseSpec {
                script: format!("#!/bin/bash\n{script}\n"),
                ..ParseSpec::default()
            };
            let stops = |parsed: &DetailedParse| {
                let is_the_stop = |note: &&ParseNote| note.code == 1072;
                let stops = parsed.output.notes.iter().filter(is_the_stop);
                let places = stops.map(|note| (note.start.line, note.start.column));
                places.collect::<Vec<_>>()
            };
            let found = stops(&parse_script_as(&spec, None));
            let upstream = stops(&parse_script_as_upstream(&spec, None));
            let mut at_the_carriage_return = upstream.iter().filter(|place| !found.contains(place));
            assert!(
                at_the_carriage_return.next().is_some(),
                "{script:?}: {found:?}"
            );
        }
    }

    /// Only the reading of the shell takes these.
    #[test]
    fn upstreams_reading_refuses_what_the_shell_reads() {
        for (script, place) in [
            ("echo ${x#\\\r}", (1, 12)),
            ("echo \"${x#\\\r}\"; x=1", (1, 13)),
            ("# shellcheck disable=2086\rz\necho $x", (1, 27)),
            ("{ a\n# shellcheck disable=2086\r\r\n}", (2, 27)),
            ("!", (1, 2)),
            ("cat <<'a'b\nab", (3, 1)),
            ("{ a\n# shellcheck disable=2086\n}", (3, 2)),
            ("a # shellcheck disable=2086", (1, 28)),
            ("[ \"$n\" -gt 0 2>/dev/null ]", (1, 14)),
            ("[ ! ]", (1, 6)),
            ("[ ! >/dev/null ]", (1, 6)),
        ] {
            let spec = ParseSpec {
                script: format!("{script}\n"),
                ..ParseSpec::default()
            };
            let stop = |parsed: &DetailedParse| {
                let mut notes = parsed.output.notes.iter();
                let note = notes.find(|note| note.code == 1072)?;
                Some((note.start.line, note.start.column))
            };
            assert_eq!(stop(&parse_script_as(&spec, None)), None, "{script:?}");
            let upstream = parse_script_as_upstream(&spec, None);
            assert_eq!(stop(&upstream), Some(place), "{script:?}");
        }
        let spec = ParseSpec {
            script: "echo ${x#\\\r\n}\n# shellcheck disable=2086\r\necho $x\n".to_string(),
            ..ParseSpec::default()
        };
        assert!(parse_script_as_upstream(&spec, None).output.root.is_some());
    }

    #[test]
    fn sub_parses_know_the_dialect() {
        let rejects = |shell: Shell, script: &str| {
            parse_script_with("-", script, true, Some(shell))
                .notes
                .iter()
                .any(|n| n.code == 1072)
        };
        assert!(rejects(Shell::Dash, "echo `!;`"));
        assert!(rejects(Shell::Dash, "echo $(!;)"));
        assert!(!rejects(Shell::Bash, "echo $(!;)"));
    }

    #[test]
    fn a_bare_bang_does_not_stop_the_rest_being_analysed() {
        // The point of the deviation: line 3 still gets checked.
        let spec = crate::interface::CheckSpec {
            filename: "-".to_string(),
            script: "#!/bin/bash\n! # c\necho $undefined\n".to_string(),
            ..crate::interface::CheckSpec::default()
        };
        let codes: Vec<i64> = crate::check_script(&spec)
            .comments
            .iter()
            .map(|c| c.comment.code)
            .collect();
        assert!(codes.contains(&2154), "got {codes:?}");
        assert!(
            !codes.iter().any(|c| [1072, 1073, 1009].contains(c)),
            "no fatal parse codes, got {codes:?}"
        );
    }
}

mod keyword_separator_and_failure_tests {
    use super::*;

    /// Every note as (code, line, column, message).
    fn notes(script: &str) -> Vec<(i64, i64, i64, String)> {
        parse_script("-", script)
            .notes
            .iter()
            .map(|n| (n.code, n.start.line, n.start.column, n.message.clone()))
            .collect()
    }

    fn parses(script: &str) -> bool {
        parse_script("-", script).root.is_some()
    }

    fn has(script: &str, code: i64, line: i64, column: i64) -> bool {
        notes(script)
            .iter()
            .any(|(c, l, col, _)| *c == code && *l == line && *col == column)
    }

    #[test]
    fn a_commitment_always_has_an_error_to_report() {
        let mut p = Parser::new("-", "ab");
        p.bump();
        p.commit();
        let codes: Vec<i64> = p.failure_notes().iter().map(|n| n.code).collect();
        assert_eq!(codes, [1072]);
    }

    /// The whole pipeline, for the codes the analysis rather than the parser
    /// emits.
    fn checked(script: &str, code: i64, line: i64, column: i64) -> bool {
        crate::check_script(&crate::interface::CheckSpec {
            filename: "-".to_string(),
            script: script.to_string(),
            ..crate::interface::CheckSpec::default()
        })
        .comments
        .iter()
        .any(|c| c.comment.code == code && c.start.line == line && c.start.column == column)
    }

    // readSequentialSep = void (g_Semi >> readLineBreak) <|> void readNewlineList

    #[test]
    fn a_double_semicolon_does_not_separate_an_in_less_loop_header() {
        // `g_Semi` refuses the first half of a `;;`, so `select x;;` fails
        // at the separator and never asks for a `do`.
        assert!(checked("select x;;", 1072, 1, 11));
        assert!(!checked("select x;;", 1058, 1, 10));
        // The `for` loop's separator is optional, so it goes on to `do`.
        assert!(checked("for x;;", 1058, 1, 6));
        assert!(checked("for x;;", 1072, 1, 8));
        assert!(checked("select x; do :; done", 2034, 1, 1));
        assert!(checked("for x; do :; done", 2034, 1, 1));
    }

    // keywordSeparator = eof <|> void (try allspacingOrFail) <|> ...

    #[test]
    fn a_comment_after_a_keyword_separates_only_when_a_newline_follows() {
        // `allspacingOrFail` reads the comment and then the newline, so a
        // comment that runs to end of file leaves nothing consumed and the
        // keyword is a word.
        assert!(parses("done#\n"));
        assert!(has("done#\n", 1089, 1, 1));
        assert!(checked("done#", 2288, 1, 1));
        assert!(!has("done#", 1089, 1, 1));
        assert!(parses("esac#!\nx"));
        assert!(has("esac#!\nx", 1089, 1, 1));
        assert!(parses("case#\"${r}\")"));
        assert!(has("case#\"${r}\")", 1089, 1, 12));
        assert!(parses("while[ x ];do#\na;done"));
        assert!(has("while[ x ];do#\na;done", 1099, 1, 14));
    }

    #[test]
    fn a_line_continuation_after_a_keyword_is_not_a_separator() {
        // `continuation` yields the whitespace after the `\`+newline, and
        // there is none: `else` and `fi` are one word, so the `if` runs off
        // the end looking for its `fi`.
        assert!(!parses("if x;then y;else\\\nfi"));
        assert!(has("if x;then y;else\\\nfi", 1046, 1, 1));
        assert!(has("if x;then y;else\\\nfi", 1047, 2, 3));
        // One space after the continuation and `else` is a keyword: the `fi`
        // is found, and what is wrong is the empty clause between them.
        assert!(has("if x;then y;else\\\n fi", 1048, 2, 2));
        assert!(has("if x;then y;else\\\n fi", 1073, 1, 13));
    }

    /// `readGenericEscaped` drops the line continuation before `readBackTicked` looks for a line
    /// feed.
    #[test]
    fn a_line_continuation_does_not_make_a_backtick_expansion_span_lines() {
        let codes = |script: &str| -> Vec<i64> {
            let codes = notes(script).into_iter().map(|(code, ..)| code);
            codes.filter(|code| [1078, 1079].contains(code)).collect()
        };
        for script in [
            "echo `foo \\\n  bar`baz",
            "x=`echo a \\\n  b`c",
            "echo \"`foo \\\n  bar`baz\"",
            "echo `echo \"a\\\nb\"`c",
            "echo `\\\n\nfoo`baz",
        ] {
            assert_eq!(codes(script), [], "{script:?}");
        }
        for script in ["echo `foo\n  bar`baz", "echo `foo \\\n  bar\n`baz"] {
            assert_eq!(codes(script), [1078, 1079], "{script:?}");
        }
    }

    // keywords that the shell reads over a line continuation

    #[test]
    fn a_line_continuation_can_split_a_keyword() {
        for script in [
            "i\\\nf true; th\\\nen echo ok; fi",
            "i\\\nf true; th\\\ne\\\nn echo a; el\\\nse echo b; f\\\ni",
            "i\\\nf a; th\\\nen b; eli\\\nf c; th\\\nen(d); f\\\ni",
            "whi\\\nle a; d\\\no b; do\\\nne",
            "unti\\\nl a; d\\\no b; do\\\nne >f",
            "fo\\\nr x i\\\nn a; d\\\no b; do\\\nne",
            "sel\\\nect x in a; d\\\no b; done",
            "ca\\\nse x i\\\nn x) b;; es\\\nac",
            "func\\\ntion f { b; }",
            "function\\\n f { b; }",
            "$(i\\\nf a; then b; f\\\ni)",
            "co\\\nproc { b; }",
            "co\\\npr\\\noc\\\n f { b; }",
            "a | co\\\nproc\ti\\\nf a; then b; fi",
            "co\\\nproc a",
            // Between the keyword and an operator.
            "if a; then b; fi\\\n; c",
            "if\\\n(a); then\\\n(b); fi\\\n>f",
            "for x in a; do b; done\\\n| c",
        ] {
            assert!(parses(script), "{script:?}");
            assert_eq!(notes(script), [], "{script:?}");
        }
        // The shell reads the word that the line continuation joins.
        for script in [
            "fi\\\nle a",
            "do\\\nt a",
            "i\\\nfconfig a",
            "echo i\\\nf",
            "co\\\nprocess a",
            "echo co\\\nproc a",
        ] {
            assert!(parses(script), "{script:?}");
            assert_eq!(notes(script), [], "{script:?}");
        }
    }

    /// Bash reads the command `function#tag`.
    #[test]
    fn a_word_that_starts_with_function_leaves_no_keyword() {
        let keywords = |script: &str| {
            let spec = ParseSpec {
                script: format!("#!/bin/bash\n{script}"),
                ..ParseSpec::default()
            };
            parse_script_detailed(&spec).keywords.len()
        };
        for word in ["function\\\n#tag", "function\\\nx", "fun\\\nction\\\n#tag"] {
            assert_eq!(keywords(word), 0, "{word:?}");
            // `if`, `then` and `fi`.
            let script = format!("{word}\ni\\\nf a; then b; fi");
            assert_eq!(keywords(&script), 3, "{word:?}");
        }
        assert_eq!(keywords("fun\\\nction\\\n f { b; }"), 1);
    }

    #[test]
    fn an_unmatched_split_keyword_reports_upstreams_error() {
        assert!(!parses("if true; th\\\nen echo ok"));
        assert!(has("if true; th\\\nen echo ok", 1050, 2, 11));
        assert!(has("i\\\nf true; then echo ok; fi; done", 1089, 2, 9));
        // Bash reads an item here.
        assert!(has("for x in a d\\\no; do b; done", 1010, 1, 12));
    }

    #[test]
    fn a_pending_here_document_makes_the_keyword_a_word() {
        // `allspacingOrFail`'s `linefeed` reads the pending body, so `;fi`
        // after `<<foo` is not the end of the `if` and `then` is missing.
        let n = notes("if <<foo;fi\nfoo");
        assert!(
            n.contains(&(1050, 1, 10, "Expected 'then'.".into())),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 12),
            "{n:?}"
        );
        // And on a for loop the same reading gives SC1010 at `done`.
        let n = notes("for((;;))do(<<'');done\nO");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1010 && *col == 19),
            "{n:?}"
        );
        assert!(
            n.iter()
                .any(|(c, l, col, _)| *c == 1072 && *l == 2 && *col == 2),
            "{n:?}"
        );
    }

    // prefix failures from tryParseWordToken (anycaseString)

    #[test]
    fn a_keyword_prefix_positions_the_failure_past_the_prefix() {
        // `don` matches `do` before `n` refuses, so the furthest failure is
        // at the `n`, one past what `anycaseString` read.
        let n = notes("for((;;))don");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 13),
            "{n:?}"
        );
        assert!(n.contains(&(1058, 1, 10, "Expected 'do'.".into())), "{n:?}");
    }

    #[test]
    fn a_brace_after_the_last_branch_fails_where_fi_was_expected() {
        let n = notes("if f;then f;elif e;then f;}");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 27),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1047 && *col == 27),
            "{n:?}"
        );
    }

    #[test]
    fn a_word_glued_to_a_paren_after_do_reports_the_paren() {
        let n = notes("for f in '' do d|time(x)o");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1036 && *col == 22),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1062 && *col == 25),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1141 && *col == 25),
            "{n:?}"
        );
        let n = notes("select i;do time (x)$");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1062 && *col == 21),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1141 && *col == 21),
            "{n:?}"
        );
    }

    #[test]
    fn a_function_body_that_starts_without_space_keeps_its_frames() {
        let n = notes("function f{(c)ex");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1095 && *col == 11),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1056 && *col == 15),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 16),
            "{n:?}"
        );
        // Without the keyword it is a command name ending in `{`.
        assert!(checked("f{(c)e", 2288, 1, 1));
        let n = notes("f{(c)e");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1088 && *col == 3),
            "{n:?}"
        );
    }

    // readAssignmentWordExt: `$` and left space

    #[test]
    fn a_dollar_on_the_left_of_an_assignment_gets_sc1066_when_a_paren_follows() {
        for script in ["$f=(", "$f =("] {
            let n = notes(script);
            assert!(
                n.iter().any(|(c, _, col, _)| *c == 1066 && *col == 1),
                "{script}: {n:?}"
            );
            assert!(n.iter().any(|(c, _, _, _)| *c == 1088), "{script}: {n:?}");
        }
        // No paren, no SC1066: it is an ordinary word.
        assert!(!has("$f=x", 1066, 1, 1));
    }

    #[test]
    fn let_with_a_trailing_equals_is_an_assignment_with_spaces() {
        let n = notes("let b=");
        assert!(parses("let b="));
        assert!(
            !n.iter().any(|(c, _, _, _)| [1072, 1073].contains(c)),
            "{n:?}"
        );
    }

    // arithmetic: readComboOp's failIfIncompleteOp and consuming failures

    #[test]
    fn an_incomplete_arithmetic_operator_fails_one_past_the_operator() {
        for script in ["((p|&", "((1+>"] {
            let n = notes(script);
            assert!(
                n.contains(&(
                    1072,
                    1,
                    6,
                    "Unexpected . Fix any mentioned problems and try again.".into()
                )),
                "{script}: {n:?}"
            );
        }
    }

    #[test]
    fn a_failing_array_index_in_arithmetic_is_the_expressions_failure() {
        let n = notes("((a[`");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 6),
            "{n:?}"
        );
        let n = notes("(1;((x[\"");
        assert!(
            n.iter().any(|(c, _, col, m)| *c == 1072
                && *col == 9
                && m.starts_with("Expected end of double quoted string")),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1073 && *col == 4),
            "{n:?}"
        );
    }

    // case separators and the elif/case-item `many`

    #[test]
    fn a_fallthrough_separator_is_not_read_as_a_command_separator() {
        assert!(parses("case x in a);&b) c;;esac"));
        assert!(!has("case x in a);&b) c;;esac", 1072, 1, 1));
    }

    #[test]
    fn a_brace_group_inside_an_expansion_fails_at_the_expansions_end() {
        let n = notes("\"\"''$(e;{\"\";}d");
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1054 && *col == 10),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1072 && *col == 14),
            "{n:?}"
        );
        assert!(
            n.iter().any(|(c, _, col, _)| *c == 1141 && *col == 14),
            "{n:?}"
        );
    }

    #[test]
    fn a_bang_glued_to_an_equals_in_a_test_reports_the_missing_space() {
        for (script, col) in [("]|[ !=", 6), ("[!= ", 3)] {
            let n = notes(script);
            assert!(
                n.iter().any(|(c, _, c2, _)| *c == 1035 && *c2 == col),
                "{script}: {n:?}"
            );
            assert!(
                n.iter().any(|(c, _, c2, _)| *c == 1108 && *c2 == col),
                "{script}: {n:?}"
            );
        }
    }

    #[test]
    fn the_spacing_after_fi_and_esac_belongs_to_the_compound_command() {
        // `g_Fi` and `g_Esac` are word tokens that skip the spacing after
        // them, so `readCompoundCommand`'s lookahead for stray words starts at
        // the word, not at the gap: a word there is SC1141, and a backtick
        // that fails to parse is the compound command's own failure.
        assert!(has("if t; then t; fi x", 1141, 1, 18));
        assert!(has("case x in a) t;; esac x", 1141, 1, 23));
        assert!(!parses("if t; then t; fi `"));
        assert!(has("if t; then t; fi `", 1073, 1, 18));
        assert!(has("if t; then t; fi `", 1072, 1, 19));
        assert!(!parses("case x in a) t;; esac `"));
        assert!(has("case x in a) t;; esac `", 1073, 1, 23));
        // Nothing after the keyword is still fine, with or without the gap.
        assert!(parses("if t; then t; fi"));
        assert!(parses("if t; then t; fi "));
        assert!(parses("case x in a) t;; esac "));
    }

    #[test]
    fn a_flag_after_time_that_fails_after_consuming_ends_the_parse() {
        // `many readFlag` cannot recover from a flag that consumed input
        // (`-` and then an unterminated backtick), so the pipeline is never
        // attempted at the flag: the only "simple command" frame is `time`'s,
        // at column 1, not a second one at the flag.
        let n = notes("time -`");
        assert!(!parses("time -`"));
        assert!(
            n.iter()
                .any(|(c, _, col, m)| *c == 1009 && *col == 1 && m.contains("simple command")),
            "{n:?}"
        );
        assert!(
            !n.iter().any(|(c, _, col, _)| *c == 1009 && *col != 1),
            "{n:?}"
        );
        assert!(has("time -`", 1073, 1, 7), "{n:?}");
        assert!(has("time -`", 1072, 1, 8), "{n:?}");
        // A flag that merely is not there is still no error: bare `time`, and
        // a flag followed by the pipeline it times.
        assert!(parses("time"));
        assert!(parses("time -p echo hi"));
    }

    #[test]
    fn the_name_of_a_coproc_is_not_visited_by_the_analysis() {
        // The original declares the name as a plain `Token` field, not the
        // recursive parameter, so its derived `Traversable` never reaches it
        // and no check looks inside it. The `{` without a space is only a
        // problem note (SC1054): the parse succeeds and the script is
        // analysed, but not the name.
        let script = "coproc $(e *) {.;}";
        assert!(parses(script));
        assert!(has(script, 1054, 1, 16));
        assert!(has(script, 1090, 1, 16));
        assert!(checked(script, 2148, 1, 1));
        assert!(!checked(script, 2046, 1, 8));
        assert!(!checked(script, 2035, 1, 12));
        // The body is a child, and is still analysed.
        assert!(checked("coproc foo { echo $x; }", 2086, 1, 19));
    }

    // readSeparatorOp = notFollowedBy2 (string "&>") >> ...

    /// Bash refuses each of the first three at the `(`.
    #[test]
    fn an_ampersand_before_a_process_substitution_ends_no_command() {
        // `&>(` is no redirection, and the `&` of a `&>` is no separator.
        assert!(has("echo a &>(cat)\n", 1070, 1, 8));
        assert!(has("echo a &>(\n", 1070, 1, 8));
        assert!(has("(&>(", 1072, 1, 5));
        // A command in the background, and a redirection to a process
        // substitution.
        for script in ["echo a & >(cat)\n", "echo a &> >(cat)\n"] {
            assert!(parses(script) && notes(script).is_empty(), "{script:?}");
        }
    }

    /// Every shell ends the command at the `&`. `variableStart` takes a letter with a case.
    #[test]
    fn an_ampersand_before_a_letter_outside_ascii_ends_the_command() {
        assert!(has("curl http://h/a&été\n", 1132, 1, 16));
        assert!(has("curl 'http://h/?a=1'&été=2\n", 1132, 1, 21));
        assert!(!has("echo a & été\n", 1132, 1, 8));
    }

    // suspectCharAfterQuotes = variableChars <|> char '%'

    /// Bash finds no end of the last quote in the first script, and joins the two parts of each
    /// other word. A letter without a case, such as `日`, says nothing to `ShellCheck`.
    #[test]
    fn a_quote_that_ends_before_a_letter_outside_ascii_is_suspect() {
        assert!(has("echo 'l'été est lé'\n", 1011, 1, 8));
        assert!(has("echo 'it'ß\n", 1011, 1, 9));
        for (script, end) in [
            ("echo \"foo\nbar\"été\n", 4),
            ("echo 'foo\nba1'Été\n", 4),
            ("echo `foo\necho `été\n", 6),
        ] {
            assert!(has(script, 1078, 1, 6), "{script:?}");
            assert!(has(script, 1079, 2, end), "{script:?}");
            let without_case = script.replace(['é', 'É'], "日");
            assert!(!has(&without_case, 1078, 1, 6), "{without_case:?}");
        }
        assert!(!has("echo 'it'日\n", 1011, 1, 9));
        // Unicode calls a vowel sign alphabetic. It is no letter, and ShellCheck looks for one.
        assert!(!has("echo 'Z\u{93e}'ж\n", 1011, 1, 9));
        assert!(!has("echo 'Z\u{93e}'a\n", 1011, 1, 9));
        assert!(has("echo 'a\nZ\u{93e}'ж\n", 1078, 1, 6));
        assert!(has("echo '日'a\n", 1011, 1, 8));
    }

    // readGenericEscaped = ... return $ if x == '\n' then [] else ['\\', x]

    /// A line continuation in backticks puts no line feed in the text.
    #[test]
    fn a_line_continuation_in_backticks_leaves_no_quote_open() {
        for script in ["echo `a\\\n`b\n", "echo `\\\n\na`b\n"] {
            assert!(parses(script) && notes(script).is_empty(), "{script:?}");
        }
        for script in ["echo `a\\\n\n`b\n", "echo `\\\\\n`b\n"] {
            assert!(has(script, 1078, 1, 6), "{script:?}");
        }
    }

    // quoteForEscape: anyVar = variableStart <|> digit <|> specialVariable

    #[test]
    fn a_quote_that_ends_for_a_dollar_before_a_letter_outside_ascii_is_an_escape() {
        assert!(has("echo \"It costs $\"été\n", 1135, 1, 16));
        assert!(has("echo \"foo $\"\"été\"\n", 1135, 1, 11));
        assert!(!has("echo \"It costs $\"日\n", 1135, 1, 16));
    }

    // readCmdName = ... optional . try $ char '\\' >> lookAhead (variableChars <|> oneOf ":.")

    /// `\été` runs the command `été` and no alias with that name.
    #[test]
    fn a_backslash_before_a_command_outside_ascii_is_no_escape() {
        for script in ["\\été a\n", "été() { :; }; \\été\n", "\\É\n"] {
            assert!(parses(script) && notes(script).is_empty(), "{script:?}");
        }
        assert!(has("echo \\été\n", 1001, 1, 6));
    }

    // functionChars = variableChars <|> ..., and variableChars = upper <|> lower <|> ...

    /// Bash runs each of the first four. It takes none of the letters in the
    /// name of a variable.
    #[test]
    fn a_letter_with_a_case_outside_ascii_is_part_of_a_function_name_only() {
        for script in [
            "é() { echo hi; }\né\n",
            "function é { echo hi; }\n",
            "function Éa#ß() { echo hi; }\n",
            "ǅ () { echo hi; }\n",
        ] {
            assert!(parses(script) && notes(script).is_empty(), "{script:?}");
        }
        // The name of a variable: a command, a `$` and a letter, no loop.
        assert!(checked("é=1\n", 2276, 1, 1));
        assert_eq!(notes("echo \"$é\" $é[1]\n"), vec![]);
        assert!(has("for é in a; do :; done\n", 1073, 1, 1));
        assert!(is_cased_letter_outside_ascii('é') && is_cased_letter_outside_ascii('ǅ'));
        for other in ['e', 'E', '日', 'ª', '١', '_'] {
            assert!(!is_cased_letter_outside_ascii(other), "{other}");
        }
    }
}

#[cfg(test)]
mod double_escape_tests {
    use super::*;

    fn double_quoted_literal(script: &str) -> String {
        let mut p = Parser::new("-", script);
        let word = reblessive::Stack::new()
            .enter(|stk| p.read_normal_word(stk))
            .finish()
            .expect("a word");
        let mut out = String::new();
        word.visit_preorder(&mut |t| {
            if let InnerToken::T_Literal(s) = &*t.inner {
                out.push_str(s);
            }
        });
        out
    }

    #[test]
    fn a_double_quotable_escape_keeps_only_its_character() {
        assert_eq!(
            double_quoted_literal(r#""\$a\"b\\c\`d\x""#),
            r#"$a"b\c`d\x"#
        );
    }

    #[test]
    fn an_escaped_line_feed_is_nothing() {
        assert_eq!(double_quoted_literal("\"a\\\nb\""), "ab");
        assert_eq!(double_quoted_literal("\"a\\\r\nb\""), "ab");
    }
}
