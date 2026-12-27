//! Here documents with their text at another place than the oracle reads it.
//!
//! The oracle starts the text at the first line feed after the `<<`, also inside `$(..)` or
//! `((..))`, and ends it at a line with the end token only. The shell reads many constructs to
//! their close first, and a substitution can close before the text starts or without an end token.

use super::Deviation;
use super::HERE_DOCUMENT_TEXT;
use super::agree_or_explain;
use super::answer_in_the_dialect;
use super::codes;
use super::equal_scripts::order;
use super::except;
use super::index_at_column;
use super::interpreter;
use super::shell_accepts;
use super::shell_hint;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::ast::InnerToken;
use rshellcheck_core::interface::Position;
use rshellcheck_core::parser::DetailedParse;
use rshellcheck_core::parser::ParseSpec;
use rshellcheck_core::parser::parse_script_detailed;
use std::collections::BTreeMap;
use std::ops::Range;

/// The notes on a line that is almost an end token.
const ALMOST_AN_END: std::ops::RangeInclusive<i64> = 1118..=1122;
const PARSE_STOPPED: i64 = 1072;

/// Where a twin gives an end token to a here document that has no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndToken {
    /// Before the substitution around it closes. The twin is the same script to the shell.
    InTheSubstitution,
    /// Below the line where the substitution closes. The oracle reads there when it stops before
    /// the close, as at the `)` of `` `cat <<E)` ``.
    BelowTheLine,
}

/// The classes of what else differs, where the two tools have the text of a here document at
/// different places. The evidence is the oracle's answer for a twin with each text where the
/// oracle looks for it, and the shell of the script, which must accept it if the port does.
pub(super) fn text_at_another_place(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let runner = runner?;
    let parsed = parsed(script, filename, shell);
    let places = [EndToken::InTheSubstitution, EndToken::BelowTheLine];
    let twins = places.map(|place| twin_for_the_oracle(script, &parsed, place));
    let is_refused = |keys: &[CommentKey]| codes(keys).contains(&PARSE_STOPPED);
    if twins.iter().all(Option::is_none)
        || !is_refused(port)
            && shell_accepts(script, interpreter(script, filename, shell)?) != Some(true)
    {
        return None;
    }
    // Both must be the findings for this script, since the twin is one for this script.
    let answer_for = |twin: &str| answer_in_the_dialect(classes, twin, filename, shell, runner);
    let own = crate::port_keys(script, filename, shell).ok()?;
    if answer_for(script)? != oracle || port.iter().any(|key| times(port, key) > times(&own, key)) {
        return None;
    }
    // In the twin the end token has a line of its own.
    let is_on_the_end = |key: &CommentKey| ALMOST_AN_END.contains(&key.code);
    let port: Vec<_> = port
        .iter()
        .filter(|key| !(is_on_the_end(key) && oracle.contains(key)))
        .cloned()
        .collect();
    let others = except(classes, &HERE_DOCUMENT_TEXT);
    twins.into_iter().flatten().find_map(|(twin, lines)| {
        let in_the_script = |keys: &[CommentKey]| {
            let keys = keys.iter().cloned();
            let moved = keys.map(|key| out_of_the_twin(key, &lines));
            let mut moved = moved.collect::<Option<Vec<_>>>()?;
            moved.sort_by(order);
            Some(moved)
        };
        let answer = answer_for(&twin)?;
        let moved = in_the_script(&answer)?;
        if moved == port {
            return Some(Vec::new());
        }
        // The evidence for another class can need a script where the two tools read the same.
        let keys = crate::port_keys(&twin, filename, shell).ok()?;
        let on_the_twin = in_the_script(&keys)
            .filter(|keys| *keys == port)
            .and_then(|_| {
                agree_or_explain(
                    &others,
                    &twin,
                    filename,
                    shell,
                    &keys,
                    &answer,
                    Some(runner),
                )
            });
        on_the_twin.or_else(|| {
            agree_or_explain(
                &others,
                script,
                filename,
                shell,
                &port,
                &moved,
                Some(runner),
            )
        })
    })
}

