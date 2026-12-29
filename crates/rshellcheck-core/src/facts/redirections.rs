//! Where a command reads its input and writes its output.

use crate::facts::context::Parameters;
use crate::facts::places::redirection_to;
use crate::script::commands::get_command_sequences;
use crate::script::commands::only_command;
use crate::script::literals::get_word_parts;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::ops::ControlFlow;

/// The streams that a redirection connects to a file or a text: 0 for `< file`, 1 and 2 for `&> file`.
///
/// `None` for a copy of another stream, and for a stream whose number isn't in the script.
fn redirected_streams(redirection: &Token) -> Option<Vec<i64>> {
    let InnerToken::T_FdRedirect { fd, target } = &*redirection.inner else {
        return None;
    };
    let without_a_number = streams_without_a_number(target)?;
    match fd.as_str() {
        "" => Some(without_a_number),
        "&" => Some(vec![1, 2]),
        number if number.chars().all(|c| c.is_ascii_digit()) => {
            number.parse().ok().map(|number| vec![number])
        }
        _ => None,
    }
}

fn streams_without_a_number(target: &Token) -> Option<Vec<i64>> {
    match &*target.inner {
        InnerToken::T_HereDoc { .. } | InnerToken::T_HereString(_) => Some(vec![0]),
        InnerToken::T_IoFile { op, .. } => match &*op.inner {
            InnerToken::T_Less => Some(vec![0]),
            InnerToken::T_Greater | InnerToken::T_DGREAT | InnerToken::T_CLOBBER => Some(vec![1]),
            InnerToken::T_GREATAND => Some(vec![1, 2]),
            _ => None,
        },
        _ => None,
    }
}

/// Each stream that the redirections of a command connect to a file or a text, with those
/// redirections, the last one first. `None` if one of them does something else.
pub fn redirections_per_stream(redirections: &[Token]) -> Option<Vec<(i64, Vec<&Token>)>> {
    let mut per_stream: Vec<(i64, Vec<&Token>)> = Vec::new();
    for redirection in redirections {
        for stream in redirected_streams(redirection)? {
            if let Some((_, all)) = per_stream.iter_mut().find(|(s, _)| *s == stream) {
                all.insert(0, redirection);
            } else {
                per_stream.push((stream, vec![redirection]));
            }
        }
    }
    Some(per_stream)
}

/// Whether a command with these redirections reads a file or a text in the script.
pub fn read_a_file_or_text(redirections: &[Token]) -> bool {
    redirections
        .iter()
        .filter_map(redirected_streams)
        .any(|streams| streams.contains(&0))
}

/// One of the commands of a pipeline.
pub struct Stage<'t> {
    pub command: &'t Token,
    /// Whether it stands behind a `|` or `|&`.
    pub reads_a_pipe: bool,
    /// Whether it stands in front of a `|`. A `|&` also reads the errors, so there it is false.
    pub writes_to_a_pipe: bool,
}

/// The commands of a pipeline.
pub fn stages(pipeline: &Token) -> Vec<Stage<'_>> {
    let InnerToken::T_Pipeline {
        separators,
        commands,
    } = &*pipeline.inner
    else {
        return Vec::new();
    };
    commands
        .iter()
        .enumerate()
        .map(|(i, command)| Stage {
            command,
            reads_a_pipe: i > 0,
            writes_to_a_pipe: separators
                .get(i)
                .is_some_and(|pipe| matches!(&*pipe.inner, InnerToken::T_Pipe(s) if s == "|")),
        })
        .collect()
}

/// Whether a command with these redirections reads something else than the commands around it.
fn have_another_input(redirections: &[Token]) -> bool {
    redirections.iter().any(|redirection| {
        let InnerToken::T_FdRedirect { fd, target } = &*redirection.inner else {
            return false;
        };
        let copies_a_stream = matches!(&*target.inner, InnerToken::T_IoDuplicate { op, .. }
            if matches!(&*op.inner, InnerToken::T_LESSAND));
        fd == "0" || (fd.is_empty() && copies_a_stream)
    }) || read_a_file_or_text(redirections)
}

