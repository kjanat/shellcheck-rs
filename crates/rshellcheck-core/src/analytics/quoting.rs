//! Quoting and word-splitting checks from `ShellCheck.Analytics`.
use super::common::surround_with;
use crate::analyzer_lib::DataSource;
use crate::analyzer_lib::DataType;
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::assignment_is_quoting;
use crate::analyzer_lib::err;
use crate::analyzer_lib::fix_with;
use crate::analyzer_lib::get_closest_command;
use crate::analyzer_lib::get_command_basename;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_path;
use crate::analyzer_lib::info;
use crate::analyzer_lib::info_with_fix;
use crate::analyzer_lib::is_array_expansion;
use crate::analyzer_lib::is_counting_reference;
use crate::analyzer_lib::is_param_to;
use crate::analyzer_lib::is_quote_free;
use crate::analyzer_lib::is_quote_free_element;
use crate::analyzer_lib::is_quoted_alternative_reference;
use crate::analyzer_lib::replace_end;
use crate::analyzer_lib::replace_start;
use crate::analyzer_lib::simple_command_words;
use crate::analyzer_lib::style_with_fix;
use crate::analyzer_lib::used_as_command_name;
use crate::analyzer_lib::warn;
use crate::analyzer_lib::warn_with_fix;
use crate::ast::AssignmentMode;
use crate::ast::ConditionType;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib;
use crate::ast_lib::get_word_parts;
use crate::ast_lib::oversimplify;
use crate::ast_lib::will_split;
use crate::cfg;
use crate::cfg::get_braced_modifier;
use crate::cfg::is_variable_char;
use crate::cfg::will_become_multiple_args;
use crate::cfg::will_concat_in_assignment;
use crate::data::VARIABLES_WITHOUT_SPACES;
use crate::dialect::Dialect;
use crate::interface::Shell;
use crate::regex_lib::mk_regex;
use std::collections::HashMap;
use std::sync::LazyLock;

pub(super) fn check_quotes_in_literals(params: &Parameters, _root: &Token, out: &mut Out) {
    let suggestion = if supports_arrays(params.shell) {
        "Use an array."
    } else {
        "Rewrite using set/\"$@\" or functions."
    };
    let mut quote_map: HashMap<String, Id> = HashMap::new();

    for sd in &params.variable_flow {
        match sd {
            // writeF _ _ name (DataString (SourceFrom values))
            StackData::Assignment(
                _base,
                _place,
                name,
                DataType::DataString(DataSource::SourceFrom(values)),
            ) => {
                let quoted = values.iter().find_map(|v| for_token(&quote_map, v));
                match quoted {
                    Some(x) => {
                        quote_map.insert(name.clone(), x);
                    }
                    None => {
                        quote_map.remove(name);
                    }
                }
            }
            // writeF _ _ _ _ = return []  (no state change)
            StackData::Assignment(..) | StackData::StackScope(_) | StackData::StackScopeEnd => {}
            // readF _ expr name
            StackData::Reference(_base, expr, name) => {
                if let Some(&j) = quote_map.get(name)
                    && !is_param_to(params, "eval", expr)
                    && !is_quote_free(params, expr)
                    && !squashes_quotes(expr)
                {
                    warn(
                        out,
                        j,
                        2089,
                        &format!("Quotes/backslashes will be treated literally. {suggestion}"),
                    );
                    warn(
                        out,
                        expr.id(),
                        2090,
                        "Quotes/backslashes in this variable will not be respected.",
                    );
                }
            }
        }
    }
}

pub(super) fn check_dollar_star(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(parts) = &*t.inner {
        if parts.len() != 1 {
            return;
        }
        if let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner {
            if is_strictly_quote_free(params, t) {
                return;
            }
            let id = parts[0].id();
            let s = oversimplify(op).concat();
            if s.starts_with('*') {
                warn(
                    out,
                    id,
                    2048,
                    "Use \"$@\" (with quotes) to prevent whitespace problems.",
                );
            }
            let head = s.chars().next().unwrap_or('!');
            if get_braced_modifier(params.dialect, &s).starts_with("[*]")
                && is_variable_char(params.dialect, head)
            {
                warn(
                    out,
                    id,
                    2048,
                    "Use \"${array[@]}\" (with quotes) to prevent whitespace problems.",
                );
            }
        }
    }
}

pub(super) fn check_unquoted_dollar_at(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(parts) = &*t.inner {
        if is_strictly_quote_free(params, t) {
            return;
        }
        if let Some(x) = parts.iter().find(|p| is_array_expansion(p))
            && !is_quoted_alternative_reference(params.dialect, x)
        {
            err(
                out,
                x.id(),
                2068,
                "Double quote array expansions to avoid re-splitting elements.",
            );
        }
    }
}

pub(super) fn check_unquoted_n(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Unary { typ, op, token } = &*t.inner
        && *typ == ConditionType::SingleBracket
        && op == "-n"
        && will_split(token)
        && !get_word_parts(token).iter().any(|p| is_array_expansion(p))
    {
        err(
            out,
            token.id(),
            2070,
            "-n doesn't work with unquoted arguments. Quote or use [[ ]].",
        );
    }
}

/// `checkBackticks` (SC2006): legacy backticks -> `$(...)`, with a fix.
pub(super) fn check_backticks(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Backticked(list) = &*t.inner
        && !list.is_empty()
    {
        let fix = fix_with(vec![
            replace_start(params, t.id(), 1, "$("),
            replace_end(params, t.id(), 1, ")"),
        ]);
        style_with_fix(
            out,
            t.id(),
            2006,
            "Use $(...) notation instead of legacy backticks `...`.",
            fix,
        );
    }
}

/// The full checkInexplicablyUnquoted (emits 2026, 2027, 2140).
pub(super) fn check_inexplicably_unquoted(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(tokens) = &*t.inner {
        for start in 0..tokens.len() {
            iu_check(params, &tokens[start..], out);
        }
    }
}

