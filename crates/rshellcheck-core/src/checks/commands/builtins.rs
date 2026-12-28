//! Checks on shell builtins, from `ShellCheck.Checks.Commands`.
use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::commands::common::word_args;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::facts::command_effects::makes_local;
use crate::facts::commands::arguments;
use crate::facts::commands::get_command_name;
use crate::facts::commands::get_command_token_or_this;
use crate::facts::commands::get_gnu_opts;
use crate::facts::commands::has_flag;
use crate::facts::commands::head_id;
use crate::facts::commands::is_flag;
use crate::facts::commands::simple_command_words;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::variables::StackData;
use crate::facts::variables::get_variable_flow;
use crate::facts::variables::is_true_assignment_source;
use crate::facts::words::is_glob;
use crate::facts::words::may_become_multiple_args;
use crate::facts::words::oversimplify_concat;
use crate::script::literals::e4m;
use crate::script::literals::get_leading_unquoted_string;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::get_trailing_unquoted_literal;
use crate::script::literals::get_unquoted_literal;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_array_expansion;
use crate::script::literals::is_literal;
use crate::script::names::is_variable_name;
use crate::script::tree::CaseClause;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_commands::DECLARATION_COMMANDS;
use crate::shells::known_commands::FLAGS_FOR_READ;
use crate::shells::known_commands::declaring_commands;
use crate::shells::known_variables::BASH_DYNAMIC_VARIABLES;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;

/// `getPrintfFormats` from `ShellCheck.Checks.Commands`: the format string's
/// conversions as a string of type characters, `*` for each argument-consuming
/// width/precision — e.g. `"Hello %s"` -> `"s"`, `"%(%s)T %0*d\n"` -> `"T*d"`.
pub fn get_printf_formats(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    get_formats(&cs)
}

/// `getFormats`, with `regexBasedGetFormats` folded in.
///
/// Both Haskell functions read a piece, recurse on the rest of the string
/// and prepend the piece. This loop appends each piece as it reads it,
/// which gives the same order.
fn get_formats(mut cs: &[char]) -> String {
    let mut out = String::new();
    while let Some(&c) = cs.first() {
        if c != '%' {
            cs = &cs[1..];
            continue;
        }
        if cs.get(1) == Some(&'%') {
            cs = &cs[2..];
            continue;
        }
        if cs.get(1) == Some(&'(') {
            let rest = &cs[2..];
            if let Some(pos) = rest.iter().position(|&c| c == ')')
                && pos + 1 < rest.len()
            {
                out.push(rest[pos + 1]);
                cs = &rest[pos + 2..];
                continue;
            }
            break;
        }
        // regexBasedGetFormats
        let rest = &cs[1..];
        if let Some((width_star, prec_star, typ, remaining)) = match_format_re(rest) {
            if width_star {
                out.push('*');
            }
            if prec_star {
                out.push('*');
            }
            out.push(typ);
            cs = remaining;
        } else {
            out.extend(rest.iter().take(1));
            cs = rest;
        }
    }
    out
}

const PRINTF_TYPE_CHARS: &str = "diouxXfFeEgGaAcsbqQSC";

/// Manual match of
/// `^#?-?\+? ?0?(\*|\d*)\.?(\d*|\*)(hh|h|l|ll|q|L|j|z|Z|t)?([diouxXfFeEgGaAcsbqQSC])((\n|.)*)`
/// Returns (`width_is_star`, `precision_is_star`, `type_char`, `remaining_after_type`).
fn match_format_re(rest: &[char]) -> Option<(bool, bool, char, &[char])> {
    let mut i = 0usize;
    // flags: #? -? +? space? 0?  (each optional, fixed order)
    if rest.get(i) == Some(&'#') {
        i += 1;
    }
    if rest.get(i) == Some(&'-') {
        i += 1;
    }
    if rest.get(i) == Some(&'+') {
        i += 1;
    }
    if rest.get(i) == Some(&' ') {
        i += 1;
    }
    if rest.get(i) == Some(&'0') {
        i += 1;
    }
    // width: (\*|\d*)
    let width_star;
    if rest.get(i) == Some(&'*') {
        width_star = true;
        i += 1;
    } else {
        width_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // \.?
    if rest.get(i) == Some(&'.') {
        i += 1;
    }
    // precision: (\d*|\*) — '*' only via backtracking; equivalently, '*' here is star.
    let prec_star;
    if rest.get(i) == Some(&'*') {
        prec_star = true;
        i += 1;
    } else {
        prec_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // length modifier (hh|h|l|ll|q|L|j|z|Z|t)? — greedy, but only if a type char
    // then follows (regex backtracking). Alternation preference order preserved.
    let type_at = |j: usize| -> Option<char> {
        rest.get(j)
            .copied()
            .filter(|c| PRINTF_TYPE_CHARS.contains(*c))
    };
    let mods = ["hh", "h", "l", "ll", "q", "L", "j", "z", "Z", "t"];
    let mut chosen_len = 0usize;
    for m in mods {
        let mc: Vec<char> = m.chars().collect();
        if i + mc.len() <= rest.len()
            && rest[i..i + mc.len()] == mc[..]
            && type_at(i + mc.len()).is_some()
        {
            chosen_len = mc.len();
            break;
        }
    }
    let type_pos = i + chosen_len;
    let typ = type_at(type_pos)?;
    Some((width_star, prec_star, typ, &rest[type_pos + 1..]))
}

// Suppress only plain variable expansions whose lifetime is visibly stable.
// Unknown shell execution and scopes fail closed: this is not a general proof
// about arbitrary eval/source/function code or asynchronously installed traps.
fn stable_trap_variables(params: &Parameters, trap: &Token, action: &Token) -> HashSet<String> {
    let Some((trap_start, _)) = params.token_positions.get(&trap.id()) else {
        return HashSet::new();
    };
    if get_path(params, trap).iter().any(|t| {
        matches!(
            t.inner(),
            InnerToken::T_Function { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_ForArithmetic { .. }
                | InnerToken::T_WhileExpression { .. }
                | InnerToken::T_UntilExpression { .. }
                | InnerToken::T_SelectIn { .. }
                | InnerToken::T_Subshell(_)
                | InnerToken::T_Backgrounded(_)
                | InnerToken::T_KshCoprocess(_)
        )
    }) {
        return HashSet::new();
    }
    let mut assigned = HashSet::new();
    let mut changed = HashSet::new();
    let mut commands: HashMap<String, Vec<String>> = HashMap::new();
    for event in &params.variable_flow {
        if let StackData::Assignment(_, token, name, _) = event {
            let before = params
                .token_positions
                .get(&token.id())
                .is_some_and(|(_, end)| end.file == trap_start.file && end <= trap_start);
            if before {
                assigned.insert(name.clone());
            } else {
                changed.insert(name.clone());
            }
            let value = match token.inner() {
                InnerToken::T_Assignment { value, .. } => get_literal_string(value),
                _ => None,
            };
            commands
                .entry(name.clone())
                .or_default()
                .push(value.unwrap_or_default());
        }
    }
    params.root.visit_preorder(&mut |t| {
        if let InnerToken::T_Assignment { var, .. } = t.inner()
            && params
                .token_positions
                .get(&t.id())
                .is_none_or(|(_, end)| end > trap_start)
        {
            changed.insert(var.clone());
        }
    });
    assigned.retain(|n| {
        !changed.contains(n)
            && !n.starts_with("BASH")
            && !BASH_DYNAMIC_VARIABLES.contains(&n.as_str())
            && !matches!(
                n.as_str(),
                "LINENO"
                    | "_"
                    | "REPLY"
                    | "OPTIND"
                    | "OPTARG"
                    | "PIPESTATUS"
                    | "PWD"
                    | "OLDPWD"
                    | "DIRSTACK"
                    | "FUNCNAME"
                    | "GROUPS"
                    | "SHELLOPTS"
            )
    });
    if trap_execution_is_visible(params, trap, action, &assigned, &commands) {
        assigned
    } else {
        HashSet::new()
    }
}

fn trap_execution_is_visible(
    params: &Parameters,
    trap: &Token,
    action: &Token,
    assigned: &HashSet<String>,
    commands: &HashMap<String, Vec<String>>,
) -> bool {
    let action = get_literal_string_ext(action, &|t| {
        let InnerToken::T_DollarBraced { op, .. } = t else {
            return None;
        };
        let name = get_literal_string(op)?;
        is_variable_name(params.dialect, &name).then(|| format!("${{{name}}}"))
    });
    let Some(action) = action else {
        return false;
    };
    let parsed = crate::script::parser::parse_script_as(
        &crate::script::parser::ParseSpec {
            filename: "-".to_string(),
            script: action,
            ..crate::script::parser::ParseSpec::default()
        },
        Some(params.dialect),
    );
    let Some(action_root) = parsed.output.root else {
        return false;
    };
    let safe_command = |name: &str, words: &[Token]| {
        match name {
            name if DECLARATION_COMMANDS.contains(&name) => false,
            "eval" | "." | "source" | "unset" | "getopts" | "let" | "builtin" | "enable"
            | "alias" | "unalias" | "trap" | "mapfile" | "readarray" | "wait" | "bind" => false,
            "read" => words.len() == 1, // only the excluded implicit REPLY
            "command" => words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|s| matches!(s.as_str(), "-v" | "-V")),
            "printf" => words
                .get(1)
                .and_then(get_literal_string)
                .is_some_and(|s| !s.starts_with('-')),
            _ => !name.is_empty(),
        }
    };
    let mut opaque = false;
    for (root, in_action) in [(&params.root, false), (&action_root, true)] {
        root.visit_preorder(&mut |t| {
            if t.id() == trap.id() && !in_action {
                return;
            }
            match t.inner() {
                InnerToken::T_Function { .. } | InnerToken::T_SourceCommand { .. } => opaque = true,
                InnerToken::T_Assignment { var, .. } if var == "IFS" => opaque = true,
                InnerToken::T_DollarBraced { op, .. } if in_action => {
                    opaque |= !get_literal_string(op)
                        .is_some_and(|name| is_variable_name(params.dialect, &name));
                }
                InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                    if let Some(name) = get_literal_string(&words[0]) {
                        opaque |= !safe_command(&name, words);
                    } else {
                        // An engine selected from literal alternatives is still
                        // resolvable; an arbitrary variable command may be eval.
                        let name = get_literal_string_ext(&words[0], &|part| {
                            let InnerToken::T_DollarBraced { op, .. } = part else {
                                return None;
                            };
                            get_literal_string(op).filter(|n| assigned.contains(n))
                        });
                        opaque |= !name.and_then(|n| commands.get(&n)).is_some_and(|values| {
                            !values.is_empty()
                                && values.iter().all(|v| {
                                    v.chars()
                                        .all(|c| c.is_ascii_alphanumeric() || "_-/.".contains(c))
                                        && safe_command(v, words)
                                })
                        });
                    }
                }
                // Trap actions must not change state themselves.
                InnerToken::T_Assignment { .. }
                | InnerToken::TA_Assignment { .. }
                | InnerToken::TA_Unary { .. }
                | InnerToken::T_ForIn { .. }
                | InnerToken::T_SelectIn { .. }
                    if in_action =>
                {
                    opaque = true;
                }
                _ => {}
            }
        });
    }
    !opaque
}

fn trap_quote_expansions<'a>(params: &Parameters, t: &'a Token) -> Vec<(&'a Token, bool)> {
    let Some(words) = simple_command_words(t) else {
        return Vec::new();
    };
    let Some(arg) = words.get(1) else {
        return Vec::new();
    };
    // checkTrap (T_NormalWord _ [T_DoubleQuoted _ rs])
    let InnerToken::T_NormalWord(parts) = &*arg.inner else {
        return Vec::new();
    };
    if parts.len() != 1 {
        return Vec::new();
    }
    let InnerToken::T_DoubleQuoted(rs) = &*parts[0].inner else {
        return Vec::new();
    };
    let stable = stable_trap_variables(params, t, arg);
    rs.iter()
        .filter(|r| match &*r.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarArithmetic(_) => true,
            InnerToken::T_DollarBraced { op, .. } => {
                let name = oversimplify_concat(op);
                !(crate::script::names::is_variable_name(params.dialect, &name)
                    && is_readonly(params, r.id(), &name))
            }
            _ => false,
        })
        .map(|r| {
            let withheld = matches!(r.inner(), InnerToken::T_DollarBraced { op, .. }
                if get_literal_string(op).is_some_and(|name| stable.contains(&name)));
            (r, withheld)
        })
        .collect()
}