/// Where a line of a twin comes from: a line of the script and the number of its characters that
/// stand on earlier lines of the twin, or the twin alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TwinLine {
    Script { line: i64, before: i64 },
    Added,
}

/// A finding on a twin with the lines `lines`, at its place in the script. `None` where it touches
/// a line that only the twin has.
fn out_of_the_twin(mut key: CommentKey, lines: &[TwinLine]) -> Option<CommentKey> {
    let place = |line: &mut i64, column: &mut i64| {
        let index = usize::try_from(*line).ok()?.checked_sub(1)?;
        let TwinLine::Script {
            line: number,
            before,
        } = lines.get(index)?
        else {
            return None;
        };
        *line = *number;
        *column += before;
        Some(())
    };
    place(&mut key.line, &mut key.column)?;
    place(&mut key.end_line, &mut key.end_column)?;
    for replacement in key.fix.iter_mut().flatten() {
        place(&mut replacement.line, &mut replacement.column)?;
        place(&mut replacement.end_line, &mut replacement.end_column)?;
    }
    Some(key)
}

fn parsed(script: &str, filename: &str, shell: Option<&str>) -> DetailedParse {
    parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    })
}

/// A here document of the script, in characters from its start.
struct Document<'parse> {
    word: Range<usize>,
    /// With the line feed after its end token.
    text: Range<usize>,
    /// The end token that it lacks.
    missing: Option<&'parse str>,
}

/// The script with the text of each here document where the oracle looks for it, in the order of
/// the `<<`, and where each line comes from. A document without an end token gets one. `None` where
/// each text is there already, and where an end token can't be written.
fn twin_for_the_oracle(
    script: &str,
    parsed: &DetailedParse,
    place: EndToken,
) -> Option<(String, Vec<TwinLine>)> {
    let script: Vec<char> = script.chars().collect();
    let mut starts = vec![0];
    starts.extend((1..=script.len()).filter(|at| script[at - 1] == '\n'));
    let at = |position: &Position| {
        let start = *starts.get(usize::try_from(position.line).ok()?.checked_sub(1)?)?;
        let line = script[start..]
            .split(|character| *character == '\n')
            .next()?;
        Some(start + index_at_column(line, position.column))
    };
    let range = |(start, end): &(Position, Position)| Some(at(start)?..at(end)?);
    let mut line_feeds = line_feeds(&script, parsed, range);
    let mut documents = Vec::new();
    for document in &parsed.here_documents {
        let mut text = range(&document.text)?;
        if document.has_end_token && script.get(text.end) == Some(&'\n') {
            text.end += 1;
        }
        let missing = (!document.has_end_token).then_some(&*document.end_token);
        if missing.is_some_and(|end| end.is_empty() || end.contains('\n')) {
            return None;
        }
        if text.is_empty() && missing.is_some() && place == EndToken::InTheSubstitution {
            line_feeds.push(text.start);
        }
        documents.push(Document {
            word: range(&document.word)?,
            text,
            missing,
        });
    }
    // The oracle reads all that wait at one line feed, in the order of the `<<`.
    documents.sort_by_key(|document| document.word.start);
    line_feeds.sort_unstable();
    let mut texts = BTreeMap::<usize, Vec<&Document<'_>>>::new();
    for document in &documents {
        let is_inside = |at: usize, text: &Range<usize>| text.start < at && at < text.end;
        let is_passed = |at: usize| {
            let mut others = documents.iter().map(|other| &other.text);
            at >= document.word.end
                && others.all(|text| !is_inside(at, text) || is_inside(document.word.start, text))
        };
        let start = line_feeds.iter().copied().find(|at| is_passed(*at));
        texts
            .entry(start.unwrap_or(script.len()))
            .or_default()
            .push(document);
    }
    let mut twin = TwinWriter {
        script: &script,
        starts: &starts,
        documents: &documents,
        texts,
        text: String::new(),
        lines: Vec::new(),
        is_at_a_start: true,
    };
    twin.write(0..script.len(), None);
    if twin.is_at_a_start {
        twin.lines.push(twin.line_at(script.len()));
    }
    let is_changed = !twin.text.chars().eq(script.iter().copied());
    is_changed.then_some((twin.text, twin.lines))
}

