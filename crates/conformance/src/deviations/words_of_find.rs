//! Words of `find` that the oracle does not know.

use super::dialects::port_parameters;
use super::empty_negations::moved_to;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::spellings::Edit;
use super::spellings::columns_after_edits;
use super::spellings::depth_after_edits;
use super::spellings::with_edits;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;

/// The port's findings without each SC2146 and SC2156 that the oracle lacks for a word of `find`
/// that it does not know: `/bin/bash` or `zsh` for a shell, and `-path` for a test of a name. The
/// evidence is that it gives the finding for `sh` and `-name` in their place.
pub fn without_words_of_find(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    use rshellcheck_core::script::tree::InnerToken;
    let lines = Lines::of(script);
    let is_added = |k: &CommentKey| matches!(k.code, 2146 | 2156) && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let params = port_parameters(script, filename, shell)?;
    let mut edits = Vec::new();
    params.root.visit_preorder(&mut |token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
            return;
        };
        let texts = words
            .iter()
            .map(rshellcheck_core::script::literals::get_literal_string);
        let texts: Vec<_> = texts.map(Option::unwrap_or_default).collect();
        let name_of = |text: &str| text.rsplit('/').next().unwrap_or_default().to_string();
        if texts.first().is_none_or(|name| name_of(name) != "find") {
            return;
        }
        for (word, text) in words.iter().zip(texts).skip(1) {
            let known = match text.as_str() {
                "-path" | "-ipath" | "-lname" | "-ilname" => "-name",
                "sh" | "bash" | "dash" | "ksh" => continue,
                other if Dialect::from_name(&name_of(other)).is_some() => "sh",
                _ => continue,
            };
            // The word can stand in quotes.
            let place = params.token_positions.get(&word.id());
            let place = place.and_then(|(start, end)| {
                Some((lines.reported_place(start)?, lines.reported_place(end)?))
            });
            if let Some((place, old)) = place.and_then(|place| Some((place, lines.text_of(place)?)))
            {
                edits.push(Edit::new(place.0, old, known));
            }
        }
    });
    let edits: Vec<&Edit> = edits.iter().collect();
    let answer = oracle_on_a_twin(runner?, &with_edits(script, &edits)?, filename, shell)?;
    let is_ours = |k: &&CommentKey| {
        let columns = |start, end| columns_after_edits(&edits, start, end);
        let moved = moved_to(k, columns, |start, end| {
            depth_after_edits(&edits, start, end)
        });
        is_added(k) && times(&answer, &moved) == times(port, k)
    };
    let rest: Vec<_> = port.iter().filter(|k| !is_ours(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    #[test]
    fn a_word_of_find_that_the_oracle_lacks_needs_its_answer_for_one_that_it_knows() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "find . -exec /bin/sh -c 'rm {}' \\;\n",
            "find . -exec \"/bin/sh\" -c 'rm {}' \\;\n",
            "\tfind . -exec /bin/s\\h -c 'rm {}' \\;\n",
            "find . -exec env zsh -c 'rm {}' \\; -exec busybox ash -c 'ls {}' \\;\n",
            "find . -path ./a -o -path ./b -delete\n",
            "find . -lname a -o -name b -print; echo $1\n",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey], runner| {
                ids(&sanctioned(
                    script,
                    "-",
                    Some("bash"),
                    port,
                    &oracle,
                    runner,
                ))
            };
            assert_eq!(classes(&port, Some(&runner)), ["words-of-find"], "{script}");
            assert_eq!(classes(&port, None), [""; 0], "{script}");
            let mut shifted = port.clone();
            let is_added = |k: &&mut CommentKey| matches!(k.code, 2146 | 2156);
            shifted.iter_mut().find(is_added).expect("a finding").column += 1;
            assert_eq!(classes(&shifted, Some(&runner)), [""; 0], "{script}");
            let unrelated = [&port[..], &[key(9999)]].concat();
            assert_eq!(classes(&unrelated, Some(&runner)), [""; 0], "{script}");
        }
    }
}