// A readonly variable can never change value, so it doesn't matter
// whether it's expanded now or when the trap runs.
fn is_readonly(params: &Parameters, id: Id, name: &str) -> bool {
    params
        .cfg_analysis
        .as_ref()
        .and_then(|cfga| cfga.get_incoming_state(id))
        .and_then(|state| state.variable_must_be_declared_readonly(name))
        .unwrap_or(false)
}

fn trap_quotes(withheld: bool) -> CommandCheck {
    CommandCheck::new(Exactly("trap"), move |params, t, out| {
        for (r, stable) in trap_quote_expansions(params, t) {
            if stable == withheld {
                warn(
                    out,
                    r.id(),
                    2064,
                    "Use single quotes, otherwise this expands now rather than when signalled.",
                );
            }
        }
    })
}

pub(super) fn check_trap_quotes() -> CommandCheck {
    trap_quotes(false)
}

pub(super) fn withheld_trap_quotes() -> CommandCheck {
    trap_quotes(true)
}

pub(super) fn check_return() -> CommandCheck {
    CommandCheck::new(Exactly("return"), |params, te, out| {
        return_or_exit(params, false, arguments(te), out);
    })
}

pub(super) fn check_exit() -> CommandCheck {
    CommandCheck::new(Exactly("exit"), |params, te, out| {
        return_or_exit(params, true, arguments(te), out);
    })
}

pub(super) fn check_nonportable_signals() -> CommandCheck {
    CommandCheck::new(Exactly("trap"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        let args = word_args(words);
        match args.split_first() {
            Some((first, rest)) if !is_flag(first) => {
                for param in rest {
                    trap_check(param, out);
                }
            }
            _ => {}
        }
    })
}

pub(super) fn check_printf_var() -> CommandCheck {
    CommandCheck::new(Exactly("printf"), |_params, te, out| {
        // f: skip leading `--`, `-v var`, `-vVAR`.
        let mut rest = arguments(te);
        loop {
            let Some(first) = rest.first() else {
                return;
            };
            let s = get_literal_string(first);
            if s.as_deref() == Some("--") {
                rest = &rest[1..];
                continue;
            }
            if s.as_deref() == Some("-v") && rest.len() >= 2 {
                rest = &rest[2..];
                continue;
            }
            if let Some(st) = &s
                && st.len() >= 3
                && st.starts_with("-v")
            {
                rest = &rest[1..];
                continue;
            }
            printf_check(first, &rest[1..], out);
            return;
        }
    })
}

pub(super) fn check_set_assignment() -> CommandCheck {
    CommandCheck::new(Exactly("set"), |params, te, out| {
        let args = arguments(te);
        if let Some((var, rest)) = args.split_first() {
            let str = set_literal(var);
            if (!rest.is_empty() && is_variable_name(params.dialect, &str)) || str.contains('=') {
                warn(
                    out,
                    var.id(),
                    2121,
                    "To assign a variable, use just 'var=value', no 'set ..'.",
                );
            }
        }
    })
}

pub(super) fn check_exported_expansions() -> CommandCheck {
    CommandCheck::new(Exactly("export"), |params, te, out| {
        for arg in arguments(te) {
            if let Some(name) = get_single_unmodified_braced_string(params.dialect, arg) {
                warn(
                    out,
                    arg.id(),
                    2163,
                    &format!(
                        "This does not export '{name}'. Remove $/${{}} for that, or use ${{var?}} to quiet."
                    ),
                );
            }
        }
    })
}

pub(super) fn check_aliases_uses_args() -> CommandCheck {
    CommandCheck::new(Exactly("alias"), |_params, te, out| {
        for arg in arguments(te) {
            let string = get_literal_string_def("_", arg);
            if string.contains('=') && matches_positional_ref(&string) {
                err(
                    out,
                    arg.id(),
                    2142,
                    "Aliases can't use positional parameters. Use a function.",
                );
            }
        }
    })
}

pub(super) fn check_aliases_expand_early() -> CommandCheck {
    CommandCheck::new(Exactly("alias"), |_params, te, out| {
        for arg in arguments(te) {
            if oversimplify_concat(arg).contains('=')
                && let Some(x) = get_word_parts(arg).into_iter().find(|p| !is_literal(p))
            {
                warn(
                    out,
                    x.id(),
                    2139,
                    "This expands when defined, not when used. Consider escaping.",
                );
            }
        }
    })
}

