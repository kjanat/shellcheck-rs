//! What the oracle misreads in a command: another spelling of it is the evidence.

use super::lines::Lines;
use super::spellings::AS_A_GROUP;
use super::spellings::Edit;
use super::spellings::Place;
use super::spellings::Span;
use super::spellings::Spelling;
use super::spellings::width;
use super::spellings::word_behind;
use rshellcheck_core::script::tree::Token;

/// `select x; do a; done` for `select x do a; done` and `select x { a; }`, where upstream wants a
/// separator, and `do a; done` for the braces of any `select`. `group_from` has the place of the group
/// that starts at a byte.
pub fn select_loop(
    lines: &Lines,
    token: &Token,
    group_from: &impl Fn(usize) -> Option<Span>,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_SelectIn { var, items, .. } = &*token.inner else {
        return None;
    };
    let script = lines.script;
    let behind_blanks = |at: usize| {
        let rest = &script[at..];
        script.len() - rest.trim_start_matches([' ', '\t']).len()
    };
    // The place of a loop is that of its keyword.
    let (start, end) = span(token)?;
    let name = behind_blanks(lines.byte_at(end.0, end.1)?);
    let name_end = name
        + script
            .get(name..)?
            .strip_prefix(var.as_str())
            .map(|_| var.len())?;
    let next = behind_blanks(name_end);
    // The port read a loop here, so this is the keyword, also in `do(a)`.
    let is_do = script[next..].starts_with("do");
    let separator = (is_do || script[next..].starts_with('{'))
        .then(|| Some(Edit::new(lines.place_at(name_end)?, "", ";")));

    // Past blanks, line feeds, semicolons and comments.
    let skip = |mut at: usize| {
        loop {
            let rest = &script[at..];
            at = script.len() - rest.trim_start_matches([' ', '\t', '\n', ';']).len();
            if !script[at..].starts_with('#') {
                return Some(at);
            }
            at += script[at..].find('\n')?;
        }
    };
    let header_end = if let Some(item) = items.last() {
        let (_, end) = span(item)?;
        lines.byte_at(end.0, end.1)?
    } else {
        let next = skip(name_end)?;
        let word = if script[next..].starts_with("in") {
            "in"
        } else {
            ""
        };
        next + word.len()
    };
    let body = skip(header_end)?;
    let braces = script[body..].starts_with('{').then(|| {
        let (open, (line, column)) = group_from(body)?;
        let closing = Edit::new((line, column - 1), "}", "done").closing(open, 0);
        Some([Edit::new(open, "{", "do"), closing])
    });
    let probe = match (&separator, &braces) {
        (None, None) => return None,
        (Some(_), None) => "select x do :; done",
        (None, Some(_)) => "select x; { :; }",
        (Some(_), Some(_)) => "select x { :; }",
    };
    let mut edits = Vec::new();
    if let Some(separator) = separator {
        edits.push(separator?);
    }
    if let Some(braces) = braces {
        edits.extend(braces?);
    }
    Some(Spelling {
        probe: format!("{probe} </dev/null\n:\n"),
        edits,
        // Upstream takes a `{` in front of it for a word, and the loop for its arguments.
        advice: &[1010, 1058, 1083],
        place: ((start.0, 0), (i64::MAX, 0)),
        loses: Vec::new(),
        follow: &[],
    })
}

/// `""{echo,a}` for the command `{echo,a}`, which upstream reads as a group, and `""?()a` for `?()a`,
/// which it reads as a function. Upstream goes on in there up to where it stops.
pub fn name_like_a_compound_command(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    let text_of_word = |word: &Token| rshellcheck_core::script::literals::get_literal_string(word);
    let starts_a_group = |word: &&Token| {
        matches!(&*word.inner, InnerToken::T_NormalWord(parts)
            if matches!(parts.first().map(|part| &*part.inner),
                Some(InnerToken::T_Literal(text)) if text.starts_with('{')))
    };
    let is_time = |word: &&Token| text_of_word(word).as_deref() == Some("time");
    let mut names = words.iter().skip_while(is_time);
    let mut name = names.next()?;
    if text_of_word(name).as_deref() == Some("coproc") {
        // A command to a shell without that keyword. Upstream takes a name behind it, or a group.
        name = names.take(2).find(starts_a_group)?;
    }
    let InnerToken::T_NormalWord(parts) = &*name.inner else {
        return None;
    };
    let (probe, front, advice): (_, _, &[i64]) = match &*parts.first()?.inner {
        InnerToken::T_BraceExpansion(_) => ("{a,b}", "\"\"", AS_A_GROUP),
        InnerToken::T_Literal(text) if text.starts_with('{') => ("{a}", "a", AS_A_GROUP),
        InnerToken::T_Extglob { .. } => ("?()a", "\"\"", &[1064, 1065]),
        _ => return None,
    };
    span(name).map(|(start, _)| word_behind(probe, start, front, advice))
}

