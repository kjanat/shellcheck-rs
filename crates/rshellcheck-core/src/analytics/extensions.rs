//! Diagnostics beyond the upstream rule set (SC9001, SC9002, SC9004, SC9005 and SC9006).
use super::script::is_unreachable;
use super::variables::bps_is_indirection;
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope as StackScope;
use crate::analyzer_lib::err;
use crate::analyzer_lib::get_associative_arrays;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_command_name_and_token;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::path_iter;
use crate::analyzer_lib::warn;
use crate::ast::ConditionType;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::always_runs_what_it_holds;
use crate::ast_lib::e4m;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_ext;
use crate::ast_lib::only_literal_string;
use crate::cfg::get_braced_modifier;
use crate::cfg::get_braced_reference;
use crate::data::ARITHMETIC_BINARY_TEST_OPS;
use crate::dialect::Dialect;
use crate::parser::ParseSpec;
use crate::parser::parse_script_as;
use std::cell::LazyCell;
use std::collections::HashSet;

/// Exactly one insertion, deletion, substitution, or adjacent transposition.
/// Directory separators must stay intact: compare components, not path bytes.
fn one_typo(a: &str, b: &str) -> bool {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let first = a
        .iter()
        .zip(&b)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| a.len().min(b.len()));
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a[first..] == b[first + 1..],
        std::cmp::Ordering::Greater => a[first + 1..] == b[first..],
        std::cmp::Ordering::Equal => {
            a[first + 1..] == b[first + 1..]
                || (first + 1 < a.len()
                    && a[first] == b[first + 1]
                    && a[first + 1] == b[first]
                    && a[first + 2..] == b[first + 2..])
        }
    }
}

fn interpreter_suggestion(path: &str) -> Option<String> {
    const DIRECTORIES: &[&str] = &[
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ];
    if !path.starts_with('/') {
        return None;
    }
    let (directory, interpreter) = path.rsplit_once('/')?;
    // A custom interpreter or an exact standard directory gives no evidence
    // of a directory typo. Never probe the checking machine's filesystem.
    let is_known = interpreter == "env" || Dialect::from_name(interpreter).is_some();
    if !is_known || DIRECTORIES.contains(&directory) {
        return None;
    }
    let components: Vec<_> = directory.split('/').collect();
    let mut candidates = DIRECTORIES.iter().filter(|candidate| {
        let expected: Vec<_> = candidate.split('/').collect();
        if components.len() != expected.len() {
            return false;
        }
        let differences: Vec<_> = components
            .iter()
            .zip(expected)
            .filter(|(a, b)| **a != *b)
            .collect();
        differences.len() == 1 && one_typo(differences[0].0, differences[0].1)
    });
    let candidate = candidates.next()?;
    // Do not choose arbitrarily when more than one standard location is near.
    if candidates.next().is_some() {
        return None;
    }
    Some(format!("{candidate}/{interpreter}"))
}

pub(super) fn check_interpreter_path(_params: &Parameters, root: &Token, out: &mut Out) {
    root.visit_preorder(&mut |token| {
        let InnerToken::T_Script { shebang, .. } = &*token.inner else { return };
        let Some(text) = get_literal_string(shebang) else { return };
        let Some(path) = text.split_whitespace().next() else { return };
        if let Some(suggestion) = interpreter_suggestion(path) {
            warn(out, shebang.id(), 9001, &format!(
                "Possible interpreter-path typo: did you mean {suggestion}? Keep this path if it is intentional."
            ));
        }
    });
}

/// Whether the shell can assign to an operand of an arithmetic expression: to a name, or to a text
/// that can expand to one. It takes `$n = 2`, and neither `2 = 3`, `$# = 2` nor `a + b = 2`.
fn can_be_assigned_to(dialect: Dialect, operand: &Token) -> bool {
    match &*operand.inner {
        InnerToken::TA_Variable { indices, .. } => indices.len() < 2 || dialect == Dialect::Ksh,
        InnerToken::TA_Expansion(pieces) => starts_a_name(dialect, pieces, false) == Some(true),
        // Busybox stopped taking `(a) = 2` with 1.35.
        InnerToken::TA_Parenthesis(inner) => {
            let is_taken = matches!(
                dialect,
                Dialect::Zsh
                    | Dialect::Mksh
                    | Dialect::Oksh
                    | Dialect::Loksh
                    | Dialect::Yash
                    | Dialect::Posh
            );
            let is_a_name = |t: &Token| {
                let is_an_operation = matches!(&*t.inner, InnerToken::TA_Trinary { .. });
                !is_an_operation && can_be_assigned_to(dialect, t)
            };
            is_taken
                && match &*inner.inner {
                    InnerToken::TA_Sequence(list) => matches!(&list[..], [one] if is_a_name(one)),
                    _ => is_a_name(inner),
                }
        }
        // `a ? 1 : c = 2` is `a ? 1 : (c = 2)` in some.
        InnerToken::TA_Trinary { els, .. } => {
            matches!(dialect, Dialect::Ksh | Dialect::Bosh) && can_be_assigned_to(dialect, els)
        }
        InnerToken::TA_Binary { rhs, .. } => {
            dialect == Dialect::Bosh && can_be_assigned_to(dialect, rhs)
        }
        InnerToken::TA_Unary { op, operand } => {
            dialect == Dialect::Bosh && !op.contains('|') && can_be_assigned_to(dialect, operand)
        }
        _ => false,
    }
}

/// Whether the text of `pieces` can start with a name. `None` where it can only be empty or a number,
/// so that what follows it decides.
fn starts_a_name(dialect: Dialect, pieces: &[Token], is_quoted: bool) -> Option<bool> {
    pieces.iter().find_map(|piece| match &*piece.inner {
        InnerToken::T_Literal(text) => {
            // Bash skips white space in quotes, as in `" a"`, and refuses `\ a`.
            let is_skipped = |c| is_quoted && [' ', '\t', '\n'].contains(&c);
            let first = text.trim_start_matches(is_skipped).chars().next()?;
            Some(crate::cfg::is_variable_start_char(dialect, first))
        }
        InnerToken::T_DollarBraced { op, .. } => match only_literal_string(op).as_str() {
            // Empty until the shell starts a background command.
            "!" => None,
            // These, and the length of a value, are always numbers.
            "?" | "$" | "#" => Some(false),
            // `${#a}` and `${#?}` are lengths, and `${#:+a}` is `$#` with an operator.
            parameter => Some(parameter.strip_prefix('#').is_none_or(|of| {
                of.chars().count() > 1
                    && !of.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })),
        },
        InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => Some(true),
        InnerToken::T_DollarBraceCommandExpansion { .. } => {
            Some(dialect.has_command_substitution_in_braces())
        }
        InnerToken::T_DoubleQuoted(text) | InnerToken::T_DollarDoubleQuoted(text)
            if dialect.takes_quotes_in_arithmetic() =>
        {
            starts_a_name(dialect, text, true)
        }
        _ => Some(false),
    })
}

/// SC9004: `$((n % 2 = 0))`, where the shell stops the command.
pub(super) fn check_assigned_operand(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Assignment { lhs, .. } = &*t.inner
        && !can_be_assigned_to(params.dialect, lhs)
    {
        err(
            out,
            t.id(),
            9004,
            "Only a variable can be assigned to. Use == to compare, or ( ) around the assignment.",
        );
    }
}