pub(super) fn check_unset_globs() -> CommandCheck {
    CommandCheck::new(Exactly("unset"), |_params, te, out| {
        for arg in arguments(te) {
            if is_glob(arg) {
                warn(
                    out,
                    arg.id(),
                    2184,
                    "Quote arguments to unset so they're not glob expanded.",
                );
            }
        }
    })
}

pub(super) fn check_local_scope() -> CommandCheck {
    CommandCheck::new(Exactly("local"), |params, te, out| {
        if !params.dialect.wants_local_in_a_function() {
            return;
        }
        let path = get_path(params, te);
        if !path.iter().any(is_function_like) {
            err(
                out,
                get_command_token_or_this(te).id(),
                2168,
                "'local' is only valid in functions.",
            );
        }
    })
}

pub(super) fn check_while_getopts_case() -> CommandCheck {
    CommandCheck::new(Exactly("getopts"), |params, te, out| {
        // f t@(T_SimpleCommand _ _ (cmd:arg1:name:_))
        let words = match &*te.inner {
            InnerToken::T_SimpleCommand { words, .. } if words.len() >= 3 => words,
            _ => return,
        };
        let arg1 = &words[1];
        let name = &words[2];

        let Some(options) = get_literal_string(arg1) else {
            return;
        };
        let Some(getopts_var) = get_literal_string(name) else {
            return;
        };

        let path = get_path(params, te);
        // findFirst whileLoop path
        let mut while_body: Option<&Vec<Token>> = None;
        for node in &path {
            match &*node.inner {
                InnerToken::T_WhileExpression { body, .. } => {
                    while_body = Some(body);
                    break;
                }
                InnerToken::T_Script { .. } => break,
                _ => {}
            }
        }
        let Some(body) = while_body else {
            return;
        };

        // mapMaybe findCase body !!! 0
        let Some(case_tok) = body.iter().find_map(|s| getopts_find_case(s)) else {
            return;
        };
        let (word, cases, case_id) = match &*case_tok.inner {
            InnerToken::T_CaseExpression { word, cases } => (word, cases, case_tok.id()),
            _ => return,
        };

        // [T_DollarBraced _ _ bracedWord] <- return $ getWordParts var
        let wp = get_word_parts(word);
        if wp.len() != 1 {
            return;
        }
        let InnerToken::T_DollarBraced {
            op: braced_word, ..
        } = &*wp[0].inner
        else {
            return;
        };
        // [T_Literal _ caseVar] <- return $ getWordParts bracedWord
        let wp2 = get_word_parts(braced_word);
        if wp2.len() != 1 {
            return;
        }
        let case_var = match &*wp2[0].inner {
            InnerToken::T_Literal(s) => s.clone(),
            _ => return,
        };
        if case_var != getopts_var {
            return;
        }

        // guard . not $ modifiesVariable params (T_BraceGroup (Id 0) body) getoptsVar
        let brace_group = Token::new(Id(0), InnerToken::T_BraceGroup(body.clone()));
        if modifies_variable(params, &brace_group, &getopts_var) {
            return;
        }

        let opts: Vec<String> = options
            .chars()
            .filter(|c| *c != ':')
            .map(|c| c.to_string())
            .collect();
        getopts_check(&opts, case_id, cases, out);
    })
}

pub(super) fn check_let_usage() -> CommandCheck {
    CommandCheck::new(Exactly("let"), |params, t, out| {
        if params.dialect.has_arithmetic_commands() && params.dialect.has_command("let") {
            style(
                out,
                t.id(),
                2219,
                "Instead of 'let expr', prefer (( expr )) .",
            );
        }
    })
}

pub(super) fn check_read_expansions() -> CommandCheck {
    CommandCheck::new(Exactly("read"), |params, te, out| {
        let args = arguments(te);
        // getVars: the option values for positional arguments and `-a`.
        if let Some(opts) = get_gnu_opts(FLAGS_FOR_READ, args) {
            for (x, (_, y)) in &opts {
                if x.is_empty() || x == "a" {
                    // dollarWarning
                    if let Some(name) = get_single_unmodified_braced_string(params.dialect, y)
                        && is_variable_name(params.dialect, &name)
                    {
                        warn(
                            out,
                            y.id(),
                            2229,
                            &format!(
                                "This does not read '{name}'. Remove $/${{}} for that, or use ${{var?}} to quiet."
                            ),
                        );
                    }
                }
            }
        }
        // arrayWarning
        for word in args {
            if get_word_parts(word)
                .iter()
                .any(|p| read_is_unquoted_bracket(p))
            {
                warn(
                    out,
                    word.id(),
                    2313,
                    "Quote array indices to avoid them expanding as globs.",
                );
            }
        }
    })
}

pub(super) fn check_source_args() -> CommandCheck {
    CommandCheck::new(Exactly("."), |params, te, out| {
        if params.dialect.passes_arguments_to_a_sourced_file() {
            return;
        }
        let args = arguments(te);
        if args.len() >= 2 {
            // (file:arg1:_)
            let shell = match params.dialect {
                Dialect::Bosh => "bosh",
                _ => "sh/dash",
            };
            warn(
                out,
                args[1].id(),
                2240,
                &format!(
                    "The dot command does not support arguments in {shell}. Set them as variables."
                ),
            );
        }
    })
}

pub(super) fn check_eval_array() -> CommandCheck {
    CommandCheck::new(Exactly("eval"), |params, te, out| {
        for arg in arguments(te) {
            for part in get_word_parts(arg) {
                if is_array_expansion(part) {
                    if eval_is_escaped(params.dialect, part) {
                        style(
                            out,
                            part.id(),
                            2293,
                            "When eval'ing @Q-quoted words, use * rather than @ as the index.",
                        );
                    } else {
                        warn(
                            out,
                            part.id(),
                            2294,
                            "eval negates the benefit of arrays. Drop eval to preserve whitespace/symbols (or eval as string).",
                        );
                    }
                }
            }
        }
    })
}

/// `map checkArgComparison ("alias" : declaringCommands)`.
pub(super) fn check_arg_comparison(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |_params, te, out| {
        for arg in arguments(te) {
            if let Some(s) = get_leading_unquoted_string(arg) {
                if s.starts_with('=') {
                    err(out, head_id(arg), 2290, "Remove spaces around = to assign.");
                } else if s.starts_with("+=") {
                    err(
                        out,
                        head_id(arg),
                        2290,
                        "Remove spaces around += to append.",
                    );
                }
            }
            // 'let' is parsed as a sequence of arithmetic expansions, so we want the additional warning for "x=".
            if cmd == "let"
                && let Some(token) = get_trailing_unquoted_literal(arg)
                && get_literal_string(token).is_some_and(|s| s.ends_with('='))
            {
                err(out, token.id(), 2290, "Remove spaces around = to assign.");
            }
        }
    })
}

pub(super) fn check_masked_returns(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |params, te, out| {
        // Don't warn about local variables declared readonly.
        if has_flag(te, "r") && makes_local(params, te) {
            return;
        }

        for a in arguments(te) {
            if let InnerToken::T_Assignment { value, .. } = &*a.inner
                && get_word_parts(value).iter().any(|x| masked_has_return(x))
            {
                warn(
                    out,
                    a.id(),
                    2155,
                    "Declare and assign separately to avoid masking return values.",
                );
            }
        }
    })
}

/// `map checkMultipleDeclaring declaringCommands`.
pub(super) fn check_multiple_declaring(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |_params, te, out| {
        let Some(cmd) = get_command_name(te) else {
            return;
        };
        for arg in arguments(te) {
            let Some(lit) = get_unquoted_literal(arg) else {
                continue;
            };
            if declaring_commands().any(|command| command == lit) {
                err(
                    out,
                    get_command_token_or_this(arg).id(),
                    2316,
                    &format!(
                        "This applies {cmd} to the variable named {lit}, which is probably not what you want. Use a separate command or the appropriate `declare` options instead."
                    ),
                );
            }
        }
    })
}