/// Behind each line feed that ends a line of commands: no backslash continues it, and it is not in
/// a text in quotes.
fn line_feeds(
    script: &[char],
    parsed: &DetailedParse,
    range: impl Fn(&(Position, Position)) -> Option<Range<usize>>,
) -> Vec<usize> {
    let mut is_text = vec![false; script.len()];
    if let Some(root) = &parsed.output.root {
        // A token comes before those inside it.
        root.visit_preorder(&mut |token| {
            let is_a_text = match &*token.inner {
                InnerToken::T_SingleQuoted(_)
                | InnerToken::T_DoubleQuoted(_)
                | InnerToken::T_DollarSingleQuoted(_)
                | InnerToken::T_DollarDoubleQuoted(_)
                | InnerToken::T_DollarBraced { .. } => true,
                InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_)
                | InnerToken::T_ProcSub { .. }
                | InnerToken::T_DollarBraceCommandExpansion { .. }
                | InnerToken::T_DollarArithmetic(_)
                | InnerToken::T_DollarBracket(_) => false,
                _ => return,
            };
            let place = parsed.output.positions.get(&token.id()).and_then(&range);
            if let Some(characters) = place.and_then(|place| is_text.get_mut(place)) {
                characters.fill(is_a_text);
            }
        });
    }
    let ends_a_line = |at: &usize| {
        let backslashes = script[..*at].iter().rev();
        let backslashes = backslashes.take_while(|character| **character == '\\');
        script[*at] == '\n' && !is_text[*at] && backslashes.count() % 2 == 0
    };
    (0..script.len())
        .filter(ends_a_line)
        .map(|at| at + 1)
        .collect()
}

struct TwinWriter<'script> {
    script: &'script [char],
    /// Where each line of the script starts.
    starts: &'script [usize],
    documents: &'script [Document<'script>],
    /// The documents with their text at a place of the script, by that place.
    texts: BTreeMap<usize, Vec<&'script Document<'script>>>,
    text: String,
    lines: Vec<TwinLine>,
    is_at_a_start: bool,
}