/// SC9006: `$((a[b[0]] + $i))`. Where the shell expands something in the expression, bash 5.2 to
/// 5.3.2 puts backslashes before the brackets in an index, and then can't read `b\[0\]`.
pub(super) fn check_index_in_an_index(params: &Parameters, root: &Token, out: &mut Out) {
    if params.dialect != Dialect::Bash {
        return;
    }
    let report = |place: &Token, out: &mut Out| {
        warn(
            out,
            place.id(),
            9006,
            "Bash 5.2 to 5.3.2 can't read an index in an index here. Use $((..)) around the inner array.",
        );
    };
    // The key of an associative array is a text.
    let associative = LazyCell::new(|| get_associative_arrays(root));
    root.visit_preorder(&mut |t| {
        let expressions = match &*t.inner {
            InnerToken::T_DollarArithmetic(inner)
            | InnerToken::T_Arithmetic(inner)
            | InnerToken::T_DollarBracket(inner) => vec![inner],
            InnerToken::T_ForArithmetic {
                init, cond, step, ..
            } => vec![init, cond, step],
            // `[[ a[b[0]] -gt 1 ]]`, where bash always puts the backslashes.
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                rhs,
            } if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) => {
                for operand in [lhs, rhs] {
                    if has_an_index_in_an_index(operand, |name| associative.contains(name)) {
                        report(operand, out);
                    }
                }
                return;
            }
            _ => return,
        };
        for expression in expressions {
            let (has_expansion, nested) =
                expansions_and_nested_indices(expression, |name| associative.contains(name));
            for index in nested.iter().filter(|_| has_expansion) {
                report(index, out);
            }
        }
    });
}

/// Whether the shell expands something in an arithmetic expression, and the arrays with an index that
/// stand in the index of another one. What is in an expansion is an expression of its own.
fn expansions_and_nested_indices(
    expression: &Token,
    is_associative: impl Fn(&str) -> bool,
) -> (bool, Vec<&Token>) {
    #[derive(Clone, Copy, PartialEq)]
    enum In {
        TheExpression,
        AnIndex,
        AKey,
    }
    let mut has_expansion = false;
    let mut nested = Vec::new();
    let mut left = vec![(expression, In::TheExpression)];
    while let Some((t, place)) = left.pop() {
        let (has_an_index, is_a_key) = match &*t.inner {
            InnerToken::T_DollarBraced { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. }
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarArithmetic(_)
            | InnerToken::T_DollarBracket(_) => {
                has_expansion = true;
                continue;
            }
            InnerToken::TA_Variable { name, indices } => {
                (!indices.is_empty(), is_associative(name))
            }
            // The index of `${name}[0]`.
            InnerToken::TA_Expansion(pieces) => {
                let is_index = |piece: &Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
                (pieces.iter().any(is_index), false)
            }
            _ => (false, false),
        };
        if has_an_index && place == In::AnIndex {
            nested.push(t);
        }
        let inside = match place {
            In::AKey => In::AKey,
            _ if has_an_index && is_a_key => In::AKey,
            _ if has_an_index => In::AnIndex,
            _ => place,
        };
        t.inner.for_each_child(|child| left.push((child, inside)));
    }
    (has_expansion, nested)
}

/// Whether an operand of `[[ .. -gt .. ]]` has an array with an index in the index of another one.
/// An expansion gives a value. Bash finds no index where the `[` stands in single quotes.
fn has_an_index_in_an_index(operand: &Token, is_associative: impl Fn(&str) -> bool) -> bool {
    enum Bracket {
        Index,
        Key,
        Other,
    }
    // The characters, and whether each stands in single quotes.
    let mut text = Vec::new();
    let mut pending = vec![operand];
    while let Some(part) = pending.pop() {
        let mut add = |part: &str, is_quoted| text.extend(part.chars().map(|c| (c, is_quoted)));
        match &*part.inner {
            InnerToken::T_NormalWord(parts) | InnerToken::T_DoubleQuoted(parts) => {
                pending.extend(parts.iter().rev());
            }
            InnerToken::T_Literal(literal) | InnerToken::T_Glob(literal) => add(literal, false),
            InnerToken::T_SingleQuoted(literal) | InnerToken::T_DollarSingleQuoted(literal) => {
                add(literal, true);
            }
            // The value can be a name.
            InnerToken::T_DollarBraced { .. } => add("_", false),
            _ => add(" ", false),
        }
    }
    let mut open = Vec::new();
    let mut name = String::new();
    for (character, is_quoted) in text {
        match character {
            '[' => {
                let has_an_index = !name.is_empty();
                let is_in_a_key = open.iter().any(|bracket| matches!(bracket, Bracket::Key));
                let is_in_an_index = open.iter().any(|bracket| matches!(bracket, Bracket::Index));
                if has_an_index && is_in_an_index && !is_in_a_key {
                    return true;
                }
                open.push(if !has_an_index || is_quoted {
                    Bracket::Other
                } else if is_associative(&name) {
                    Bracket::Key
                } else {
                    Bracket::Index
                });
            }
            ']' => {
                open.pop();
            }
            _ if character.is_alphanumeric() || character == '_' => {
                name.push(character);
                continue;
            }
            _ => {}
        }
        name.clear();
    }
    false
}

/// What follows the index in `text`, where it starts with one. An index can hold brackets in pairs.
fn after_an_index(text: &str) -> &str {
    let mut depth = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            '\\' => {
                chars.next();
            }
            _ => {}
        }
        if depth == 0 {
            return if c == ']' { &text[at + 1..] } else { text };
        }
    }
    text
}

/// SC9005: `${a b}`, `${a;b}` and `${a"b"}`, which no shell expands.
pub(super) fn check_text_after_a_name(params: &Parameters, t: &Token, out: &mut Out) {
    /// In the place of a part that is no plain text.
    const OTHER: char = '\0';
    let InnerToken::T_DollarBraced { op, braced: true } = &*t.inner else {
        return;
    };
    let InnerToken::T_NormalWord(parts) = &*op.inner else {
        return;
    };
    // SC2082 says what to do instead.
    if bps_is_indirection(params.dialect, parts) {
        return;
    }
    let mut content = String::new();
    for part in parts {
        match &*part.inner {
            InnerToken::T_Literal(text) | InnerToken::T_ParamSubSpecialChar(text) => {
                content.push_str(text);
            }
            _ => content.push(OTHER),
        }
    }
    let name = get_braced_reference(params.dialect, &content);
    if name.is_empty() || name == content || content.starts_with(OTHER) {
        return;
    }
    // `${##$x}` and `${#-$x}` are `$#` with an operator.
    let takes_the_operator = match params.dialect {
        Dialect::Posh => false,
        Dialect::Ksh | Dialect::Zsh => content.starts_with("##"),
        _ => ["##", "#-", "#?"]
            .iter()
            .any(|start| content.starts_with(start)),
    };
    if takes_the_operator && content.len() > 2 {
        return;
    }
    let modifier = get_braced_modifier(params.dialect, &content);
    let rest = after_an_index(&modifier);
    let is_no_operator = |c: char| match c {
        '.' => params.dialect != Dialect::Ksh,
        _ => c == OTHER || " \t\n!;&|<>()*\\{]`$\"'".contains(c),
    };
    if rest.starts_with(is_no_operator) {
        err(
            out,
            t.id(),
            9005,
            &format!(
                "Shells can't expand this. Remove what is after `{}`, or use an operator such as `:-`.",
                e4m(&name)
            ),
        );
    }
}

// Retain simple parameter identities when a double-quoted action expands at
// trap registration. Unknown substitutions remain unknown, never executable.
fn trap_action(dialect: Dialect, token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|part| {
        let InnerToken::T_DollarBraced { op, .. } = part else {
            return None;
        };
        let name = get_literal_string(op)?;
        crate::cfg::is_variable_name(dialect, &name).then(|| format!("${{{name}}}"))
    })
}

/// What a `trap` sets for which signals. The action is `None` where it takes the trap away.
fn trap_or_reset(dialect: Dialect, token: &Token) -> Option<(Option<String>, Vec<String>)> {
    let InnerToken::T_SimpleCommand { words, .. } = &*token.inner else {
        return None;
    };
    if get_command_name(token).as_deref() != Some("trap") {
        return None;
    }
    let mut args = words.iter().skip(1);
    let mut action = trap_action(dialect, args.next()?)?;
    if action == "--" {
        action = trap_action(dialect, args.next()?)?;
    } else if dialect != Dialect::Zsh && action.len() > 1 && action.starts_with('-') {
        // `trap -p EXIT` shows the trap. Zsh would run `-p`.
        return None;
    }
    let signals: Option<Vec<_>> = args.map(get_literal_string).collect();
    let signals = signals?;
    // `trap EXIT`
    if signals.is_empty() {
        return Some((None, vec![action]));
    }
    let has_an_action = !action.is_empty() && action != "-";
    Some((has_an_action.then_some(action), signals))
}