/// `map checkBackreferencingDeclaration declaringCommands`: an argument of a
/// declaring command that reads a variable assigned earlier in the same command,
/// where that assignment has not taken effect yet.
pub(super) fn check_backreferencing_declaration(cmd: &'static str) -> CommandCheck {
    CommandCheck::new(Exactly(cmd), move |params, te, out| {
        let Some(cfga) = params.cfg_analysis.as_ref() else {
            return;
        };
        let Some(cmd) = get_command_name(te) else {
            return;
        };
        // foldM_ (perArg cfga) M.empty (arguments t)
        let mut left_args: BTreeMap<String, Id> = BTreeMap::new();
        for arg in arguments(te) {
            match &*arg.inner {
                InnerToken::T_Assignment {
                    var,
                    indices,
                    value,
                    ..
                } => {
                    let mut l: Vec<&Token> = vec![value];
                    l.extend(indices.iter());
                    backref_warn(cfga, &left_args, &l, &cmd, out);
                    left_args.insert(var.clone(), arg.id());
                }
                _ => backref_warn(cfga, &left_args, &[arg], &cmd, out),
            }
        }
    })
}

fn trap_check(param: &Token, out: &mut Out) {
    let Some(str) = get_literal_string(param) else {
        return;
    };
    let id = param.id();
    // checkNumeric
    if !str.is_empty()
        && str.chars().all(|c| c.is_ascii_digit())
        && str != "0"
        && !matches!(str.as_str(), "1" | "2" | "3" | "6" | "9" | "14" | "15")
    {
        warn(
            out,
            id,
            2172,
            "Trapping signals by number is not well defined. Prefer signal names.",
        );
    }
    // checkUntrappable
    let lower = str.to_lowercase();
    if matches!(
        lower.as_str(),
        "kill" | "9" | "sigkill" | "stop" | "sigstop"
    ) {
        err(out, id, 2173, "SIGKILL/SIGSTOP can not be trapped.");
    }
}

/// `isFunctionLike`.
fn is_function_like(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_Function { .. }
            | InnerToken::T_AnonymousFunction { .. }
            | InnerToken::T_BatsTest { .. }
    )
}

fn return_lit(value: &Token) -> String {
    get_literal_string_ext(value, &|inner| {
        Some(
            match inner {
                InnerToken::T_DollarBraced { .. }
                | InnerToken::T_DollarArithmetic(_)
                | InnerToken::T_DollarExpansion(_)
                | InnerToken::T_Backticked(_) => "0",
                _ => "WTF",
            }
            .to_string(),
        )
    })
    .unwrap_or_default()
}

/// Return whether token (isNegative, isOutOfRange (0-256), isNaN)
///
/// `isOutOfRange` is `None` for an empty literal: upstream computes it as
/// `read "" >= 256`, which dies with "Prelude.read: no parse" only where a
/// guard forces it.
fn return_properties(t: &Token) -> (bool, Option<bool>, bool) {
    let s = return_lit(t);
    let all_digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    match s.strip_prefix('-') {
        Some(rest) if all_digits(rest) => (true, Some(true), false),
        _ if s.is_empty() => (false, None, false),
        _ if all_digits(&s) => {
            let significant = s.trim_start_matches('0');
            let out_of_range =
                significant.len() > 3 || significant.parse::<u32>().is_ok_and(|v| v >= 256);
            (false, Some(out_of_range), false)
        }
        _ => (false, Some(false), true),
    }
}

fn return_or_exit(params: &Parameters, is_exit: bool, args: &[Token], out: &mut Out) {
    match args {
        [first, _second, ..] => {
            if is_exit {
                err(
                    out,
                    first.id(),
                    2241,
                    "The exit status can only be one integer 0-255. Use stdout for other data.",
                );
            } else {
                err(
                    out,
                    first.id(),
                    2151,
                    "Only one integer 0-255 can be returned. Use stdout for other data.",
                );
            }
        }
        [] => {}
        [arg] => {
            let shell = params.dialect;
            let id = arg.id();
            let wraps = shell.wraps_a_returned_status();
            let return_range = if wraps || shell.is_any_sh() {
                "0-255"
            } else {
                // Of these, only ksh93 and zsh take a negative one.
                "an integer"
            };

            let (is_negative, out_of_range, is_nan) = return_properties(arg);
            // Upstream crashes where a guard below forces the range of an
            // empty literal: `exit` in every shell, and `return` everywhere
            // but dash and ksh, which reach the silent fallback without it.
            // The port reports the script, as for any other non-number.
            let is_nan =
                is_nan || (out_of_range.is_none() && (is_exit || wraps || shell.is_any_sh()));
            let is_out_of_range = out_of_range.unwrap_or(false);
            // These cases have strong overlap, so order matters.
            match shell {
                _ if is_nan => {
                    if is_exit {
                        err(
                            out,
                            id,
                            2242,
                            "Can only exit with status 0-255. Other data should be written to stdout/stderr.",
                        );
                    } else {
                        err(
                            out,
                            id,
                            2152,
                            &format!(
                                "Can only return {return_range}. Other data should be written to stdout."
                            ),
                        );
                    }
                }

                _ if shell.is_any_sh() && (is_negative || is_out_of_range) => err(
                    out,
                    id,
                    3426,
                    "Return/exit values outside 0-255 are undefined in POSIX sh.",
                ),
                _ if is_negative && !shell.takes_a_negative_status(is_exit) => err(
                    out,
                    id,
                    2339,
                    &format!(
                        "{} does not wrap negative return/exit values. Use a positive integer.",
                        shell.title()
                    ),
                ),

                _ if is_exit && is_out_of_range => warn(
                    out,
                    id,
                    2340,
                    "Exit codes wrap to the range of 0-255. Prefer a canonical exit code.",
                ),

                _ if is_out_of_range && wraps => warn(
                    out,
                    id,
                    2341,
                    &format!(
                        "{} wraps return codes to the range 0-255. Prefer a canonical return code.",
                        shell.title()
                    ),
                ),

                _ => {}
            }
        }
    }
}

fn set_literal(t: &Token) -> String {
    let mut out = String::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_NormalWord(l) => pending.extend(l.iter().rev()),
            InnerToken::T_Literal(s) => out.push_str(s),
            _ => out.push('*'),
        }
    }
    out
}

/// `getSingleUnmodifiedBracedString`.
fn get_single_unmodified_braced_string(dialect: Dialect, word: &Token) -> Option<String> {
    let parts = get_word_parts(word);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        let contents = oversimplify_concat(op);
        let name = get_braced_reference(dialect, &contents);
        if contents == name {
            return Some(contents);
        }
    }
    None
}

/// The regex `\$\{?[0-9*@]`.
fn matches_positional_ref(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '$' {
            let mut j = i + 1;
            if j < b.len() && b[j] == '{' {
                j += 1;
            }
            if j < b.len() && (b[j].is_ascii_digit() || b[j] == '*' || b[j] == '@') {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn masked_has_return(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_Backticked(_)
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. }
    )
}

/// `check format more`.
fn printf_check(format: &Token, more: &[Token], out: &mut Out) {
    if let Some(string) = get_literal_string(format) {
        let formats = get_printf_formats(&string);
        let format_count = formats.chars().count();
        let arg_count = more.len();
        let pluralise = |word: &str, n: usize| {
            if n == 1 {
                word.to_string()
            } else {
                format!("{word}s")
            }
        };
        if arg_count == 0 && format_count == 0 {
            // This is fine
        } else if format_count == 0 && arg_count > 0 {
            err(
                out,
                format.id(),
                2182,
                "This printf format string has no variables. Other arguments are ignored.",
            );
        } else if more.iter().any(may_become_multiple_args) {
            // We don't know so trust the user
        } else if arg_count < format_count && printf_only_trailing_ts(&formats, arg_count) {
            // Allow trailing %()Ts since they use the current time
        } else if arg_count > 0 && arg_count.is_multiple_of(format_count) {
            // Great: a suitable number of arguments
        } else {
            warn(
                out,
                format.id(),
                2183,
                &format!(
                    "This format string has {} {}, but is passed {}{}.",
                    format_count,
                    pluralise("variable", format_count),
                    arg_count,
                    pluralise(" argument", arg_count)
                ),
            );
        }
    }
    if !(oversimplify_concat(format).contains('%') || is_literal(format)) {
        info(
            out,
            format.id(),
            2059,
            "Don't use variables in the printf format string. Use printf '..%s..' \"$foo\".",
        );
    }
}

fn printf_only_trailing_ts(formats: &str, arg_count: usize) -> bool {
    formats.chars().skip(arg_count).all(|c| c == 'T')
}

fn eval_is_escaped(dialect: Dialect, q: &Token) -> bool {
    match &*q.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            get_braced_modifier(dialect, &oversimplify_concat(op)).contains('Q')
        }
        _ => false,
    }
}