/// `then :;a` for `then;a`, and `do :;done` for `do done`, where upstream wants a command.
pub fn keywords_without_a_command(
    script: &str,
    keywords: &[std::ops::Range<usize>],
    is_zsh: bool,
) -> Vec<Spelling> {
    let form = |(index, keyword): (usize, &std::ops::Range<usize>)| {
        let (semicolon, empty) = match script.get(keyword.clone())? {
            "do" => ("for i in 1; do;:;done", "for i in 1; do done"),
            "then" => ("if :; then;:;fi", "if :; then fi"),
            "else" => ("if :; then :;else;:;fi", "if :; then :;else fi"),
            _ => return None,
        };
        let behind = &script[keyword.end..];
        let next = keyword.end + (behind.len() - behind.trim_start().len());
        let has_a_semicolon = behind.trim_start_matches([' ', '\t']).starts_with(';');
        let ends_there = keywords
            .get(index + 1)
            .is_some_and(|word| word.start == next);
        let (probe, at, by) = if has_a_semicolon {
            (semicolon, keyword.end, " :")
        } else if is_zsh && ends_there {
            (empty, next, ":;")
        } else {
            return None;
        };
        let start = script[..at].rfind('\n').map_or(0, |feed| feed + 1);
        // A tab takes more than one column.
        let before = Some(&script[start..at]).filter(|before| !before.contains('\t'))?;
        let line = i64::try_from(script[..at].matches('\n').count()).ok()? + 1;
        let at = (line, width(before) + 1);
        Some(Spelling {
            probe: format!("{probe}\n"),
            edits: vec![Edit::new(at, "", by)],
            advice: &[1048, 1051, 1053, 1059, 1060],
            place: ((line, 0), (i64::MAX, 0)),
            loses: Vec::new(),
            follow: &[],
        })
    };
    keywords.iter().enumerate().filter_map(form).collect()
}

/// `{ :;}` for `{ }`, where upstream wants a command.
pub fn empty_group(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    let script = lines.script;
    if !matches!(&*token.inner, rshellcheck_core::script::tree::InnerToken::T_BraceGroup(body) if body.is_empty())
    {
        return None;
    }
    let place = span(token)?;
    let from = lines.byte_at(place.0.0, place.0.1)?;
    let is_empty = script[from + 1..].trim_start().starts_with('}');
    is_empty.then(|| Spelling {
        probe: "{ }\n".to_string(),
        edits: vec![Edit::new((place.1.0, place.1.1 - 1), "", ":;")],
        advice: &[1055],
        place,
        loses: Vec::new(),
        follow: &[],
    })
}

/// `{ a ;}` for `{a }`.
pub fn group_without_spaces(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    let script = lines.script;
    if !matches!(&*token.inner, rshellcheck_core::script::tree::InnerToken::T_BraceGroup(body) if !body.is_empty())
    {
        return None;
    }
    let place = span(token)?;
    let (start, (line, behind)) = place;
    let from = lines.byte_at(start.0, start.1)?;
    let text = script.get(from..lines.byte_at(line, behind)?)?;
    let inside = text.strip_prefix('{')?.strip_suffix('}')?;
    let is_joined = !inside.starts_with([' ', '\t', '\n', '\r', '(', ';']);
    let has_no_end = !inside
        .trim_end_matches([' ', '\t'])
        .ends_with([';', '\n', '&']);
    let space = is_joined.then(|| Edit::new((start.0, start.1 + 1), "", " ").closing(start, 0));
    let semicolon = has_no_end.then(|| Edit::new((line, behind - 1), "", ";"));
    (is_joined || has_no_end).then(|| Spelling {
        probe: "{: }\n".to_string(),
        edits: space.into_iter().chain(semicolon).collect(),
        advice: &[1054, 1056, 1083],
        place,
        loses: Vec::new(),
        follow: &[],
    })
}

/// `{ :;a;}` for `{;a;}`, where upstream wants a command.
pub fn semicolon_before_a_body(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::tree::InnerToken;
    let script = lines.script;
    let (probe, command) = match &*token.inner {
        InnerToken::T_BraceGroup(_) => ("{;:;}", " :"),
        InnerToken::T_Subshell(_) => ("(;:)", ":"),
        _ => return None,
    };
    let (start, end) = span(token)?;
    let inside = script.get(lines.byte_at(start.0, start.1)? + 1..)?;
    inside
        .trim_start_matches([' ', '\t'])
        .starts_with(';')
        .then(|| Spelling {
            probe: format!("{probe}\n"),
            edits: vec![Edit::new((start.0, start.1 + 1), "", command).closing(start, 0)],
            advice: &[1054],
            place: (start, end),
            loses: Vec::new(),
            follow: &[],
        })
}