fn trap(dialect: Dialect, token: &Token) -> Option<(String, Vec<String>)> {
    let (action, signals) = trap_or_reset(dialect, token)?;
    Some((action?, signals))
}

/// Whether a `kill` only passes the signal on to a shell of the script, as `kill -INT $$` does. A
/// handler sends the signal again with it, after it has reset the trap.
///
/// `$BASHPID` is the shell that has the trap. In a subshell `$$` is the shell that runs the script,
/// so the handler stops that one too. It is no cleanup there either: with EXIT added,
/// `kill -TERM $$` stops the whole script each time that the subshell ends. For INT, dash does the
/// same and bash goes on.
///
/// Only the first `-word` names the signal. After it, or after `--`, bash reads `-12345` as the
/// process group 12345.
fn only_passes_the_signal_on(args: &[Token]) -> bool {
    let mut targets = 0;
    let mut signal = false;
    let mut operands = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let text = get_literal_string_ext(arg, &|part| {
            let InnerToken::T_DollarBraced { op, .. } = part else {
                return None;
            };
            Some(format!("${{{}}}", get_literal_string(op)?))
        });
        match text.as_deref() {
            Some("${$}" | "${BASHPID}") => {
                targets += 1;
                operands = true;
            }
            _ if operands => return false,
            Some("--") => operands = true,
            // The signal follows as a word of its own.
            Some("-s" | "-n") => {
                args.next();
                signal = true;
            }
            Some(flag) if !signal && flag.starts_with('-') && !flag.contains('$') => signal = true,
            _ => return false,
        }
    }
    targets > 0
}

/// Whether a `kill` sends no signal: 0, which bash also calls EXIT, only asks whether the process is
/// there, and `-l` lists the names. With more than a process behind it, an option there may name
/// another signal, so that `kill` counts as one that stops something.
fn only_asks(args: &[Token]) -> bool {
    let args: Vec<_> = args.iter().map(get_literal_string).collect();
    let args: Vec<_> = args.iter().map(|arg| arg.as_deref()).collect();
    matches!(
        args[..],
        [Some("-l" | "-L"), ..]
            | [Some("-0" | "-EXIT"), _]
            | [Some("-s" | "-n"), Some("0" | "EXIT"), _]
    )
}

/// The words behind the name of a command, also where that stands behind `command` or `builtin`.
fn arguments<'a>(command: &Token, words: &'a [Token]) -> &'a [Token] {
    let name = get_command_name_and_token(false, command).1.id();
    let at = words.iter().position(|word| word.id() == name);
    words.get(at.unwrap_or(0) + 1..).unwrap_or_default()
}

/// The text of a trap, which the shell of the script reads when the trap runs. ksh93 takes a `!`
/// with nothing to negate, as bash does, and the parser accepts one for bash alone.
fn parse_action(dialect: Dialect, action: &str) -> Option<Token> {
    let spec = ParseSpec {
        filename: "-".to_string(),
        script: action.to_string(),
        ..ParseSpec::default()
    };
    let parse = |dialect| parse_script_as(&spec, Some(dialect)).output.root;
    parse(dialect).or_else(|| {
        (dialect == Dialect::Ksh)
            .then(|| parse(Dialect::Bash))
            .flatten()
    })
}

/// The commands below `root` in order, without those of a function that is only defined there and of what
/// `is_left_out` says.
fn commands_below(root: &Token, is_left_out: impl Fn(&Token) -> bool) -> Vec<&Token> {
    let mut commands = Vec::new();
    let mut pending = vec![root];
    while let Some(t) = pending.pop() {
        if matches!(&*t.inner, InnerToken::T_Function { .. }) || is_left_out(t) {
            continue;
        }
        if matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) {
            commands.push(t);
        }
        let from = pending.len();
        t.inner.for_each_child(|child| pending.push(child));
        pending[from..].reverse();
    }
    commands
}

/// Whether a command below `root` stops or removes something, or `is_a_cleanup` says so of its name.
fn cleans_up(root: &Token, is_a_cleanup: &dyn Fn(&str) -> bool) -> bool {
    let cleans = |t: &&Token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return false;
        };
        let name = get_command_name(t);
        let args = arguments(t, words);
        let is_engine = match name.as_deref() {
            Some("rm" | "rmdir") => return true,
            Some("kill") if !only_passes_the_signal_on(args) && !only_asks(args) => return true,
            Some("docker" | "podman") => true,
            Some(name) if is_a_cleanup(name) => return true,
            Some(_) => false,
            None => words.first().is_some_and(|word| {
                let mut variable = false;
                word.visit_preorder(&mut |part| {
                    variable |= matches!(&*part.inner, InnerToken::T_DollarBraced { .. });
                });
                variable
            }),
        };
        is_engine
            && args
                .first()
                .and_then(get_literal_string)
                .is_some_and(|verb| matches!(verb.as_str(), "stop" | "rm" | "kill"))
    };
    commands_below(root, |_| false).iter().any(cleans)
}

/// A function that is called so cleans up, whatever is in there.
fn is_called_cleanup(name: &str) -> bool {
    name == "cleanup"
}

fn is_exit(signal: &str) -> bool {
    matches!(signal, "EXIT" | "0")
}

/// The functions that clean up, by name.
struct Cleanups {
    /// Those that clean up, in a command of their own or in a function that they call.
    cleaning: HashSet<String>,
    /// Those that set an EXIT trap that cleans up, for the shell that calls them.
    covering: HashSet<String>,
    /// Those that count as empty.
    emptied: HashSet<String>,
}

/// What the functions of the script do about cleanup.
struct Functions {
    as_written: Cleanups,
    /// The same without those that do nothing any more when the script ends, where there are some.
    at_the_end: Option<Cleanups>,
}

impl Functions {
    fn of(params: &Parameters, root: &Token) -> Self {
        let mut definitions = Vec::new();
        let mut pending = vec![root];
        while let Some(t) = pending.pop() {
            if let InnerToken::T_Function { name, body, .. } = &*t.inner {
                definitions.push((name.as_str(), t, body));
            }
            let from = pending.len();
            t.inner.for_each_child(|child| pending.push(child));
            pending[from..].reverse();
        }
        let emptied = emptied_functions(params, root, &definitions);
        let as_written = Cleanups::of(params, &definitions, &HashSet::new());
        let at_the_end =
            (!emptied.is_empty()).then(|| Cleanups::of(params, &definitions, &emptied));
        Self {
            as_written,
            at_the_end,
        }
    }
}

impl Cleanups {
    fn of(
        params: &Parameters,
        definitions: &[(&str, &Token, &Token)],
        emptied: &HashSet<String>,
    ) -> Self {
        let mut definitions = definitions.to_vec();
        definitions.retain(|(name, ..)| !emptied.contains(*name));
        let in_a_subshell = |t: &Token| runs_in_a_subshell(params, t);
        // With those that call one of them, and so on.
        let with_callers =
            |definitions: &[(&str, &Token, &Token)],
             is_one: &dyn Fn(&Token, &HashSet<String>) -> bool| {
                let mut found = HashSet::new();
                loop {
                    let before = found.len();
                    for (name, _, body) in definitions {
                        if !found.contains(*name) && is_one(body, &found) {
                            found.insert((*name).to_string());
                        }
                    }
                    if found.len() == before {
                        return found;
                    }
                }
            };
        let mut found = Self {
            cleaning: with_callers(&definitions, &|body, cleaning| {
                let calls_one = |command: &Token| {
                    get_command_name(command).is_some_and(|name| cleaning.contains(&name))
                        && can_run(params, body, command)
                };
                let is_called_cleanup =
                    |name: &str| is_called_cleanup(name) && !emptied.contains(name);
                cleans_up(body, &is_called_cleanup)
                    || !cleaning.is_empty()
                        && commands_below(body, |_| false).into_iter().any(calls_one)
            }),
            covering: HashSet::new(),
            emptied: emptied.clone(),
        };
        // In `arm() { trap .. EXIT; }; arm() { :; }; arm` no call reaches the first `arm`.
        let is_called = |body: &Token| !is_unreachable(params, body);
        let called: HashSet<&str> = definitions
            .iter()
            .filter_map(|(name, _, body)| is_called(body).then_some(*name))
            .collect();
        definitions.retain(|(name, _, body)| is_called(body) || !called.contains(name));
        found.covering = with_callers(&definitions, &|body, covering| {
            let commands = commands_below(body, in_a_subshell);
            let commands = commands.into_iter().map(Some);
            found.leave_an_exit_trap(params, body, commands, covering)
        });
        found
    }