/// `warnIfBackreferencing cfga backrefs l`.
fn backref_warn(
    cfga: &crate::facts::data_flow::CFGAnalysis,
    backrefs: &BTreeMap<String, Id>,
    list: &[&Token],
    cmd: &str,
    out: &mut Out,
) {
    // No earlier assignment can be referenced by this argument. In particular,
    // avoid expanding CFG node sets for flags and the first declaration.
    if backrefs.is_empty() {
        return;
    }
    // findReferences: every CFReadVariable effect on the CFG nodes of `list`.
    let mut nodes: BTreeSet<crate::facts::control_flow::Node> = BTreeSet::new();
    for t in list {
        if let Some(ns) = cfga.token_to_nodes.get(&t.id()) {
            nodes.extend(ns.iter().copied());
        }
    }
    let mut references: BTreeMap<String, Id> = BTreeMap::new();
    for n in nodes {
        if let Some(crate::facts::control_flow::CFNode::CFApplyEffects(effects)) = cfga.graph.lab(n)
        {
            for e in effects {
                if let crate::facts::control_flow::CFEffect::CFReadVariable(name) = &e.value {
                    references.insert(name.clone(), e.id);
                }
            }
        }
    }
    // M.intersection backrefs references: keys of both, values from backrefs.
    for (name, id) in backrefs {
        if references.contains_key(name) {
            warn(
                out,
                *id,
                2318,
                &format!(
                    "This assignment is used again in this '{cmd}', but won't have taken effect. Use two '{cmd}'s."
                ),
            );
        }
    }
}

fn modifies_variable(params: &Parameters, token: &Token, name: &str) -> bool {
    let flow = get_variable_flow(
        &params.parent_map,
        &params.id_map,
        &params.last_commands,
        params.dialect,
        token,
    );
    flow.iter().any(|sd| match sd {
        StackData::Assignment(_, _, n, source) => is_true_assignment_source(source) && n == name,
        _ => false,
    })
}