/// `a=''<f` for `a=<f`, where upstream wants a value.
pub fn assignment_at_a_redirection(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    let script = lines.script;
    if !matches!(
        &*token.inner,
        rshellcheck_core::script::tree::InnerToken::T_Assignment { .. }
    ) {
        return None;
    }
    // The place of an assignment is that of its name.
    let (start, name_end) = span(token)?;
    let behind = script.get(lines.byte_at(name_end.0, name_end.1)?..)?;
    let operator = if behind.starts_with('+') { "+=" } else { "=" };
    let value = behind.strip_prefix(operator)?;
    let end = (name_end.0, name_end.1 + width(operator));
    value.starts_with(['<', '>']).then(|| Spelling {
        probe: "a=</dev/null\n[ -z \"$a\" ]\n".to_string(),
        edits: vec![Edit::new(end, "", "''").closing(start, 0)],
        advice: &[],
        place: (start, end),
        loses: Vec::new(),
        follow: &[],
    })
}

/// `set -- a -f` for `set a -f`, which sets `$1` and `$2`. Upstream takes the `-f` for an option.
pub fn option_behind_an_operand(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::literals::get_literal_string;
    let rshellcheck_core::script::tree::InnerToken::T_SimpleCommand { words, .. } = &*token.inner
    else {
        return None;
    };
    let (name, arguments) = words.split_first()?;
    if get_literal_string(name)? != "set" {
        return None;
    }
    let texts: Vec<_> = arguments
        .iter()
        .map(|word| get_literal_string(word).unwrap_or_default())
        .collect();
    let is_an_option =
        |text: &String| text.starts_with(['-', '+']) && text.len() > 1 && !text.starts_with("--");
    let mut at = 0;
    while texts.get(at).is_some_and(is_an_option) {
        at += if texts[at].ends_with('o') { 2 } else { 1 };
    }
    let operand = texts.get(at).filter(|text| *text != "--")?;
    if !texts[at..].iter().any(is_an_option) {
        return None;
    }
    let example = if operand.starts_with("--") {
        operand
    } else {
        "a"
    };
    let (start, end) = span(arguments.get(at)?)?;
    Some(Spelling {
        probe: format!(
            "set '{}' -f\ncase $- in *f*) exit 1;; esac\n",
            example.replace('\'', "'\\''")
        ),
        edits: vec![Edit::new(start, "", "-- ")],
        advice: &[],
        place: (start, end),
        // A lone word there looks like a variable to both tools.
        loses: vec![(2121, start)],
        follow: &[],
    })
}

/// `set +a -o b` for `set +o allexport -o b`. Upstream takes the name of the option and any `-o` in the
/// command together.
pub fn allexport_that_goes_off(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::literals::get_literal_string;
    let rshellcheck_core::script::tree::InnerToken::T_SimpleCommand { words, .. } = &*token.inner
    else {
        return None;
    };
    let texts: Vec<_> = words
        .iter()
        .map(|word| get_literal_string(word).unwrap_or_default())
        .collect();
    let at = texts
        .windows(2)
        .position(|pair| pair == ["+o", "allexport"])?;
    if texts.first()? != "set" || !texts.iter().any(|text| text == "-o") {
        return None;
    }
    let place = (span(&words[at])?.0, span(&words[at + 1])?.1);
    lines.text_of(place).map(|old| Spelling {
        probe: "set -a; set +o allexport -o errexit\ncase $- in *a*) exit 1;; esac\n".to_string(),
        edits: vec![Edit::new(place.0, old, "+a")],
        advice: &[],
        place,
        loses: Vec::new(),
        follow: &[],
    })
}