    /// Whether the commands of `scope` leave an EXIT trap that cleans up, their own or that of a
    /// function in `covering`. `None` stands for what a subshell runs.
    ///
    /// `trap - EXIT` right behind it takes it away. With work in between, the trap was there for
    /// that work, as in `trap .. EXIT; make x; trap - EXIT`.
    fn leave_an_exit_trap<'a>(
        &self,
        params: &Parameters,
        scope: &Token,
        commands: impl Iterator<Item = Option<&'a Token>>,
        covering: &HashSet<String>,
    ) -> bool {
        let is_a_cleanup = |name: &str| {
            !self.emptied.contains(name)
                && (is_called_cleanup(name) || self.cleaning.contains(name))
        };
        let mut has_one = false;
        for command in commands {
            let Some(command) = command else {
                if has_one {
                    return true;
                }
                continue;
            };
            let at_exit = trap_or_reset(params.dialect, command)
                .filter(|(_, signals)| signals.iter().any(|signal| is_exit(signal)));
            if let Some((action, _)) = at_exit {
                let action = action.and_then(|action| parse_action(params.dialect, &action));
                if action.is_some_and(|root| cleans_up(&root, &is_a_cleanup)) {
                    has_one |= can_run(params, scope, command);
                } else if always_runs_in(params, scope, command) {
                    has_one = false;
                }
                continue;
            }
            let name = get_command_name(command);
            if name.as_ref().is_some_and(|name| covering.contains(name))
                && can_run(params, scope, command)
            {
                has_one = true;
            } else if has_one && name.as_deref() != Some("trap") {
                return true;
            }
        }
        has_one
    }
}

/// Whether the shell runs `command` each time that it runs `scope`, as far as it comes.
pub(super) fn always_runs_in(params: &Parameters, scope: &Token, command: &Token) -> bool {
    path_iter(params, command)
        .skip(1)
        .take_while(|parent| parent.id() != scope.id())
        .all(always_runs_what_it_holds)
}

/// Whether the shell comes to a command of the function or subshell `scope`, unlike in
/// `return; trap ..`. Nothing is known about a function that no call in the script reaches.
fn can_run(params: &Parameters, scope: &Token, command: &Token) -> bool {
    let start = match &*scope.inner {
        InnerToken::T_Function { body, .. } => body,
        _ => scope,
    };
    !is_unreachable(params, command) || is_unreachable(params, start)
}

/// The functions that the script replaces for good by one that does nothing, as in
/// `finish() { :; }`. A script that calls the function itself has done the work before.
fn emptied_functions(
    params: &Parameters,
    root: &Token,
    definitions: &[(&str, &Token, &Token)],
) -> HashSet<String> {
    let does_nothing = |command: &Token| {
        let InnerToken::T_SimpleCommand { words, .. } = &*command.inner else {
            return false;
        };
        words.is_empty()
            || matches!(
                get_command_name(command).as_deref(),
                Some(":" | "true" | "false" | "echo" | "printf" | "return" | "exit" | "local")
            )
    };
    let mut always_run = HashSet::new();
    let mut pending = vec![root];
    while let Some(t) = pending.pop() {
        if matches!(&*t.inner, InnerToken::T_Function { .. }) {
            always_run.insert(t.id());
        } else if always_runs_what_it_holds(t) {
            t.inner.for_each_child(|child| pending.push(child));
        }
    }
    let mut emptied = HashSet::new();
    for (name, function, body) in definitions {
        let is_empty = always_run.contains(&function.id())
            && params.cfg_analysis.is_some()
            && !is_unreachable(params, function)
            && commands_below(body, |_| false)
                .into_iter()
                .all(does_nothing);
        if is_empty {
            emptied.insert((*name).to_string());
        } else {
            emptied.remove(*name);
        }
    }
    // What the script runs, and the functions that it calls.
    let mut pending = vec![root];
    let mut called = HashSet::new();
    while !emptied.is_empty()
        && let Some(t) = pending.pop()
    {
        for name in commands_below(t, |_| false)
            .into_iter()
            .filter_map(get_command_name)
        {
            emptied.remove(&name);
            let bodies = definitions
                .iter()
                .filter(|(function, ..)| *function == name);
            let bodies: Vec<_> = bodies.map(|(_, _, body)| *body).collect();
            if called.insert(name) {
                pending.extend(bodies);
            }
        }
    }
    emptied
}

/// Whether a subshell runs what `token` holds: a part of a pipeline, a background command, a
/// coprocess, a process substitution, `( )` or `$( )`. With `shopt -s lastpipe` the last part of a
/// pipeline runs in the shell itself.
fn runs_in_a_subshell(params: &Parameters, token: &Token) -> bool {
    matches!(&*token.inner, InnerToken::T_ProcSub { .. })
        || matches!(
            lead_type(|| params.parent(token), &params.last_commands, token),
            StackScope::SubshellScope(_)
        )
}

/// Whether `signal` is INT, TERM or HUP, by name or by number.
fn ends_the_shell(signal: &str) -> bool {
    matches!(
        signal,
        "INT" | "SIGINT" | "2" | "TERM" | "SIGTERM" | "15" | "HUP" | "SIGHUP" | "1"
    )
}

/// A `trap` with an action.
struct Trap<'a> {
    token: &'a Token,
    action: String,
    signals: Vec<String>,
}
/// An execution scope that the walk is collecting: a shell of its own or a function. It holds
/// the traps found so far and the tokens still to visit, with the last token first.
struct Scope<'a> {
    root: &'a Token,
    traps: Vec<Trap<'a>>,
    /// The simple commands so far, and `None` for what a subshell runs.
    commands: Vec<Option<&'a Token>>,
    pending: Vec<&'a Token>,
    /// The signal traps of the scopes in here that found no cleanup at exit there.
    from_inside: Vec<&'a Token>,
}
impl<'a> Scope<'a> {
    fn new(root: &'a Token) -> Self {
        let mut pending = Vec::new();
        root.inner.for_each_child(|c| pending.push(c));
        pending.reverse();
        Self {
            root,
            traps: Vec::new(),
            commands: Vec::new(),
            pending,
            from_inside: Vec::new(),
        }
    }
}

impl Functions {
    /// Whether the commands of a scope leave an EXIT trap that cleans up.
    fn clean_up_at_exit(
        &self,
        params: &Parameters,
        scope: &Token,
        commands: &[Option<&Token>],
    ) -> bool {
        let cleanups = if scope.id() == params.root.id() {
            self.at_the_end.as_ref().unwrap_or(&self.as_written)
        } else {
            &self.as_written
        };
        cleanups.leave_an_exit_trap(params, scope, commands.iter().copied(), &cleanups.covering)
    }
}