/// `findCase`.
fn getopts_find_case(mut t: &Token) -> Option<&Token> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
            _ => break,
        };
    }
    match &*t.inner {
        InnerToken::T_Redirecting { cmd, .. } => {
            if matches!(&*cmd.inner, InnerToken::T_CaseExpression { .. }) {
                Some(cmd)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `literal` for a case glob: `getLiteralString t <> fromGlob t`.
fn getopts_case_literal(t: &Token) -> Option<String> {
    get_literal_string(t).or_else(|| getopts_from_glob(t))
}

fn getopts_from_glob(t: &Token) -> Option<String> {
    if let InnerToken::T_Glob(s) = &*t.inner {
        let cs: Vec<char> = s.chars().collect();
        if cs.len() == 3 && cs[0] == '[' && cs[2] == ']' {
            return Some(cs[1].to_string());
        }
        if s == "*" {
            return Some("*".to_string());
        }
        if s == "?" {
            return Some("?".to_string());
        }
    }
    None
}

fn getopts_check(opts: &[String], case_id: Id, cases: &[CaseClause], out: &mut Out) {
    // handledMap: key -> glob token (last wins, like M.fromList).
    let mut handled: HashMap<Option<String>, Token> = HashMap::new();
    for (_, globs, _) in cases {
        for g in globs {
            handled.insert(getopts_case_literal(g), g.clone());
        }
    }
    let requested: HashSet<Option<String>> = opts.iter().map(|o| Some(o.clone())).collect();

    // unless (Nothing `M.member` handledMap)
    if !handled.contains_key(&None) {
        // notHandled = requested - handled; catMaybes keys = requested opts not handled.
        let mut unhandled: Vec<String> = opts
            .iter()
            .filter(|o| !handled.contains_key(&Some((*o).clone())))
            .cloned()
            .collect();
        unhandled.sort();
        for str in &unhandled {
            warn(
                out,
                case_id,
                2213,
                &format!(
                    "getopts specified -{}, but it's not handled by this 'case'.",
                    e4m(str)
                ),
            );
        }
        if !(handled.contains_key(&Some("*".to_string()))
            || handled.contains_key(&Some("?".to_string())))
        {
            warn(
                out,
                case_id,
                2220,
                "Invalid flags are not handled. Add a *) case.",
            );
        }
    }

    // notRequested = handled - requested
    let mut redundant: Vec<(String, Token)> = vec![];
    for (key, expr) in &handled {
        if !requested.contains(key)
            && let Some(str) = key
            && !["*", ":", "?"].contains(&str.as_str())
        {
            redundant.push((str.clone(), expr.clone()));
        }
    }
    redundant.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, expr) in redundant {
        warn(
            out,
            expr.id(),
            2214,
            "This case is not specified by getopts.",
        );
    }
}

fn read_is_unquoted_bracket(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Glob(s) if s.starts_with('['))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_aliases_expand_early;
    use super::check_aliases_uses_args;
    use super::check_arg_comparison;
    use super::check_backreferencing_declaration;
    use super::check_eval_array;
    use super::check_exit;
    use super::check_exported_expansions;
    use super::check_let_usage;
    use super::check_local_scope;
    use super::check_masked_returns;
    use super::check_multiple_declaring;
    use super::check_nonportable_signals;
    use super::check_printf_var;
    use super::check_read_expansions;
    use super::check_return;
    use super::check_set_assignment;
    use super::check_source_args;
    use super::check_trap_quotes;
    use super::check_unset_globs;
    use super::check_while_getopts_case;
    use super::get_printf_formats;
    use crate::interface::Shell;
    use crate::test_support::codes;
    use crate::test_support::emits;
    use crate::test_support::emits_code_shell;

    #[test]
    fn prop_checkGetPrintfFormats1() {
        assert_eq!(get_printf_formats("%s"), "s");
    }

    #[test]
    fn prop_checkGetPrintfFormats2() {
        assert_eq!(get_printf_formats("%0*s"), "*s");
    }

    #[test]
    fn prop_checkGetPrintfFormats3() {
        assert_eq!(get_printf_formats("%(%s)T"), "T");
    }

    #[test]
    fn prop_checkGetPrintfFormats4() {
        assert_eq!(get_printf_formats("%d%%%(%s)T"), "dT");
    }

    #[test]
    fn prop_checkGetPrintfFormats5() {
        assert_eq!(
            get_printf_formats("%bPassed: %d, %bFailed: %d%b, Skipped: %d, %bErrored: %d%b\\n"),
            "bdbdbdbdb"
        );
    }

    #[test]
    fn prop_checkGetPrintfFormats6() {
        assert_eq!(get_printf_formats("%s%s"), "ss");
    }

    #[test]
    fn prop_checkGetPrintfFormats7() {
        assert_eq!(get_printf_formats("%s\n%s"), "ss");
    }

    #[test]
    fn prop_checkGetPrintfFormats8() {
        assert_eq!(get_printf_formats("%ld"), "d");
    }

    #[test]
    fn prop_checkGetPrintfFormats9() {
        assert_eq!(get_printf_formats("%lld"), "d");
    }

    #[test]
    fn prop_checkGetPrintfFormats10() {
        assert_eq!(get_printf_formats("%Q"), "Q");
    }

    #[test]
    fn stable_trap_values_need_no_delayed_expansion_advice() {
        for script in [
            r#"value=old; trap "echo $value" EXIT"#,
            r#"if true; then ENGINE=docker; else ENGINE=podman; fi
    CONTAINER_ID="$($ENGINE run image)"
    trap "${ENGINE} stop \"$CONTAINER_ID\"; exit 1" INT
    read
    cargo run
    $ENGINE stop "$CONTAINER_ID""#,
        ] {
            assert!(!emits(check_trap_quotes(), script), "{script}");
        }
        for script in [
            r#"value=old; trap "echo $value" EXIT; value=new"#,
            r#"value=old; trap "echo $value" EXIT; value=new sleep 1"#,
            r#"value=old; trap "echo $value" EXIT; eval "$code""#,
            r#"value=old; trap "echo $value" EXIT; source config"#,
            r#"value=old; trap "echo $value" EXIT; read value"#,
            r#"value=old; trap "echo $value" EXIT; printf -v value new"#,
            r#"value=old; trap "echo $value" EXIT; fn() { value=new; }; fn"#,
            r#"f() { local value=old; trap "echo $value" EXIT; }; f"#,
            r#"for value in a b; do trap "echo $value" EXIT; done"#,
            r#"RANDOM=1; trap "echo $RANDOM" EXIT"#,
            r#"value=old; trap "value=new; echo $value" EXIT"#,
            r#"value=old; trap "echo $value" EXIT; $unknown"#,
            r#"cmd='read -r'; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"IFS=a; cmd=aread; value=old; trap "echo $value" EXIT; $cmd value"#,
            r#"value=old; trap "echo $value" EXIT; mapfile value"#,
            r#"PWD=/tmp; trap "echo $PWD" EXIT; cd /"#,
            r#"value=old; trap "echo $value; echo \${value:=new}" EXIT"#,
            r#"value=old; trap "echo $(date) $value" EXIT"#,
        ] {
            assert!(emits(check_trap_quotes(), script), "{script}");
        }
    }

    #[test]
    fn prop_checkTrapQuotes1() {
        assert!(emits(check_trap_quotes(), "trap \"echo $num\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes1a() {
        assert!(emits(check_trap_quotes(), "trap \"echo `ls`\" INT"));
    }

    #[test]
    fn prop_checkTrapQuotes2() {
        assert!(!emits(check_trap_quotes(), "trap 'echo $num' INT"));
    }

    #[test]
    fn prop_checkTrapQuotes3() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $((1+num))\" EXIT DEBUG"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes4() {
        assert!(!emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes5() {
        assert!(!emits(
            check_trap_quotes(),
            "num=1; readonly num; trap \"echo ${num}\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes6() {
        assert!(!emits(
            check_trap_quotes(),
            "declare -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes7() {
        assert!(!emits(
            check_trap_quotes(),
            "typeset -r num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes8() {
        assert!(emits(
            check_trap_quotes(),
            "trap \"echo $num\" INT; readonly num"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes9() {
        assert!(emits(
            check_trap_quotes(),
            "declare num=1; trap \"echo $num\" INT"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes10() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes11() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; f() { local num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes12() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { local -r num; trap \"echo $num\" ERR; }"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes13() {
        assert!(emits(
            check_trap_quotes(),
            "readonly num; trap \"echo $num $other\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes14() {
        assert!(emits(
            check_trap_quotes(),
            "[ \"$1\" ] && readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes15() {
        assert!(!emits(
            check_trap_quotes(),
            "if [ \"$1\" ]; then readonly num=1; else readonly num=2; fi; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes16() {
        assert!(emits(
            check_trap_quotes(),
            "f() { readonly num=1; }; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes17() {
        assert!(emits(
            check_trap_quotes(),
            "readonly -f num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes18() {
        assert!(!emits(
            check_trap_quotes(),
            "builtin readonly num; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes19() {
        assert!(emits(
            check_trap_quotes(),
            "f() { local -r num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkTrapQuotes20() {
        assert!(!emits(
            check_trap_quotes(),
            "f() { declare -gr num; }; f; trap \"echo $num\" ERR"
        ));
    }

    #[test]
    fn prop_checkLetUsage1() {
        assert!(emits_code_shell(
            check_let_usage(),
            "let a=1",
            2219i64,
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkLetUsage2() {
        assert!(!emits_code_shell(
            check_let_usage(),
            "(( a=1 ))",
            2219i64,
            Shell::Bash
        ));
    }

    // SC2209 / SC2037 checkAssignAteCommand

    #[test]
    fn prop_checkNonportableSignals1() {
        assert!(emits(check_nonportable_signals(), "trap f 8"));
    }

    #[test]
    fn prop_checkNonportableSignals2() {
        assert!(!emits(check_nonportable_signals(), "trap f 0"));
    }

    #[test]
    fn prop_checkNonportableSignals3() {
        assert!(!emits(check_nonportable_signals(), "trap f 14"));
    }

    #[test]
    fn prop_checkNonportableSignals4() {
        assert!(emits(check_nonportable_signals(), "trap f SIGKILL"));
    }

    #[test]
    fn prop_checkNonportableSignals5() {
        assert!(emits(check_nonportable_signals(), "trap f 9"));
    }

    #[test]
    fn prop_checkNonportableSignals6() {
        assert!(emits(check_nonportable_signals(), "trap f stop"));
    }

    #[test]
    fn prop_checkNonportableSignals7() {
        assert!(!emits(check_nonportable_signals(), "trap 'stop' int"));
    }

    // SC2023 checkTimeParameters

    #[test]
    fn prop_checkReturn1() {
        assert!(!emits(check_return(), "return"));
    }

    #[test]
    fn prop_checkReturn2() {
        assert!(!emits(check_return(), "return 1"));
    }

    #[test]
    fn prop_checkReturn3() {
        assert!(!emits(check_return(), "return $var"));
    }

    #[test]
    fn prop_checkReturn4() {
        assert!(!emits(check_return(), "return $((a|b))"));
    }

    #[test]
    fn prop_checkReturn5() {
        assert!(emits(check_return(), "return -1"));
    }

    #[test]
    fn prop_checkReturn6() {
        assert!(emits(check_return(), "return 1000"));
    }

    #[test]
    fn prop_checkReturn7() {
        assert!(emits(check_return(), "return 'hello world'"));
    }

    // Return a safe value.
    #[test]
    fn prop_checkReturn8A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn8E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return 0; }; f"),
            Vec::<i64>::new()
        );
    }

    // Return not-a-number. Not supported on any shell, but bash treats it as 2, ksh as 0, the rest error.
    #[test]
    fn prop_checkReturn9A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    #[test]
    fn prop_checkReturn9E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return asdf; }; f"),
            vec![2152]
        );
    }

    // Return negative. Dash and Busybox error, bash wraps, ksh allows.
    #[test]
    fn prop_checkReturn10A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return -1; }; f"),
            vec![3426]
        );
    }

    #[test]
    fn prop_checkReturn10B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return -1; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn prop_checkReturn10C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return -1; }; f"),
            vec![2339]
        );
    }

    #[test]
    fn prop_checkReturn10D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return -1; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn10E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return -1; }; f"),
            vec![2339]
        );
    }

    // Return out-of-bounds. Bash and Busybox error, bash wraps, dash and ksh allows.
    #[test]
    fn prop_checkReturn11A() {
        assert_eq!(
            codes(check_return(), "#!/bin/sh\nf() { return 1000; }; f"),
            vec![3426]
        );
    }

    #[test]
    fn prop_checkReturn11B() {
        assert_eq!(
            codes(check_return(), "#!/bin/bash\nf() { return 1000; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn prop_checkReturn11C() {
        assert_eq!(
            codes(check_return(), "#!/bin/dash\nf() { return 1000; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn11D() {
        assert_eq!(
            codes(check_return(), "#!/bin/ksh\nf() { return 1000; }; f"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkReturn11E() {
        assert_eq!(
            codes(check_return(), "#!/bin/busybox sh\nf() { return 1000; }; f"),
            vec![2341]
        );
    }

    #[test]
    fn empty_return_and_exit_status_is_not_a_number() {
        // Upstream dies on these; the port reports them as not-a-number.
        for shell in ["sh", "bash", "busybox sh"] {
            assert_eq!(
                codes(
                    check_return(),
                    &format!("#!/bin/{shell}\nf() {{ return \"\"; }}; f")
                ),
                vec![2152],
                "{shell}"
            );
        }
        for shell in ["sh", "bash", "busybox sh", "dash", "ksh"] {
            assert_eq!(
                codes(check_exit(), &format!("#!/bin/{shell}\nexit \"\"")),
                vec![2242],
                "{shell}"
            );
        }
        // In dash and ksh upstream never reads the empty status of `return`,
        // and is silent.
        for shell in ["dash", "ksh"] {
            assert_eq!(
                codes(
                    check_return(),
                    &format!("#!/bin/{shell}\nf() {{ return \"\"; }}; f")
                ),
                Vec::<i64>::new(),
                "{shell}"
            );
        }
    }

    // checkExit

    #[test]
    fn prop_checkExit1() {
        assert!(!emits(check_exit(), "exit"));
    }

    #[test]
    fn prop_checkExit2() {
        assert!(!emits(check_exit(), "exit 1"));
    }

    #[test]
    fn prop_checkExit3() {
        assert!(!emits(check_exit(), "exit $var"));
    }

    #[test]
    fn prop_checkExit4() {
        assert!(!emits(check_exit(), "exit $((a|b))"));
    }

    #[test]
    fn prop_checkExit5() {
        assert!(emits(check_exit(), "exit -1"));
    }

    #[test]
    fn prop_checkExit6() {
        assert!(emits(check_exit(), "exit 1000"));
    }

    #[test]
    fn prop_checkExit7() {
        assert!(emits(check_exit(), "exit 'hello world'"));
    }

    // Exit with a safe value.
    #[test]
    fn prop_checkExit8A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit 0"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkExit8B() {
        assert_eq!(
            codes(check_exit(), "#!/bin/bash\nexit 0"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkExit8C() {
        assert_eq!(
            codes(check_exit(), "#!/bin/dash\nexit 0"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_checkExit8D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit 0"), Vec::<i64>::new());
    }

    #[test]
    fn prop_checkExit8E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit 0"),
            Vec::<i64>::new()
        );
    }

    // Exit not-a-number. Not supported on any shell, but ksh treats it as 0.
    #[test]
    fn prop_checkExit9A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit asdf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit adsf"), vec![2242]);
    }

    #[test]
    fn prop_checkExit9E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit asdf"),
            vec![2242]
        );
    }

    // Exit negative. Dash and Busybox error. Bash and Ksh wrap.
    #[test]
    fn prop_checkExit10A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit -1"), vec![3426]);
    }

    #[test]
    fn prop_checkExit10B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit -1"), vec![2340]);
    }

    #[test]
    fn prop_checkExit10C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit -1"), vec![2339]);
    }

    #[test]
    fn prop_checkExit10D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit -1"), vec![2340]);
    }

    #[test]
    fn prop_checkExit10E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit -1"),
            vec![2339]
        );
    }

    // Return out-of-bounds. They all wrap.
    #[test]
    fn prop_checkExit11A() {
        assert_eq!(codes(check_exit(), "#!/bin/sh\nexit 1000"), vec![3426]);
    }

    #[test]
    fn prop_checkExit11B() {
        assert_eq!(codes(check_exit(), "#!/bin/bash\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11C() {
        assert_eq!(codes(check_exit(), "#!/bin/dash\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11D() {
        assert_eq!(codes(check_exit(), "#!/bin/ksh\nexit 1000"), vec![2340]);
    }

    #[test]
    fn prop_checkExit11E() {
        assert_eq!(
            codes(check_exit(), "#!/bin/busybox sh\nexit 1000"),
            vec![2340]
        );
    }

    // checkSetAssignment

    #[test]
    fn prop_checkSetAssignment1() {
        assert!(emits(check_set_assignment(), "set foo 42"));
    }

    #[test]
    fn prop_checkSetAssignment2() {
        assert!(emits(check_set_assignment(), "set foo = 42"));
    }

    #[test]
    fn prop_checkSetAssignment3() {
        assert!(emits(check_set_assignment(), "set foo=42"));
    }

    #[test]
    fn prop_checkSetAssignment4() {
        assert!(!emits(check_set_assignment(), "set -- if=/dev/null"));
    }

    #[test]
    fn prop_checkSetAssignment5() {
        assert!(!emits(check_set_assignment(), "set 'a=5'"));
    }

    #[test]
    fn prop_checkSetAssignment6() {
        assert!(!emits(check_set_assignment(), "set"));
    }

    // checkExportedExpansions

    #[test]
    fn prop_checkExportedExpansions1() {
        assert!(emits(check_exported_expansions(), "export $foo"));
    }

    #[test]
    fn prop_checkExportedExpansions2() {
        assert!(emits(check_exported_expansions(), "export \"$foo\""));
    }

    #[test]
    fn prop_checkExportedExpansions3() {
        assert!(!emits(check_exported_expansions(), "export foo"));
    }

    #[test]
    fn prop_checkExportedExpansions4() {
        assert!(!emits(check_exported_expansions(), "export ${foo?}"));
    }

    // checkAliasesUsesArgs

    #[test]
    fn prop_checkAliasesUsesArgs1() {
        assert!(emits(check_aliases_uses_args(), "alias a='cp $1 /a'"));
    }

    #[test]
    fn prop_checkAliasesUsesArgs2() {
        assert!(!emits(check_aliases_uses_args(), "alias $1='foo'"));
    }

    #[test]
    fn prop_checkAliasesUsesArgs3() {
        assert!(emits(check_aliases_uses_args(), "alias a=\"echo \\${@}\""));
    }

    // checkAliasesExpandEarly

    #[test]
    fn prop_checkAliasesExpandEarly1() {
        assert!(emits(
            check_aliases_expand_early(),
            "alias foo=\"echo $PWD\""
        ));
    }

    #[test]
    fn prop_checkAliasesExpandEarly2() {
        assert!(!emits(check_aliases_expand_early(), "alias -p"));
    }

    #[test]
    fn prop_checkAliasesExpandEarly3() {
        assert!(!emits(
            check_aliases_expand_early(),
            "alias foo='echo {1..10}'"
        ));
    }

    // checkUnsetGlobs

    #[test]
    fn prop_checkUnsetGlobs1() {
        assert!(emits(check_unset_globs(), "unset foo[1]"));
    }

    #[test]
    fn prop_checkUnsetGlobs2() {
        assert!(!emits(check_unset_globs(), "unset foo"));
    }

    #[test]
    fn prop_checkUnsetGlobs3() {
        assert!(emits(check_unset_globs(), "unset foo[$i]"));
    }

    #[test]
    fn prop_checkUnsetGlobs4() {
        assert!(emits(check_unset_globs(), "unset foo[x${i}y]"));
    }

    #[test]
    fn prop_checkUnsetGlobs5() {
        assert!(!emits(check_unset_globs(), "unset foo]["));
    }

    // checkLocalScope

    #[test]
    fn prop_checkLocalScope1() {
        assert!(emits(check_local_scope(), "local foo=3"));
    }

    #[test]
    fn prop_checkLocalScope2() {
        assert!(!emits(check_local_scope(), "f() { local foo=3; }"));
    }

    // checkMaskedReturns

    #[test]
    fn prop_checkMaskedReturns1() {
        assert!(emits(
            check_masked_returns("local"),
            "f() { local a=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns2() {
        assert!(emits(check_masked_returns("declare"), "declare a=$(false)"));
    }

    #[test]
    fn prop_checkMaskedReturns3() {
        assert!(emits(
            check_masked_returns("declare"),
            "declare a=\"`false`\""
        ));
    }

    #[test]
    fn prop_checkMaskedReturns4() {
        assert!(emits(
            check_masked_returns("readonly"),
            "readonly a=$(false)"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns5() {
        assert!(emits(
            check_masked_returns("readonly"),
            "readonly a=\"`false`\""
        ));
    }

    #[test]
    fn prop_checkMaskedReturns6() {
        assert!(!emits(
            check_masked_returns("declare"),
            "declare a; a=$(false)"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns7() {
        assert!(!emits(
            check_masked_returns("local"),
            "f() { local -r a=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns8() {
        assert!(!emits(
            check_masked_returns("readonly"),
            "a=$(false); readonly a"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns9() {
        assert!(emits(
            check_masked_returns("typeset"),
            "#!/bin/ksh\n f() { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns10() {
        assert!(!emits(
            check_masked_returns("typeset"),
            "#!/bin/ksh\n function f { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns11() {
        assert!(!emits(
            check_masked_returns("typeset"),
            "#!/bin/bash\n f() { typeset -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns12() {
        assert!(emits(
            check_masked_returns("typeset"),
            "typeset -r x=$(false);"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns13() {
        assert!(emits(
            check_masked_returns("typeset"),
            "f() { typeset -g x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns14() {
        assert!(emits(
            check_masked_returns("declare"),
            "declare x=${ false; }"
        ));
    }

    #[test]
    fn prop_checkMaskedReturns15() {
        assert!(emits(
            check_masked_returns("declare"),
            "f() { declare x=$(false); }"
        ));
    }

    // checkPrintfVar

    #[test]
    fn prop_checkPrintfVar1() {
        assert!(emits(check_printf_var(), "printf \"Lol: $s\""));
    }

    #[test]
    fn prop_checkPrintfVar2() {
        assert!(!emits(check_printf_var(), "printf 'Lol: $s'"));
    }

    #[test]
    fn prop_checkPrintfVar3() {
        assert!(emits(check_printf_var(), "printf -v cow $(cmd)"));
    }

    #[test]
    fn prop_checkPrintfVar4() {
        assert!(!emits(check_printf_var(), "printf \"%${count}s\" var"));
    }

    #[test]
    fn prop_checkPrintfVar5() {
        assert!(emits(check_printf_var(), "printf '%s %s %s' foo bar"));
    }

    #[test]
    fn prop_checkPrintfVar6() {
        assert!(emits(check_printf_var(), "printf foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar7() {
        assert!(emits(check_printf_var(), "printf -- foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar8() {
        assert!(!emits(
            check_printf_var(),
            "printf '%s %s %s' \"${var[@]}\""
        ));
    }

    #[test]
    fn prop_checkPrintfVar9() {
        assert!(!emits(check_printf_var(), "printf '%s %s %s\\n' *.png"));
    }

    #[test]
    fn prop_checkPrintfVar10() {
        assert!(!emits(check_printf_var(), "printf '%s %s %s' foo bar baz"));
    }

    #[test]
    fn prop_checkPrintfVar11() {
        assert!(!emits(check_printf_var(), "printf '%(%s%s)T' -1"));
    }

    #[test]
    fn prop_checkPrintfVar12() {
        assert!(emits(check_printf_var(), "printf '%s %s\\n' 1 2 3"));
    }

    #[test]
    fn prop_checkPrintfVar13() {
        assert!(!emits(check_printf_var(), "printf '%s %s\\n' 1 2 3 4"));
    }

    #[test]
    fn prop_checkPrintfVar14() {
        assert!(emits(check_printf_var(), "printf '%*s\\n' 1"));
    }

    #[test]
    fn prop_checkPrintfVar15() {
        assert!(!emits(check_printf_var(), "printf '%*s\\n' 1 2"));
    }

    #[test]
    fn prop_checkPrintfVar16() {
        assert!(!emits(check_printf_var(), "printf $'string'"));
    }

    #[test]
    fn prop_checkPrintfVar17() {
        assert!(emits(check_printf_var(), "printf '%-*s\\n' 1"));
    }

    #[test]
    fn prop_checkPrintfVar18() {
        assert!(!emits(check_printf_var(), "printf '%-*s\\n' 1 2"));
    }

    #[test]
    fn prop_checkPrintfVar19() {
        assert!(!emits(check_printf_var(), "printf '%(%s)T'"));
    }

    #[test]
    fn prop_checkPrintfVar20() {
        assert!(!emits(check_printf_var(), "printf '%d %(%s)T' 42"));
    }

    #[test]
    fn prop_checkPrintfVar21() {
        assert!(emits(check_printf_var(), "printf '%d %(%s)T'"));
    }

    #[test]
    fn prop_checkPrintfVar22() {
        assert!(emits(
            check_printf_var(),
            "printf '%s
    %s' foo"
        ));
    }

    #[test]
    fn prop_checkPrintfVar23() {
        assert!(!emits(check_printf_var(), "printf -vTODAY '%(%Y)T'"));
    }

    // checkSshCommandString

    #[test]
    fn prop_checkEvalArray1() {
        assert!(emits(check_eval_array(), "eval $@"));
    }

    #[test]
    fn prop_checkEvalArray2() {
        assert!(emits(check_eval_array(), "eval \"${args[@]}\""));
    }

    #[test]
    fn prop_checkEvalArray3() {
        assert!(emits(check_eval_array(), "eval \"${args[@]@Q}\""));
    }

    #[test]
    fn prop_checkEvalArray4() {
        assert!(!emits(check_eval_array(), "eval \"${args[*]@Q}\""));
    }

    #[test]
    fn prop_checkEvalArray5() {
        assert!(!emits(check_eval_array(), "eval \"$*\""));
    }

    // checkMvArguments

    #[test]
    fn prop_checkArgComparison1() {
        assert!(emits(check_arg_comparison("declare"), "declare a = b"));
    }

    #[test]
    fn prop_checkArgComparison2() {
        assert!(emits(check_arg_comparison("declare"), "declare a =b"));
    }

    #[test]
    fn prop_checkArgComparison3() {
        assert!(!emits(check_arg_comparison("declare"), "declare a=b"));
    }

    #[test]
    fn prop_checkArgComparison4() {
        assert!(emits(check_arg_comparison("export"), "export a +=b"));
    }

    #[test]
    fn prop_checkArgComparison7() {
        assert!(!emits(check_arg_comparison("declare"), "declare -a +i foo"));
    }

    #[test]
    fn prop_checkArgComparison8() {
        assert!(emits(check_arg_comparison("let"), "let x = 0"));
    }

    #[test]
    fn prop_checkArgComparison9() {
        assert!(emits(check_arg_comparison("alias"), "alias x =0"));
    }

    // checkMultipleDeclaring

    #[test]
    fn prop_checkMultipleDeclaring1() {
        assert!(emits(
            check_multiple_declaring("local"),
            "q() { local readonly var=1; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring2() {
        assert!(!emits(
            check_multiple_declaring("local"),
            "q() { local var=1; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring3() {
        assert!(emits(
            check_multiple_declaring("readonly"),
            "readonly local foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring4() {
        assert!(emits(
            check_multiple_declaring("export"),
            "export readonly foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring5() {
        assert!(!emits(
            check_multiple_declaring("local"),
            "f() { local -r foo=5; }"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring6() {
        assert!(!emits(
            check_multiple_declaring("declare"),
            "declare -rx foo=5"
        ));
    }

    #[test]
    fn prop_checkMultipleDeclaring7() {
        assert!(!emits(
            check_multiple_declaring("readonly"),
            "readonly 'local' foo=5"
        ));
    }

    // checkBackreferencingDeclaration

    #[test]
    fn prop_checkBackreferencingDeclaration1() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=1 y=foo$x"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration2() {
        assert!(emits(
            check_backreferencing_declaration("readonly"),
            "readonly x=1 y=$((1+x))"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration3() {
        assert!(emits(
            check_backreferencing_declaration("local"),
            "local x=1 y=$(echo $x)"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration4() {
        assert!(emits(
            check_backreferencing_declaration("local"),
            "local x=1 y[$x]=z"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration5() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $x=1"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration6() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $x=1"
        ));
    }

    #[test]
    fn prop_checkBackreferencingDeclaration7() {
        assert!(emits(
            check_backreferencing_declaration("declare"),
            "declare x=var $k=$x"
        ));
    }

    // checkSudoRedirect

    #[test]
    fn prop_checkWhileGetoptsCase1() {
        assert!(emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $x in a) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase2() {
        assert!(emits(
            check_while_getopts_case(),
            "while getopts 'a:' x; do case $x in a) foo;; b) bar;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase3() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $x in a) foo;; b) bar;; *) :;esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase4() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:123' x; do case $x in a) foo;; [0-9]) bar;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase5() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:' x; do case $x in a) foo;; \\?) bar;; *) baz;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase6() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $y in a) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase7() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case x$x in xa) foo;; xb) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase8() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do x=a; case $x in a) foo;; esac; done"
        ));
    }

    // checkReadExpansions

    #[test]
    fn prop_checkReadExpansions1() {
        assert!(emits(check_read_expansions(), "read $var"));
    }

    #[test]
    fn prop_checkReadExpansions2() {
        assert!(emits(check_read_expansions(), "read -r $var"));
    }

    #[test]
    fn prop_checkReadExpansions3() {
        assert!(!emits(check_read_expansions(), "read -p $var"));
    }

    #[test]
    fn prop_checkReadExpansions4() {
        assert!(!emits(check_read_expansions(), "read -rd $delim name"));
    }

    #[test]
    fn prop_checkReadExpansions5() {
        assert!(emits(check_read_expansions(), "read \"$var\""));
    }

    #[test]
    fn prop_checkReadExpansions6() {
        assert!(emits(check_read_expansions(), "read -a $var"));
    }

    #[test]
    fn prop_checkReadExpansions7() {
        assert!(!emits(check_read_expansions(), "read $1"));
    }

    #[test]
    fn prop_checkReadExpansions8() {
        assert!(!emits(check_read_expansions(), "read ${var?}"));
    }

    #[test]
    fn prop_checkReadExpansions9() {
        assert!(emits(check_read_expansions(), "read arr[val]"));
    }

    #[test]
    fn prop_checkSourceArgs1() {
        assert!(emits(check_source_args(), "#!/bin/sh\n. script arg"));
    }

    #[test]
    fn prop_checkSourceArgs2() {
        assert!(!emits(check_source_args(), "#!/bin/sh\n. script"));
    }

    #[test]
    fn prop_checkSourceArgs3() {
        assert!(!emits(check_source_args(), "#!/bin/bash\n. script arg"));
    }

    // readSource: SC1090 (non-constant) / SC1091 (constant, not followed).
}
