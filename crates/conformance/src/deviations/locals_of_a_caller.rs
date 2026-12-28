//! A number in the variable of the function that called this one, as in
//! `get() { b=$((1)); echo $b; }` and `set() { local b=$1; get; }`. Upstream loses the number when it
//! leaves `set`, and asks for quotes around `$b`.

use rshellcheck_core::facts::variables::StackData;
use rshellcheck_core::script::literals::get_literal_string;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;

use super::Lines;
use super::by_shell::is_a_name;
use super::oracle_on_a_twin;
use super::port_parameters;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The oracle's findings without each SC2086 that the port lacks and that the oracle gives for a
/// `local` alone. The evidence is a twin where each `local b=$1` of that variable is `b=$1`. The
/// value goes the same ways there, so a text that can reach the expansion does so in the twin. That
/// needs a number from every assignment to another variable `b`: the twin loses the text of `b='a b'`
/// where `f() { local b=1; }` has ended. `None` where neither tool drops one, or without an oracle to
/// ask.
pub(super) fn without_words_that_are_numbers(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_open = |k: &CommentKey| k.code == 2086 && times(oracle, k) > times(port, k);
    if !oracle.iter().any(is_open) {
        return None;
    }
    let runner = runner?;
    let lines = Lines::of(script);
    let is_false = |key: &CommentKey| {
        let start = lines.byte_at(key.line, key.column)?;
        let expansion = script.get(start..lines.byte_at(key.end_line, key.end_column)?)?;
        let name = expansion.strip_prefix('$')?;
        let name = name
            .strip_prefix('{')
            .map_or(Some(name), |name| name.strip_suffix('}'))?;
        if !has_only_numbers_elsewhere(script, filename, shell, name)? {
            return None;
        }
        let twin = without_locals(script, filename, shell, name)?;
        let is_gone = |keys: &[CommentKey]| !keys.contains(key);
        let of_the_port = crate::port_keys(&twin, filename, shell).ok()?;
        let of_the_oracle = oracle_on_a_twin(runner, &twin, filename, shell)?;
        // Upstream says nothing of a variable in a script that it can't parse.
        let is_read = !of_the_oracle.iter().any(|k| k.code == 1072);
        Some(is_read && is_gone(&of_the_port) && is_gone(&of_the_oracle))
    };
    let mut rest = oracle.to_vec();
    rest.retain(|key| !(is_open(key) && is_false(key) == Some(true)));
    (rest.len() < oracle.len()).then_some(rest)
}

/// Whether the variable `name` gets nothing but numbers where it is not that of a `local` before it in
/// the same function.
fn has_only_numbers_elsewhere(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    name: &str,
) -> Option<bool> {
    let params = port_parameters(script, filename, shell)?;
    let function_of = |token: &Token| {
        let mut around = std::iter::successors(Some(token), |t| params.parent(t));
        let function = around.find(|t| matches!(&*t.inner, InnerToken::T_Function { .. }));
        function.map(Token::id)
    };
    let is_local = |base: &Token| match &*base.inner {
        InnerToken::T_SimpleCommand { words, .. } => {
            let command = words.first().and_then(get_literal_string);
            command.as_deref() == Some("local")
        }
        _ => false,
    };
    let mut assignments = params.variable_flow.iter().filter_map(|data| match data {
        StackData::Assignment(base, place, var, _) if var == name => Some((base, place)),
        _ => None,
    });
    let mut have_their_own = Vec::new();
    let is_a_number = |place: &Token| match &*place.inner {
        InnerToken::T_Assignment { value, .. } => {
            let is_calculated = matches!(&*value.inner, InnerToken::T_NormalWord(parts)
                if parts.len() == 1 && matches!(&*parts[0].inner, InnerToken::T_DollarArithmetic(_)));
            let text = get_literal_string(value);
            is_calculated || text.is_some_and(|text| text.chars().all(|c| c.is_ascii_digit()))
        }
        _ => false,
    };
    Some(assignments.all(|(base, place)| {
        let function = function_of(base);
        if is_local(base) {
            have_their_own.push(function);
            return true;
        }
        have_their_own.contains(&function) || is_a_number(place)
    }))
}

/// The script with an assignment in place of each `local` for the variable `name`. All else stands
/// where it stood. `None` where there is no such `local`, or where one can't be written so.
fn without_locals(script: &str, filename: &str, shell: Option<&str>, name: &str) -> Option<String> {
    let params = port_parameters(script, filename, shell)?;
    let lines = Lines::of(script);
    let span = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some(lines.byte_of(start)?..lines.byte_of(end)?)
    };
    let mut twin = script.to_string();
    let mut found = Vec::new();
    params.root.visit_preorder(&mut |token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
            return;
        };
        let Some((command, variables)) = words.split_first() else {
            return;
        };
        let is_it = |word: &Token| match &*word.inner {
            InnerToken::T_Assignment { var, .. } => var == name,
            _ => get_literal_string(word).as_deref() == Some(name),
        };
        if get_literal_string(command).as_deref() == Some("local") && variables.iter().any(is_it) {
            found.push((command.clone(), variables.to_vec()));
        }
    });
    if found.is_empty() {
        return None;
    }
    for (command, variables) in found {
        let command = span(&command)?;
        let width = |text: &str| text.chars().count();
        let mut text = " ".repeat(width(&script[command.clone()]));
        let mut end = command.end;
        for variable in &variables {
            let place = span(variable)?;
            let shown = &script[place.clone()];
            // An option such as `-r` has no such assignment.
            let is_assigned = matches!(&*variable.inner, InnerToken::T_Assignment { .. });
            (is_assigned || is_a_name(shown)).then_some(())?;
            text.push_str(&script[end..place.end]);
            if !is_assigned {
                text.push('=');
            }
            end = place.end;
        }
        // Each `=` takes the place of a blank at the start of its line.
        let before = script[command.start..end].split('\n');
        let lines = text.split('\n').zip(before).map(|(line, before)| {
            let added = width(line) - width(before);
            line.strip_prefix(&" ".repeat(added))
        });
        let lines: Vec<_> = lines.collect::<Option<_>>()?;
        twin.replace_range(command.start..end, &lines.join("\n"));
    }
    Some(twin)
}