impl TwinWriter<'_> {
    fn line_at(&self, at: usize) -> TwinLine {
        let line = self.starts.partition_point(|start| *start <= at);
        let number = |count: usize| i64::try_from(count).unwrap_or(i64::MAX);
        TwinLine::Script {
            line: number(line),
            before: number(at - self.starts[line - 1]),
        }
    }

    fn end_line(&mut self) {
        if !self.is_at_a_start {
            self.text.push('\n');
            self.is_at_a_start = true;
        }
    }

    /// Writes a part of the script. `own` is the start of the text that it is.
    fn write(&mut self, part: Range<usize>, own: Option<usize>) {
        let mut at = part.start;
        loop {
            for document in self.texts.remove(&at).unwrap_or_default() {
                self.end_line();
                self.write(document.text.clone(), Some(document.text.start));
                self.end_line();
                if let Some(end) = document.missing {
                    self.lines.push(TwinLine::Added);
                    self.text.push_str(end);
                    self.text.push('\n');
                }
            }
            if at >= part.end {
                return;
            }
            let mut texts = self.documents.iter().map(|document| &document.text);
            let elsewhere =
                texts.find(|text| text.start == at && !text.is_empty() && own != Some(at));
            if let Some(text) = elsewhere {
                at = text.end;
                continue;
            }
            if self.is_at_a_start {
                self.lines.push(self.line_at(at));
            }
            let character = self.script[at];
            self.text.push(character);
            self.is_at_a_start = character == '\n';
            at += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::sanctioned;
    use super::super::tests::ids;
    use super::super::tests::key;
    use super::*;

    fn twin(script: &str, shell: Option<&str>, place: EndToken) -> Option<(String, Vec<TwinLine>)> {
        let parsed = parsed(script, "-", shell);
        twin_for_the_oracle(script, &parsed, place)
    }

    /// The shell of each script reads the lines below as commands, or the lines in the `((..))` as
    /// one expression.
    #[test]
    fn a_here_document_has_its_text_where_the_shell_reads_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let class = "here-document-text";
        let function = "f() ( case x in (x) cd /a ;; esac )\nf\n";
        let document = "x=`cat <<E`\ncat <<F $(( 1 +\n 2 ))\nhi\nF\nE\necho \"$x\"\n";
        let after_a_function = format!("#!/bin/sh\n{function}{document}");
        for (script, classes) in [
            // The oracle takes the line below for the text, or finds no end of the text.
            (
                "#!/bin/sh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                [class].as_slice(),
            ),
            ("#!/bin/sh\necho `cat <<E` one\necho two\n", &[class]),
            ("#!/bin/sh\nx=`<<E`", &[class]),
            (
                "#!/bin/sh\nx=`cat <<A; cat <<-'B'` y=\"`cat <<C`\"\nA=1\necho \"$A$x$y\"\n",
                &[class],
            ),
            ("#!/bin/sh\ncat <<A\n`cat <<B`\n$x\nA\n", &[class]),
            // The oracle stops at the parenthesis and reads no end token after it.
            (
                "#!/bin/sh\nx=`cat <<E)`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                &[class],
            ),
            ("#!/bin/sh\nx=`<<E(`", &[class]),
            ("#!/bin/sh\nx=`<<E(<<E\n`", &[class]),
            (
                "#!/bin/ksh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                &[class],
            ),
            (
                "#!/bin/busybox sh\nx=`cat <<E`\nvar=1\nE\necho \"$var\" \"$x\"\n",
                &[class],
            ),
            // A document that waits until a construct closes.
            (
                "#!/bin/sh\ncat <<E $(( 1 +\n 2 ))\nhi\nE\necho $1\n",
                &[class],
            ),
            (
                "#!/bin/bash\ncat <<E; (( x = $1 +\n\t2\n)); echo $x\nhi\nE\necho \"$x\" $1\n",
                &[class],
            ),
            (
                "#!/bin/bash\ncat <<E; for ((i=0;\ni<2; i++)); do echo $i; done\nhi $1\nE\n",
                &[class],
            ),
            (
                "#!/bin/bash\ncat <<E \"$(echo a\necho $1)\"\nhi $2\nE\necho $1\n",
                &[class],
            ),
            (
                "#!/bin/bash\ncat <<E <(echo a\necho $1)\nhi $2\nE\necho $1\n",
                &[class],
            ),
            (
                "#!/bin/bash\ncat <<A; x=$(cat <<E; cat <<F)\n$e\nE\n$f\nF\n$a\nA\necho $x\n",
                &[class],
            ),
            // Another class explains what else differs.
            (&after_a_function, &[class, "upstream-function-tail-cd"]),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                classes,
                "{script}"
            );
            // Without the oracle's answer for the twin nothing is known.
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for (keys, is_port) in [(&port, true), (&oracle, false)] {
                let mut unrelated = keys.clone();
                unrelated.push(key(9999));
                let mut shifted = keys.clone();
                shifted[0].column += 1;
                for other in [unrelated, shifted] {
                    let (port, oracle) = if is_port {
                        (&other, &oracle)
                    } else {
                        (&port, &other)
                    };
                    assert_eq!(sanctions(port, oracle, Some(&runner)), [""; 0], "{script}");
                }
            }
        }
    }

    /// The shell refuses these scripts, so that its reading explains nothing, or both tools have
    /// the text at the same place.
    #[test]
    fn a_here_document_explains_no_other_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let backticks = "x=`cat <<E`\nvar=1\nE\necho \"$x$var\"\n";
        let arithmetic = "cat <<E $(( 1 +\n 2 ))\nhi\nE\nfor ((;;)); do echo $1; done\n";
        for script in [
            format!("#!/bin/mksh\n{backticks}"),
            format!("#!/bin/posh\n{backticks}"),
            format!("#!/bin/xyz\n{backticks}"),
            format!("#!/bin/dash\n{arithmetic}"),
            "#!/bin/sh\nx=`cat <<E\nE\n`\necho \"$x\"\n".to_string(),
            "#!/bin/sh\necho \"`cat <<E\nE\n`\nx\"\n".to_string(),
            "#!/bin/sh\nx=$(cat <<E\nE\n)\necho $x\n".to_string(),
        ] {
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let unrelated = [&port[..], &[key(9999)]].concat();
            for port in [&port, &unrelated] {
                let found = sanctioned(&script, "-", None, port, &oracle, Some(&runner));
                assert!(!ids(&found).contains(&"here-document-text"), "{script}");
            }
        }
    }

    #[test]
    fn a_twin_has_each_text_where_the_oracle_looks_for_it() {
        let is = |script: &str, place, expected: Option<&str>| {
            let found = twin(script, Some("bash"), place).map(|(twin, _)| twin);
            assert_eq!(found.as_deref(), expected, "{script}");
        };
        let inside = EndToken::InTheSubstitution;
        let below = EndToken::BelowTheLine;
        is("x=`cat <<E` y\n", inside, Some("x=`cat <<E\nE\n` y\n"));
        is("x=`cat <<E` y\n", below, Some("x=`cat <<E` y\nE\n"));
        is(
            "x=`cat <<A; cat <<-'B'` `cat <<\"C\"`",
            inside,
            Some("x=`cat <<A; cat <<-'B'\nA\nB\n` `cat <<\"C\"\nC\n`"),
        );
        is(
            "cat <<E $((1 +\n2))\nhi\nE\n",
            inside,
            Some("cat <<E $((1 +\nhi\nE\n2))\n"),
        );
        // A continued line, and a line feed in quotes.
        is("cat <<E $((1 + \\\n2))\nE\n", inside, None);
        is("cat <<E \"\n\"\nE\n", inside, None);
        for script in [
            "x=`cat <<E\nE\n`\n",
            "cat <<E\nE\n",
            "echo $((1 +\n2)); cat <<E\nE\n",
            // The shell ends no document at an empty line that the twin could add.
            "x=`cat <<''`\n",
        ] {
            is(script, inside, None);
            is(script, below, None);
        }
    }

    #[test]
    fn a_finding_on_a_twin_with_more_lines_has_its_place_in_the_script() {
        let script = "a\nx=`cat <<A` `cat <<B` y\nz\n";
        let (twin, lines) = twin(script, None, EndToken::InTheSubstitution).expect("twin");
        assert_eq!(twin, "a\nx=`cat <<A\nA\n` `cat <<B\nB\n` y\nz\n");
        for (place, expected) in [
            // The first pair of backticks, the second, and the `y`.
            ([2, 3, 4, 2], Some([2, 3, 2, 12])),
            ([4, 3, 6, 2], Some([2, 13, 2, 22])),
            ([6, 3, 6, 4], Some([2, 23, 2, 24])),
            ([1, 1, 1, 2], Some([1, 1, 1, 2])),
            ([7, 1, 7, 2], Some([3, 1, 3, 2])),
            // A line with an end token, and a line that the twin lacks.
            ([3, 1, 3, 2], None),
            ([2, 3, 5, 1], None),
            ([9, 1, 9, 1], None),
        ] {
            let [line, column, end_line, end_column] = place;
            let finding = CommentKey {
                line,
                column,
                end_line,
                end_column,
                ..key(2006)
            };
            let found = out_of_the_twin(finding, &lines);
            let found = found.map(|k| [k.line, k.column, k.end_line, k.end_column]);
            assert_eq!(found, expected, "{place:?}");
        }
    }
}