/// Whether a substitution in the command can read its input: `rm $(cat)`.
pub fn holds_another_reader(command: &Token) -> bool {
    holds(command, |t| match &*t.inner {
        InnerToken::T_ProcSub { op, .. } => op == "<",
        InnerToken::T_Backticked(_) | InnerToken::T_DollarExpansion(_) => true,
        _ => false,
    })
}

/// Whether a `>(..)` in the command can write to its output.
pub fn holds_another_writer(command: &Token) -> bool {
    holds(
        command,
        |t| matches!(&*t.inner, InnerToken::T_ProcSub { op, .. } if op == ">"),
    )
}

fn holds(command: &Token, is_it: fn(&Token) -> bool) -> bool {
    command
        .try_visit_preorder(&mut |t| {
            if is_it(t) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
}

/// `Visit` visits a command. `Found` is the first command of a pipeline, after everything in it.
enum Step<'t> {
    Visit(&'t Token),
    Found(&'t Token),
}

/// The commands in a `while read` loop that have the same input as that `read`.
pub fn commands_with_the_input_of_the_loop(t: &Token) -> Vec<&Token> {
    let InnerToken::T_WhileExpression { condition, body } = &*t.inner else {
        return Vec::new();
    };
    let [condition] = condition.as_slice() else {
        return Vec::new();
    };
    if !reads_a_line(condition) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut pending: Vec<Step> = body.iter().rev().map(Step::Visit).collect();
    while let Some(step) = pending.pop() {
        let t = match step {
            Step::Visit(t) => t,
            Step::Found(command) => {
                found.push(command);
                continue;
            }
        };
        match &*t.inner {
            InnerToken::T_Pipeline { commands, .. } => {
                let Some(first) = commands.first() else {
                    continue;
                };
                let InnerToken::T_Redirecting { redirs, cmd } = &*first.inner else {
                    continue;
                };
                // What comes first is pushed last. A substitution in a word runs before the
                // redirections of the command.
                if !have_another_input(redirs) {
                    pending.push(Step::Found(cmd));
                    let nested = get_command_sequences(cmd).into_iter().rev();
                    pending.extend(nested.flat_map(|list| list.iter().rev()).map(Step::Visit));
                }
                let in_the_words = substitutions_in_the_words(cmd).into_iter().rev();
                pending.extend(in_the_words.map(Step::Visit));
            }
            InnerToken::T_Backgrounded(inner) => pending.push(Step::Visit(inner)),
            _ => {}
        }
    }
    found
}

/// Whether a condition is a `read` from the input of the loop.
fn reads_a_line(condition: &Token) -> bool {
    let Some(only) = only_command(condition) else {
        return false;
    };
    let InnerToken::T_Redirecting { redirs, cmd } = &*only.inner else {
        return false;
    };
    let words = oversimplify(cmd);
    words.first().is_some_and(|name| name == "read")
        && !words.iter().any(|word| word == "-u")
        && !have_another_input(redirs)
}

/// The commands of the substitutions in the words and assignments of a command.
fn substitutions_in_the_words(command: &Token) -> Vec<&Token> {
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return Vec::new();
    };
    assignments
        .iter()
        .chain(words)
        .flat_map(|word| match &*word.inner {
            InnerToken::T_Assignment { value, .. } => get_word_parts(value),
            _ => get_word_parts(word),
        })
        .flat_map(get_command_sequences)
        .flatten()
        .collect()
}

/// The redirection that takes the output of a command away from the `$(..)` around it.
pub fn redirection_of_the_output(command: &Token) -> Option<&Token> {
    let InnerToken::T_Redirecting { redirs, .. } = &*command.inner else {
        return None;
    };
    for redirection in redirs {
        let InnerToken::T_FdRedirect { fd, target } = &*redirection.inner else {
            continue;
        };
        match &*target.inner {
            // `2>&1` needs the output, and `1>&3` can store it.
            InnerToken::T_IoDuplicate { num, .. } if num == "1" || fd == "1" => return None,
            InnerToken::T_IoDuplicate { op, .. }
                if fd.is_empty()
                    && matches!(&*op.inner, InnerToken::T_GREATAND | InnerToken::T_Greater) =>
            {
                return Some(redirection);
            }
            InnerToken::T_IoFile { op, .. }
                if (fd.is_empty() || fd == "1")
                    && matches!(&*op.inner, InnerToken::T_DGREAT | InnerToken::T_Greater) =>
            {
                return Some(redirection);
            }
            _ => {}
        }
    }
    None
}

/// The commands that append to the same file directly after each other: the first of them, and how many
/// there are.
pub fn appends_in_a_row(commands: &[Token]) -> Vec<(Id, usize)> {
    commands
        .iter()
        .map(file_it_appends_to)
        .collect::<Vec<_>>()
        .chunk_by(|a, b| a.map(|(file, _)| file) == b.map(|(file, _)| file))
        .filter_map(|same| same[0].map(|(_, id)| (id, same.len())))
        .collect()
}

/// The first file that a command, or the last command of a pipeline, appends to, with that command.
fn file_it_appends_to(mut t: &Token) -> Option<(&Token, Id)> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Pipeline { commands, .. } => commands.last()?,
            _ => break,
        };
    }
    let InnerToken::T_Redirecting { redirs, .. } = &*t.inner else {
        return None;
    };
    redirs.iter().find_map(|redirection| {
        if let InnerToken::T_FdRedirect { target, .. } = &*redirection.inner
            && let InnerToken::T_IoFile { op, file } = &*target.inner
            && matches!(&*op.inner, InnerToken::T_DGREAT)
        {
            return Some((file, t.id()));
        }
        None
    })
}