pub(super) fn check_tilde_in_quotes(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(list) = &*t.inner {
        match list.first().map(|x| &*x.inner) {
            Some(InnerToken::T_SingleQuoted(str)) => {
                tiq_verify(list[0].id(), str, out);
            }
            Some(InnerToken::T_DoubleQuoted(inner)) => {
                if let Some(f) = inner.first()
                    && let InnerToken::T_Literal(str) = &*f.inner
                {
                    tiq_verify(f.id(), str, out);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn check_spurious_expansion(_params: &Parameters, t: &Token, out: &mut Out) {
    // `T_SimpleCommand _ _ [T_NormalWord _ [word]]`: the assignments are not
    // looked at, so `r= $()` is still a command that is nothing but its output.
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && words.len() == 1
        && let InnerToken::T_NormalWord(parts) = &*words[0].inner
        && parts.len() == 1
    {
        se_check(&parts[0], out);
    }
}

pub(super) fn check_unquoted_expansions(p: &Parameters, t: &Token, out: &mut Out) {
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarBraceCommandExpansion;
    use InnerToken::T_DollarExpansion;
    let contents: &[Token] = match &*t.inner {
        T_DollarExpansion(c) | T_Backticked(c) | T_DollarBraceCommandExpansion { list: c, .. } => c,
        _ => return,
    };
    if contents.is_empty() {
        return;
    }
    if should_be_split(t) || is_quote_free(p, t) || used_as_command_name(p, t) {
        return;
    }
    warn(out, t.id(), 2046, "Quote this to prevent word splitting.");
}

pub(super) fn check_single_quoted_variables(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SingleQuoted(s) = &*t.inner else {
        return;
    };
    if !matches_expansion_re(params.dialect, s) {
        return;
    }

    let closest = get_closest_command(params, t);

    let command_name: String = closest
        .and_then(|cmd| get_command_basename(cmd).map(|name| (cmd, name)))
        .map_or_default(|(cmd, name)| {
            if name == "find" {
                get_find_command(cmd)
            } else if name == "git" {
                get_git_command(cmd)
            } else if name == "mumps" {
                get_mumps_command(cmd)
            } else {
                name
            }
        });

    let show = |out: &mut Out| {
        info(
            out,
            t.id(),
            2016,
            "Expressions don't expand in single quotes, use double quotes for that.",
        );
    };

    if command_name == "sed" {
        if !matches_sed_contra(params.dialect, s) {
            show(out);
        }
        return;
    }

    // isProbablyOk
    let ok_assignment = {
        // any isOkAssignment (NE.take 3 $ getPath parents t)
        let mut ok = false;
        let mut cur = Some(t);
        for _ in 0..3 {
            match cur {
                Some(node) => {
                    match &*node.inner {
                        InnerToken::T_Assignment { var, .. }
                            if SC2016_COMMONLY_QUOTED.contains(&var.as_str()) =>
                        {
                            ok = true;
                            break;
                        }
                        InnerToken::TC_Unary { op, .. } if op == "-v" => {
                            ok = true;
                            break;
                        }
                        _ => {}
                    }
                    cur = params.parent(node);
                }
                None => break,
            }
        }
        ok
    };

    let is_probably_ok = ok_assignment
        || SC2016_OK_COMMANDS.contains(&command_name.as_str())
        || command_name.ends_with("awk")
        || command_name.starts_with("perl")
        || is_shell_script_argument(params, t);

    if !is_probably_ok {
        show(out);
    }
}

/// Recognize shell scripts passed through wrappers, e.g. `runc exec ctr sh -c 'echo $HOME'`.
fn is_shell_script_argument(params: &Parameters, t: &Token) -> bool {
    let Some(command) = get_closest_command(params, t) else {
        return false;
    };
    let InnerToken::T_Redirecting { cmd, .. } = &*command.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner else {
        return false;
    };
    let path = get_path(params, t);
    let before: Vec<String> = words
        .iter()
        .take_while(|word| !path.iter().any(|node| node.id() == word.id()))
        .map(|word| ast_lib::get_literal_string(word).unwrap_or_default())
        .collect();
    before.iter().enumerate().any(|(index, word)| {
        matches!(
            ast_lib::basename(word).as_str(),
            "sh" | "bash" | "dash" | "ash" | "ksh" | "ksh88" | "ksh93" | "mksh" | "oksh" | "zsh"
        ) && shell_options_end_with_dash_c(&before[index + 1..])
    })
}

fn shell_options_end_with_dash_c(mut options: &[String]) -> bool {
    while let Some((flag, rest)) = options.split_first() {
        if rest.is_empty() {
            return flag.strip_prefix('-').is_some_and(|letters| {
                letters.contains('c') && letters.bytes().all(|byte| byte.is_ascii_alphabetic())
            });
        }
        if matches!(flag.as_str(), "-o" | "+o" | "-O" | "+O") {
            options = &rest[1..];
        } else if flag.starts_with(['-', '+']) {
            options = rest;
        } else {
            return false;
        }
    }
    false
}

pub(super) fn check_array_as_string(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Assignment { value, .. } = &*t.inner {
        if will_concat_in_assignment(value) {
            warn(
                out,
                value.id(),
                2124,
                "Assigning an array to a string! Assign as array, or use * instead of @ to concatenate.",
            );
        } else if will_become_multiple_args(value) {
            warn(
                out,
                value.id(),
                2125,
                "Brace expansions and globs are literal in assignments. Quote it or use an array.",
            );
        }
    }
}

pub(super) fn check_concatenated_dollar_at(params: &Parameters, word: &Token, out: &mut Out) {
    if !matches!(&*word.inner, InnerToken::T_NormalWord(_)) {
        return;
    }
    // Escaped linefeeds can leave empty unquoted literals in the word.
    let has_content = |t: &&Token| !matches!(&*t.inner, InnerToken::T_Literal(s) if s.is_empty());
    let parts: Vec<&Token> = get_word_parts(word)
        .into_iter()
        .filter(has_content)
        .collect();
    // Guard: not quote-free AND more than one part.
    if is_quote_free(params, word) || parts.len() <= 1 {
        return;
    }
    if let Some(array) = parts.iter().find(|p| is_array_expansion(p)) {
        err(
            out,
            array.id(),
            2145,
            "Argument mixes string and array. Use * or separate argument.",
        );
    }
}

// Match T_Assignment directly so PATH=… args of export/declare/typeset/local
// are covered, not only prefix assignments on a simple command.
pub(super) fn check_tilde_in_path(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Assignment {
        mode,
        var: name,
        indices,
        value,
    } = &*t.inner
    else {
        return;
    };
    if *mode != AssignmentMode::Assign || name != "PATH" || !indices.is_empty() {
        return;
    }
    let InnerToken::T_NormalWord(parts) = &*value.inner else {
        return;
    };
    let is_quoted = |x: &Token| {
        matches!(
            &*x.inner,
            InnerToken::T_DoubleQuoted(_) | InnerToken::T_SingleQuoted(_)
        )
    };
    let has_tilde = |x: &Token| ast_lib::only_literal_string(x).contains('~');
    if parts.iter().any(|x| is_quoted(x) && has_tilde(x)) {
        warn(
            out,
            t.id(),
            2147,
            "Literal tilde in PATH works poorly across programs.",
        );
    }
}

pub(super) fn check_splitting_in_arrays(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Array(elements) = &*t.inner {
        for word in elements {
            if let InnerToken::T_NormalWord(parts) = &*word.inner {
                for part in parts {
                    check_splitting_part(params, part, out);
                }
            }
        }
    }
}

pub(super) fn check_dollar_quote_paren(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarDoubleQuoted(list) = &*t.inner
        && let Some(first) = list.first()
        && let InnerToken::T_Literal(s) = &*first.inner
        && let Some(c) = s.chars().next()
        && (c == '(' || c == '{')
    {
        let fix = fix_with(vec![replace_start(params, t.id(), 2, "\"$")]);
        warn_with_fix(
            out,
            t.id(),
            2247,
            "Flip leading $ and \" if this should be a quoted substitution.",
            fix,
        );
    }
}

pub(super) fn check_translated_string_variable(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarDoubleQuoted(list) = &*t.inner
        && list.len() == 1
        && let InnerToken::T_Literal(s) = &*list[0].inner
        && s.chars().all(|c| cfg::is_variable_char(params.dialect, c))
        && translated_assignments(params).contains(s)
    {
        let fix = fix_with(vec![replace_start(params, t.id(), 2, "\"$")]);
        warn_with_fix(
            out,
            t.id(),
            2256,
            "This translated string is the name of a variable. Flip leading $ and \" if this should be a quoted substitution.",
            fix,
        );
    }
}

pub(super) fn check_unquoted_parameter_expansion_pattern(
    params: &Parameters,
    x: &Token,
    out: &mut Out,
) {
    if let InnerToken::T_DollarBraced { braced: true, op } = &*x.inner
        && let InnerToken::T_NormalWord(word_parts) = &*op.inner
    {
        // T_NormalWord _ (T_Literal _ s : rest@(_:_))
        if word_parts.len() >= 2 && matches!(&*word_parts[0].inner, InnerToken::T_Literal(_)) {
            let modifier =
                cfg::get_braced_modifier(params.dialect, &ast_lib::oversimplify_concat(op));
            if modifier.starts_with('%') || modifier.starts_with('#') {
                for r in &word_parts[1..] {
                    upep_check(params, r, out);
                }
            }
        }
    }
}

/// `isQuoteFreeContext` with `strict = True` (so for/select contexts are NOT
/// treated as quoting).
fn is_quote_free_context_strict(params: &Parameters, t: &Token) -> Option<bool> {
    use ConditionType::DoubleBracket;
    match &*t.inner {
        InnerToken::TC_Nullary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TC_Unary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TC_Binary {
            typ: DoubleBracket, ..
        }
        | InnerToken::TA_Sequence(_)
        | InnerToken::T_Arithmetic(_)
        | InnerToken::T_DoubleQuoted(_)
        | InnerToken::T_DollarDoubleQuoted(_)
        | InnerToken::T_CaseExpression { .. }
        | InnerToken::T_HereDoc { .. }
        | InnerToken::T_DollarBraced { .. } => Some(true),
        InnerToken::T_Assignment { .. } => Some(assignment_is_quoting(params, t)),
        InnerToken::T_Redirecting { .. }
        // strict = True.
        | InnerToken::T_ForIn { .. }
        | InnerToken::T_SelectIn { .. } => Some(false),
        _ => None,
    }
}

fn is_strictly_quote_free(params: &Parameters, t: &Token) -> bool {
    // msum over the ancestors (NE.tail of getPath): first `Just` wins.
    is_quote_free_element(params, t)
        || params.first_decision(&params.strict_quote_free_contexts, params.parent(t), |a| {
            is_quote_free_context_strict(params, a)
        })
}

/// Text that expands in double quotes.
fn matches_expansion_re(dialect: Dialect, s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex(r"\$[{(0-9a-zA-Z_]|`[^`]+`"));
    let has_another_letter = || {
        dialect.takes_letters_outside_ascii_without_braces()
            && s.split('$')
                .skip(1)
                .any(|rest| rest.starts_with(|c| cfg::is_variable_start_char(dialect, c)))
    };
    RE.is_match(s) || has_another_letter() || has_backticked_command_on_several_lines(s)
}

/// Text over several lines can hold backticks that belong to no command, as in the drawing of a
/// tree with `` `-- ``. So the backticks must come in pairs, and the text between them must start with
/// a command name. A backtick next to another one belongs to a code fence of Markdown.
fn has_backticked_command_on_several_lines(s: &str) -> bool {
    let mut backticks = Vec::new();
    let mut escaped = false;
    for (at, c) in s.char_indices() {
        if c == '`' && !escaped {
            backticks.push(at);
        }
        escaped = c == '\\' && !escaped;
    }
    let holds_the_whole_text = matches!(backticks[..], [open, close]
        if s[..open].trim().is_empty() && s[close + 1..].trim().is_empty());
    backticks.len().is_multiple_of(2)
        && backticks.as_chunks::<2>().0.iter().any(|&[open, close]| {
            let command = &s[open + 1..close];
            command.contains('\n')
                && starts_with_a_command_name(command, holds_the_whole_text)
                && !is_in_a_comment(&s[..open])
                && !s[..open].ends_with('`')
                && !s[close + 1..].starts_with('`')
        })
}

/// Whether what follows `before` is in a comment of a quoted script.
fn is_in_a_comment(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default();
    line.starts_with('#') || line.contains(" #") || line.contains("\t#")
}

fn starts_with_a_command_name(text: &str, is_the_whole_text: bool) -> bool {
    static NAME: LazyLock<regex::Regex> =
        LazyLock::new(|| mk_regex(r"^\.{0,2}/?[0-9a-zA-Z_][-+./0-9a-zA-Z_]*([[:space:];|&<>]|$)"));
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    if !first.trim().is_empty() {
        // A blank before the name can also be the end of a piece of code in prose.
        let indented = is_the_whole_text.then(|| first.trim_start());
        return NAME.is_match(indented.unwrap_or(first));
    }
    // Nothing follows the backtick on its line. The command starts on a later one, and can have
    // an indent there. A template literal of JavaScript, a name in SQL and prose open in the
    // same way inside other text, so the backticks must hold the whole text.
    is_the_whole_text
        && lines
            .find(|line| !line.trim().is_empty())
            .is_some_and(|line| NAME.is_match(line.trim_start()))
}

/// Upstream's sed address/command exceptions to SC2016. A letter outside ASCII that the dialect
/// takes in a name is part of the name in `$pé`, as `q` is in `$pq`.
fn matches_sed_contra(dialect: Dialect, s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        mk_regex(r"\$[acdgGilpPsxy]($|[^a-zA-Z])|\$\{[[:space:]]*($|/|[acdgGilpPsxy]($|[^a-zA-Z]))")
    });
    if !dialect.takes_letters_outside_ascii_in_names() || s.is_ascii() {
        return RE.is_match(s);
    }
    let without_braces = dialect.takes_letters_outside_ascii_without_braces();
    RE.find_iter(s).any(|exception| {
        let is_a_name = exception
            .as_str()
            .ends_with(|c: char| !c.is_ascii() && cfg::is_variable_start_char(dialect, c));
        !is_a_name || !(without_braces || exception.as_str().starts_with("${"))
    })
}

fn get_find_command(cmd: &Token) -> String {
    let Some(words) = simple_command_words(cmd) else {
        return "find".to_string();
    };
    let lits: Vec<Option<String>> = words.iter().map(ast_lib::get_literal_string).collect();
    let exec_flags = ["-exec", "-execdir", "-ok", "-okdir"];
    // dropWhile (not in exec_flags)
    let start = lits
        .iter()
        .position(|x| x.as_deref().is_some_and(|s| exec_flags.contains(&s)));
    start.map_or_else(
        || "find".to_string(),
        |idx| {
            // cmd is at idx+1 (flag:cmd:rest)
            match lits.get(idx + 1) {
                Some(Some(c)) => c.clone(),
                _ => "find".to_string(),
            }
        },
    )
}

fn get_git_command(cmd: &Token) -> String {
    if let Some(words) = simple_command_words(cmd) {
        let lits: Vec<Option<String>> = words.iter().map(ast_lib::get_literal_string).collect();
        if lits.first().and_then(|x| x.as_deref()) == Some("git")
            && lits.get(1).and_then(|x| x.as_deref()) == Some("filter-branch")
        {
            return "git filter-branch".to_string();
        }
    }
    "git".to_string()
}

fn get_mumps_command(cmd: &Token) -> String {
    if let Some(words) = simple_command_words(cmd) {
        let lits: Vec<Option<String>> = words.iter().map(ast_lib::get_literal_string).collect();
        if lits.first().and_then(|x| x.as_deref()) == Some("mumps")
            && lits.get(1).and_then(|x| x.as_deref()) == Some("-run")
        {
            match lits.get(2).and_then(|x| x.as_deref()) {
                Some("%XCMD") => return "mumps -run %XCMD".to_string(),
                Some("LOOP%XCMD") => return "mumps -run LOOP%XCMD".to_string(),
                _ => {}
            }
        }
    }
    "mumps".to_string()
}

const SC2016_OK_COMMANDS: &[&str] = &[
    "trap",
    "sh",
    "bash",
    "ksh",
    "zsh",
    "ssh",
    "eval",
    "xprop",
    "alias",
    "sudo",
    "doas",
    "run0",
    "docker",
    "podman",
    "oc",
    "dpkg-query",
    "jq",
    "yq",
    "rename",
    "rg",
    "unset",
    "git filter-branch",
    "mumps -run %XCMD",
    "mumps -run LOOP%XCMD",
];

const SC2016_COMMONLY_QUOTED: &[&str] = &["PS1", "PS2", "PS3", "PS4", "PROMPT_COMMAND"];

/// `getCommandNameFromExpansion`: if a substitution is a single command, its name.
fn get_command_name_from_expansion(t: &Token) -> Option<String> {
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarBraceCommandExpansion;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_Pipeline;
    let list: &[Token] = match &*t.inner {
        T_DollarExpansion(l) | T_Backticked(l) | T_DollarBraceCommandExpansion { list: l, .. }
            if l.len() == 1 =>
        {
            l
        }
        _ => return None,
    };
    match &*list[0].inner {
        T_Pipeline { commands, .. } if commands.len() == 1 => get_command_name(&commands[0]),
        _ => None,
    }
}

fn should_be_split(t: &Token) -> bool {
    matches!(
        get_command_name_from_expansion(t).as_deref(),
        Some("seq" | "pgrep")
    )
}

/// `supportsArrays`.
const fn supports_arrays(shell: Shell) -> bool {
    matches!(shell, Shell::Bash | Shell::Ksh)
}

/// `containsQuotes`.
fn contains_quotes(s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex("\"|([/= ]|^)'|'( |$)|\\\\ "));
    RE.is_match(s)
}

/// `forToken quoteMap t`.
fn for_token(map: &HashMap<String, Id>, t: &Token) -> Option<Id> {
    // `msum (map (forToken quoteMap) tokens)`. The answer comes from the first
    // part that finds anything, depth-first and left to right.
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        let found = match &*t.inner {
            // skip getBracedReference here to avoid false positives on PE
            InnerToken::T_DollarBraced { op, .. } => map.get(&oversimplify(op).concat()).copied(),
            InnerToken::T_DoubleQuoted(tokens) | InnerToken::T_NormalWord(tokens) => {
                pending.extend(tokens.iter().rev());
                None
            }
            _ => contains_quotes(&oversimplify(t).concat()).then(|| t.id()),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// `squashesQuotes t`: a `${#...}` length reference.
fn squashes_quotes(t: &Token) -> bool {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner {
        oversimplify(op).concat().starts_with('#')
    } else {
        false
    }
}

fn check_splitting_part(params: &Parameters, part: &Token, out: &mut Out) {
    match &*part.inner {
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_DollarBraceCommandExpansion { .. }
        | InnerToken::T_Backticked(_) => {
            let msg = if params.shell == Shell::Ksh {
                "Prefer read -A or while read to split command output (or quote to avoid splitting)."
            } else {
                "Prefer mapfile or read -a to split command output (or quote to avoid splitting)."
            };
            warn(out, part.id(), 2207, msg);
        }
        InnerToken::T_DollarBraced { op, .. } => {
            let reference = crate::cfg::get_braced_reference(
                params.dialect,
                &crate::ast_lib::oversimplify(op).concat(),
            );
            if !is_counting_reference(part)
                && !is_quoted_alternative_reference(params.dialect, part)
                && !VARIABLES_WITHOUT_SPACES.contains(&reference.as_str())
            {
                let msg = if params.shell == Shell::Ksh {
                    "Quote to prevent word splitting/globbing, or split robustly with read -A or while read."
                } else {
                    "Quote to prevent word splitting/globbing, or split robustly with mapfile or read -a."
                };
                warn(out, part.id(), 2206, msg);
            }
        }
        _ => {}
    }
}

fn tiq_verify(id: Id, str: &str, out: &mut Out) {
    if str.starts_with("~/") {
        warn(out, id, 2088, "Tilde does not expand in quotes. Use $HOME.");
    }
}

fn iu_quotes_single_thing(parts: &[Token]) -> bool {
    parts.len() == 1
        && matches!(
            &*parts[0].inner,
            InnerToken::T_DollarExpansion(_)
                | InnerToken::T_DollarBraced { .. }
                | InnerToken::T_Backticked(_)
        )
}

/// `isSpecial` over a getPath-list (path[0] is the trapped token).
fn iu_is_special(mut path: &[Token]) -> bool {
    while let Some(first) = path.first() {
        match &*first.inner {
            InnerToken::T_Redirecting { .. } => return false,
            InnerToken::T_DollarBraced { .. } => return true,
            _ => {
                // (a:(TC_Binary _ _ "=~" lhs rhs):rest) -> getId a == getId rhs
                if path.len() >= 2
                    && let InnerToken::TC_Binary { op, rhs, .. } = &*path[1].inner
                    && op == "=~"
                {
                    return first.id() == rhs.id();
                }
                path = &path[1..];
            }
        }
    }
    false
}

fn iu_check(params: &Parameters, window: &[Token], out: &mut Out) {
    // check (T_SingleQuoted _ _ : T_Literal id str : _)
    if window.len() >= 2
        && let InnerToken::T_SingleQuoted(_) = &*window[0].inner
        && let InnerToken::T_Literal(str) = &*window[1].inner
    {
        if !str.is_empty() && str.chars().all(char::is_alphanumeric) {
            info(
                out,
                window[1].id(),
                2026,
                "This word is outside of quotes. Did you intend to 'nest '\"'single quotes'\"' instead'? ",
            );
        }
        return;
    }
    // check (T_DoubleQuoted _ a : trapped : T_DoubleQuoted _ b : _)
    if window.len() >= 3 {
        let (a, trapped, b) = (&window[0], &window[1], &window[2]);
        if let (InnerToken::T_DoubleQuoted(a_parts), InnerToken::T_DoubleQuoted(b_parts)) =
            (&*a.inner, &*b.inner)
        {
            match &*trapped.inner {
                InnerToken::T_DollarExpansion(_) | InnerToken::T_DollarBraced { .. } => {
                    warn(
                        out,
                        trapped.id(),
                        2027,
                        "The surrounding quotes actually unquote this. Remove or escape them.",
                    );
                }
                InnerToken::T_Literal(s) => {
                    let single = iu_quotes_single_thing(a_parts) && iu_quotes_single_thing(b_parts);
                    let is_sep = s == "=" || s == ":" || s == "/";
                    let path = get_path(params, trapped);
                    if !(single || is_sep || iu_is_special(&path)) {
                        warn(
                            out,
                            trapped.id(),
                            2140,
                            "Word is of the form \"A\"B\"C\" (B indicated). Did you mean \"ABC\" or \"A\\\"B\\\"C\"?",
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

fn se_check(word: &Token, out: &mut Out) {
    match &*word.inner {
        InnerToken::T_DollarExpansion(_) => warn(
            out,
            word.id(),
            2091,
            "Remove surrounding $() to avoid executing output (or use eval if intentional).",
        ),
        InnerToken::T_Backticked(_) => warn(
            out,
            word.id(),
            2092,
            "Remove backticks to avoid executing output (or use eval if intentional).",
        ),
        InnerToken::T_DollarArithmetic(_) => err(
            out,
            word.id(),
            2084,
            "Remove '$' or use '_=$((expr))' to avoid executing output.",
        ),
        _ => {}
    }
}

fn translated_assignments(params: &Parameters) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for sd in &params.variable_flow {
        if let StackData::Assignment(_, _, name, _) = sd
            && cfg::is_variable_name(params.dialect, name)
        {
            set.insert(name.clone());
        }
    }
    set
}

fn upep_check(params: &Parameters, t: &Token, out: &mut Out) {
    if matches!(
        &*t.inner,
        InnerToken::T_DollarBraced { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
    ) {
        let fix = surround_with(params, t.id(), "\"");
        info_with_fix(
            out,
            t.id(),
            2295,
            "Expansions inside ${..} need to be quoted separately, otherwise they match as patterns.",
            fix,
        );
    }
}

/// `unbracedVariables`: the names that never need braces -- the special
/// variables, and the single-digit positionals.
fn is_unbraced_variable(name: &str) -> bool {
    crate::data::SPECIAL_VARIABLES_WITHOUT_SPACES.contains(&name)
        || name == "@"
        || name == "*"
        || (name.len() == 1 && name.chars().all(|c| c.is_ascii_digit()))
}

/// `checkVariableBraces` (optional: `require-variable-braces`).
pub(super) fn check_variable_braces(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_DollarBraced { braced: false, op } = &*t.inner else {
        return;
    };
    let name = crate::cfg::get_braced_reference(
        params.dialect,
        &crate::ast_lib::oversimplify(op).concat(),
    );
    if is_unbraced_variable(&name) || super::flow::quotes_may_conflict_with_sc2281(params, t) {
        return;
    }
    let fix = fix_with(vec![
        replace_start(params, t.id(), 1, "${"),
        replace_end(params, t.id(), 0, "}"),
    ]);
    style_with_fix(
        out,
        t.id(),
        2250,
        "Prefer putting braces around variable references even when not strictly required.",
        fix,
    );
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn is_strictly_quote_free_equals_the_plain_climb() {
        for shell in [Shell::Bash, Shell::Sh] {
            let params = params_for_shell(QUOTE_CONTEXTS, shell);
            let climb = |t| {
                if is_quote_free_element(&params, t) {
                    return true;
                }
                let mut cur = t;
                while let Some(p) = params.parent(cur) {
                    if let Some(v) = is_quote_free_context_strict(&params, p) {
                        return v;
                    }
                    cur = p;
                }
                false
            };
            let (mut free, mut bound) = (0, 0);
            for _ in 0..2 {
                for t in params.id_map.values() {
                    let expected = climb(t);
                    assert_eq!(is_strictly_quote_free(&params, t), expected, "{t:?}");
                    if expected { free += 1 } else { bound += 1 }
                }
            }
            assert!(free > 20 && bound > 20);
        }
    }

    #[test]
    fn prop_checkUnquotedExpansions1() {
        assert!(emits(check_unquoted_expansions, "rm $(ls)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions1a() {
        assert!(emits(check_unquoted_expansions, "rm `ls`"));
    }

    #[test]
    fn prop_checkUnquotedExpansions2() {
        assert!(emits(check_unquoted_expansions, "rm foo$(date)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions3() {
        assert!(emits(check_unquoted_expansions, "[ $(foo) == cow ]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions3a() {
        assert!(emits(check_unquoted_expansions, "[ ! $(foo) ]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions4() {
        assert!(!emits(check_unquoted_expansions, "[[ $(foo) == cow ]]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions5() {
        assert!(!emits(
            check_unquoted_expansions,
            "for f in $(cmd); do echo $f; done"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions6() {
        assert!(!emits(check_unquoted_expansions, "$(cmd)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions7() {
        assert!(!emits(check_unquoted_expansions, "cat << foo\n$(ls)\nfoo"));
    }

    #[test]
    fn prop_checkUnquotedExpansions8() {
        assert!(!emits(check_unquoted_expansions, "set -- $(seq 1 4)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions9() {
        assert!(!emits(
            check_unquoted_expansions,
            "echo foo `# inline comment`"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions10() {
        assert!(emits(
            check_unquoted_expansions,
            "#!/bin/sh\nexport var=$(val)"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions11() {
        assert!(!emits(check_unquoted_expansions, "ps -p $(pgrep foo)"));
    }

    #[test]
    fn prop_checkDollarStar() {
        assert!(emits(check_dollar_star, "for f in $*; do ..; done"));
    }

    #[test]
    fn prop_checkDollarStar2() {
        assert!(!emits(check_dollar_star, "a=$*"));
    }

    #[test]
    fn prop_checkDollarStar3() {
        assert!(!emits(check_dollar_star, "[[ $* = 'a b' ]]"));
    }

    #[test]
    fn prop_checkDollarStar4() {
        assert!(emits(check_dollar_star, "for f in ${var[*]}; do ..; done"));
    }

    #[test]
    fn prop_checkDollarStar5() {
        assert!(emits(check_dollar_star, "ls ${*//foo/bar}"));
    }

    #[test]
    fn prop_checkDollarStar6() {
        assert!(emits(check_dollar_star, "ls ${var[*]%%.*}"));
    }

    #[test]
    fn prop_checkDollarStar7() {
        assert!(emits(check_dollar_star, "ls ${*}"));
    }

    #[test]
    fn prop_checkDollarStar8() {
        assert!(!emits(check_dollar_star, "ls ${#*}"));
    }

    #[test]
    fn prop_checkDollarStar9() {
        assert!(emits(check_dollar_star, "ls ${arr[*]}"));
    }

    #[test]
    fn prop_checkDollarStar10() {
        assert!(!emits(check_dollar_star, "ls ${#arr[*]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt() {
        assert!(emits(check_unquoted_dollar_at, "ls $@"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt1() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${#@}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt2() {
        assert!(emits(check_unquoted_dollar_at, "ls ${foo[@]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt3() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${#foo[@]}"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt4() {
        assert!(!emits(check_unquoted_dollar_at, "ls \"$@\""));
    }

    #[test]
    fn prop_checkUnquotedDollarAt5() {
        assert!(!emits(check_unquoted_dollar_at, "ls ${foo/@/ at }"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt6() {
        assert!(!emits(check_unquoted_dollar_at, "a=$@"));
    }

    #[test]
    fn prop_checkUnquotedDollarAt7() {
        assert!(emits(
            check_unquoted_dollar_at,
            "for f in ${var[@]}; do true; done"
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt8() {
        assert!(!emits(
            check_unquoted_dollar_at,
            "echo \"${args[@]:+${args[@]}}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt9() {
        assert!(!emits(
            check_unquoted_dollar_at,
            "echo ${args[@]:+\"${args[@]}\"}"
        ));
    }

    #[test]
    fn prop_checkUnquotedDollarAt10() {
        assert!(!emits(check_unquoted_dollar_at, "echo ${@+\"$@\"}"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt1() {
        assert!(emits(check_concatenated_dollar_at, "echo \"foo$@\""));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt2() {
        assert!(emits(check_concatenated_dollar_at, "echo ${arr[@]}lol"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt3() {
        assert!(emits(check_concatenated_dollar_at, "echo $a$@"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt4() {
        assert!(!emits(check_concatenated_dollar_at, "echo $@"));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt5() {
        assert!(!emits(check_concatenated_dollar_at, "echo \"${arr[@]}\""));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt6() {
        assert!(!emits(
            check_concatenated_dollar_at,
            "echo \"${@}\"\\\n    | cat\n"
        ));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt7() {
        assert!(!emits(
            check_concatenated_dollar_at,
            "echo \"${arr[@]}\"\\\n    other\n"
        ));
    }

    #[test]
    fn prop_checkConcatenatedDollarAt8() {
        assert!(emits(check_concatenated_dollar_at, "echo \"$@\"''"));
    }

    #[test]
    fn prop_checkArrayAsString1() {
        assert!(emits(check_array_as_string, "a=$@"));
    }

    #[test]
    fn prop_checkArrayAsString2() {
        assert!(emits(check_array_as_string, "a=\"${arr[@]}\""));
    }

    #[test]
    fn prop_checkArrayAsString3() {
        assert!(emits(check_array_as_string, "a=*.png"));
    }

    #[test]
    fn prop_checkArrayAsString4() {
        assert!(emits(check_array_as_string, "a={1..10}"));
    }

    #[test]
    fn prop_checkArrayAsString5() {
        assert!(!emits(check_array_as_string, "a='*.gif'"));
    }

    #[test]
    fn prop_checkArrayAsString6() {
        assert!(!emits(check_array_as_string, "a=$*"));
    }

    #[test]
    fn prop_checkArrayAsString7() {
        assert!(!emits(check_array_as_string, "a=( $@ )"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables() {
        assert!(emits(check_single_quoted_variables, "echo '$foo'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables2() {
        assert!(emits(check_single_quoted_variables, "echo 'lol$1.jpg'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3() {
        assert!(!emits(check_single_quoted_variables, "sed 's/foo$/bar/'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3a() {
        assert!(emits(check_single_quoted_variables, "sed 's/${foo}/bar/'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3b() {
        assert!(emits(
            check_single_quoted_variables,
            "sed 's/$(echo cow)/bar/'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables3c() {
        assert!(emits(
            check_single_quoted_variables,
            "sed 's/$((1+foo))/bar/'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables4() {
        assert!(!emits(check_single_quoted_variables, "awk '{print $1}'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables5() {
        assert!(!emits(
            check_single_quoted_variables,
            "trap 'echo $SECONDS' EXIT"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6() {
        assert!(!emits(check_single_quoted_variables, "sed -n '$p'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6a() {
        assert!(emits(check_single_quoted_variables, "sed -n '$pattern'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6b() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -n -e '/foo/h; ${ g; }'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6c() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -e '${a\\\nEOF' -e '}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables6d() {
        assert!(!emits(
            check_single_quoted_variables,
            "sed -n -e '/0$/h; 42,${' -e G -e '}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables7() {
        assert!(!emits(check_single_quoted_variables, "PS1='$PWD \\$ '"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables8() {
        assert!(emits(
            check_single_quoted_variables,
            "find . -exec echo '$1' {} +"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables9() {
        assert!(!emits(
            check_single_quoted_variables,
            "find . -exec awk '{print $1}' {} \\;"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables10() {
        assert!(emits(check_single_quoted_variables, "echo '`pwd`'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables11() {
        assert!(!emits(check_single_quoted_variables, "sed '${/lol/d}'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables12() {
        assert!(!emits(check_single_quoted_variables, "eval 'echo $1'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables13() {
        assert!(!emits(
            check_single_quoted_variables,
            "busybox awk '{print $1}'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables14() {
        assert!(!emits(check_single_quoted_variables, "[ -v 'bar[$foo]' ]"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables15() {
        assert!(!emits(
            check_single_quoted_variables,
            "git filter-branch 'test $GIT_COMMIT'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables16() {
        assert!(emits(check_single_quoted_variables, "git '$a'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables17() {
        assert!(!emits(
            check_single_quoted_variables,
            "rename 's/(.)a/$1/g' *"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables18() {
        assert!(!emits(check_single_quoted_variables, "echo '``'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables19() {
        assert!(!emits(check_single_quoted_variables, "echo '```'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables20() {
        assert!(!emits(
            check_single_quoted_variables,
            "mumps -run %XCMD 'W $O(^GLOBAL(5))'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables21() {
        assert!(!emits(
            check_single_quoted_variables,
            "mumps -run LOOP%XCMD --xec 'W $O(^GLOBAL(6))'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables22() {
        assert!(!emits(check_single_quoted_variables, "jq '$__loc__'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables23() {
        assert!(!emits(
            check_single_quoted_variables,
            "command jq '$__loc__'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables24() {
        assert!(!emits(check_single_quoted_variables, "exec jq '$__loc__'"));
    }

    #[test]
    fn prop_checkSingleQuotedVariables25() {
        assert!(!emits(
            check_single_quoted_variables,
            "exec -c -a foo jq '$__loc__'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables26() {
        assert!(!emits(
            check_single_quoted_variables,
            "runc exec ctr sh -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables27() {
        assert!(!emits(
            check_single_quoted_variables,
            "run -0 nsenter -t 1 -m /bin/bash -eu -o pipefail -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables28() {
        assert!(!emits(
            check_single_quoted_variables,
            "kubectl exec pod -- sh -euc 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables29() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh -c 'echo $HOME' 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables30() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh -x 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables31() {
        assert!(emits(
            check_single_quoted_variables,
            "runc exec ctr sh script -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables32() {
        assert!(emits(
            check_single_quoted_variables,
            "echo sh --rcfile 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables33() {
        assert!(!emits(
            check_single_quoted_variables,
            "chroot /mnt /bin/ksh93 -c 'echo $HOME'"
        ));
    }

    #[test]
    fn prop_checkSingleQuotedVariables34() {
        assert!(!emits(check_single_quoted_variables, "yq '.a as $x | $x'"));
    }

    #[test]
    fn prop_checkBackticks1() {
        assert!(emits(check_backticks, "echo `foo`"));
    }

    #[test]
    fn prop_checkBackticks2() {
        assert!(!emits(check_backticks, "echo $(foo)"));
    }

    #[test]
    fn prop_checkBackticks3() {
        assert!(!emits(check_backticks, "echo `#inlined comment` foo"));
    }

    #[test]
    fn prop_CheckVariableBraces1() {
        assert!(emits(check_variable_braces, "a='123'; echo $a"));
    }

    #[test]
    fn prop_CheckVariableBraces2() {
        assert!(!emits(check_variable_braces, "a='123'; echo ${a}"));
    }

    #[test]
    fn prop_CheckVariableBraces3() {
        assert!(!emits(
            check_variable_braces,
            "#shellcheck disable=SC2016\necho '$a'"
        ));
    }

    #[test]
    fn prop_CheckVariableBraces4() {
        assert!(!emits(check_variable_braces, "echo $* $1"));
    }

    #[test]
    fn prop_CheckVariableBraces5() {
        assert!(!emits(check_variable_braces, "$foo=42"));
    }

    #[test]
    fn sed_end_address_blocks_do_not_expand_variables() {
        assert!(emits(check_single_quoted_variables, "sed '${variable}'"));
    }

    #[test]
    fn prop_checkQuotesInLiterals1() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='--foo=\"bar\"'; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals1a() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param=\"--foo='lolbar'\"; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals2() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param='--foo=\"bar\"'; app \"$param\""
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals3() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=('--foo='); app \"${param[@]}\""
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals4() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"don't bother with this one\"; app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals5() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"--foo='lolbar'\"; eval app $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals6() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; cmd=\"rm $param\"; $cmd"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals6a() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; cmd=\"rm ${#param}\"; $cmd"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals7() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param='my\\ file'; rm $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals8() {
        assert!(tree_emits(
            check_quotes_in_literals,
            "param=\"/foo/'bar baz'/etc\"; rm $param"
        ));
    }

    #[test]
    fn prop_checkQuotesInLiterals9() {
        assert!(!tree_emits(
            check_quotes_in_literals,
            "param=\"/foo/'bar baz'/etc\"; rm ${#param}"
        ));
    }

    #[test]
    fn prop_checkSplittingInArrays1() {
        assert!(emits(check_splitting_in_arrays, "a=( $var )"));
    }

    #[test]
    fn prop_checkSplittingInArrays2() {
        assert!(emits(check_splitting_in_arrays, "a=( $(cmd) )"));
    }

    #[test]
    fn prop_checkSplittingInArrays3() {
        assert!(!emits(check_splitting_in_arrays, "a=( \"$var\" )"));
    }

    #[test]
    fn prop_checkSplittingInArrays4() {
        assert!(!emits(check_splitting_in_arrays, "a=( \"$(cmd)\" )"));
    }

    #[test]
    fn prop_checkSplittingInArrays5() {
        assert!(!emits(check_splitting_in_arrays, "a=( $! $$ $# )"));
    }

    #[test]
    fn prop_checkSplittingInArrays6() {
        assert!(!emits(check_splitting_in_arrays, "a=( ${#arr[@]} )"));
    }

    #[test]
    fn prop_checkSplittingInArrays7() {
        assert!(!emits(check_splitting_in_arrays, "a=( foo{1,2} )"));
    }

    #[test]
    fn prop_checkSplittingInArrays8() {
        assert!(!emits(check_splitting_in_arrays, "a=( * )"));
    }

    #[test]
    fn prop_checkTildeInQuotes1() {
        assert!(emits(check_tilde_in_quotes, "var=\"~/out.txt\""));
    }

    #[test]
    fn prop_checkTildeInQuotes2() {
        assert!(emits(check_tilde_in_quotes, "foo > '~/dir'"));
    }

    #[test]
    fn prop_checkTildeInQuotes4() {
        assert!(!emits(check_tilde_in_quotes, "~/file"));
    }

    #[test]
    fn prop_checkTildeInQuotes5() {
        assert!(!emits(check_tilde_in_quotes, "echo '/~foo/cow'"));
    }

    #[test]
    fn prop_checkTildeInQuotes6() {
        assert!(!emits(check_tilde_in_quotes, "awk '$0 ~ /foo/'"));
    }

    // SC2026/2027/2140 checkInexplicablyUnquoted

    #[test]
    fn prop_checkInexplicablyUnquoted1() {
        assert!(emits(check_inexplicably_unquoted, "echo 'var='value';'"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted2() {
        assert!(!emits(check_inexplicably_unquoted, "'foo'*"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted3() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "wget --user-agent='something'"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted4() {
        assert!(emits(
            check_inexplicably_unquoted,
            "echo \"VALUES (\"id\")\""
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted5() {
        assert!(!emits(check_inexplicably_unquoted, "\"$dir\"/\"$file\""));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted6() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "\"$dir\"some_stuff\"$file\""
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted7() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "${dir/\"foo\"/\"bar\"}"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted8() {
        assert!(!emits(check_inexplicably_unquoted, "  'foo'\\\n  'bar'"));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted9() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "[[ $x =~ \"foo\"(\"bar\"|\"baz\") ]]"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted10() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "cmd ${x+--name=\"$x\" --output=\"$x.out\"}"
        ));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted11() {
        assert!(!emits(check_inexplicably_unquoted, "echo \"foo\"/\"bar\""));
    }

    #[test]
    fn prop_checkInexplicablyUnquoted12() {
        assert!(!emits(
            check_inexplicably_unquoted,
            "declare \"foo\"=\"bar\""
        ));
    }

    // SC2083 checkLonelyDotDash

    #[test]
    fn prop_checkSpuriousExpansion1() {
        assert!(emits(check_spurious_expansion, "if $(true); then true; fi"));
    }

    #[test]
    fn prop_checkSpuriousExpansion3() {
        assert!(!emits(check_spurious_expansion, "$(cmd) --flag1 --flag2"));
    }

    #[test]
    fn prop_checkSpuriousExpansion4() {
        assert!(emits(check_spurious_expansion, "$((i++))"));
    }

    #[test]
    fn an_expansion_run_as_the_command_after_an_assignment_is_still_spurious() {
        // The pattern `T_SimpleCommand _ _ [T_NormalWord _ [word]]` ignores
        // the assignments, so `r= $()` fires like `$()` on its own.
        assert!(emits(check_spurious_expansion, "r= $()"));
        assert!(emits(check_spurious_expansion, "r[]=x $()"));
    }

    // SC2007 checkDollarBrackets

    #[test]
    fn prop_checkDollarQuoteParen1() {
        assert!(emits(check_dollar_quote_paren, "$\"(foo)\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen2() {
        assert!(emits(check_dollar_quote_paren, "$\"{foo}\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen3() {
        assert!(!emits(check_dollar_quote_paren, "\"$(foo)\""));
    }

    #[test]
    fn prop_checkDollarQuoteParen4() {
        assert!(!emits(check_dollar_quote_paren, "$\"..\""));
    }

    // SC2256 checkTranslatedStringVariable

    #[test]
    fn prop_checkTranslatedStringVariable1() {
        assert!(emits(
            check_translated_string_variable,
            "foo_bar2=val; $\"foo_bar2\""
        ));
    }

    #[test]
    fn prop_checkTranslatedStringVariable2() {
        assert!(!emits(check_translated_string_variable, "$\"foo_bar2\""));
    }

    #[test]
    fn prop_checkTranslatedStringVariable3() {
        assert!(!emits(check_translated_string_variable, "$\"..\""));
    }

    #[test]
    fn prop_checkTranslatedStringVariable4() {
        assert!(!emits(
            check_translated_string_variable,
            "var=val; $\"$var\""
        ));
    }

    #[test]
    fn prop_checkTranslatedStringVariable5() {
        assert!(!emits(
            check_translated_string_variable,
            "foo=var; bar=val2; $\"foo bar\""
        ));
    }

    // SC2188/2189 checkRedirectedNowhere

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern1() {
        assert!(emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var#$x}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern2() {
        assert!(emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var%%$(x)}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern3() {
        assert!(!emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var[#$x]}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern4() {
        assert!(!emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var%\"$x\"}\""
        ));
    }

    // SC2302/2303 checkArrayValueUsedAsIndex

    #[test]
    fn prop_checkTildeInPath1() {
        assert!(emits(check_tilde_in_path, "PATH=\"$PATH:~/bin\""));
    }

    #[test]
    fn prop_checkTildeInPath2() {
        assert!(emits(check_tilde_in_path, "PATH='~foo/bin'"));
    }

    #[test]
    fn prop_checkTildeInPath3() {
        assert!(!emits(check_tilde_in_path, "PATH=~/bin"));
    }

    #[test]
    fn prop_checkTildeInPath4() {
        assert!(emits(check_tilde_in_path, "export PATH=\"$PATH:~/b\""));
    }

    #[test]
    fn prop_checkTildeInPath5() {
        assert!(emits(check_tilde_in_path, "export PATH=$PATH:\"~/c\""));
    }

    #[test]
    fn prop_checkTildeInPath6() {
        assert!(emits(check_tilde_in_path, "declare -x PATH=\"$PATH:~/d\""));
    }

    #[test]
    fn prop_checkTildeInPath7() {
        assert!(emits(check_tilde_in_path, "typeset -x PATH=\"$PATH:~/e\""));
    }

    #[test]
    fn prop_checkTildeInPath8() {
        assert!(emits(
            check_tilde_in_path,
            "f() { local PATH=\"$PATH:~/f\"; }"
        ));
    }

    // checkUnsupported

    #[test]
    fn prop_checkUnquotedN() {
        assert!(emits(check_unquoted_n, "if [ -n $foo ]; then echo cow; fi"));
    }

    #[test]
    fn prop_checkUnquotedN2() {
        assert!(emits(check_unquoted_n, "[ -n $cow ]"));
    }

    #[test]
    fn prop_checkUnquotedN3() {
        assert!(!emits(check_unquoted_n, "[[ -n $foo ]] && echo cow"));
    }

    #[test]
    fn prop_checkUnquotedN4() {
        assert!(emits(check_unquoted_n, "[ -n $cow -o -t 1 ]"));
    }

    #[test]
    fn prop_checkUnquotedN5() {
        assert!(!emits(check_unquoted_n, "[ -n \"$@\" ]"));
    }

    // checkSourceArgs (SC2240)
}