/// A function whose body is another compound command than a group: `f() { if ..; fi; }` for
/// `f() if ..; fi`.
pub fn function_without_braces(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_Function { keyword, body, .. } = &*token.inner else {
        return Vec::new();
    };
    let Some((example, closing)) = compound_command_like(body) else {
        return Vec::new();
    };
    let place = span(token).zip(span(body));
    let place = place.and_then(|((_, after), (start, end))| {
        let end = if closing.is_empty() {
            // The place of an assignment is that of its name.
            let mut last = end;
            body.visit_preorder(&mut |token| {
                let end = span(token).map(|(_, end)| end);
                last = end
                    .filter(|end| *end <= after)
                    .map_or(last, |end| last.max(end));
            });
            last
        } else {
            end_before(lines, body, after, closing, span)?
        };
        Some((start, end))
    });
    // The body of upstream's group is a pipeline of a command. That of a function is a command.
    let deeper = if closing.is_empty() { 2 } else { 3 };
    let header = if *keyword { "function f" } else { "f()" };
    let spelling = place.map(|(start, end)| Spelling {
        probe: format!("{header} {example}\nf\n"),
        edits: vec![
            Edit::new(start, "", " { "),
            Edit::new(end, "", "; } ").closing(start, deeper),
        ],
        advice: if matches!(&*body.inner, InnerToken::T_Arithmetic(_)) {
            // Upstream reads the `((` as subshells, and after `function name` as parameters.
            &[1036, 1044, 1064, 1065, 1141]
        } else {
            &[1064]
        },
        place: (start, end),
        loses: Vec::new(),
        follow: &[],
    });
    vec![spelling]
}

/// `coproc ""NAME (ls)` for `coproc NAME (ls)`, and `coproc { (ls); }` for `coproc (ls)`. Upstream
/// takes the last word before the `(` for the name of a function.
pub fn coprocess_in_parentheses(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_CoProc { name, body } = &*token.inner else {
        return Vec::new();
    };
    let InnerToken::T_CoProcBody(redirecting) = &*body.inner else {
        return Vec::new();
    };
    let InnerToken::T_Redirecting { cmd, .. } = &*redirecting.inner else {
        return Vec::new();
    };
    let example = match &*cmd.inner {
        InnerToken::T_Subshell(_) => "(:)",
        InnerToken::T_Arithmetic(_) => "((1))",
        _ => return Vec::new(),
    };
    let is_plain = |name: &Token| {
        matches!(&*name.inner, InnerToken::T_NormalWord(parts)
            if matches!(parts.as_slice(), [part] if matches!(&*part.inner, InnerToken::T_Literal(_))))
    };
    if name.as_ref().is_some_and(|name| !is_plain(name)) {
        return Vec::new();
    }
    let spelling = span(cmd).and_then(|(start, end)| {
        let edits = match name {
            Some(name) => {
                let (name, behind) = span(name)?;
                let space = (behind == start).then(|| Edit::before(start, " "));
                std::iter::once(Edit::before(name, "\"\""))
                    .chain(space)
                    .collect()
            }
            None => vec![
                Edit::new(start, "", " { "),
                Edit::new(end, "", "; } ").closing(start, 3),
            ],
        };
        Some(Spelling {
            probe: format!("coproc {example}; wait\n"),
            edits,
            // Upstream reads what stands in the parentheses as parameters.
            advice: &[1036, 1064, 1065],
            place: (span(token)?.0, end),
            loses: Vec::new(),
            follow: &[],
        })
    });
    vec![spelling]
}