pub(super) fn check_cleanup_traps(params: &Parameters, root: &Token, out: &mut Out) {
    let functions = LazyCell::new(|| Functions::of(params, root));
    // The walk reports a nested scope as soon as it finishes collecting it,
    // before the scope around it.
    let mut scopes = vec![Scope::new(root)];
    while let Some(scope) = scopes.last_mut() {
        if let Some(token) = scope.pending.pop() {
            // A trap in a subshell cannot establish an EXIT handler in the shell around it. One in
            // a function does so only when the function is called.
            if matches!(&*token.inner, InnerToken::T_Function { .. })
                || runs_in_a_subshell(params, token)
            {
                if !matches!(&*token.inner, InnerToken::T_Function { .. }) {
                    scope.commands.push(None);
                }
                scopes.push(Scope::new(token));
                continue;
            }
            if matches!(&*token.inner, InnerToken::T_SimpleCommand { .. }) {
                scope.commands.push(Some(token));
            }
            if let Some((action, signals)) = trap(params.dialect, token) {
                scope.traps.push(Trap {
                    token,
                    action,
                    signals,
                });
            }
            let first = scope.pending.len();
            token.inner.for_each_child(|c| scope.pending.push(c));
            scope.pending[first..].reverse();
            continue;
        }
        let Some(Scope {
            root,
            traps,
            commands,
            from_inside,
            ..
        }) = scopes.pop()
        else {
            break;
        };
        let is_function = matches!(&*root.inner, InnerToken::T_Function { .. });
        // Parsed once, and only when asked.
        let cleans_up_at_exit =
            LazyCell::new(|| functions.clean_up_at_exit(params, root, &commands));
        let mut uncovered = from_inside;
        for trap in &traps {
            // RETURN and ERR are no signals: the trap also runs when a function returns or a
            // command fails. Outside a function a RETURN trap only runs in a sourced file, and
            // a function does not run the RETURN trap that a subshell in it sets.
            let no_signal = |s: &String| is_exit(s) || s == "ERR" || (is_function && s == "RETURN");
            let signals = &trap.signals;
            if signals.iter().any(no_signal) || !signals.iter().any(|s| ends_the_shell(s)) {
                continue;
            }
            if parse_action(params.dialect, &trap.action)
                .is_some_and(|root| cleans_up(&root, &is_called_cleanup))
            {
                uncovered.push(trap.token);
            }
        }
        if uncovered.is_empty() || *cleans_up_at_exit {
            continue;
        }
        // A function runs in the shell that calls it. The shell around a pipeline or a background
        // command runs its own EXIT trap later. `( )` and `$( )` need one of their own.
        let on_its_own = matches!(
            &*root.inner,
            InnerToken::T_Subshell(_)
                | InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_)
        );
        if !on_its_own && let Some(outer) = scopes.last_mut() {
            outer.from_inside.extend(uncovered);
            continue;
        }
        for token in uncovered {
            warn(
                out,
                token.id(),
                9002,
                "This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::check_script;
    use crate::interface::CheckSpec;
    fn codes(script: &str, enable: &[&str]) -> Vec<i64> {
        check_script(&CheckSpec {
            filename: "test.bash".into(),
            script: script.into(),
            optional_checks: enable.iter().map(|s| (*s).into()).collect(),
            ..CheckSpec::default()
        })
        .comments
        .into_iter()
        .map(|c| c.comment.code)
        .collect()
    }
    #[test]
    fn a_function_covers_the_exit_only_where_a_call_reaches_it() {
        const ARM: &str = "arm() { trap 'rm -f \"$tmp\"' EXIT; }";
        const EMPTY: &str = "arm() { :; }";
        const INT: &str = "trap 'rm -f \"$tmp\"' INT";
        const EXIT: &str = "trap 'rm -f \"$tmp\"' EXIT";
        for (script, expected) in [
            (format!("{ARM}; {EMPTY}; {INT}; arm"), true),
            (format!("{ARM}; {EMPTY}; f() {{ arm; }}; {INT}; f"), true),
            (format!("{ARM}; {INT}; arm"), false),
            (format!("{EMPTY}; {ARM}; {INT}; arm"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}"), false),
            (format!("{ARM}; {INT}; arm; {EMPTY}; arm"), false),
            (format!("{ARM}; if a; then {EMPTY}; fi; {INT}; arm"), false),
            // A command behind a `return` or an `exit` does not run.
            (format!("arm() {{ return; {EXIT}; }}; {INT}; arm"), true),
            (
                format!("arm() {{ a && return; {EXIT}; }}; {INT}; arm"),
                false,
            ),
            (format!("{ARM}; f() {{ return; arm; }}; {INT}; f"), true),
            (format!("{INT}; exit; {EXIT}"), true),
            (format!("{ARM}; {INT}; exit; arm"), true),
            (format!("{INT}; f() {{ {EXIT}; }}; \"$1\""), true),
            (format!("f() {{ {INT}; {EXIT}; }}; \"$1\""), false),
            // The trap is gone before there is any work.
            (format!("{ARM}; {INT}; arm; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap - EXIT"), true),
            (format!("{INT}; {EXIT}; trap 0"), true),
            (format!("{INT}; {EXIT}; trap 'echo a' EXIT"), true),
            (
                format!("arm() {{ {EXIT}; trap '' EXIT; }}; {INT}; arm"),
                true,
            ),
            (format!("{INT}; {EXIT}; trap - INT"), false),
            (format!("{INT}; {EXIT}; make; trap - EXIT"), false),
            (format!("{INT}; {EXIT}; (make); trap - EXIT"), false),
            (format!("{INT}; {EXIT}; a && trap - EXIT"), false),
            (format!("{INT}; {EXIT}; trap - EXIT; {EXIT}"), false),
            // What the EXIT trap calls does nothing any more.
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; a() {{ :; }}; trap b EXIT; {INT}"),
                true,
            ),
            (
                format!("a() {{ rm \"$tmp\"; }}; b() {{ a; }}; trap b EXIT; {INT}"),
                false,
            ),
        ] {
            assert_eq!(codes(&script, &[]).contains(&9002), expected, "{script}");
        }
    }

    /// Each was run in bash 4.0 to 5.3. The first ones stop 5.2 and 5.3.0 and no other version.
    #[test]
    fn an_index_in_an_index_next_to_an_expansion_is_reported() {
        for script in [
            "echo $(( a[b[0]] + ${1:-0} ))",
            "echo $(( a[b[0]] + \"$i\" ))",
            "echo $(( a[b[0]] + ${#b[@]} ))",
            "echo $(( a[b[0]] + $(echo 0) ))",
            "echo $(( a[b[0]] + $((i)) ))",
            "echo $(( a[b[$i]] ))",
            "declare -A m; echo $(( a[m[k]] + $i ))",
            "echo $(( a[$i ? b[0] : 1] ))",
            "echo $(( ${n}[b[0]] ))",
            "echo $[ a[b[0]] + $i ]",
            "echo ${a[$(( b[b[0]] + $i ))]}",
            "(( a[b[0]] = $i ))",
            "for ((j=a[b[0]]+$i; j<44; j++)); do :; done",
            "[[ a[b[0]] -gt 1 ]]",
            "[[ 1 -lt a[b[0]] ]]",
            "[[ a[b[$i]] -gt 1 ]]",
            "[[ \"a[b[0]]\" -gt 1 ]]",
            "[[ a[b[0]]+1 -gt 1 ]]",
            "[[ $n[b[0]] -gt 1 ]]",
            "declare -A m; [[ a[m[k]] -gt 1 ]]",
            "declare -A m; echo $(( a[b[0]] + m[$i] ))",
            "[[ a['b[0]'] -gt 1 ]]",
            "[[ a[$'b[0]'] -gt 1 ]]",
            "[[ 'a'[b[0]] -gt 1 ]]",
        ] {
            assert!(codes(script, &[]).contains(&9006), "{script}");
        }
        for script in [
            "echo $(( a[b[0]] + 0 ))",
            "echo $(( a[b[0]] + i ))",
            "echo $(( a[b[0]] ))$i",
            "echo $(( a[${b[0]}] + $i ))",
            "echo $(( ${n}[${b[0]}] ))",
            "echo $(( a[$((b[0]))] + $i ))",
            "echo $(( $(( a[b[0]] )) + $i ))",
            "echo $(( ${a[b[0]]} + $i ))",
            "echo $(( b[0] + a[1] + $i ))",
            "let \"x = a[b[0]] + $i\"",
            "for ((j=a[b[0]]; j<43+$i; j++)); do :; done",
            "declare -A m; echo $(( m[k[0]] + $i ))",
            "[[ a[${b[0]}] -gt 1 ]]",
            "[[ a[$((b[0]))] -gt 1 ]]",
            "[[ a[b]+a[b] -gt 1 ]]",
            "[[ ${a[b[0]]} -gt 1 ]]",
            "[[ 'a[b[0]]' -gt 1 ]]",
            "[[ a[b[0]] = x ]]",
            "declare -A m; [[ m[k[0]] -eq 0 ]]",
            "declare -A m; [[ m[a[b[0]]] -eq 0 ]]",
            "declare -A m; echo $(( m[a[b[0]]] + $i ))",
            "[[ 0+'a[b[0]]' -gt 1 ]]",
            "[[ 'a[b'[0]] -gt 1 ]]",
        ] {
            assert!(!codes(script, &[]).contains(&9006), "{script}");
        }
        assert!(!codes("#!/bin/ksh\necho $(( a[b[0]] + $i ))", &[]).contains(&9006));
    }

    #[test]
    fn directory_typos_use_spelling_distance() {
        for (bad, expected) in [
            ("/use/bin/bash", "/usr/bin/bash"),
            ("/usr/bni/env", "/usr/bin/env"),
            ("/usrr/bin/sh", "/usr/bin/sh"),
            ("/ur/bin/dash", "/usr/bin/dash"),
            ("/usr/locla/bin/bash", "/usr/local/bin/bash"),
            ("/usr/local/bim/ksh", "/usr/local/bin/ksh"),
        ] {
            assert_eq!(
                super::interpreter_suggestion(bad).as_deref(),
                Some(expected),
                "{bad}"
            );
        }
        for valid in [
            "/opt/company/bin/bash",
            "/nix/store/abc/bin/bash",
            "/usr/bin/bash",
            "/usr/local/bin/bash",
            "/usr/custom/bash",
            "x/bin/bash",
            "usr/bin/bash",
            "/use/bin/company-shell",
        ] {
            assert_eq!(super::interpreter_suggestion(valid), None, "{valid}");
        }
        assert!(super::one_typo("bni", "bin"));
        assert!(!super::one_typo("bin", "bin"));
        assert!(!super::one_typo("company", "bin"));
    }

    #[test]
    fn interpreter_typo_is_default_and_preserves_custom_paths() {
        assert!(!codes("\n#!'/bin/sh", &[]).contains(&9001));
        let bad = "#!/use/bin/env bash\necho ok";
        assert!(codes(bad, &[]).contains(&9001));
        assert!(
            !codes(
                "#!/use/bin/env bash\n# shellcheck disable=9001\necho ok",
                &[]
            )
            .contains(&9001)
        );
        for path in [
            "/usr/bin/env bash",
            "/opt/custom/bash",
            "/use/bin/custom-shell",
            "/nix/store/custom/bin/bash",
        ] {
            assert!(!codes(&format!("#!{path}\necho ok"), &[]).contains(&9001));
        }
    }
    #[test]
    fn issue_4_expanded_container_cleanup_is_detected_by_default() {
        // kjanat/zed-editor@65953ede7e, script/mitm-proxy.sh:19.
        let script = r#"#!/usr/bin/env bash
set -euo pipefail
ENGINE=docker
CONTAINER_ID=container
trap "${ENGINE} stop \"$CONTAINER_ID\" 1> /dev/null || true; exit 1" SIGINT
read
http_proxy=http://localhost:9876 cargo run
${ENGINE} stop "${CONTAINER_ID}" 2>/dev/null || true
"#;
        assert!(codes(script, &[]).contains(&9002));
        let covered = script.replace("SIGINT", "EXIT SIGINT");
        assert!(!codes(&covered, &[]).contains(&9002));
    }

    #[test]
    fn signal_cleanup_needs_exit_coverage_in_the_same_scope() {
        for script in [
            "trap 'docker stop \"$id\"' INT",
            "trap '\"$ENGINE\" stop \"$CONTAINER_ID\"' SIGINT",
            r#"ENGINE=docker; CONTAINER_ID=abc; trap "$ENGINE stop $CONTAINER_ID" SIGINT"#,
            "trap -- 'rm -f \"$tmp\"' 2 15",
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "trap 'cleanup' INT; (trap 'cleanup' EXIT)",
            "(trap 'cleanup' INT); trap 'cleanup' EXIT",
            "f() { (trap 'cleanup' INT); }; trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'echo done' EXIT",
        ] {
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'docker stop \"$id\"' EXIT INT",
            "trap 'cleanup' 0 2",
            "trap 'cleanup' INT; trap 'cleanup' EXIT",
            "trap 'echo interrupted' INT",
            "trap '' INT",
            "trap - INT",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        assert!(codes("trap 'cleanup' INT", &[]).contains(&9002));
        assert!(!codes("# shellcheck disable=9002\ntrap 'cleanup' INT", &[]).contains(&9002));
    }

    /// ksh93 runs the `rm` in the first trap. dash, mksh and yash refuse the text, and run nothing.
    #[test]
    fn a_trap_with_nothing_to_negate_cleans_up_where_the_shell_takes_it() {
        let warns = |shell: &str| {
            let script = format!("#!/bin/{shell}\ntrap '!; rm -f \"$tmp\"' INT\n");
            let spec = CheckSpec {
                script,
                ..CheckSpec::default()
            };
            let comments = check_script(&spec).comments;
            comments.iter().any(|c| c.comment.code == 9002)
        };
        assert!(warns("bash"));
        assert!(warns("ksh"));
        for shell in ["dash", "mksh", "yash"] {
            assert!(!warns(shell), "{shell}");
        }
    }

    /// Bash removes the file at a normal exit in the first three, when `f` returns in the fourth
    /// and when a command fails in the fifth. The last two handlers send the signal again and
    /// stop nothing.
    #[test]
    fn a_trap_that_is_not_the_only_cleanup_is_left_alone() {
        for script in [
            "trap 'rm -f \"$tmp\"' EXIT; trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap cleanup EXIT; trap 'cleanup; exit 130' INT TERM",
            "trap 'rm -f \"$tmp\"' EXIT; trap 'kill \"$child\"; exit 1' INT TERM",
            "f() { trap 'rm -f \"$tmp\"; trap - RETURN' RETURN INT TERM; }",
            "trap 'rm -f \"$tmp\"' ERR INT",
            "trap 'echo INT >&2; trap - INT; kill -INT $BASHPID' INT",
            "trap 'trap - INT; kill -s INT \"$$\"' INT",
            "trap 'trap - INT; kill -INT -- $$' INT",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'rm -f \"$tmp\"; trap - INT; kill -INT $$' INT",
            "trap 'kill \"$child\"' INT",
            "trap 'kill -- -$$' INT",
            "trap 'kill -INT $$ \"$child\"' INT",
            "trap 'kill 0' INT",
            "trap 'kill -TERM -- -12345 $$' INT",
            "trap 'kill -TERM -12345 $$' INT",
            "trap 'kill -s TERM -12345 $$' INT",
            "trap 'kill -INT $$' EXIT; trap 'rm -f \"$tmp\"' INT",
        ] {
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
    }

    /// A function runs in the shell that calls it. Bash and dash remove the file at a normal
    /// exit in the first list, whether `f` is called or not. In the second list the EXIT trap
    /// is only set when `f` is called, so bash leaves the file without the call.
    #[test]
    fn an_exit_trap_around_a_function_covers_the_traps_it_sets() {
        for script in [
            "f() { trap 'rm -f \"$tmp\"; exit 130' INT; }; trap 'rm -f \"$tmp\"' EXIT; f",
            "f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT",
            "trap 'cleanup' EXIT; f() { g() { trap 'cleanup' TERM; }; }",
            "(f() { trap 'cleanup' INT; }; trap 'cleanup' EXIT)",
            // This only shows the trap.
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap -p EXIT",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "trap 'cleanup' TERM; f() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }; g() { trap 'cleanup' EXIT; }",
            "f() { trap 'cleanup' INT; }",
            "(f() { trap 'cleanup' INT; }); trap 'cleanup' EXIT",
            "trap 'cleanup' INT; trap 'cleanup' EXIT; trap - EXIT",
        ] {
            assert_eq!(
                codes(script, &[]).iter().filter(|&&c| c == 9002).count(),
                1,
                "{script}"
            );
        }
    }

    /// Bash leaves the file at a normal exit: a RETURN trap outside a function runs when a
    /// sourced file ends, and not when a script does.
    #[test]
    fn a_return_trap_outside_a_function_is_no_cleanup_at_exit() {
        assert!(codes("trap 'rm -f \"$tmp\"' RETURN INT TERM", &[]).contains(&9002));
        assert!(!codes("f() { trap 'rm -f \"$tmp\"' RETURN INT TERM; }", &[]).contains(&9002));
    }

    /// Bash leaves the file in the first list: the RETURN trap of a subshell does not run when
    /// that ends, nor when the function around it returns. It removes the file in the second
    /// list, where the shell of a function that returns has the trap. With `lastpipe` that is
    /// so for the last part of a pipeline.
    #[test]
    fn a_return_trap_in_a_subshell_of_a_function_is_no_cleanup_at_exit() {
        for script in [
            "f() { (trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { x=$(trap 'rm -f \"$tmp\"' RETURN INT; echo x); }; f",
            "f() { x=`trap 'rm -f \"$tmp\"' RETURN INT; echo x`; }; f",
            "f() ( trap 'rm -f \"$tmp\"' RETURN INT ); f",
            "f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } |& cat; }; f",
            "f() { echo a | while read -r l; do trap 'rm -f \"$tmp\"' RETURN INT; done; }; f",
            "shopt -s lastpipe; f() { trap 'rm -f \"$tmp\"' RETURN INT | cat; }; f",
            "f() { { trap 'rm -f \"$tmp\"' RETURN INT; } & wait; }; f",
            "f() { cat < <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { cat <(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { true > >(trap 'rm -f \"$tmp\"' RETURN INT); }; f",
            "f() { coproc { trap 'rm -f \"$tmp\"' RETURN INT; }; wait; }; f",
        ] {
            assert!(codes(script, &[]).contains(&9002), "{script}");
        }
        for script in [
            "f() { (g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g); }; f",
            "f() { if true; then { trap 'rm -f \"$tmp\"' RETURN INT; }; fi; }; f",
            "f() { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; true | g; }; f",
            "f() { true | { g() { trap 'rm -f \"$tmp\"' RETURN INT; }; g; }; }; f",
            "shopt -s lastpipe; f() { true | trap 'rm -f \"$tmp\"' RETURN INT; }; f",
        ] {
            assert!(!codes(script, &[]).contains(&9002), "{script}");
        }
    }

    fn assert_9002(warned: &[&str], silent: &[&str]) {
        let count = |script| codes(script, &[]).iter().filter(|&&c| c == 9002).count();
        for script in warned {
            assert_eq!(count(script), 1, "{script}");
        }
        for script in silent {
            assert_eq!(count(script), 0, "{script}");
        }
    }

    /// Bash leaves the file at a normal exit in the first list. In the second one the signal traps clean
    /// nothing up, or the last trap may stop the process.
    #[test]
    fn a_kill_that_sends_no_signal_is_no_cleanup() {
        for probe in [
            "kill -0 \"$pid\"",
            "kill -0 $pid",
            "kill -s 0 \"$pid\"",
            "kill -n 0 \"$pid\"",
            "kill -EXIT \"$pid\"",
            "kill -l",
            "command kill -0 \"$pid\"",
        ] {
            assert_9002(
                &[&format!(
                    "trap 'rm -f \"$tmp\"' INT; trap '{probe}' EXIT; work"
                )],
                &[&format!("trap '{probe}' INT; work")],
            );
        }
        assert_9002(
            &["trap 'command kill \"$pid\"' INT"],
            &[
                "trap 'command kill -INT $$' INT",
                "trap 'rm -f \"$tmp\"' INT; trap 'kill -0 \"$pid\" && kill \"$pid\"' EXIT; work",
                "trap 'kill \"$pid\"' INT; trap 'kill -0 -s TERM \"$pid\"' EXIT; work",
                "flags='-s TERM'; trap 'kill \"$pid\"' INT; trap 'kill -0 $flags \"$pid\"' EXIT; work",
            ],
        );
    }

    /// Each of these removes the file at a normal exit in bash, whatever becomes of `end` elsewhere.
    #[test]
    fn a_function_that_cleans_up_counts_wherever_the_script_changes_it() {
        let traps = "end() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; trap end EXIT";
        for rest in [
            "busybox unset -f end; work",
            "trap 'exit 1' debug; unset -f end",
            "(unset -f end); work",
            "work; exit; end() { :; }",
        ] {
            assert_9002(&[], &[&format!("{traps}; {rest}")]);
        }
    }

    /// With `rm -f "$tmp"` as the cleanup, bash leaves the file at a normal exit in the first list:
    /// the EXIT trap belongs to another shell than the signal trap, and runs when that one ends.
    /// Where both shells run at once, the file only goes when it is there by then. Bash removes it
    /// in the second list. Dash does the same for the shapes that it reads.
    #[test]
    fn an_exit_trap_belongs_to_the_shell_that_sets_it() {
        assert_9002(
            &[
                "trap 'rm -f \"$tmp\"' INT; trap 'rm -f -- \"$tmp\"' EXIT | cat; touch \"$tmp\"",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "trap 'cleanup' INT; { trap 'cleanup' EXIT; } |& cat; work",
                "trap 'cleanup' INT; trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | trap 'cleanup' EXIT & wait; work",
                "trap 'cleanup' INT; true | while read -r _; do trap 'cleanup' EXIT; done; work",
                "trap 'cleanup' INT; cat < <(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; true > >(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; coproc { trap 'cleanup' EXIT; }; wait; work",
                "trap 'cleanup' INT; (trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=$(trap 'cleanup' EXIT); work",
                "trap 'cleanup' INT; x=`trap 'cleanup' EXIT`; work",
                "{ trap 'cleanup' INT; work; } | { trap 'cleanup' EXIT; }",
                "{ trap 'cleanup' EXIT; } | { trap 'cleanup' INT; work; }",
                "{ trap 'rm -f \"$tmp\"' EXIT; } | { trap 'rm -f \"$tmp\"' INT; work; }",
                "{ trap 'cleanup' EXIT; } & { trap 'cleanup' INT; work; } & wait",
                "{ trap 'cleanup' INT; { trap 'cleanup' EXIT; } | cat; work; } & wait",
                "f() { trap 'cleanup' INT; trap 'cleanup' EXIT | cat; work; }; f",
                "shopt -s lastpipe; trap 'cleanup' INT; trap 'cleanup' EXIT | true; work",
            ],
            &[
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat",
                "true | { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }",
                "{ trap 'cleanup' INT; trap 'cleanup' EXIT; work; } & wait",
                "cat < <(trap 'cleanup' INT; trap 'cleanup' EXIT; work)",
                "coproc { trap 'cleanup' INT; trap 'cleanup' EXIT; work; }; wait",
                "{ { trap 'cleanup' INT; trap 'cleanup' EXIT; work; } | cat; } & wait",
                "shopt -s lastpipe; trap 'cleanup' INT; true | trap 'cleanup' EXIT; work",
                "shopt -s lastpipe; { trap 'cleanup' INT; true | trap 'cleanup' EXIT; work; } & wait",
            ],
        );
    }

    /// The shell around a pipeline part, a background command, a coprocess, a process substitution
    /// or a function runs its own EXIT trap when it ends. With `rm -f "$tmp"` as the cleanup, bash
    /// and dash remove the file then. So the check looks for an EXIT trap there too. `( )` and
    /// `$( )` need one of their own.
    #[test]
    fn an_exit_trap_covers_the_pipelines_and_background_commands_below_it() {
        for below in [
            "{ trap 'cleanup' INT; work; } | cat",
            "true | { trap 'cleanup' INT; work; }",
            "{ trap 'cleanup' INT; work; } & wait",
            "cat < <(trap 'cleanup' INT; work)",
            "coproc { trap 'cleanup' INT; work; }; wait",
            "{ { trap 'cleanup' INT; work; } | cat; } & wait",
            "f() { { trap 'cleanup' INT; } & wait; }",
            "f() { trap 'cleanup' INT; }; f | cat",
            "{ f() { trap 'cleanup' INT; }; f; } | cat",
        ] {
            assert_9002(
                &[below, &format!("trap 'echo done' EXIT; {below}")],
                &[
                    &format!("{below}; trap 'cleanup' EXIT"),
                    &format!("trap 'rm -f \"$tmp\"' EXIT; {below}"),
                    &format!("(trap 'cleanup' EXIT; {below})"),
                    &format!("g() {{ trap 'cleanup' EXIT; {below}; }}; g"),
                ],
            );
        }
    }

    /// Bash and dash remove the file at a normal exit in the second list, where the function that the
    /// EXIT trap calls does it. They leave it in the first list.
    #[test]
    fn an_exit_trap_may_clean_up_in_a_function_with_any_name() {
        assert_9002(
            &[
                "finish() { echo \"rm $tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { kill -INT $$; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap 'echo finish' EXIT; trap 'rm -f \"$tmp\"' INT",
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT | cat; trap 'rm -f \"$tmp\"' INT",
                // This only defines the function that would remove the file.
                "finish() { inner() { rm -f \"$tmp\"; }; }; trap finish EXIT; trap 'rm -f \"$tmp\"' INT",
                "trap 'finish() { rm -f \"$tmp\"; }' EXIT; trap 'rm -f \"$tmp\"' INT",
            ],
            &[
                "finish() { rm -f \"$tmp\"; }; trap finish EXIT; trap 'rm -f \"$tmp\"; exit 1' INT",
                "on_exit() { status=$?; cleanup; exit $status; }; trap 'on_exit 1' 0; trap 'cleanup' INT",
                "main() { trap finish EXIT; trap 'rm -f \"$tmp\"' INT; work; }; finish() { if [ \"$tmp\" ]; then rm -f \"$tmp\"; fi; }; main",
                "function finish { rm -f \"$tmp\"; }; trap finish EXIT; { trap 'rm -f \"$tmp\"' INT; work; } | cat",
                // The name says nothing in a trap for a signal.
                "finish() { rm -f \"$tmp\"; }; trap finish INT",
            ],
        );
    }

    /// Bash and dash leave the file in the first list, and remove it at a normal end in the second.
    #[test]
    fn an_exit_trap_calls_the_function_that_is_there_at_the_end() {
        const BEFORE: &str = "finish() { rm -f \"$tmp\"; }; trap 'rm -f \"$tmp\"' INT; \
            trap finish EXIT";
        assert_9002(
            &[
                &format!("{BEFORE}; finish() {{ :; }}; work"),
                &format!("{BEFORE}; {{ finish() {{ echo done; }}; }}; work"),
                &format!("{BEFORE}; if [ \"$1\" ]; then exit 1; fi; finish() {{ :; }}; work"),
                "cleanup() { rm \"$tmp\"; }; cleanup() { :; }; trap 'rm \"$tmp\"' INT; trap cleanup EXIT",
            ],
            &[
                &format!("{BEFORE}; work"),
                &format!("{BEFORE}; work; exit; finish() {{ :; }}"),
                &format!("{BEFORE}; work; finish; finish() {{ :; }}"),
                &format!("{BEFORE}; if [ \"$1\" ]; then finish() {{ :; }}; fi; work"),
                &format!("{BEFORE}; keep() {{ finish() {{ :; }}; }}; work"),
                &format!("{BEFORE}; (finish() {{ :; }}); work"),
                &format!("{BEFORE}; finish() {{ :; }}; finish() {{ rm -f \"$tmp\"; }}; work"),
                &format!("{BEFORE}; finish() {{ umount \"$tmp\"; }}; work"),
                &format!("({BEFORE}; work); finish() {{ :; }}"),
            ],
        );
    }

    /// Bash and dash remove the file at a normal end in the second list, and leave it in the first.
    #[test]
    fn a_function_can_set_the_exit_trap_and_another_one_can_clean_up() {
        const INIT: &str = "init() { trap 'rm -f \"$tmp\"' EXIT; }";
        const ON_INT: &str = "trap 'rm -f \"$tmp\"; exit 1' INT";
        assert_9002(
            &[
                &format!("{INIT}; {ON_INT}; work"),
                &format!("{INIT}; (init); {ON_INT}; work"),
                &format!("{INIT}; init | cat; {ON_INT}; work"),
                &format!("init() (trap 'rm -f \"$tmp\"' EXIT); init; {ON_INT}; work"),
                &format!("init() {{ trap 'echo done' EXIT; }}; init; {ON_INT}; work"),
            ],
            &[
                &format!("{INIT}; init; {ON_INT}; work"),
                &format!("{ON_INT}; {INIT}; init; work"),
                &format!("main() {{ init; {ON_INT}; work; }}; {INIT}; main"),
                &format!("{INIT}; start() {{ init; }}; start; {ON_INT}; work"),
                &format!("{INIT}; (init; {ON_INT}; work)"),
                &format!(
                    "remove() {{ rm -f \"$tmp\"; }}; finish() {{ remove; }}; trap finish EXIT; {ON_INT}"
                ),
            ],
        );
    }

    /// The last part of a pipeline runs in a child above `shopt -s lastpipe`, and with `set -m`.
    #[test]
    fn an_exit_trap_at_the_end_of_a_pipeline_needs_lastpipe_to_work_there() {
        const TRAPS: &str = "trap 'rm -f \"$1\"' INT; : | trap 'rm -f \"$1\"' EXIT; touch \"$1\"";
        assert_9002(
            &[
                &format!("{TRAPS}; shopt -s lastpipe"),
                &format!("shopt -s lastpipe; set -m; {TRAPS}"),
            ],
            &[&format!("shopt -s lastpipe; {TRAPS}")],
        );
    }

    /// In a subshell `$$` is the shell that runs the script and `$BASHPID` is the subshell. Bash
    /// stops the script when a handler with `kill -TERM $$` gets the signal, and only the subshell
    /// for `$BASHPID`. With EXIT added to the trap, it does the same at every normal end. Neither
    /// handler is a cleanup that misses EXIT.
    #[test]
    fn a_handler_that_passes_the_signal_on_is_no_cleanup_in_a_subshell() {
        for target in ["$$", "$BASHPID"] {
            for action in [
                format!("trap 'kill -TERM {target}' INT"),
                format!("trap 'trap - INT; kill -INT {target}' INT"),
            ] {
                assert_9002(
                    &[],
                    &[
                        &format!("{action}; work"),
                        &format!("({action}; work)"),
                        &format!("x=$({action}; work)"),
                        &format!("{{ {action}; work; }} | cat"),
                        &format!("true | {{ {action}; work; }}"),
                        &format!("{{ {action}; work; }} & wait"),
                        &format!("cat < <({action}; work)"),
                        &format!("coproc {{ {action}; work; }}; wait"),
                        &format!("shopt -s lastpipe; true | {{ {action}; work; }}"),
                    ],
                );
            }
            assert_9002(
                &[&format!(
                    "(trap 'rm -f \"$tmp\"; trap - INT; kill -INT {target}' INT; work)"
                )],
                &[],
            );
        }
    }
}