/// The files that a pipeline redirects to or from and names a second time, except where it only reads
/// or only writes both: the word in the redirection, and the other one.
pub fn files_named_twice<'t>(params: &Parameters, stages: &'t [Token]) -> Vec<(&'t Token, Token)> {
    let redirected: Vec<&Token> = stages.iter().flat_map(files_in_the_redirections).collect();
    if redirected.is_empty() {
        return Vec::new();
    }
    let reads = |file: &Token| {
        redirection_to(params, file).is_some_and(|op| matches!(&*op.inner, InnerToken::T_Less))
    };
    let writes = |file: &Token| {
        redirection_to(params, file)
            .is_some_and(|op| matches!(&*op.inner, InnerToken::T_Greater | InnerToken::T_DGREAT))
    };
    let mut twice = Vec::new();
    for stage in stages {
        let mut words: Vec<Token> = Vec::new();
        stage.visit_preorder(&mut |t| {
            if matches!(&*t.inner, InnerToken::T_NormalWord(_)) {
                words.push(t.clone());
            }
        });
        for &file in &redirected {
            let others = words.iter().filter(|word| {
                file.id() != word.id()
                    && file == *word
                    && !(reads(file) && reads(word))
                    && !(writes(file) && writes(word))
            });
            twice.extend(others.map(|word| (file, word.clone())));
        }
    }
    twice
}

fn files_in_the_redirections(command: &Token) -> impl Iterator<Item = &Token> {
    let redirections = match &*command.inner {
        InnerToken::T_Redirecting { redirs, .. } => redirs.as_slice(),
        _ => &[],
    };
    redirections.iter().filter_map(|redirection| {
        if let InnerToken::T_FdRedirect { target, .. } = &*redirection.inner
            && let InnerToken::T_IoFile { op, file } = &*target.inner
            && matches!(
                &*op.inner,
                InnerToken::T_Greater | InnerToken::T_Less | InnerToken::T_DGREAT
            )
        {
            return Some(file);
        }
        None
    })
}