/// Where a compound command ends that `closing` ends. Its span can be that of its first keyword, and
/// the function around it ends at `after`, which is behind any spacing and comment. A finding on the
/// whole command spans the spacing too, so the end is there where no comment stands before it.
fn end_before(
    lines: &Lines,
    command: &Token,
    after: Place,
    closing: &[&str],
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Place> {
    let script = lines.script;
    let mut inside = span(command)?.0;
    command.visit_preorder(&mut |token| {
        // A here document can stand behind the function.
        let end = span(token).map(|(_, end)| end).filter(|end| *end <= after);
        if token.id() != command.id()
            && let Some(end) = end
        {
            inside = inside.max(end);
        }
    });
    let from = lines.byte_at(inside.0, inside.1)?;
    let text = script.get(from..lines.byte_at(after.0, after.1)?)?;
    let is_spacing = |text: &str| {
        let text = text.replace("\\\n", "");
        let text = text.trim_start_matches([' ', '\t']);
        text.is_empty() || text.starts_with('#') && !text.contains('\n')
    };
    let ends = closing.iter().flat_map(|closing| {
        let ends = text.match_indices(closing);
        ends.map(|(at, _)| from + at + closing.len())
    });
    let end = ends
        .filter(|end| is_spacing(&script[*end..from + text.len()]))
        .min()?;
    if !script[end..from + text.len()].contains('#') {
        return Some(after);
    }
    let before = &script[..end];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next()?.chars().count() + 1;
    Some((i64::try_from(line).ok()?, i64::try_from(column).ok()?))
}

/// A command of the same kind as the body of a function, where the body is no group, and what ends
/// it. The command ends with 0 at once. Bash also takes braces around the commands of a `for` or
/// `select` loop.
fn compound_command_like(body: &Token) -> Option<(&'static str, &'static [&'static str])> {
    use rshellcheck_core::script::tree::InnerToken;
    Some(match &*body.inner {
        InnerToken::T_IfExpression { .. } => ("if :; then :; fi", &["fi"]),
        InnerToken::T_WhileExpression { .. } => ("while ! :; do :; done", &["done"]),
        InnerToken::T_UntilExpression { .. } => ("until :; do :; done", &["done"]),
        InnerToken::T_ForIn { .. } => ("for i in 1; do :; done", &["done", "}"]),
        InnerToken::T_ForArithmetic { .. } => ("for ((; 0; )); do :; done", &["done", "}"]),
        InnerToken::T_SelectIn { .. } => ("select i in; do :; done", &["done", "}"]),
        InnerToken::T_CaseExpression { .. } => ("case a in a) ;; esac", &["esac"]),
        InnerToken::T_Condition { .. } => ("[[ a ]]", &["]]"]),
        InnerToken::T_Arithmetic(_) => ("(( 2 > 1 ))", &["))"]),
        InnerToken::T_SimpleCommand { .. } | InnerToken::T_Redirecting { .. } => (":", &[]),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use crate::deviations::codes;
    use crate::deviations::dialects::shell_accepts;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::assert_a_later_stop;
    use crate::deviations::testing::assert_only_the_exact_findings_are_sanctioned;
    use crate::deviations::testing::ids;

    /// The oracle answers for `f() { if ..; fi; }`. `$x` stands behind each place that has another
    /// text there, and SC2120 spans the whole function.
    #[test]
    fn a_function_body_without_braces_needs_the_oracles_answer_with_them() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "f() if true; then echo $1; fi; f; echo $x\n",
            "f() while false; do echo $1; done >$x; f; echo $x\n",
            "f()\nuntil true; do echo $x; done; f; echo $x\n",
            "\tf() for i in $1; do\n\techo $i; done; f; echo $x\n",
            "f() case $1 in a) echo $x ;; esac; f a; echo $x\n",
            "f() for i in 1; do echo $i; done # done\necho $x\n",
            "f() case $1 in a) echo $x ;; esac \\\n >$x # comment\nf; echo $x\n",
            "f() if g() while $a; do echo $x; done; then echo $x; fi; f; echo $x\n",
            "f() for i in $1; do f \"$i\"; done; f a; echo $x\n",
            "f() if [ $? = 0 ]; then echo $1; fi; f a; echo $x\n",
            // SC2095 spans the space before the `<`, and what a line continuation puts there.
            "f() while read -r x; do ssh h \"$x\"; done < $1; f a\n",
            "f() while read -r x; do ssh h \"$x\"; done 2> $1; f a\n",
            "f() while read -r x; do ssh h \"$x\"; done \\\n  < $1; f a\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
            for shell in ["ksh", "busybox"]
                .into_iter()
                .filter(|shell| shell_accepts(":\n", shell) == Some(true))
            {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
        for script in [
            "f() [[ $1 == $x ]]; f a; echo $x\n",
            "function f [[ $1 == $x ]]; f a; echo $x\n",
            "f() for ((i = 0; i < $1; i++)); do echo $i; done; f a; echo $x\n",
            "f() select i in $1; do echo $x; done; f a; echo $x\n",
            "f() for i in $1; { echo $x; } # comment\nf a; echo $x\n",
            "f() (( $1 > x )) # comment\nf; echo $x\n",
            "function f (( $1 > x )); f 1; echo $x\n",
            "function f(( $1 > x )); f 1; echo $x\n",
            // The oracle has advice for each of these beside its refusal.
            "f() (( (1 + 2) * 3 > $1 )); f 1; echo $x\n",
            "f() (( $1 * (1 + 2) )); f 1; echo $x\n",
            "f() (( $1 << 2 )); f 1; echo $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
    }

    #[test]
    fn a_coprocess_in_parentheses_needs_the_oracles_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "coproc N (echo $1); cat <&\"${N[0]}\"; echo $x\n",
            "coproc N (\n\techo $1\n) 2>$1\necho $x\n",
            "coproc N (( $1 > 2 )); echo $x\n",
            "coproc N(echo $1); echo $x\n",
            "coproc (echo $1); echo $x\n",
            "coproc(echo $1); echo $x\n",
            "coproc ( (echo $1); echo $1 ) 2>$1 | cat; echo $x\n",
            "f() { coproc (\n\techo $1\n); }; f $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
    }

    /// Bash runs each of these and then reads an extended glob.
    const STARTS_WITH_EXTGLOB: &[&str] = &[
        "shopt -s extglob\n",
        "#!/usr/bin/env bash\n# \u{e9} \\\n\nx=1\ny=\"$IFS\"\nz=\"a b\"\nset -E\nset -euo pipefail\n shopt -s nullglob extglob \n",
        "#!/bin/bash -eu\nshopt -u nullglob\nshopt -s extglob\n",
        // None of these can switch the option off.
        "shopt -s extglob\nset -n\n",
        "shopt -s extglob\necho noexec; shopt -s expand_aliases\n",
        "shopt -s extglob\neval \"$x=( \\\"\\${y[@]}\\\" )\"; eval \"y+=($x)\"\n",
        "shopt -s extglob\neval \"$x=(\\${$y[@]+\\\"\\${$y[@]}\\\"})\"; eval 'z=\"a; b\"'\n",
        "shopt -s extglob\ntrap g ERR; trap - ERR; trap : DEBUG\n",
    ];

    /// Bash accepts an extended glob behind each of these too. The rule is stricter, because more
    /// commands above the option can stop bash than a list can name.
    const STARTS_WITH_UNPROVEN_EXTGLOB: &[&str] = &[
        "echo; shopt -s nullglob extglob; echo\n\n",
        "if :; then\n  shopt -s nullglob\nfi\nshopt -s extglob\n",
        "shopt -s \\\nextglob\n",
        "trap 'echo \"$x\"' EXIT\nshopt -s extglob\n",
        "shopt -s extglob || exit 1\n",
        "shopt -s extglob; echo\n",
        "shopt -s extglob # comment\n",
        "# a\r\nshopt -s extglob\n",
        "echo extglob\nshopt -s extglob\n",
        "x=1\ny=\"$x\"\nshopt -s extglob\n",
    ];

    /// Bash refuses these where it runs them, or an extended glob behind them, or may do so.
    const STARTS_WITHOUT_EXTGLOB: &[&str] = &[
        "shopt -s extglob; ",
        "g() { shopt -s extglob; }\n",
        "if :; then shopt -s extglob; fi\n",
        "false && shopt -s extglob\n",
        "(shopt -s extglob)\n",
        "shopt -s extglob | cat\n",
        "shopt -s extglob &\n",
        "! shopt -s extglob\n",
        "shopt -s extglob </nonexistent\n",
        "shopt -s -o extglob\n",
        "shopt -s extglob\nshopt -u extglob\n",
        "shopt -s extglob\nbuiltin shopt -u extglob\n",
        "o=extglob\nshopt -s extglob\nshopt -u \"$o\"\n",
        "shopt() { :; }\nshopt -s extglob\n",
        "echo !(b)\nshopt -s extglob\n",
        // The next line goes with the one that has the option.
        "shopt -s extglob; \\\n",
        "shopt -s extglob; \\\n: \\\n; ",
        "shopt -s extglob;\\\n",
        "shopt -s extglob; echo \\\\; \\\n",
        "shopt -s extglob; f() { :; }; \\\n",
        "shopt -s extglob; \\\0\n",
        "shopt -s extglob\r\n",
        "shopt -s extglob; echo $(\n:); ",
        "shopt -s extglob; echo '\n'; ",
        "shopt -s extglob; echo \"\\\n\"; ",
        "shopt -s extglob; {\n:; }; ",
        "shopt -s extglob; : &&\n",
        // Bash reads these before it runs the option, and `-n` does not.
        "cat <<E; shopt -s extglob\n$(echo !(b))\nE\n",
        "cat <<E; shopt -s extglob\n`echo !(b)`\nE\n",
        "echo `echo !(b)`\nshopt -s extglob\n",
        "[[ a == $(echo !(b)) ]]\nshopt -s extglob\n",
        "[[ a == <(echo !(b)) ]]; shopt -s extglob\n",
        "[[ a == <(echo !(b)) ]]\nshopt -s extglob\n",
        "[[ a == !(<(echo !(b))) ]]\nshopt -s extglob\n",
        "cat <<E; shopt -s extglob\n${x:-<(echo !(b))}\nE\n",
        "cat <<E; shopt -s extglob\n${x:-`echo !(b)`}\nE\n",
        "cat <<E; shopt -s extglob\n${x:-$(echo !(b))}\nE\n",
        "cat <<E\n${x:-<(echo !(b))}\nE\nshopt -s extglob\n",
        "[[ a == $([ a = @(b) ]) ]]\nshopt -s extglob\n",
        // The parser reads these characters as a space, or as nothing.
        "shopt\u{a0}-s extglob\n",
        "shopt -s\u{a0}extglob\n",
        "shopt -s extglob\u{a0}\n",
        "\u{a0}shopt -s extglob\n",
        "\u{feff}shopt -s extglob\n",
        "shopt\u{2003}-s extglob\n",
        "shopt -s extglob\nsho\0pt -u ext\0glob\n",
        // Bash is still in the here document at the option.
        "cat <<E\r\nE\nshopt -s extglob\nE\r\n",
        "cat <<E\u{a0}\nE\nshopt -s extglob\nE\u{a0}\n",
        // An error in the first command drops the rest of its line.
        "echo ${x!}; shopt -s extglob\n",
        "echo $((1/0)); shopt -s extglob\n",
        "echo $((1/0)); \\\nshopt -s extglob\n",
        "x=$((1/0)) \\\n; shopt -s extglob\n",
        "UID=0; shopt -s extglob\n",
        "a[-1]=1; shopt -s extglob\n",
        ": <<E; shopt -s extglob\n$((1/0))\nE\n",
        ": <<E; shopt -s extglob\n${x!}\nE\n",
        ": {UID}<<E; shopt -s extglob\nE\n",
        "shopt -s failglob; echo *.nosuch; shopt -s extglob\n",
        "test -v 'a[1/0]'; shopt -s extglob\n",
        "echo() { x=$((1/0)); }; echo; shopt -s extglob\n",
        "echo() { x=$((1/0)); }\necho; shopt -s extglob\n",
        "if :; then\n  x=$((1/0)); fi; shopt -s extglob\n",
        // Bash does not run the option, or something else switches it off.
        "enable -n shopt\nshopt -s extglob\n",
        "enable -n sho\"pt\"\nshopt -s extglob\n",
        "shopt -s expand_aliases\nalias shopt=:\nshopt -s extglob\n",
        "x=pt\nshopt -s expand_aliases\nalias \"sho$x=:\"\nshopt -s extglob\n",
        "shopt -s extdebug\ntrap false DEBUG\nshopt -s extglob\n",
        "shopt -s extglob\neval \"shopt -u extglob\"\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\neval \"sho$x$y\"\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\ntrap \"sho$x$y\" DEBUG\n:\n",
        "x=shopt\nshopt -s extglob\n$x -u extglob\n",
        "shopt -s extglob\ntrap 'shopt -u extglob' debug\n:\n",
        "x='pt -u ext' y=glob\nshopt -s extglob\ntrap 'eval sho$x$y' DEBUG\n:\n",
        "shopt -s extglob\neval \"x=1; shopt -u extglob\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1; sho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval 'x=1;' \"sho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1\nsho$x -u ext$y\"\n",
        "x=pt y=glob\nshopt -s extglob\neval \"x=1 sho$x -u ext$y\"\n",
        "eval 'x=1; set -n'\nshopt -s extglob\n",
        "eval 'x=1;' 'set -n'\nshopt -s extglob\n",
        "x='1; set -n'\neval \"y=$x\"\nshopt -s extglob\n",
        "x=eval\n$x 'set -n'\nshopt -s extglob\n",
        "x=set\n$x -n\nshopt -s extglob\n",
        "x=set\nbuiltin $x -n\nshopt -s extglob\n",
        "trap 'set -n' ERR\nfalse\nshopt -s extglob\n",
        "trap 'set -n' USR1\nkill -USR1 $$\nshopt -s extglob\n",
        "mapfile -c 1 -C 'set -n; :' a <<< b\nshopt -s extglob\n",
        "a=pt\nenable -n sho$a\nshopt -s extglob\n",
        "x=set\nbuiltin -- $x -n\nshopt -s extglob\n",
        "set -o posix\nalias dry='set -n'\ndry\nshopt -s extglob\n",
        "x=pt\nPOSIXLY_CORRECT=1\nalias \"sho$x=:\"\nshopt -s extglob\n",
        "set -o posix\nBASH_ALIASES[shopt]=:\nshopt -s extglob\n",
        "shopt -s failglob\necho x ['file']; shopt -s extglob\n",
        "HOME=-n\nset ~\nshopt -s extglob\n",
        "set -o history\nhistory -s 'set -n'\nfc -s\nshopt -s extglob\n",
        "#!/usr/bin/env -S bash -o noexec\nshopt -s extglob\n",
        "set -eo noexec\nshopt -s extglob\n",
        "BASH_COMPAT=31\nshopt -s extglob\n",
        "set -u\nx=\"$definitely_unset_237\"\nshopt -s extglob\n",
        "#!/bin/bash -u\nx=\"$IFSx\"\nshopt -s extglob\n",
        "set -e\nUID=0\nshopt -s extglob\n",
        "set -e\nEUID=0\nshopt -s extglob\n",
        "set -e\nPPID=1\nshopt -s extglob\n",
        "set -e\nSHELLOPTS=x\nshopt -s extglob\n",
        "shopt -s extglob\no=ext\nshopt -u \"${o}glob\"\n",
        "shopt -s extglob\ng() { builtin shopt -u ${1}glob; }\ng ext\n",
        "shopt -s extglob\nshopt -u ext{glob,quote}\n",
        "shopt -s extglob\nshopt -u $'ext\\x67lob'\n",
        "shopt -s extglob\nx=shopt o=ext\n$x -u ${o}glob\n",
        "shopt -s extglob\n$'sho\\x70t' -u $'ext\\x67lob'\n",
        "shopt -s extglob\nset -eo posix\n",
        "x=1; set -n\nshopt -s extglob\n",
        "x=\"$(set -n)\" set -n\nshopt -s extglob\n",
        "shopt -s extglob\nshopt -s expand_aliases\nalias f='f -x'\n",
        "shopt -s extglob\nset -o posix\nalias f='f -x'\n",
        "shopt -s extglob\necho hi\u{a0}# done; shopt -u extglob\n",
        "shopt -s extglob\ntrap 'sho\\pt -u ext\\glob' DEBUG\n:\n",
        "shopt -s extglob\ny='1; sho\\pt -u ext\\glob'\neval \"x=$y\"\n",
        "shopt -s extglob\nc='SHOPT -u EXTGLOB'\n${c,,}\n",
        "set -n\nshopt -s extglob\n",
        "set -en\nshopt -s extglob\n",
        "builtin set -o noexec\nshopt -s extglob\n",
        "set -o \"no\"exec\nshopt -s extglob\n",
        "x=-n\nset $x\nshopt -s extglob\n",
        "shopt -so noexec\nshopt -s extglob\n",
        "#!/bin/bash -n\nshopt -s extglob\n",
    ];

    /// The oracle reads the rest of each of these too, and so does the port.
    #[test]
    fn a_function_body_without_braces_explains_no_script_that_the_shell_refuses() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let sanctions = |shell: &str, script: &str| {
            let port = crate::port_keys(script, "-", Some(shell)).expect("port");
            let (comments, _) = runner.check_one(script, Some(shell)).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(!codes(&port).contains(&1072), "{shell}: {script}");
            assert!(codes(&oracle).contains(&1072), "{shell}: {script}");
            let shell = Some(shell);
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                &oracle,
                Some(&runner),
            ))
        };
        let script = "f() if true; then function g { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), ["upstream-false-parse-error"]);
        assert_eq!(sanctions("dash", script), [""; 0]);
        assert_eq!(sanctions("sh", script), [""; 0]);
        // Dash reads this up to the `{` of the loop, and refuses it there.
        let script = "f() if true; then for i in 1; { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), ["upstream-false-parse-error"]);
        for shell in ["dash", "sh"] {
            assert_a_later_stop(&runner, shell, script, (1, 31));
        }
        let script = "f() if true; then coproc g() { echo; }; fi\n";
        assert_eq!(sanctions("bash", script), [""; 0]);
        // `-n` accepts the last one only with the option.
        let script = "f() if true; then echo !(a); fi\n";
        assert_eq!(sanctions("bash", script), [""; 0]);
        for start in STARTS_WITH_EXTGLOB {
            let script = format!("{start}{script}");
            let expected = ["upstream-false-parse-error"];
            assert_eq!(sanctions("bash", &script), expected, "{start}");
        }
        for start in STARTS_WITHOUT_EXTGLOB
            .iter()
            .chain(STARTS_WITH_UNPROVEN_EXTGLOB)
        {
            let script = format!("{start}{script}");
            assert_eq!(sanctions("bash", &script), [""; 0], "{start}");
        }
        let alias = "alias f='f -x'\nf() if true; then :; fi\n";
        for script in [
            format!("{script}shopt -s extglob\n"),
            format!("shopt -s extglob; cat <<E; \\\n{script}E\n"),
            format!("shopt -s expand_aliases\n{alias}"),
            format!("set -o posix\n{alias}"),
        ] {
            assert_eq!(sanctions("bash", &script), [""; 0], "{script}");
        }
    }

    /// The oracle answers for `command [ $a $o 0 ]`.
    #[test]
    fn an_operator_from_an_expansion_needs_the_oracles_answer_for_a_command() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if [ $a $o 0 ]; then echo $x; fi\n",
            "[ ! -$o \"$a\" ] || echo $x\n",
            "[ \"$(v)\" \"$@\" ]; echo $x\n",
            "[ $o /bin ]; echo $x\n",
            "\t[ $a $o $( [ $b $o 1 ]; echo $x ) ]; echo $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
    }
}
